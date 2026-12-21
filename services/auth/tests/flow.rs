//! The sign-in, end to end through the router: the game's request, a Playtest sign-in or a new
//! player choosing a name, the code traded for a session, and a ticket a game server accepts.
//! Google and Steam cannot be reached from a test, so a flow cookie written with the service's key
//! stands in for their answer.

mod common;

use auth_token::{check_ticket, server_audience, AuthUrl, Jwks, KeySet};
use axum::http::StatusCode;
use common::*;
use grackle_auth::{router, store, AppState, Config};
use serde_json::json;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use axum::body::Body;
use axum::http::{header, Request};
use tower::ServiceExt;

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

/// Fails if a new Playtest name makes an account without the name page, the page does not offer
/// the Playtest name, or the name chosen there is not the account's.
#[tokio::test]
async fn a_new_playtest_name_chooses_its_accounts_name() {
    let app = service().await;
    let mut browser = Browser::new(&app);
    let first = playtest_login(&mut browser, "qa_tester").await;
    assert_eq!(first.location.as_deref(), Some("/onboarding/name"));
    let page = browser.get("/onboarding/name").await;
    assert!(page.body.contains(r#"value="qa_tester""#) && page.body.contains("Available"), "{}", page.body);
    let token = csrf(&page.body);
    let done = browser.post_form("/onboarding/name", &[("csrf", &token), ("name", "Quality Ada")]).await;
    let (_, account) = session_for(&app, &code_from(done.location.as_deref().expect("a redirect to the game"))).await;
    assert_eq!(account["name"], "Quality Ada");

    let mut browser = Browser::new(&app);
    let again = playtest_login(&mut browser, "qa_tester").await;
    let (_, same) = session_for(&app, &code_from(again.location.as_deref().expect("signed in without the name page"))).await;
    assert_eq!(same, account);
}

#[tokio::test]
async fn a_playtest_name_follows_its_rule_and_its_account_takes_no_one_elses_name() {
    let app = service().await;
    new_account(&app, "76561198000000001", "Ada").await;
    let mut browser = Browser::new(&app);
    for (name, problem) in [("Ada_x", "Lowercase letters"), ("2fast", "Lowercase letters"), ("ab", "At least 3")] {
        let refused = playtest(&mut browser, name).await;
        assert_eq!(refused.status, StatusCode::OK, "{name}");
        assert!(refused.body.contains(problem), "{name}: {}", refused.body);
    }
    let mut browser = Browser::new(&app);
    let taken = playtest(&mut browser, "ada").await;
    assert!(taken.location.is_none() && taken.body.contains("Taken"), "{}", taken.body);
    let mut browser = Browser::new(&app);
    browser.get(&start_path()).await;
    assert!(browser.get("/login/playtest/check?name=ada").await.body.contains("New account"));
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

#[tokio::test]
async fn a_session_changes_its_own_display_name() {
    let app = service().await;
    let (session, _) = session_for(&app, &new_account(&app, "first", "Ada").await).await;
    new_account(&app, "second", "Grace").await;
    for (bearer, name, expected) in [
        (None, "Robin", StatusCode::UNAUTHORIZED),
        (Some(session.as_str()), "admin", StatusCode::UNPROCESSABLE_ENTITY),
        (Some(session.as_str()), "grace", StatusCode::CONFLICT),
        (Some(session.as_str()), "Robin", StatusCode::NO_CONTENT),
        (Some(session.as_str()), "Robin", StatusCode::NO_CONTENT),
        (Some(session.as_str()), "Jay", StatusCode::TOO_MANY_REQUESTS),
    ] {
        let (status, _) = post_json(&app, "/api/me/name", bearer, json!({"name": name})).await;
        assert_eq!(status, expected);
    }
    assert_eq!(get_json(&app, "/api/me", Some(&session)).await.1["name"], "Robin");
}
