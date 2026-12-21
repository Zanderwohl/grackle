//! The test browser and sign-in steps the integration tests share.
#![allow(dead_code)]

use std::collections::BTreeMap;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use axum_extra::extract::cookie::{Key, PrivateCookieJar};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use grackle_auth::flow::{Flow, Identity};
use grackle_auth::store::Provider;
use grackle_auth::{router, store, AppState, Config};
use sqlx::SqlitePool;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

pub const SERVICE: &str = "http://127.0.0.1:8080";
pub const VERIFIER: &str = "a-verifier-the-game-keeps-to-itself-0123456789";
pub const STATE: &str = "the-games-state-value";
pub const PORT: u16 = 51234;
pub const COOKIE_KEY: [u8; 64] = [5; 64];

pub async fn service() -> Router {
    service_and_db().await.0
}

pub async fn service_and_db() -> (Router, SqlitePool) {
    let pairs = [
        ("AUTH_PUBLIC_URL", SERVICE.to_string()),
        ("ENABLE_AUTH_QA", "true".to_string()),
        ("AUTH_COOKIE_KEY", STANDARD.encode(COOKIE_KEY)),
    ];
    let config = Config::from_lookup(|key| pairs.iter().find(|(name, _)| *name == key).map(|(_, value)| value.clone())).unwrap();
    let db = store::open_in_memory().await.unwrap();
    (router(AppState::new(db.clone(), config)), db)
}

/// A browser's worth of cookies and the last answer.
pub struct Browser {
    pub app: Router,
    pub cookies: BTreeMap<String, String>,
}

pub struct Answer {
    pub status: StatusCode,
    pub location: Option<String>,
    pub body: String,
}

impl Browser {
    pub fn new(app: &Router) -> Self {
        Browser { app: app.clone(), cookies: BTreeMap::new() }
    }

    pub async fn send(&mut self, request: Request<Body>) -> Answer {
        let response = self.app.clone().oneshot(request).await.unwrap();
        for value in response.headers().get_all(header::SET_COOKIE) {
            let pair = value.to_str().unwrap().split(';').next().unwrap();
            let (name, value) = pair.split_once('=').unwrap();
            match value.is_empty() {
                true => self.cookies.remove(name),
                false => self.cookies.insert(name.to_string(), value.to_string()),
            };
        }
        let status = response.status();
        let location = response.headers().get(header::LOCATION).map(|value| value.to_str().unwrap().to_string());
        let body = String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        Answer { status, location, body }
    }

    pub fn cookie_header(&self) -> String {
        self.cookies.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("; ")
    }

    pub async fn get(&mut self, path: &str) -> Answer {
        let request = Request::get(path).header(header::COOKIE, self.cookie_header()).body(Body::empty()).unwrap();
        self.send(request).await
    }

    pub async fn post_form(&mut self, path: &str, form: &[(&str, &str)]) -> Answer {
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
        let request = Request::post(path)
            .header(header::COOKIE, self.cookie_header())
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap();
        self.send(request).await
    }
}

pub async fn post_json(app: &Router, path: &str, bearer: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut request = Request::post(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = bearer {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

pub async fn get_json(app: &Router, path: &str, bearer: Option<&str>) -> (StatusCode, Value) {
    let mut request = Request::get(path);
    if let Some(token) = bearer {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

pub fn csrf(body: &str) -> String {
    let start = body.find("name=\"csrf\" value=\"").expect("the page has a CSRF field") + "name=\"csrf\" value=\"".len();
    body[start..].split('"').next().unwrap().to_string()
}

pub fn challenge() -> String {
    store::code_challenge(VERIFIER)
}

/// The code from a redirect to the game, after checking it goes to the game's port with its state.
pub fn code_from(location: &str) -> String {
    let url = url::Url::parse(location).unwrap();
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert_eq!(url.port(), Some(PORT));
    assert_eq!(url.path(), "/callback");
    let query: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
    assert_eq!(query.get("state").map(String::as_str), Some(STATE));
    query["code"].clone()
}

pub fn start_path() -> String {
    format!("/onboarding?port={PORT}&state={STATE}&code_challenge={}", challenge())
}

/// A Playtest sign-in as `name`, from the game's first request to the service's answer: for a new
/// name, after the name page with the Playtest name it offers.
pub async fn playtest(browser: &mut Browser, name: &str) -> Answer {
    playtest_named(browser, name, name).await
}

/// A Playtest sign-in as `login`, naming a new account `name` on the name page.
pub async fn playtest_named(browser: &mut Browser, login: &str, name: &str) -> Answer {
    let answer = playtest_login(browser, login).await;
    if answer.location.as_deref() != Some("/onboarding/name") {
        return answer;
    }
    let page = browser.get("/onboarding/name").await;
    browser.post_form("/onboarding/name", &[("csrf", &csrf(&page.body)), ("name", name)]).await
}

/// The Playtest form posted as `login`, and the service's first answer.
pub async fn playtest_login(browser: &mut Browser, login: &str) -> Answer {
    let start = browser.get(&start_path()).await;
    assert_eq!(start.status, StatusCode::OK);
    assert!(start.body.contains("/login/playtest"), "{}", start.body);
    let form = browser.get("/login/playtest").await;
    let token = csrf(&form.body);
    browser.post_form("/login/playtest", &[("csrf", &token), ("name", login)]).await
}

/// A browser back from a provider that named `subject` and found no account: what the provider
/// callbacks leave behind before redirecting to the name page.
pub fn back_from_steam(app: &Router, subject: &str) -> Browser {
    let mut flow = Flow::start(Some(PORT), Some(STATE), Some(&challenge())).unwrap();
    flow.identity = Some(Identity { provider: Provider::Steam, subject: subject.to_string(), label: None });
    let response = (flow.write(PrivateCookieJar::new(Key::from(&COOKIE_KEY)), false), ()).into_response();
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let (name, value) = cookie.split_once('=').unwrap();
    let mut browser = Browser::new(app);
    browser.cookies.insert(name.to_string(), value.to_string());
    browser
}

/// A new player through the name page; the code the game is sent.
pub async fn new_account(app: &Router, subject: &str, name: &str) -> String {
    let mut browser = back_from_steam(app, subject);
    let page = browser.get("/onboarding/name").await;
    let token = csrf(&page.body);
    let created = browser.post_form("/onboarding/name", &[("csrf", &token), ("name", name)]).await;
    assert_eq!(created.status, StatusCode::SEE_OTHER, "{}", created.body);
    code_from(created.location.as_deref().unwrap())
}

pub async fn session_for(app: &Router, code: &str) -> (String, Value) {
    let (status, answer) = post_json(app, "/api/token", None, json!({ "code": code, "code_verifier": VERIFIER, "label": "Test" })).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    (answer["session_token"].as_str().unwrap().to_string(), answer["account"].clone())
}

