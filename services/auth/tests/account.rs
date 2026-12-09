//! The account page through the router: opened from the game by a one-use code or signed in to
//! directly, then renaming, removing a sign-in method, signing games out and deleting the account.

mod common;

use axum::http::StatusCode;
use common::*;
use grackle_auth::store::{self, Provider};
use serde_json::json;

/// A Playtest account made from the game, and its game session.
async fn playtester(app: &axum::Router, name: &str) -> (String, serde_json::Value) {
    let mut browser = Browser::new(app);
    let answer = playtest(&mut browser, name).await;
    session_for(app, &code_from(answer.location.as_deref().unwrap())).await
}

/// What the game does for Settings → Accounts → Account Page: a web code, opened in a browser.
async fn open_from_the_game(app: &axum::Router, session: &str) -> Browser {
    let (status, answer) = post_json(app, "/api/web-code", Some(session), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let url = url::Url::parse(answer["url"].as_str().unwrap()).unwrap();
    assert_eq!(url.path(), "/account/enter");
    let mut browser = Browser::new(app);
    let entered = browser.get(&format!("{}?{}", url.path(), url.query().unwrap())).await;
    assert_eq!(entered.location.as_deref(), Some("/account"), "{}", entered.body);
    browser
}

#[tokio::test]
async fn the_game_opens_the_account_page_signed_in_once_per_code() {
    let app = service().await;
    let (session, _) = playtester(&app, "ada").await;
    let mut browser = open_from_the_game(&app, &session).await;
    let page = browser.get("/account").await;
    assert!(page.body.contains("<h1>ada</h1>"), "{}", page.body);
    assert!(page.body.contains("Playtest"));

    let (_, answer) = post_json(&app, "/api/web-code", Some(&session), json!({})).await;
    let path = answer["url"].as_str().unwrap().trim_start_matches(SERVICE).to_string();
    assert_eq!(Browser::new(&app).get(&path).await.status, StatusCode::SEE_OTHER);
    assert_eq!(Browser::new(&app).get(&path).await.status, StatusCode::BAD_REQUEST, "a code is good once");
    assert_eq!(post_json(&app, "/api/web-code", None, json!({})).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn without_a_session_the_page_offers_sign_in_and_signs_in_only_to_an_account() {
    let (app, db) = service_and_db().await;
    playtester(&app, "ada").await;
    let mut browser = Browser::new(&app);
    let page = browser.get("/account").await;
    assert!(page.body.contains("/login/playtest?intent=account"), "{}", page.body);

    browser.get("/login/playtest?intent=account").await;
    assert!(browser.get("/login/playtest/check?name=grace").await.body.contains("No account"));
    let token = csrf(&browser.get("/login/playtest?intent=account").await.body);
    let refused = browser.post_form("/login/playtest", &[("csrf", &token), ("name", "grace")]).await;
    assert!(refused.body.contains("No account"));
    assert!(!store::name_taken(&db, "grace").await.unwrap(), "the account page's sign-in makes no account");

    let signed = browser.post_form("/login/playtest", &[("csrf", &token), ("name", "ada")]).await;
    assert_eq!(signed.location.as_deref(), Some("/account"));
    assert!(browser.get("/account").await.body.contains("<h1>ada</h1>"));
}

#[tokio::test]
async fn a_rename_shows_its_check_saves_and_waits_five_minutes() {
    let app = service().await;
    playtester(&app, "grace").await;
    let (session, account) = playtester(&app, "ada").await;
    let mut browser = open_from_the_game(&app, &session).await;
    assert!(browser.get("/account/name/check?name=ada").await.body.contains("Current name"));
    assert!(browser.get("/account/name/check?name=GRACE").await.body.contains("Taken"));
    assert!(browser.get("/account/name/check?name=Ada%20L").await.body.contains("Available"));

    let token = csrf(&browser.get("/account").await.body);
    let saved = browser.post_form("/account/name", &[("csrf", &token), ("name", "Ada L")]).await;
    assert_eq!(saved.location.as_deref(), Some("/account?notice=renamed"));
    let page = browser.get("/account?notice=renamed").await;
    assert!(page.body.contains("Name saved.") && page.body.contains("Next rename at"));
    assert_eq!(get_json(&app, "/api/me", Some(&session)).await.1["name"], "Ada L");
    assert_eq!(get_json(&app, "/api/me", Some(&session)).await.1["id"], account["id"]);

    let again = browser.post_form("/account/name", &[("csrf", &token), ("name", "Ada Lovelace")]).await;
    assert!(again.body.contains("Renamed less than 5 minutes ago"), "{}", again.body);
    let forged = browser.post_form("/account/name", &[("csrf", "guess"), ("name", "Mallory")]).await;
    assert_eq!(forged.location.as_deref(), Some("/account"));
    assert_eq!(get_json(&app, "/api/me", Some(&session)).await.1["name"], "Ada L");
}

#[tokio::test]
async fn the_last_sign_in_method_cannot_be_removed() {
    let (app, db) = service_and_db().await;
    let (session, account) = session_for(&app, &new_account(&app, "76561198000000001", "Ada").await).await;
    let id = account["id"].as_str().unwrap();
    let mut browser = open_from_the_game(&app, &session).await;
    let token = csrf(&browser.get("/account").await.body);
    browser.post_form("/account/identities/steam/remove", &[("csrf", &token)]).await;
    assert_eq!(store::identities(&db, id).await.unwrap(), vec![Provider::Steam]);

    store::link_identity(&db, id, Provider::Google, "g-1").await.unwrap();
    let removed = browser.post_form("/account/identities/steam/remove", &[("csrf", &token)]).await;
    assert_eq!(removed.location.as_deref(), Some("/account?notice=removed&provider=steam"));
    assert_eq!(store::identities(&db, id).await.unwrap(), vec![Provider::Google]);
}

#[tokio::test]
async fn adding_a_method_needs_the_account_page_signed_in() {
    let pairs = [("AUTH_PUBLIC_URL", SERVICE.to_string()), ("ENABLE_AUTH_STEAM", "true".to_string()), ("ENABLE_AUTH_QA", "true".to_string())];
    let config = grackle_auth::Config::from_lookup(|key| pairs.iter().find(|(name, _)| *name == key).map(|(_, value)| value.clone())).unwrap();
    let app = grackle_auth::router(grackle_auth::AppState::new(store::open_in_memory().await.unwrap(), config));
    let to_account = Browser::new(&app).get("/login/steam?intent=link").await;
    assert_eq!(to_account.location.as_deref(), Some("/account"));

    let (session, _) = playtester(&app, "ada").await;
    let mut browser = open_from_the_game(&app, &session).await;
    let page = browser.get("/account").await;
    assert!(page.body.contains("/login/steam?intent=link"), "{}", page.body);
    let to_steam = browser.get("/login/steam?intent=link").await;
    assert!(to_steam.location.unwrap().starts_with("https://steamcommunity.com/openid/login"));
}

#[tokio::test]
async fn games_are_signed_out_one_at_a_time_or_all_at_once() {
    let app = service().await;
    let (laptop, _) = playtester(&app, "ada").await;
    let mut browser = Browser::new(&app);
    let (desktop, _) = session_for(&app, &code_from(playtest(&mut browser, "ada").await.location.as_deref().unwrap())).await;
    let mut browser = open_from_the_game(&app, &laptop).await;
    let page = browser.get("/account").await;
    let token = csrf(&page.body);
    let first = page.body.split("/account/sessions/").nth(1).unwrap().split('/').next().unwrap().to_string();
    let signed_out = browser.post_form(&format!("/account/sessions/{first}/revoke"), &[("csrf", &token)]).await;
    assert_eq!(signed_out.location.as_deref(), Some("/account?notice=signed_out"));
    let still = [get_json(&app, "/api/me", Some(&laptop)).await.0, get_json(&app, "/api/me", Some(&desktop)).await.0];
    assert_eq!(still.iter().filter(|status| **status == StatusCode::OK).count(), 1);

    browser.post_form("/account/sessions/revoke-all", &[("csrf", &token)]).await;
    assert_eq!(get_json(&app, "/api/me", Some(&laptop)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(get_json(&app, "/api/me", Some(&desktop)).await.0, StatusCode::UNAUTHORIZED);
    assert!(browser.get("/account").await.body.contains("<h1>ada</h1>"), "the page's own session stays");
}

#[tokio::test]
async fn deleting_needs_the_name_typed_and_frees_it() {
    let app = service().await;
    let (session, _) = playtester(&app, "ada").await;
    let mut browser = open_from_the_game(&app, &session).await;
    let page = browser.get("/account").await;
    assert!(page.body.contains("commandfor=\"delete-dialog\" command=\"show-modal\""));
    let token = csrf(&page.body);
    assert!(browser.get("/account/delete/check?name=ad").await.body.contains("disabled"));
    assert!(!browser.get("/account/delete/check?name=ada").await.body.contains("disabled"));

    let refused = browser.post_form("/account/delete", &[("csrf", &token), ("name", "Ada")]).await;
    assert!(refused.body.contains("The name does not match.") && refused.body.contains("delete-dialog\" aria-labelledby=\"delete-heading\" open"));
    assert_eq!(get_json(&app, "/api/me", Some(&session)).await.0, StatusCode::OK);
    assert!(browser.get("/account?confirm=delete").await.body.contains("aria-labelledby=\"delete-heading\" open"));

    let deleted = browser.post_form("/account/delete", &[("csrf", &token), ("name", "ada")]).await;
    assert!(deleted.body.contains("Account deleted"));
    assert!(!browser.cookies.contains_key("grackle_account"));
    assert_eq!(get_json(&app, "/api/me", Some(&session)).await.0, StatusCode::UNAUTHORIZED);
    let mut again = Browser::new(&app);
    assert!(playtest(&mut again, "ada").await.location.is_some(), "the name is free at once");
}

#[tokio::test]
async fn signing_out_of_the_page_ends_its_session_only() {
    let app = service().await;
    let (session, _) = playtester(&app, "ada").await;
    let mut browser = open_from_the_game(&app, &session).await;
    let token = csrf(&browser.get("/account").await.body);
    browser.post_form("/account/sign-out", &[("csrf", &token)]).await;
    assert!(browser.get("/account").await.body.contains("Sign in to your account"));
    assert_eq!(get_json(&app, "/api/me", Some(&session)).await.0, StatusCode::OK);
}
