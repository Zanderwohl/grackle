//! Google through OpenID Connect's authorization code flow, with PKCE and a nonce.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde::Deserialize;

use crate::config::{GoogleClient, GoogleEndpoints};
use crate::store::{code_challenge, now};

const ISSUERS: [&str; 2] = ["https://accounts.google.com", "accounts.google.com"];

pub fn authorize_url(endpoints: &GoogleEndpoints, client: &GoogleClient, redirect: &str, state: &str, nonce: &str, verifier: &str) -> String {
    let mut url = url::Url::parse(&endpoints.authorize).expect("Google's authorize endpoint parses");
    url.query_pairs_mut()
        .append_pair("client_id", &client.id)
        .append_pair("redirect_uri", redirect)
        .append_pair("response_type", "code")
        .append_pair("scope", "openid profile")
        .append_pair("state", state)
        .append_pair("nonce", nonce)
        .append_pair("code_challenge", &code_challenge(verifier))
        .append_pair("code_challenge_method", "S256")
        .append_pair("prompt", "select_account");
    url.into()
}

#[derive(Deserialize)]
struct TokenAnswer {
    id_token: String,
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
pub struct IdClaims {
    pub iss: String,
    pub aud: String,
    pub sub: String,
    pub name: Option<String>,
    pub exp: i64,
    #[serde(default)]
    pub nonce: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum GoogleError {
    Exchange(String),
    Token,
    Claims(&'static str),
}

/// The signed-in Google account and its optional profile name.
pub async fn identity(
    http: &reqwest::Client,
    endpoints: &GoogleEndpoints,
    client: &GoogleClient,
    redirect: &str,
    code: &str,
    verifier: &str,
    nonce: &str,
) -> Result<crate::flow::Identity, GoogleError> {
    let form = [
        ("code", code),
        ("client_id", &client.id),
        ("client_secret", &client.secret),
        ("redirect_uri", redirect),
        ("grant_type", "authorization_code"),
        ("code_verifier", verifier),
    ];
    let response = http.post(&endpoints.token).form(&form).send().await.map_err(|error| GoogleError::Exchange(error.to_string()))?;
    if !response.status().is_success() {
        return Err(GoogleError::Exchange(format!("Google answered {}", response.status())));
    }
    let answer: TokenAnswer = response.json().await.map_err(|error| GoogleError::Exchange(error.to_string()))?;
    let claims = id_claims(&answer.id_token)?;
    check(&claims, &client.id, nonce, now())?;
    let label = claims.name.map(|name| name.trim().chars().take(128).collect::<String>()).filter(|name| !name.is_empty());
    Ok(crate::flow::Identity { provider: crate::store::Provider::Google, subject: claims.sub, label })
}

/// The ID token's payload, unverified: OpenID Connect Core 3.1.3.7 lets a client that took the
/// token straight from the token endpoint over TLS rely on that instead of its signature.
fn id_claims(token: &str) -> Result<IdClaims, GoogleError> {
    let payload = token.split('.').nth(1).ok_or(GoogleError::Token)?;
    let bytes = B64.decode(payload.trim_end_matches('=')).map_err(|_| GoogleError::Token)?;
    serde_json::from_slice(&bytes).map_err(|_| GoogleError::Token)
}

pub fn check(claims: &IdClaims, client_id: &str, nonce: &str, now: i64) -> Result<(), GoogleError> {
    if !ISSUERS.contains(&claims.iss.as_str()) {
        return Err(GoogleError::Claims("issuer"));
    }
    if claims.aud != client_id {
        return Err(GoogleError::Claims("audience"));
    }
    if claims.exp <= now {
        return Err(GoogleError::Claims("expiry"));
    }
    if claims.nonce.as_deref() != Some(nonce) {
        return Err(GoogleError::Claims("nonce"));
    }
    if claims.sub.is_empty() {
        return Err(GoogleError::Claims("subject"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims() -> IdClaims {
        IdClaims { iss: ISSUERS[0].to_string(), aud: "client".to_string(), sub: "1234".to_string(), name: None, exp: 2000, nonce: Some("n".to_string()) }
    }

    #[test]
    fn good_claims_pass_and_each_check_bites() {
        assert_eq!(check(&claims(), "client", "n", 1000), Ok(()));
        assert_eq!(check(&IdClaims { iss: "https://evil.example".to_string(), ..claims() }, "client", "n", 1000), Err(GoogleError::Claims("issuer")));
        assert_eq!(check(&claims(), "other", "n", 1000), Err(GoogleError::Claims("audience")));
        assert_eq!(check(&claims(), "client", "n", 2000), Err(GoogleError::Claims("expiry")));
        assert_eq!(check(&claims(), "client", "m", 1000), Err(GoogleError::Claims("nonce")));
        assert_eq!(check(&IdClaims { nonce: None, ..claims() }, "client", "n", 1000), Err(GoogleError::Claims("nonce")));
    }

    #[test]
    fn the_payload_is_read_from_the_middle_part() {
        let payload = B64.encode(br#"{"iss":"accounts.google.com","aud":"client","sub":"42","exp":5,"nonce":"n","email":"x"}"#);
        let claims = id_claims(&format!("e30.{payload}.sig")).unwrap();
        assert_eq!(claims.sub, "42");
        assert_eq!(id_claims("nodots"), Err(GoogleError::Token));
    }
}
