//! The flow cookie: what one sign-in carries from the game's request to the redirect back to it.
//! Encrypted and signed (axum-extra's private jar), so its contents are the service's word.

use axum_extra::extract::cookie::{Cookie, PrivateCookieJar, SameSite};
use serde::{Deserialize, Serialize};

use crate::store::{now, secret, Provider};

const COOKIE: &str = "grackle_flow";
pub const FLOW_SECONDS: i64 = 15 * 60;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Flow {
    /// The game's loopback port.
    pub port: u16,
    /// The game's `state`, returned to it untouched.
    pub state: String,
    /// The game's PKCE challenge, S256.
    pub challenge: String,
    /// Every form posted during the flow carries this.
    pub csrf: String,
    pub started: i64,
    /// A provider round trip under way.
    #[serde(default)]
    pub pending: Option<Pending>,
    /// Signed in at a provider, with no account yet.
    #[serde(default)]
    pub identity: Option<Identity>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Pending {
    Google { state: String, nonce: String, verifier: String },
    Steam { nonce: String },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub provider: Provider,
    pub subject: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum StartProblem {
    Port,
    State,
    Challenge,
}

impl Flow {
    /// The game's three values, checked: a port it could have bound, a state of plain characters,
    /// and a challenge the shape of a SHA-256 in base64url.
    pub fn start(port: Option<u16>, state: Option<&str>, challenge: Option<&str>) -> Result<Flow, StartProblem> {
        let port = port.filter(|port| *port >= 1024).ok_or(StartProblem::Port)?;
        let plain = |text: &str| text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        let state = state.filter(|state| (16..=128).contains(&state.len()) && plain(state)).ok_or(StartProblem::State)?;
        let challenge = challenge.filter(|challenge| challenge.len() == 43 && plain(challenge)).ok_or(StartProblem::Challenge)?;
        Ok(Flow {
            port,
            state: state.to_string(),
            challenge: challenge.to_string(),
            csrf: secret(),
            started: now(),
            pending: None,
            identity: None,
        })
    }

    pub fn read(jar: &PrivateCookieJar) -> Option<Flow> {
        let flow: Flow = serde_json::from_str(jar.get(COOKIE)?.value()).ok()?;
        (now() - flow.started < FLOW_SECONDS).then_some(flow)
    }

    pub fn write(&self, jar: PrivateCookieJar, secure: bool) -> PrivateCookieJar {
        let value = serde_json::to_string(self).expect("a flow serializes");
        let cookie = Cookie::build((COOKIE, value))
            .path("/")
            .http_only(true)
            .secure(secure)
            .same_site(SameSite::Lax)
            .max_age(time::Duration::seconds(FLOW_SECONDS));
        jar.add(cookie)
    }

    pub fn clear(jar: PrivateCookieJar) -> PrivateCookieJar {
        jar.remove(Cookie::build(COOKIE).path("/"))
    }

    /// Where the browser goes with the code: the game's own listener.
    pub fn redirect_to_game(&self, code: &str) -> String {
        let mut url = url::Url::parse(&format!("http://127.0.0.1:{}/callback", self.port)).expect("a loopback URL parses");
        url.query_pairs_mut().append_pair("code", code).append_pair("state", &self.state);
        url.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = "abcdefghijklmnop";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    #[test]
    fn the_games_values_are_checked() {
        assert!(Flow::start(Some(50_000), Some(STATE), Some(CHALLENGE)).is_ok());
        assert_eq!(Flow::start(Some(80), Some(STATE), Some(CHALLENGE)), Err(StartProblem::Port));
        assert_eq!(Flow::start(None, Some(STATE), Some(CHALLENGE)), Err(StartProblem::Port));
        assert_eq!(Flow::start(Some(50_000), Some("short"), Some(CHALLENGE)), Err(StartProblem::State));
        assert_eq!(Flow::start(Some(50_000), Some("abcdefghijklmnop<"), Some(CHALLENGE)), Err(StartProblem::State));
        assert_eq!(Flow::start(Some(50_000), Some(STATE), Some("abc")), Err(StartProblem::Challenge));
    }

    #[test]
    fn the_redirect_goes_only_to_loopback() {
        let flow = Flow::start(Some(50_000), Some(STATE), Some(CHALLENGE)).unwrap();
        assert_eq!(flow.redirect_to_game("c0de"), format!("http://127.0.0.1:50000/callback?code=c0de&state={STATE}"));
    }
}
