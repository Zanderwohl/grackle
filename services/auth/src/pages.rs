//! The sign-in pages: the game opens `/onboarding`, the player picks a provider, a new player picks
//! a name, and the browser is sent back to the game's loopback port with a one-use code.

use std::collections::BTreeMap;

use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Form;
use axum_extra::extract::cookie::PrivateCookieJar;
use serde::Deserialize;

use crate::flow::{Flow, Identity, Intent, Pending, StartProblem};
use crate::providers::{google, steam};
use crate::store::{self, secret, Created, Provider};
use crate::{account, assets, names, AppState};

pub struct Layout {
    pub(crate) css: &'static str,
    pub(crate) htmx: String,
}

pub(crate) fn layout() -> Layout {
    Layout { css: assets::css_path(), htmx: assets::htmx_path() }
}

pub(crate) fn render(template: impl Template) -> Response {
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(error) => {
            tracing::error!("Could not render a page: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexPage {
    layout: Layout,
    service: String,
}

#[derive(Template)]
#[template(path = "onboarding.html")]
struct OnboardingPage {
    layout: Layout,
    service: String,
    google: bool,
    steam: bool,
    playtest: bool,
}

#[derive(Template)]
#[template(path = "playtest.html")]
struct PlaytestPage {
    layout: Layout,
    service: String,
    csrf: String,
    name: String,
    status: Status,
}

#[derive(Default)]
pub struct Status {
    pub(crate) ok: bool,
    pub(crate) text: String,
}

#[derive(Template)]
#[template(path = "name.html")]
struct NamePage {
    layout: Layout,
    service: String,
    csrf: String,
    name: String,
    status: Status,
}

#[derive(Template)]
#[template(path = "name_status.html")]
pub(crate) struct NameStatus {
    pub(crate) status: Status,
}

#[derive(Template)]
#[template(path = "done.html")]
struct DonePage {
    layout: Layout,
    service: String,
}

#[derive(Template)]
#[template(path = "problem.html")]
struct ProblemPage {
    layout: Layout,
    service: String,
    message: String,
}

pub(crate) fn service(app: &AppState) -> String {
    app.config.public_url.as_str().split_once("://").map_or_else(|| app.config.public_url.to_string(), |(_, host)| host.to_string())
}

pub(crate) fn problem(app: &AppState, status: StatusCode, message: &str) -> Response {
    (status, render(ProblemPage { layout: layout(), service: service(app), message: message.to_string() })).into_response()
}

const EXPIRED: &str = "This sign-in has expired. Start the sign-in again.";

pub(crate) fn expired(app: &AppState) -> Response {
    problem(app, StatusCode::BAD_REQUEST, EXPIRED)
}

pub async fn index(State(app): State<AppState>) -> Response {
    render(IndexPage { layout: layout(), service: service(&app) })
}

#[derive(Deserialize)]
pub struct Start {
    port: Option<String>,
    #[serde(default)]
    browser: bool,
    state: Option<String>,
    code_challenge: Option<String>,
}

pub async fn onboarding(State(app): State<AppState>, jar: PrivateCookieJar, Query(start): Query<Start>) -> Response {
    let port = start.port.and_then(|port| port.parse().ok());
    let state = start.state.as_deref();
    let challenge = start.code_challenge.as_deref();
    let started = if start.browser { Flow::browser(state, challenge) } else { Flow::start(port, state, challenge) };
    let flow = match started {
        Ok(flow) => flow,
        Err(problem_found) => {
            let what = match problem_found {
                StartProblem::Port => "port",
                StartProblem::State => "state",
                StartProblem::Challenge => "code challenge",
            };
            tracing::info!("Refused a sign-in with a bad {what}");
            return problem(&app, StatusCode::BAD_REQUEST, "The game's sign-in request was not readable. Start the sign-in again.");
        }
    };
    let page = OnboardingPage { layout: layout(), service: service(&app), google: app.config.google.is_some(), steam: app.config.steam, playtest: app.config.playtest };
    (flow.write(jar, app.config.secure_cookies()), render(page)).into_response()
}

pub async fn done(State(app): State<AppState>) -> Response {
    render(DonePage { layout: layout(), service: service(&app) })
}

pub(crate) fn callback_url(app: &AppState, provider: Provider) -> String {
    app.config.public_url.join(&format!("/callback/{}", provider.key()))
}

/// Signed in at a provider. From the game: back to it with an account, else to the name page.
/// To the account page: signed in there if an account has the identity. Linking: added to the
/// signed-in account.
async fn finish(app: &AppState, jar: PrivateCookieJar, mut flow: Flow, identity: Identity) -> Response {
    flow.pending = None;
    if !matches!(flow.intent, Intent::Link { .. })
        && let Err(error) = store::refresh_identity_label(&app.db, &identity).await
    {
        return database_problem(app, error);
    }
    match flow.intent.clone() {
        Intent::Game { .. } => match store::account_for_identity(&app.db, identity.provider, &identity.subject).await {
            Ok(Some(account)) => back_to_game(app, jar, &flow, &account.id).await,
            Ok(None) => {
                flow.identity = Some(identity);
                (flow.write(jar, app.config.secure_cookies()), Redirect::to("/onboarding/name")).into_response()
            }
            Err(error) => database_problem(app, error),
        },
        Intent::Account => match store::account_for_identity(&app.db, identity.provider, &identity.subject).await {
            Ok(Some(found)) => account::enter(app, Flow::clear(jar), &found.id, None).await,
            Ok(None) => {
                let message = format!("No Grackle account uses this {} sign-in.", identity.provider.title());
                (Flow::clear(jar), problem(app, StatusCode::NOT_FOUND, &message)).into_response()
            }
            Err(error) => database_problem(app, error),
        },
        Intent::Link { account_id } => account::link(app, Flow::clear(jar), &account_id, identity).await,
    }
}

async fn back_to_game(app: &AppState, jar: PrivateCookieJar, flow: &Flow, account_id: &str) -> Response {
    let Intent::Game { challenge, .. } = &flow.intent else { return expired(app) };
    match store::issue_app_code(&app.db, account_id, challenge).await {
        Ok(code) => {
            let to = flow.redirect_to_game(&code).expect("a game flow redirects to the game");
            (Flow::clear(jar), Redirect::to(&to)).into_response()
        }
        Err(error) => database_problem(app, error),
    }
}

#[derive(Deserialize)]
pub struct LoginQuery {
    intent: Option<String>,
}

enum NoFlow {
    Expired,
    SignedOut,
    Database(sqlx::Error),
}

impl NoFlow {
    fn answer(self, app: &AppState) -> Response {
        match self {
            NoFlow::Expired => expired(app),
            NoFlow::SignedOut => Redirect::to("/account").into_response(),
            NoFlow::Database(error) => database_problem(app, error),
        }
    }
}

/// A login with no intent continues the game's flow; `account` and `link` start their own.
async fn flow_for_login(app: &AppState, jar: &PrivateCookieJar, intent: Option<&str>) -> Result<Flow, NoFlow> {
    match intent {
        None => Flow::read(jar).ok_or(NoFlow::Expired),
        Some("account") => Ok(Flow::new(Intent::Account)),
        Some("link") => match account::signed_in(app, jar).await {
            Ok(Some((found, _))) => Ok(Flow::new(Intent::Link { account_id: found.id })),
            Ok(None) => Err(NoFlow::SignedOut),
            Err(error) => Err(NoFlow::Database(error)),
        },
        Some(_) => Err(NoFlow::Expired),
    }
}

pub(crate) fn database_problem(app: &AppState, error: sqlx::Error) -> Response {
    tracing::error!("Database: {error}");
    problem(app, StatusCode::INTERNAL_SERVER_ERROR, "The sign-in could not be finished. Start the sign-in again.")
}

pub async fn login_google(State(app): State<AppState>, jar: PrivateCookieJar, Query(login): Query<LoginQuery>) -> Response {
    let Some(client) = &app.config.google else { return StatusCode::NOT_FOUND.into_response() };
    let mut flow = match flow_for_login(&app, &jar, login.intent.as_deref()).await {
        Ok(flow) => flow,
        Err(no_flow) => return no_flow.answer(&app),
    };
    let (state, nonce, verifier) = (secret(), secret(), secret());
    let url = google::authorize_url(&app.config.google_endpoints, client, &callback_url(&app, Provider::Google), &state, &nonce, &verifier);
    flow.pending = Some(Pending::Google { state, nonce, verifier });
    (flow.write(jar, app.config.secure_cookies()), Redirect::to(&url)).into_response()
}

#[derive(Deserialize)]
pub struct GoogleCallback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

pub async fn callback_google(State(app): State<AppState>, jar: PrivateCookieJar, Query(answer): Query<GoogleCallback>) -> Response {
    let Some(client) = &app.config.google else { return StatusCode::NOT_FOUND.into_response() };
    let Some(flow) = Flow::read(&jar) else { return expired(&app) };
    let Some(Pending::Google { state, nonce, verifier }) = &flow.pending else { return expired(&app) };
    if answer.state.as_deref() != Some(state.as_str()) {
        return expired(&app);
    }
    if answer.error.is_some() {
        return problem(&app, StatusCode::BAD_REQUEST, "Sign-in at Google was cancelled. Start the sign-in again.");
    }
    let Some(code) = answer.code else { return expired(&app) };
    let redirect = callback_url(&app, Provider::Google);
    match google::identity(&app.http, &app.config.google_endpoints, client, &redirect, &code, verifier, nonce).await {
        Ok(identity) => finish(&app, jar, flow.clone(), identity).await,
        Err(error) => {
            tracing::warn!("Google sign-in failed: {error:?}");
            problem(&app, StatusCode::BAD_GATEWAY, "Google did not confirm the sign-in. Start the sign-in again.")
        }
    }
}

fn steam_return_to(app: &AppState, nonce: &str) -> String {
    format!("{}?flow={nonce}", callback_url(app, Provider::Steam))
}

pub async fn login_steam(State(app): State<AppState>, jar: PrivateCookieJar, Query(login): Query<LoginQuery>) -> Response {
    if !app.config.steam {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut flow = match flow_for_login(&app, &jar, login.intent.as_deref()).await {
        Ok(flow) => flow,
        Err(no_flow) => return no_flow.answer(&app),
    };
    let nonce = secret();
    let url = steam::login_url(&app.config.steam_endpoint, app.config.public_url.as_str(), &steam_return_to(&app, &nonce));
    flow.pending = Some(Pending::Steam { nonce });
    (flow.write(jar, app.config.secure_cookies()), Redirect::to(&url)).into_response()
}

pub async fn callback_steam(State(app): State<AppState>, jar: PrivateCookieJar, Query(params): Query<BTreeMap<String, String>>) -> Response {
    if !app.config.steam {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(flow) = Flow::read(&jar) else { return expired(&app) };
    let Some(Pending::Steam { nonce }) = &flow.pending else { return expired(&app) };
    if params.get("flow") != Some(nonce) {
        return expired(&app);
    }
    let endpoint = &app.config.steam_endpoint;
    let subject = match steam::claimed(&params, endpoint, &steam_return_to(&app, nonce)) {
        Ok(subject) => subject,
        Err(steam::SteamError::Cancelled) => {
            return problem(&app, StatusCode::BAD_REQUEST, "Sign-in at Steam was cancelled. Start the sign-in again.");
        }
        Err(error) => {
            tracing::warn!("Steam sign-in refused: {error:?}");
            return problem(&app, StatusCode::BAD_REQUEST, "Steam's answer was not readable. Start the sign-in again.");
        }
    };
    if let Err(error) = steam::confirm(&app.http, endpoint, &params).await {
        tracing::warn!("Steam sign-in not confirmed: {error:?}");
        return problem(&app, StatusCode::BAD_GATEWAY, "Steam did not confirm the sign-in. Start the sign-in again.");
    }
    finish(&app, jar, flow.clone(), Identity { provider: Provider::Steam, label: Some(format!("SteamID {subject}")), subject }).await
}

/// A Playtest name is never added to another account, so `link` is not an intent here.
pub async fn playtest_page(State(app): State<AppState>, jar: PrivateCookieJar, Query(login): Query<LoginQuery>) -> Response {
    if !app.config.playtest {
        return StatusCode::NOT_FOUND.into_response();
    }
    let flow = match login.intent.as_deref() {
        None => Flow::read(&jar),
        Some("account") => Some(Flow::new(Intent::Account)),
        Some(_) => None,
    };
    let Some(flow) = flow else { return expired(&app) };
    let page = PlaytestPage { layout: layout(), service: service(&app), csrf: flow.csrf.clone(), name: String::new(), status: Status::default() };
    (flow.write(jar, app.config.secure_cookies()), render(page)).into_response()
}

/// A Playtest name signs in to the account it made before. From the game, a name no account has
/// goes on to the name page; on the account page it makes nothing. The Playtest name is only the
/// sign-in's subject, so another account's name does not take it.
async fn playtest_status(app: &AppState, name: &str, may_create: bool) -> Result<Status, sqlx::Error> {
    if name.is_empty() {
        return Ok(Status::default());
    }
    if let Err(problem_found) = names::playtest(name, &app.config.reserved) {
        return Ok(Status { ok: false, text: problem_found.text().to_string() });
    }
    if store::account_for_identity(&app.db, Provider::Playtest, name).await?.is_some() {
        return Ok(Status { ok: true, text: "Existing account".to_string() });
    }
    Ok(match may_create {
        true => Status { ok: true, text: "New account".to_string() },
        false => Status { ok: false, text: "No account".to_string() },
    })
}

pub async fn playtest_check(State(app): State<AppState>, jar: PrivateCookieJar, Query(query): Query<NameQuery>) -> Response {
    if !app.config.playtest {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(flow) = Flow::read(&jar) else {
        return render(NameStatus { status: Status { ok: false, text: EXPIRED.to_string() } });
    };
    match playtest_status(&app, &query.name, flow.is_for_the_game()).await {
        Ok(status) => render(NameStatus { status }),
        Err(error) => {
            tracing::error!("Database: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

pub async fn playtest_submit(State(app): State<AppState>, jar: PrivateCookieJar, Form(form): Form<NameForm>) -> Response {
    if !app.config.playtest {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(flow) = Flow::read(&jar).filter(|flow| flow.csrf == form.csrf) else { return expired(&app) };
    let again = |status: Status| {
        render(PlaytestPage { layout: layout(), service: service(&app), csrf: flow.csrf.clone(), name: form.name.clone(), status })
    };
    let name = form.name.as_str();
    if let Err(problem_found) = names::playtest(name, &app.config.reserved) {
        return again(Status { ok: false, text: problem_found.text().to_string() });
    }
    if matches!(flow.intent, Intent::Link { .. }) {
        return expired(&app);
    }
    if matches!(flow.intent, Intent::Account) {
        match store::account_for_identity(&app.db, Provider::Playtest, name).await {
            Ok(None) => return again(Status { ok: false, text: "No account".to_string() }),
            Err(error) => return database_problem(&app, error),
            Ok(Some(_)) => {}
        }
    }
    finish(&app, jar, flow, Identity { provider: Provider::Playtest, subject: name.to_string(), label: Some(name.to_string()) }).await
}

pub async fn name_page(State(app): State<AppState>, jar: PrivateCookieJar) -> Response {
    let Some(flow) = Flow::read(&jar).filter(|flow| flow.is_for_the_game() && flow.identity.is_some()) else { return expired(&app) };
    // A Playtest name is offered as the account's name, and may be changed.
    let name = match &flow.identity {
        Some(Identity { provider: Provider::Playtest, subject, .. }) => subject.clone(),
        _ => String::new(),
    };
    let status = match name_status(&app, &name).await {
        Ok(status) => status,
        Err(error) => return database_problem(&app, error),
    };
    render(NamePage { layout: layout(), service: service(&app), csrf: flow.csrf, name, status })
}

async fn name_status(app: &AppState, name: &str) -> Result<Status, sqlx::Error> {
    if name.is_empty() {
        return Ok(Status::default());
    }
    if let Err(problem_found) = names::check(name, &app.config.reserved) {
        return Ok(Status { ok: false, text: problem_found.text().to_string() });
    }
    Ok(match store::name_taken(&app.db, name).await? {
        true => Status { ok: false, text: "Taken".to_string() },
        false => Status { ok: true, text: "Available".to_string() },
    })
}

#[derive(Deserialize)]
pub struct NameQuery {
    #[serde(default)]
    pub(crate) name: String,
}

/// Answers only within a sign-in, so it is no public directory of names.
pub async fn name_check(State(app): State<AppState>, jar: PrivateCookieJar, Query(query): Query<NameQuery>) -> Response {
    if Flow::read(&jar).filter(|flow| flow.is_for_the_game() && flow.identity.is_some()).is_none() {
        return render(NameStatus { status: Status { ok: false, text: EXPIRED.to_string() } });
    }
    match name_status(&app, &query.name).await {
        Ok(status) => render(NameStatus { status }),
        Err(error) => {
            tracing::error!("Database: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct NameForm {
    pub(crate) csrf: String,
    pub(crate) name: String,
}

pub async fn name_submit(State(app): State<AppState>, jar: PrivateCookieJar, Form(form): Form<NameForm>) -> Response {
    let Some(flow) = Flow::read(&jar).filter(|flow| flow.csrf == form.csrf) else { return expired(&app) };
    let Some(identity) = flow.identity.clone() else { return expired(&app) };
    let again = |status: Status| {
        render(NamePage { layout: layout(), service: service(&app), csrf: flow.csrf.clone(), name: form.name.clone(), status })
    };
    if let Err(problem_found) = names::check(&form.name, &app.config.reserved) {
        return again(Status { ok: false, text: problem_found.text().to_string() });
    }
    match store::create_account(&app.db, identity.provider, &identity.subject, identity.label.as_deref(), &form.name).await {
        Ok(Created::Account(account)) => {
            tracing::info!("Created account {} for a {} sign-in", account.id, identity.provider.key());
            back_to_game(&app, jar, &flow, &account.id).await
        }
        Ok(Created::IdentityTaken(account)) => back_to_game(&app, jar, &flow, &account.id).await,
        Ok(Created::NameTaken) => again(Status { ok: false, text: "Taken".to_string() }),
        Err(error) => database_problem(&app, error),
    }
}
