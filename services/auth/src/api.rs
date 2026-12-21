//! What the game calls: JSON in and out, an app session token as `Authorization: Bearer`.

use auth_token::{sign_ticket, TicketClaims, TICKET_SECONDS};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::store::{self, now, Account};
use crate::AppState;

const AUDIENCE_PREFIX: &str = "grackle-server:";
const LONGEST_LABEL: usize = 64;

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({ "error": code }))).into_response()
}

fn database(error_found: sqlx::Error) -> Response {
    tracing::error!("Database: {error_found}");
    error(StatusCode::INTERNAL_SERVER_ERROR, "server_error")
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim()).filter(|token| !token.is_empty())
}

/// Why a request with no good session is refused; small, unlike a `Response`.
enum Refused {
    NoSession,
    Database,
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        match self {
            Refused::NoSession => error(StatusCode::UNAUTHORIZED, "no_session"),
            Refused::Database => error(StatusCode::INTERNAL_SERVER_ERROR, "server_error"),
        }
    }
}

async fn signed_in(app: &AppState, headers: &HeaderMap) -> Result<Account, Refused> {
    let token = bearer(headers).ok_or(Refused::NoSession)?;
    match store::app_session_account(&app.db, token).await {
        Ok(Some(account)) => Ok(account),
        Ok(None) => Err(Refused::NoSession),
        Err(error_found) => {
            tracing::error!("Database: {error_found}");
            Err(Refused::Database)
        }
    }
}

#[derive(Deserialize)]
pub struct TokenRequest {
    code: String,
    code_verifier: String,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Serialize)]
pub struct TokenAnswer {
    session_token: String,
    account: Account,
}

pub async fn token(State(app): State<AppState>, Json(request): Json<TokenRequest>) -> Response {
    let account_id = match store::redeem_app_code(&app.db, &request.code, &request.code_verifier).await {
        Ok(Some(account_id)) => account_id,
        Ok(None) => return error(StatusCode::BAD_REQUEST, "invalid_grant"),
        Err(error_found) => return database(error_found),
    };
    let label: String = request.label.as_deref().unwrap_or("Grackle").chars().filter(|c| !c.is_control()).take(LONGEST_LABEL).collect();
    let result = async {
        let account = store::account(&app.db, &account_id).await?;
        let token = store::create_app_session(&app.db, &account_id, &label).await?;
        Ok::<_, sqlx::Error>((account, token))
    }
    .await;
    match result {
        Ok((Some(account), session_token)) => Json(TokenAnswer { session_token, account }).into_response(),
        Ok((None, _)) => error(StatusCode::BAD_REQUEST, "invalid_grant"),
        Err(error_found) => database(error_found),
    }
}

pub async fn me(State(app): State<AppState>, headers: HeaderMap) -> Response {
    match signed_in(&app, &headers).await {
        Ok(account) => Json(account).into_response(),
        Err(refused) => refused.into_response(),
    }
}

#[derive(Deserialize)]
pub struct RenameRequest {
    name: String,
}

pub async fn rename(State(app): State<AppState>, headers: HeaderMap, Json(request): Json<RenameRequest>) -> Response {
    let account = match signed_in(&app, &headers).await {
        Ok(account) => account,
        Err(refused) => return refused.into_response(),
    };
    if let Err(problem) = crate::names::check(&request.name, &app.config.reserved) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, problem.text());
    }
    match store::rename(&app.db, &account.id, &request.name).await {
        Ok(store::Renamed::Done | store::Renamed::Unchanged) => StatusCode::NO_CONTENT.into_response(),
        Ok(store::Renamed::NameTaken) => error(StatusCode::CONFLICT, "That name is already taken."),
        Ok(store::Renamed::TooSoon { until }) => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error": "You can change your name once every five minutes.", "retry_at": until})),
        ).into_response(),
        Err(err) => database(err),
    }
}

#[derive(Deserialize)]
pub struct TicketRequest {
    aud: String,
}

#[derive(Serialize)]
pub struct TicketAnswer {
    ticket: String,
    expires_at: i64,
}

fn is_server_audience(aud: &str) -> bool {
    aud.strip_prefix(AUDIENCE_PREFIX).and_then(|key| B64.decode(key).ok()).is_some_and(|key| key.len() == 32)
}

pub async fn tickets(State(app): State<AppState>, headers: HeaderMap, Json(request): Json<TicketRequest>) -> Response {
    let account = match signed_in(&app, &headers).await {
        Ok(account) => account,
        Err(refused) => return refused.into_response(),
    };
    if !is_server_audience(&request.aud) {
        return error(StatusCode::BAD_REQUEST, "invalid_audience");
    }
    let (kid, key) = match store::signing_key(&app.db).await {
        Ok(key) => key,
        Err(error_found) => return database(error_found),
    };
    let now = now();
    let claims = TicketClaims {
        iss: app.config.public_url.to_string(),
        sub: account.id,
        name: account.name,
        aud: request.aud,
        iat: now,
        exp: now + TICKET_SECONDS,
        jti: uuid::Uuid::now_v7().to_string(),
    };
    Json(TicketAnswer { ticket: sign_ticket(&claims, &kid, &key), expires_at: claims.exp }).into_response()
}

#[derive(Serialize)]
pub struct WebCodeAnswer {
    code: String,
    url: String,
}

#[derive(Deserialize)]
pub struct WebCodeOptions {
    #[serde(default)]
    linked: bool,
}

/// A one-use code that opens the account page signed in, so the game can open it in a browser.
pub async fn web_code(State(app): State<AppState>, Query(options): Query<WebCodeOptions>, headers: HeaderMap) -> Response {
    let account = match signed_in(&app, &headers).await {
        Ok(account) => account,
        Err(refused) => return refused.into_response(),
    };
    match store::issue_web_code(&app.db, &account.id, bearer(&headers).filter(|_| options.linked)).await {
        Ok(code) => {
            let url = format!("{}?code={code}", app.config.public_url.join("/account/enter"));
            Json(WebCodeAnswer { code, url }).into_response()
        }
        Err(error_found) => database(error_found),
    }
}

pub async fn revoke(State(app): State<AppState>, headers: HeaderMap) -> Response {
    let Some(token) = bearer(&headers) else { return error(StatusCode::UNAUTHORIZED, "no_session") };
    match store::revoke_session(&app.db, token).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(error_found) => database(error_found),
    }
}

#[derive(Deserialize)]
pub struct UserQuery {
    name: String,
}

/// For game servers' consoles: an id and a current name, nothing else.
pub async fn user_named(State(app): State<AppState>, Query(query): Query<UserQuery>) -> Response {
    match store::account_named(&app.db, &query.name).await {
        Ok(Some(account)) => Json(account).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "no_such_user"),
        Err(error_found) => database(error_found),
    }
}

pub async fn user(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    match store::account(&app.db, &id).await {
        Ok(Some(account)) => Json(account).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "no_such_user"),
        Err(error_found) => database(error_found),
    }
}

pub async fn jwks(State(app): State<AppState>) -> Response {
    match store::published_keys(&app.db).await {
        Ok(keys) => ([(header::CACHE_CONTROL, "public, max-age=300")], Json(keys)).into_response(),
        Err(error_found) => database(error_found),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_audience_is_a_server_key() {
        assert!(is_server_audience(&auth_token::server_audience(&[9; 32])));
        assert!(!is_server_audience("grackle-server:AAAA"));
        assert!(!is_server_audience("someone-else"));
    }

    #[test]
    fn a_bearer_token_is_read_from_its_header() {
        let mut headers = HeaderMap::new();
        assert_eq!(bearer(&headers), None);
        headers.insert(header::AUTHORIZATION, "Bearer abc".parse().unwrap());
        assert_eq!(bearer(&headers), Some("abc"));
        headers.insert(header::AUTHORIZATION, "Basic abc".parse().unwrap());
        assert_eq!(bearer(&headers), None);
    }
}
