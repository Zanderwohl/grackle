//! The account page: rename, sign-in methods, the game's sessions, and deleting the account. Signed
//! in by a web session in its own cookie, reached from the game by a one-use code or directly by
//! signing in with a linked provider.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use axum_extra::extract::cookie::{Cookie, PrivateCookieJar, SameSite};
use serde::{Deserialize, Serialize};
use time::macros::format_description;
use time::OffsetDateTime;

use crate::flow::Identity;
use crate::pages::{database_problem, layout, problem, render, service, Layout, NameForm, NameQuery, NameStatus, Status};
use crate::store::{self, secret, Account, Linked, Provider, Removed, Renamed};
use crate::{names, AppState};

const COOKIE: &str = "grackle_account";

#[derive(Serialize, Deserialize)]
struct Signed {
    token: String,
    csrf: String,
}

/// The signed-in account and the CSRF token its forms carry.
pub(crate) async fn signed_in(app: &AppState, jar: &PrivateCookieJar) -> Result<Option<(Account, String)>, sqlx::Error> {
    let Some(signed) = jar.get(COOKIE).and_then(|cookie| serde_json::from_str::<Signed>(cookie.value()).ok()) else { return Ok(None) };
    Ok(store::web_session_account(&app.db, &signed.token).await?.map(|account| (account, signed.csrf)))
}

/// Starts a web session for the account and goes to its page.
pub(crate) async fn enter(app: &AppState, jar: PrivateCookieJar, account_id: &str) -> Response {
    let token = match store::create_web_session(&app.db, account_id).await {
        Ok(token) => token,
        Err(error) => return database_problem(app, error),
    };
    let value = serde_json::to_string(&Signed { token, csrf: secret() }).expect("a cookie serializes");
    let cookie = Cookie::build((COOKIE, value))
        .path("/")
        .http_only(true)
        .secure(app.config.secure_cookies())
        .same_site(SameSite::Lax)
        .max_age(time::Duration::seconds(store::WEB_SESSION_SECONDS));
    (jar.add(cookie), Redirect::to("/account")).into_response()
}

fn signed_out(jar: PrivateCookieJar) -> PrivateCookieJar {
    jar.remove(Cookie::build(COOKIE).path("/"))
}

/// Back from a provider with an identity to add to the signed-in account.
pub(crate) async fn link(app: &AppState, jar: PrivateCookieJar, account_id: &str, identity: Identity) -> Response {
    match signed_in(app, &jar).await {
        Ok(Some((found, _))) if found.id == account_id => {}
        Ok(_) => return Redirect::to("/account").into_response(),
        Err(error) => return database_problem(app, error),
    }
    let notice = match store::link_identity(&app.db, account_id, identity.provider, &identity.subject).await {
        Ok(Linked::Added) => "added",
        Ok(Linked::Already) => "already",
        Ok(Linked::Elsewhere) => "elsewhere",
        Ok(Linked::ProviderTaken) => "taken",
        Err(error) => return database_problem(app, error),
    };
    (jar, Redirect::to(&format!("/account?notice={notice}&provider={}", identity.provider.key()))).into_response()
}

struct Notice {
    ok: bool,
    text: String,
}

/// Notices are chosen from this list by key, so nothing in the URL reaches the page as text.
fn notice(key: &str, provider: Option<Provider>) -> Option<Notice> {
    let title = provider.map(Provider::title);
    let (ok, text) = match (key, title) {
        ("renamed", _) => (true, "Name saved.".to_string()),
        ("signed_out", _) => (true, "That game is signed out.".to_string()),
        ("signed_out_all", _) => (true, "Every game is signed out.".to_string()),
        ("added", Some(title)) => (true, format!("{title} added.")),
        ("already", Some(title)) => (true, format!("That {title} account was already linked.")),
        ("elsewhere", Some(title)) => (false, format!("That {title} account is linked to another Grackle account.")),
        ("taken", Some(title)) => (false, format!("This account already has a {title} sign-in.")),
        ("removed", Some(title)) => (true, format!("{title} removed.")),
        _ => return None,
    };
    Some(Notice { ok, text })
}

struct Method {
    title: &'static str,
    key: &'static str,
    linked: bool,
    can_add: bool,
    can_remove: bool,
}

struct SessionRow {
    id: String,
    label: String,
    last_used: String,
}

#[derive(Template)]
#[template(path = "account.html")]
struct AccountPage {
    layout: Layout,
    service: String,
    csrf: String,
    name: String,
    name_field: String,
    name_status: Status,
    next_rename: Option<String>,
    notice: Option<Notice>,
    methods: Vec<Method>,
    sessions: Vec<SessionRow>,
    confirm_delete: bool,
    delete_problem: String,
}

#[derive(Template)]
#[template(path = "account_sign_in.html")]
struct SignInPage {
    layout: Layout,
    service: String,
    google: bool,
    steam: bool,
    playtest: bool,
}

#[derive(Template)]
#[template(path = "account_deleted.html")]
struct DeletedPage {
    layout: Layout,
    service: String,
}

#[derive(Template)]
#[template(path = "delete_button.html")]
struct DeleteButton {
    enabled: bool,
}

fn utc(seconds: i64, with_date: bool) -> String {
    let Ok(at) = OffsetDateTime::from_unix_timestamp(seconds) else { return String::new() };
    let formatted = match with_date {
        true => at.format(format_description!("[year]-[month]-[day] [hour]:[minute] UTC")),
        false => at.format(format_description!("[hour]:[minute] UTC")),
    };
    formatted.unwrap_or_default()
}

fn enabled(app: &AppState, provider: Provider) -> bool {
    match provider {
        Provider::Google => app.config.google.is_some(),
        Provider::Steam => app.config.steam,
        Provider::Playtest => app.config.playtest,
    }
}

/// What the page shows besides the account itself.
#[derive(Default)]
struct Shown {
    name_field: Option<String>,
    name_status: Status,
    notice: Option<Notice>,
    confirm_delete: bool,
    delete_problem: String,
}

async fn account_page(app: &AppState, account: Account, csrf: String, shown: Shown) -> Result<Response, sqlx::Error> {
    let linked = store::identities(&app.db, &account.id).await?;
    let methods = Provider::ALL
        .into_iter()
        .filter_map(|provider| {
            let is_linked = linked.contains(&provider);
            // A Playtest name is only ever an account's first sign-in.
            let can_add = !is_linked && enabled(app, provider) && provider != Provider::Playtest;
            (is_linked || can_add).then_some(Method {
                title: provider.title(),
                key: provider.key(),
                linked: is_linked,
                can_add,
                can_remove: is_linked && linked.len() > 1,
            })
        })
        .collect();
    let sessions = store::app_sessions(&app.db, &account.id)
        .await?
        .into_iter()
        .map(|session| SessionRow { id: session.id, label: session.label, last_used: utc(session.last_used, true) })
        .collect();
    let next_rename = store::next_rename(&app.db, &account.id).await?.map(|at| utc(at, false));
    Ok(render(AccountPage {
        layout: layout(),
        service: service(app),
        csrf,
        name_field: shown.name_field.unwrap_or_else(|| account.name.clone()),
        name: account.name,
        name_status: shown.name_status,
        next_rename,
        notice: shown.notice,
        methods,
        sessions,
        confirm_delete: shown.confirm_delete,
        delete_problem: shown.delete_problem,
    }))
}

/// The signed-in account and its CSRF token, or a redirect to the sign-in.
macro_rules! signed_in_or_back {
    ($app:expr, $jar:expr) => {
        match signed_in(&$app, &$jar).await {
            Ok(Some(found)) => found,
            Ok(None) => return Redirect::to("/account").into_response(),
            Err(error) => return database_problem(&$app, error),
        }
    };
}

fn answer(app: &AppState, result: Result<Response, sqlx::Error>) -> Response {
    result.unwrap_or_else(|error| database_problem(app, error))
}

#[derive(Deserialize)]
pub struct PageQuery {
    confirm: Option<String>,
    notice: Option<String>,
    provider: Option<String>,
}

pub async fn page(State(app): State<AppState>, jar: PrivateCookieJar, Query(query): Query<PageQuery>) -> Response {
    let (account, csrf) = match signed_in(&app, &jar).await {
        Ok(Some(found)) => found,
        Ok(None) => {
            return render(SignInPage {
                layout: layout(),
                service: service(&app),
                google: app.config.google.is_some(),
                steam: app.config.steam,
                playtest: app.config.playtest,
            });
        }
        Err(error) => return database_problem(&app, error),
    };
    let provider = query.provider.as_deref().and_then(Provider::from_key);
    let shown = Shown {
        notice: query.notice.as_deref().and_then(|key| notice(key, provider)),
        confirm_delete: query.confirm.as_deref() == Some("delete"),
        ..Shown::default()
    };
    answer(&app, account_page(&app, account, csrf, shown).await)
}

#[derive(Deserialize)]
pub struct EnterQuery {
    code: String,
}

pub async fn enter_with_code(State(app): State<AppState>, jar: PrivateCookieJar, Query(query): Query<EnterQuery>) -> Response {
    match store::redeem_web_code(&app.db, &query.code).await {
        Ok(Some(account_id)) => enter(&app, jar, &account_id).await,
        Ok(None) => problem(&app, StatusCode::BAD_REQUEST, "This link has expired. Open the account page from the game again."),
        Err(error) => database_problem(&app, error),
    }
}

async fn rename_status(app: &AppState, account: &Account, name: &str) -> Result<Status, sqlx::Error> {
    if name.is_empty() {
        return Ok(Status::default());
    }
    if name == account.name {
        return Ok(Status { ok: true, text: "Current name".to_string() });
    }
    if let Err(problem_found) = names::check(name, &app.config.reserved) {
        return Ok(Status { ok: false, text: problem_found.text().to_string() });
    }
    Ok(match store::name_taken_by_another(&app.db, name, &account.id).await? {
        true => Status { ok: false, text: "Taken".to_string() },
        false => Status { ok: true, text: "Available".to_string() },
    })
}

pub async fn name_check(State(app): State<AppState>, jar: PrivateCookieJar, Query(query): Query<NameQuery>) -> Response {
    let Ok(Some((account, _))) = signed_in(&app, &jar).await else {
        return render(NameStatus { status: Status { ok: false, text: "Signed out".to_string() } });
    };
    match rename_status(&app, &account, &query.name).await {
        Ok(status) => render(NameStatus { status }),
        Err(error) => database_problem(&app, error),
    }
}

pub async fn rename(State(app): State<AppState>, jar: PrivateCookieJar, Form(form): Form<NameForm>) -> Response {
    let (account, csrf) = signed_in_or_back!(app, jar);
    if form.csrf != csrf {
        return Redirect::to("/account").into_response();
    }
    let again = |text: &str| Shown { name_field: Some(form.name.clone()), name_status: Status { ok: false, text: text.to_string() }, ..Shown::default() };
    if let Err(problem_found) = names::check(&form.name, &app.config.reserved) {
        return answer(&app, account_page(&app, account, csrf, again(problem_found.text())).await);
    }
    match store::rename(&app.db, &account.id, &form.name).await {
        Ok(Renamed::Done) => Redirect::to("/account?notice=renamed").into_response(),
        Ok(Renamed::Unchanged) => Redirect::to("/account").into_response(),
        Ok(Renamed::TooSoon { until }) => {
            let text = format!("Renamed less than 5 minutes ago; next rename at {}", utc(until, false));
            answer(&app, account_page(&app, account, csrf, again(&text)).await)
        }
        Ok(Renamed::NameTaken) => answer(&app, account_page(&app, account, csrf, again("Taken")).await),
        Err(error) => database_problem(&app, error),
    }
}

#[derive(Deserialize)]
pub struct CsrfForm {
    csrf: String,
}

pub async fn remove_identity(State(app): State<AppState>, jar: PrivateCookieJar, Path(key): Path<String>, Form(form): Form<CsrfForm>) -> Response {
    let (account, csrf) = signed_in_or_back!(app, jar);
    let Some(provider) = Provider::from_key(&key).filter(|_| form.csrf == csrf) else { return Redirect::to("/account").into_response() };
    match store::remove_identity(&app.db, &account.id, provider).await {
        Ok(Removed::Done) => Redirect::to(&format!("/account?notice=removed&provider={key}")).into_response(),
        Ok(Removed::LastOne | Removed::NotLinked) => Redirect::to("/account").into_response(),
        Err(error) => database_problem(&app, error),
    }
}

pub async fn revoke_session(State(app): State<AppState>, jar: PrivateCookieJar, Path(id): Path<String>, Form(form): Form<CsrfForm>) -> Response {
    let (account, csrf) = signed_in_or_back!(app, jar);
    if form.csrf != csrf {
        return Redirect::to("/account").into_response();
    }
    match store::revoke_app_session(&app.db, &account.id, &id).await {
        Ok(true) => Redirect::to("/account?notice=signed_out").into_response(),
        Ok(false) => Redirect::to("/account").into_response(),
        Err(error) => database_problem(&app, error),
    }
}

pub async fn revoke_all_sessions(State(app): State<AppState>, jar: PrivateCookieJar, Form(form): Form<CsrfForm>) -> Response {
    let (account, csrf) = signed_in_or_back!(app, jar);
    if form.csrf != csrf {
        return Redirect::to("/account").into_response();
    }
    match store::revoke_app_sessions(&app.db, &account.id).await {
        Ok(_) => Redirect::to("/account?notice=signed_out_all").into_response(),
        Err(error) => database_problem(&app, error),
    }
}

pub async fn sign_out(State(app): State<AppState>, jar: PrivateCookieJar, Form(form): Form<CsrfForm>) -> Response {
    if let Some(signed) = jar.get(COOKIE).and_then(|cookie| serde_json::from_str::<Signed>(cookie.value()).ok()) {
        if signed.csrf != form.csrf {
            return Redirect::to("/account").into_response();
        }
        if let Err(error) = store::revoke_session(&app.db, &signed.token).await {
            return database_problem(&app, error);
        }
    }
    (signed_out(jar), Redirect::to("/account")).into_response()
}

pub async fn delete_check(State(app): State<AppState>, jar: PrivateCookieJar, Query(query): Query<NameQuery>) -> Response {
    let enabled = matches!(signed_in(&app, &jar).await, Ok(Some((account, _))) if account.name == query.name);
    render(DeleteButton { enabled })
}

pub async fn delete(State(app): State<AppState>, jar: PrivateCookieJar, Form(form): Form<NameForm>) -> Response {
    let (account, csrf) = signed_in_or_back!(app, jar);
    if form.csrf != csrf {
        return Redirect::to("/account").into_response();
    }
    if form.name != account.name {
        let shown = Shown { confirm_delete: true, delete_problem: "The name does not match.".to_string(), ..Shown::default() };
        return answer(&app, account_page(&app, account, csrf, shown).await);
    }
    match store::delete_account(&app.db, &account.id).await {
        Ok(_) => {
            tracing::info!("Deleted account {}", account.id);
            (signed_out(jar), render(DeletedPage { layout: layout(), service: service(&app) })).into_response()
        }
        Err(error) => database_problem(&app, error),
    }
}
