//! The sign-in, end to end through the router: the game's request, a Playtest sign-in or a new
//! player choosing a name, the code traded for a session, and a ticket a game server accepts.
//! Google and Steam cannot be reached from a test, so a flow cookie written with the service's key
//! stands in for their answer.

use std::collections::BTreeMap;

use auth_token::{check_ticket, server_audience, AuthUrl, Jwks, KeySet};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use axum_extra::extract::cookie::{Key, PrivateCookieJar};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64};
use grackle_auth::flow::{Flow, Identity};
use grackle_auth::store::Provider;
use grackle_auth::{router, store, AppState, Config};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const SERVICE: &str = "http://127.0.0.1:8080";
const VERIFIER: &str = "a-verifier-the-game-keeps-to-itself-0123456789";
const STATE: &str = "the-games-state-value";
const PORT: u16 = 51234;
const COOKIE_KEY: [u8; 64] = [5; 64];

async fn service() -> Router {
    let pairs = [
        ("AUTH_PUBLIC_URL", SERVICE.to_string()),
        ("ENABLE_AUTH_QA", "true".to_string()),
        ("AUTH_COOKIE_KEY", STANDARD.encode(COOKIE_KEY)),
    ];
    let config = Config::from_lookup(|key| pairs.iter().find(|(name, _)| *name == key).map(|(_, value)| value.clone())).unwrap();
    router(AppState::new(store::open_in_memory().await.unwrap(), config))
}

/// A browser's worth of cookies and the last answer.
struct Browser {
    app: Router,
    cookies: BTreeMap<String, String>,
}

struct Answer {
    status: StatusCode,
    location: Option<String>,
    body: String,
}

impl Browser {
    fn new(app: &Router) -> Self {
        Browser { app: app.clone(), cookies: BTreeMap::new() }
    }

    async fn send(&mut self, request: Request<Body>) -> Answer {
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

    fn cookie_header(&self) -> String {
        self.cookies.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("; ")
    }

    async fn get(&mut self, path: &str) -> Answer {
        let request = Request::get(path).header(header::COOKIE, self.cookie_header()).body(Body::empty()).unwrap();
        self.send(request).await
    }

    async fn post_form(&mut self, path: &str, form: &[(&str, &str)]) -> Answer {
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
        let request = Request::post(path)
            .header(header::COOKIE, self.cookie_header())
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap();
        self.send(request).await
    }
}

async fn post_json(app: &Router, path: &str, bearer: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut request = Request::post(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = bearer {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn get_json(app: &Router, path: &str, bearer: Option<&str>) -> (StatusCode, Value) {
    let mut request = Request::get(path);
    if let Some(token) = bearer {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn csrf(body: &str) -> String {
    let start = body.find("name=\"csrf\" value=\"").expect("the page has a CSRF field") + "name=\"csrf\" value=\"".len();
    body[start..].split('"').next().unwrap().to_string()
}

fn challenge() -> String {
    store::code_challenge(VERIFIER)
}

/// The code from a redirect to the game, after checking it goes to the game's port with its state.
fn code_from(location: &str) -> String {
    let url = url::Url::parse(location).unwrap();
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert_eq!(url.port(), Some(PORT));
    assert_eq!(url.path(), "/callback");
    let query: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
    assert_eq!(query.get("state").map(String::as_str), Some(STATE));
    query["code"].clone()
}

fn start_path() -> String {
    format!("/onboarding?port={PORT}&state={STATE}&code_challenge={}", challenge())
}

/// A Playtest sign-in as `name`, from the game's first request to the service's answer.
async fn playtest(browser: &mut Browser, name: &str) -> Answer {
    let start = browser.get(&start_path()).await;
    assert_eq!(start.status, StatusCode::OK);
    assert!(start.body.contains("/login/playtest"), "{}", start.body);
    let form = browser.get("/login/playtest").await;
    let token = csrf(&form.body);
    browser.post_form("/login/playtest", &[("csrf", &token), ("name", name)]).await
}

/// A browser back from a provider that named `subject` and found no account: what the provider
/// callbacks leave behind before redirecting to the name page.
fn back_from_steam(app: &Router, subject: &str) -> Browser {
    let mut flow = Flow::start(Some(PORT), Some(STATE), Some(&challenge())).unwrap();
    flow.identity = Some(Identity { provider: Provider::Steam, subject: subject.to_string() });
    let response = (flow.write(PrivateCookieJar::new(Key::from(&COOKIE_KEY)), false), ()).into_response();
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let (name, value) = cookie.split_once('=').unwrap();
    let mut browser = Browser::new(app);
    browser.cookies.insert(name.to_string(), value.to_string());
    browser
}

/// A new player through the name page; the code the game is sent.
async fn new_account(app: &Router, subject: &str, name: &str) -> String {
    let mut browser = back_from_steam(app, subject);
    let page = browser.get("/onboarding/name").await;
    let token = csrf(&page.body);
    let created = browser.post_form("/onboarding/name", &[("csrf", &token), ("name", name)]).await;
    assert_eq!(created.status, StatusCode::SEE_OTHER, "{}", created.body);
    code_from(created.location.as_deref().unwrap())
}

async fn session_for(app: &Router, code: &str) -> (String, Value) {
    let (status, answer) = post_json(app, "/api/token", None, json!({ "code": code, "code_verifier": VERIFIER, "label": "Test" })).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    (answer["session_token"].as_str().unwrap().to_string(), answer["account"].clone())
}

#[tokio::test]
async fn a_new_player_signs_in_and_joins_a_server() {
    let app = service().await;
    let code = new_account(&app, "first", "Ada").await;
    let (session, account) = session_for(&app, &code).await;
    assert_eq!(account["name"], "Ada");

    let (status, me) = get_json(&app, "/api/me", Some(&session)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me, account);

    let audience = server_audience(&[3; 32]);
    let (status, answer) = post_json(&app, "/api/tickets", Some(&session), json!({ "aud": audience })).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let ticket = answer["ticket"].as_str().unwrap();

    let (_, jwks) = get_json(&app, "/.well-known/jwks.json", None).await;
    let keys = KeySet::from_jwks(&serde_json::from_value::<Jwks>(jwks).unwrap());
    let claims = check_ticket(ticket, &keys, &AuthUrl::parse(SERVICE).unwrap(), &audience, store::now()).unwrap();
    assert_eq!(claims.sub, account["id"].as_str().unwrap());
    assert_eq!(claims.name, "Ada");
}

#[tokio::test]
async fn a_playtest_name_makes_an_account_and_signs_in_to_it_again() {
    let app = service().await;
    let mut browser = Browser::new(&app);
    let first = playtest(&mut browser, "qa_tester").await;
    let (_, account) = session_for(&app, &code_from(first.location.as_deref().expect("a redirect to the game"))).await;
    assert_eq!(account["name"], "qa_tester");
    assert!(browser.cookies.is_empty(), "the flow cookie is cleared");

    let mut browser = Browser::new(&app);
    let again = playtest(&mut browser, "qa_tester").await;
    let (_, same) = session_for(&app, &code_from(again.location.as_deref().unwrap())).await;
    assert_eq!(same, account);
}

#[tokio::test]
async fn a_playtest_name_follows_its_rule_and_takes_no_one_elses_name() {
    let app = service().await;
    new_account(&app, "76561198000000001", "Ada").await;
    let mut browser = Browser::new(&app);
    for (name, problem) in [("Ada_x", "Lowercase letters"), ("2fast", "Lowercase letters"), ("ab", "At least 3"), ("ada", "Taken")] {
        let refused = playtest(&mut browser, name).await;
        assert_eq!(refused.status, StatusCode::OK, "{name}");
        assert!(refused.body.contains(problem), "{name}: {}", refused.body);
    }
    assert!(browser.get("/login/playtest/check?name=ada").await.body.contains("Taken"));
    assert!(browser.get("/login/playtest/check?name=grace").await.body.contains("New account"));
    playtest(&mut browser, "grace").await;
    let mut browser = Browser::new(&app);
    browser.get(&start_path()).await;
    assert!(browser.get("/login/playtest/check?name=grace").await.body.contains("Existing account"));
}

#[tokio::test]
async fn a_disabled_sign_in_is_not_offered_or_answered() {
    let pairs = [("AUTH_PUBLIC_URL", SERVICE.to_string()), ("ENABLE_AUTH_STEAM", "true".to_string())];
    let config = Config::from_lookup(|key| pairs.iter().find(|(name, _)| *name == key).map(|(_, value)| value.clone())).unwrap();
    let app = router(AppState::new(store::open_in_memory().await.unwrap(), config));
    let mut browser = Browser::new(&app);
    let start = browser.get(&start_path()).await;
    assert!(start.body.contains("/login/steam"));
    assert!(!start.body.contains("/login/playtest") && !start.body.contains("/login/google"));
    assert_eq!(browser.get("/login/playtest").await.status, StatusCode::NOT_FOUND);
    assert_eq!(browser.get("/login/google").await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_name_check_reports_and_the_insert_decides() {
    let app = service().await;
    new_account(&app, "first", "Ada").await;

    let mut browser = back_from_steam(&app, "second");
    assert!(browser.get("/onboarding/name/check?name=ADA").await.body.contains("Taken"));
    assert!(browser.get("/onboarding/name/check?name=Grace").await.body.contains("Available"));
    assert!(browser.get("/onboarding/name/check?name=%40all").await.body.contains("Cannot start with @"));

    let token = csrf(&browser.get("/onboarding/name").await.body);
    let refused = browser.post_form("/onboarding/name", &[("csrf", &token), ("name", "ada")]).await;
    assert_eq!(refused.status, StatusCode::OK);
    assert!(refused.body.contains("Taken"));
    let created = browser.post_form("/onboarding/name", &[("csrf", &token), ("name", "Grace")]).await;
    assert_eq!(created.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn the_name_check_answers_nobody_outside_a_sign_in() {
    let app = service().await;
    new_account(&app, "first", "Ada").await;
    let answer = Browser::new(&app).get("/onboarding/name/check?name=Ada").await;
    assert!(!answer.body.contains("Taken"));
}

#[tokio::test]
async fn a_code_is_spent_once_and_only_with_its_verifier() {
    let app = service().await;
    let code = new_account(&app, "first", "Ada").await;
    let (status, _) = post_json(&app, "/api/token", None, json!({ "code": code, "code_verifier": "wrong" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post_json(&app, "/api/token", None, json!({ "code": code, "code_verifier": VERIFIER })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a wrong verifier spends the code");

    let mut browser = Browser::new(&app);
    let code = code_from(playtest(&mut browser, "first").await.location.as_deref().unwrap());
    session_for(&app, &code).await;
    let (status, _) = post_json(&app, "/api/token", None, json!({ "code": code, "code_verifier": VERIFIER })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a code is good once");
}

#[tokio::test]
async fn a_revoked_session_is_refused() {
    let app = service().await;
    let (session, _) = session_for(&app, &new_account(&app, "first", "Ada").await).await;
    let (status, _) = post_json(&app, "/api/sessions/revoke", Some(&session), json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(get_json(&app, "/api/me", Some(&session)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(get_json(&app, "/api/me", None).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_ticket_names_only_a_server_key() {
    let app = service().await;
    let (session, _) = session_for(&app, &new_account(&app, "first", "Ada").await).await;
    let (status, _) = post_json(&app, "/api/tickets", Some(&session), json!({ "aud": "https://somewhere" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let short = format!("grackle-server:{}", B64.encode([1u8; 16]));
    assert_eq!(post_json(&app, "/api/tickets", Some(&session), json!({ "aud": short })).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_form_without_the_flows_csrf_token_is_refused() {
    let app = service().await;
    let mut browser = back_from_steam(&app, "first");
    let answer = browser.post_form("/onboarding/name", &[("csrf", "guess"), ("name", "Ada")]).await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_bad_request_from_the_game_is_refused_before_any_cookie() {
    let app = service().await;
    let mut browser = Browser::new(&app);
    let answer = browser.get(&format!("/onboarding?port=80&state={STATE}&code_challenge={}", challenge())).await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert!(browser.cookies.is_empty());
}

#[tokio::test]
async fn users_are_found_by_name_or_id() {
    let app = service().await;
    let (_, account) = session_for(&app, &new_account(&app, "first", "Ada Lovelace").await).await;
    let (status, found) = get_json(&app, "/api/users?name=ada%20lovelace", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found, account);
    let id = account["id"].as_str().unwrap();
    assert_eq!(get_json(&app, &format!("/api/users/{id}"), None).await.1, account);
    assert_eq!(get_json(&app, "/api/users?name=Nobody", None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pages_carry_the_security_headers_and_assets_load() {
    let app = service().await;
    let response = app.clone().oneshot(Request::get("/").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
    assert!(response.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("frame-ancestors 'none'"));
    let css = app.clone().oneshot(Request::get(grackle_auth::assets::css_path()).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(css.status(), StatusCode::OK);
    let htmx = app.oneshot(Request::get(grackle_auth::assets::htmx_path()).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(htmx.status(), StatusCode::OK);
}
