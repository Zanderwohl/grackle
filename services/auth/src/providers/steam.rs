//! Steam through OpenID 2.0, the only sign-in Steam offers the public: Steam redirects back with
//! signed parameters, and the service asks Steam whether it signed them (`check_authentication`).

use std::collections::BTreeMap;

const NS: &str = "http://specs.openid.net/auth/2.0";
const SELECT: &str = "http://specs.openid.net/auth/2.0/identifier_select";
const ID_PREFIXES: [&str; 2] = ["https://steamcommunity.com/openid/id/", "http://steamcommunity.com/openid/id/"];
/// The parameters Steam must have signed for the answer to mean anything.
const MUST_SIGN: [&str; 6] = ["op_endpoint", "claimed_id", "identity", "return_to", "response_nonce", "assoc_handle"];

fn is_steam_id(id: &str) -> bool {
    id.len() == 17 && id.bytes().all(|byte| byte.is_ascii_digit())
}

pub(super) fn profile_url(subject: &str) -> Option<String> {
    is_steam_id(subject).then(|| format!("https://steamcommunity.com/profiles/{subject}"))
}

pub fn login_url(endpoint: &str, realm: &str, return_to: &str) -> String {
    let mut url = url::Url::parse(endpoint).expect("Steam's endpoint parses");
    url.query_pairs_mut()
        .append_pair("openid.ns", NS)
        .append_pair("openid.mode", "checkid_setup")
        .append_pair("openid.return_to", return_to)
        .append_pair("openid.realm", realm)
        .append_pair("openid.identity", SELECT)
        .append_pair("openid.claimed_id", SELECT);
    url.into()
}

#[derive(Debug, PartialEq, Eq)]
pub enum SteamError {
    Cancelled,
    Answer(&'static str),
    Check(String),
}

/// The SteamID64 the callback's parameters claim, before Steam has confirmed them.
/// `params` are every query parameter, `openid.` prefix included.
pub fn claimed(params: &BTreeMap<String, String>, endpoint: &str, return_to: &str) -> Result<String, SteamError> {
    let get = |key: &str| params.get(&format!("openid.{key}")).map(String::as_str);
    match get("mode") {
        Some("id_res") => {}
        Some("cancel") => return Err(SteamError::Cancelled),
        _ => return Err(SteamError::Answer("mode")),
    }
    if get("ns") != Some(NS) {
        return Err(SteamError::Answer("namespace"));
    }
    if get("op_endpoint") != Some(endpoint) {
        return Err(SteamError::Answer("endpoint"));
    }
    if get("return_to") != Some(return_to) {
        return Err(SteamError::Answer("return address"));
    }
    let signed: Vec<&str> = get("signed").unwrap_or_default().split(',').collect();
    if !MUST_SIGN.iter().all(|key| signed.contains(key)) {
        return Err(SteamError::Answer("signed fields"));
    }
    let claimed = get("claimed_id").ok_or(SteamError::Answer("claimed id"))?;
    if get("identity") != Some(claimed) {
        return Err(SteamError::Answer("identity"));
    }
    let id = ID_PREFIXES.iter().find_map(|prefix| claimed.strip_prefix(prefix)).ok_or(SteamError::Answer("claimed id"))?;
    if !is_steam_id(id) {
        return Err(SteamError::Answer("claimed id"));
    }
    Ok(id.to_string())
}

/// Asks Steam whether it signed `params`.
pub async fn confirm(http: &reqwest::Client, endpoint: &str, params: &BTreeMap<String, String>) -> Result<(), SteamError> {
    let mut form: Vec<(&str, &str)> = params.iter().filter(|(key, _)| key.starts_with("openid.")).map(|(key, value)| (key.as_str(), value.as_str())).collect();
    form.retain(|(key, _)| *key != "openid.mode");
    form.push(("openid.mode", "check_authentication"));
    let response = http.post(endpoint).form(&form).send().await.map_err(|error| SteamError::Check(error.to_string()))?;
    if !response.status().is_success() {
        return Err(SteamError::Check(format!("Steam answered {}", response.status())));
    }
    let body = response.text().await.map_err(|error| SteamError::Check(error.to_string()))?;
    match is_valid(&body) {
        true => Ok(()),
        false => Err(SteamError::Check("Steam did not confirm the sign-in".to_string())),
    }
}

/// `check_authentication` answers in OpenID's key-value form, a `key:value` per line.
fn is_valid(body: &str) -> bool {
    body.lines().any(|line| line.trim() == "is_valid:true")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENDPOINT: &str = "https://steamcommunity.com/openid/login";
    const RETURN_TO: &str = "https://auth.example.org/callback/steam?flow=abc";

    fn answer() -> BTreeMap<String, String> {
        [
            ("ns", NS),
            ("mode", "id_res"),
            ("op_endpoint", ENDPOINT),
            ("claimed_id", "https://steamcommunity.com/openid/id/76561197960287930"),
            ("identity", "https://steamcommunity.com/openid/id/76561197960287930"),
            ("return_to", RETURN_TO),
            ("response_nonce", "2026-12-09T00:00:00Zabc"),
            ("assoc_handle", "1234567890"),
            ("signed", "signed,op_endpoint,claimed_id,identity,return_to,response_nonce,assoc_handle"),
            ("sig", "c2ln"),
        ]
        .into_iter()
        .map(|(key, value)| (format!("openid.{key}"), value.to_string()))
        .collect()
    }

    fn with(key: &str, value: &str) -> BTreeMap<String, String> {
        let mut params = answer();
        params.insert(format!("openid.{key}"), value.to_string());
        params
    }

    #[test]
    fn a_good_answer_names_the_steam_id() {
        assert_eq!(claimed(&answer(), ENDPOINT, RETURN_TO), Ok("76561197960287930".to_string()));
    }

    #[test]
    fn an_answer_for_another_flow_or_endpoint_is_refused() {
        assert_eq!(claimed(&answer(), ENDPOINT, "https://auth.example.org/callback/steam?flow=xyz"), Err(SteamError::Answer("return address")));
        assert_eq!(claimed(&with("op_endpoint", "https://evil.example/openid/login"), ENDPOINT, RETURN_TO), Err(SteamError::Answer("endpoint")));
    }

    #[test]
    fn an_answer_that_does_not_sign_what_matters_is_refused() {
        assert_eq!(claimed(&with("signed", "op_endpoint,return_to"), ENDPOINT, RETURN_TO), Err(SteamError::Answer("signed fields")));
    }

    #[test]
    fn only_a_steam_community_id_of_17_digits_is_taken() {
        let other = "https://evil.example/openid/id/76561197960287930";
        let mut params = with("claimed_id", other);
        params.insert("openid.identity".to_string(), other.to_string());
        assert_eq!(claimed(&params, ENDPOINT, RETURN_TO), Err(SteamError::Answer("claimed id")));
        assert_eq!(claimed(&with("identity", "https://steamcommunity.com/openid/id/76561197960287931"), ENDPOINT, RETURN_TO), Err(SteamError::Answer("identity")));
        let short = "https://steamcommunity.com/openid/id/123";
        let mut params = with("claimed_id", short);
        params.insert("openid.identity".to_string(), short.to_string());
        assert_eq!(claimed(&params, ENDPOINT, RETURN_TO), Err(SteamError::Answer("claimed id")));
    }

    #[test]
    fn a_cancelled_sign_in_says_so() {
        assert_eq!(claimed(&with("mode", "cancel"), ENDPOINT, RETURN_TO), Err(SteamError::Cancelled));
    }

    #[test]
    fn only_is_valid_true_confirms() {
        assert!(is_valid("ns:http://specs.openid.net/auth/2.0\nis_valid:true\n"));
        assert!(!is_valid("ns:http://specs.openid.net/auth/2.0\nis_valid:false\n"));
        assert!(!is_valid("is_valid:truely\n"));
    }
}
