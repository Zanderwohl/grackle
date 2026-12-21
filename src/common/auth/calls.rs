//! Calls to auth services: `ehttp` runs each on a thread (a `fetch` in a browser), and its answer
//! comes back through a channel that [`AuthCalls::drain`] empties once a frame.

use std::time::Duration;

use auth_token::AuthUrl;
use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender};
use serde::Deserialize;
use serde_json::json;

use super::accounts::Account;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AccountInfo {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallError {
    /// The service answered no: a spent code, a revoked session, a deleted account.
    Refused,
    Unreachable(String),
    /// An answer that is not what the service sends.
    Unreadable(String),
}

#[derive(Debug)]
pub enum Answer {
    Token { url: AuthUrl, result: Result<(String, AccountInfo), CallError> },
    /// `token` says which session was asked about, since the account may be signed in again meanwhile.
    Me { url: AuthUrl, token: String, result: Result<AccountInfo, CallError> },
    WebCode { url: AuthUrl, result: Result<String, CallError> },
    Ticket { url: AuthUrl, result: Result<String, CallError> },
}

#[derive(Resource)]
pub struct AuthCalls {
    sender: Sender<Answer>,
    receiver: Receiver<Answer>,
    /// `--offline`: every call is dropped before it is sent, and nothing answers.
    offline: bool,
}

impl Default for AuthCalls {
    fn default() -> Self {
        AuthCalls::new(false)
    }
}

impl AuthCalls {
    pub fn new(offline: bool) -> Self {
        let (sender, receiver) = crossbeam_channel::unbounded();
        AuthCalls { sender, receiver, offline }
    }

    pub fn is_offline(&self) -> bool {
        self.offline
    }

    fn send(&self, request: ehttp::Request, on_done: impl 'static + Send + FnOnce(Result<ehttp::Response, CallError>)) {
        if self.offline {
            debug!("Offline, so {} is not called", request.url);
            return;
        }
        ehttp::fetch(request.with_timeout(Some(TIMEOUT)), move |result| on_done(result.map_err(CallError::Unreachable)));
    }
}

fn json_request(url: String, bearer: Option<&str>, body: serde_json::Value) -> ehttp::Request {
    // Built from `new`: `post` sets a text content type, and a second header is added beside it
    // rather than replacing it.
    let headers = ehttp::Headers::new(&[("Accept", "application/json"), ("Content-Type", "application/json")]);
    let request = ehttp::Request::new(ehttp::Method::POST, url, headers).with_body(body.to_string().into_bytes());
    match bearer {
        Some(token) => request.with_header("Authorization", format!("Bearer {token}")),
        None => request,
    }
}

/// 400 and 401 are the service's no; any other failure says nothing about the session.
fn read<T: serde::de::DeserializeOwned>(result: Result<ehttp::Response, CallError>) -> Result<T, CallError> {
    let response = result?;
    match response.status {
        200 => serde_json::from_slice(&response.bytes).map_err(|error| CallError::Unreadable(error.to_string())),
        400 | 401 | 404 => Err(CallError::Refused),
        status => Err(CallError::Unreadable(format!("HTTP {status}"))),
    }
}

impl AuthCalls {
    pub fn drain(&self) -> impl Iterator<Item = Answer> + '_ {
        self.receiver.try_iter()
    }

    /// Trades a sign-in's code and PKCE verifier for a session.
    pub fn token(&self, url: &AuthUrl, code: &str, verifier: &str, label: &str) {
        #[derive(Deserialize)]
        struct TokenAnswer {
            session_token: String,
            account: AccountInfo,
        }
        let request = json_request(url.join("/api/token"), None, json!({ "code": code, "code_verifier": verifier, "label": label }));
        let (sender, url) = (self.sender.clone(), url.clone());
        self.send(request, move |result| {
            let result = read::<TokenAnswer>(result).map(|answer| (answer.session_token, answer.account));
            let _ = sender.send(Answer::Token { url, result });
        });
    }

    pub fn me(&self, account: &Account) {
        let request = ehttp::Request::get(account.url.join("/api/me")).with_header("Authorization", format!("Bearer {}", account.token));
        let (sender, url, token) = (self.sender.clone(), account.url.clone(), account.token.clone());
        self.send(request, move |result| {
            let _ = sender.send(Answer::Me { url, token, result: read(result) });
        });
    }

    /// Best effort: the account leaves the list whether or not the service hears.
    pub fn revoke(&self, account: &Account) {
        let url = account.url.clone();
        self.send(json_request(account.url.join("/api/sessions/revoke"), Some(&account.token), json!({})), move |result| {
            if let Err(error) = result {
                info!("Could not tell {url} to end a session: {error:?}");
            }
        });
    }

    /// A join ticket for one server: `audience` is [`auth_token::server_audience`] of its key.
    pub fn ticket(&self, account: &Account, audience: &str) {
        self.fetch_ticket(account.url.clone(), json_request(account.url.join("/api/tickets"), Some(&account.token), json!({ "aud": audience })));
    }

    #[cfg(target_arch = "wasm32")]
    pub fn website_ticket(&self, url: AuthUrl, audience: &str) {
        let request = json_request("/ticket".into(), None, json!({ "aud": audience }))
            .with_credentials(ehttp::Credentials::SameOrigin);
        self.fetch_ticket(url, request);
    }

    fn fetch_ticket(&self, url: AuthUrl, request: ehttp::Request) {
        #[derive(Deserialize)]
        struct TicketAnswer {
            ticket: String,
        }
        let sender = self.sender.clone();
        self.send(request, move |result| {
            let _ = sender.send(Answer::Ticket { url, result: read::<TicketAnswer>(result).map(|answer| answer.ticket) });
        });
    }

    /// A one-use link that opens the account page signed in.
    pub fn web_code(&self, account: &Account) {
        #[derive(Deserialize)]
        struct WebCode {
            url: String,
        }
        let request = json_request(account.url.join("/api/web-code"), Some(&account.token), json!({}));
        let (sender, url) = (self.sender.clone(), account.url.clone());
        self.send(request, move |result| {
            let _ = sender.send(Answer::WebCode { url, result: read::<WebCode>(result).map(|answer| answer.url) });
        });
    }
}
