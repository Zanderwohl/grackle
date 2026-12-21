//! The Grackle auth service: signs players in through Google or Steam, keeps their accounts, and
//! issues the join tickets game servers check. Designed in
//! [documentation/auth.md](../../../documentation/auth.md).

pub mod account;
pub mod api;
pub mod assets;
pub mod config;
pub mod flow;
pub mod names;
pub mod pages;
pub mod providers;
pub mod store;

use std::sync::Arc;

use axum::extract::FromRef;
use axum::http::{header, HeaderValue};
use axum::routing::{get, post};
use axum::Router;
use axum_extra::extract::cookie::Key;
use sqlx::SqlitePool;
use tower_http::set_header::SetResponseHeaderLayer;

pub use config::Config;

#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub config: Arc<Config>,
    pub http: reqwest::Client,
}

impl FromRef<AppState> for Key {
    fn from_ref(app: &AppState) -> Key {
        app.config.cookie_key.clone()
    }
}

impl AppState {
    pub fn new(db: SqlitePool, config: Config) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("grackle-auth/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("an HTTP client builds");
        AppState { db, config: Arc::new(config), http }
    }
}

/// Codes travel in URLs, so no page may leak its address to another site; the one form that
/// redirects off the service goes to the game's loopback listener.
const CONTENT_SECURITY_POLICY: &str =
    "default-src 'self'; img-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self' http://127.0.0.1:* https://dev.grackle.pikaia.space";

pub fn router(app: AppState) -> Router {
    let header = |name, value: &'static str| SetResponseHeaderLayer::if_not_present(name, HeaderValue::from_static(value));
    Router::new()
        .route("/", get(pages::index))
        .route("/onboarding", get(pages::onboarding))
        .route("/onboarding/name", get(pages::name_page).post(pages::name_submit))
        .route("/onboarding/name/check", get(pages::name_check))
        .route("/onboarding/done", get(pages::done))
        .route("/login/google", get(pages::login_google))
        .route("/callback/google", get(pages::callback_google))
        .route("/login/steam", get(pages::login_steam))
        .route("/callback/steam", get(pages::callback_steam))
        .route("/login/playtest", get(pages::playtest_page).post(pages::playtest_submit))
        .route("/login/playtest/check", get(pages::playtest_check))
        .route("/account", get(account::page))
        .route("/account/enter", get(account::enter_with_code))
        .route("/account/identities/{provider}/remove", post(account::remove_identity))
        .route("/account/sessions/{id}/revoke", post(account::revoke_session))
        .route("/account/sessions/revoke-all", post(account::revoke_all_sessions))
        .route("/account/sign-out", post(account::sign_out))
        .route("/account/delete", post(account::delete))
        .route("/account/delete/check", get(account::delete_check))
        .route("/api/web-code", post(api::web_code))
        .route("/api/token", post(api::token))
        .route("/api/me", get(api::me))
        .route("/api/me/name", post(api::rename))
        .route("/api/tickets", post(api::tickets))
        .route("/api/sessions/revoke", post(api::revoke))
        .route("/api/users", get(api::user_named))
        .route("/api/users/{id}", get(api::user))
        .route("/.well-known/jwks.json", get(api::jwks))
        .route("/healthz", get(|| async { "ok" }))
        .route("/static/fonts/{file}", get(assets::font))
        .route(assets::css_path(), get(assets::css))
        .route(&assets::htmx_path(), get(assets::htmx))
        .layer(header(header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY))
        .layer(header(header::REFERRER_POLICY, "no-referrer"))
        .layer(header(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(header(header::CACHE_CONTROL, "no-store"))
        .with_state(app)
}
