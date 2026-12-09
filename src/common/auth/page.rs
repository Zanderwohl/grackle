//! Settings → Accounts. Everything on it acts at once, not on Apply: signing in and removing an
//! account are actions, and the home service is written to its own file.

use auth_token::{AuthConfig, AuthUrl};
use bevy_egui::egui::{self, Id, Ui};

use super::accounts::Accounts;
use super::calls::{AuthCalls, CallError};
use super::home::{HomeService, HomeSource};
use super::sign_in::{Attempt, Phase, Problem, Purpose, SignIn};
use crate::get;

/// What the page reads and changes, lent by the window's system each frame.
pub struct AccountsView<'a> {
    pub home: &'a mut HomeService,
    pub accounts: &'a mut Accounts,
    pub sign_in: &'a mut SignIn,
    pub calls: &'a AuthCalls,
}

#[derive(Default)]
pub struct AccountsPage {
    home_text: String,
    add_text: String,
    removing: Option<AuthUrl>,
    problem: Option<String>,
}

pub fn config_text(config: &AuthConfig) -> String {
    match config {
        AuthConfig::Inactive => "inactive".to_string(),
        AuthConfig::Active { url } => url.to_string(),
    }
}

/// One line for a sign-in under way; shared with onboarding.
pub fn attempt_status(attempt: &Attempt) -> (String, bool) {
    let url = attempt.service.to_string();
    match &attempt.phase {
        Phase::Browser if attempt.browser_failed => (get!("auth.status.no_browser"), true),
        Phase::Browser => (get!("auth.status.browser", "url", url), false),
        Phase::Finishing => (get!("auth.status.finishing", "url", url), false),
        Phase::Failed(Problem::Listener(reason)) => (get!("auth.status.no_listener", "reason", reason), true),
        Phase::Failed(Problem::Offline) => (get!("auth.status.offline"), true),
        Phase::Failed(Problem::Call(CallError::Refused)) => (get!("auth.status.refused"), true),
        Phase::Failed(Problem::Call(CallError::Unreachable(reason) | CallError::Unreadable(reason))) => {
            (get!("auth.status.unreachable", "url", url, "reason", reason), true)
        }
    }
}

/// The status line, and the browser's address to copy when it could not be opened.
pub fn show_attempt(ui: &mut Ui, attempt: &Attempt) {
    let (text, bad) = attempt_status(attempt);
    match bad {
        true => ui.colored_label(ui.visuals().error_fg_color, text),
        false => ui.label(text),
    };
    if attempt.browser_failed && attempt.phase == Phase::Browser {
        let mut address = attempt.browser_url.as_str();
        ui.add(egui::TextEdit::singleline(&mut address).desired_width(f32::INFINITY));
    }
}

impl AccountsPage {
    /// Called as the window opens, so the fields start from what is in force.
    pub fn reset(&mut self, home: &HomeService) {
        self.home_text = config_text(&home.config);
        self.add_text = home.config.url().map(ToString::to_string).unwrap_or_default();
        self.removing = None;
        self.problem = None;
    }

    /// The remove question is up; the window's Escape answers it with Cancel.
    pub fn is_asking(&self) -> bool {
        self.removing.is_some()
    }

    pub fn stop_asking(&mut self) {
        self.removing = None;
    }

    pub fn show(&mut self, ui: &mut Ui, view: &mut AccountsView) {
        self.home(ui, view);
        ui.add_space(15.0);
        self.list(ui, view);
        ui.add_space(15.0);
        self.add(ui, view);
        self.ask_about_removing(ui.ctx(), view);
    }

    fn home(&mut self, ui: &mut Ui, view: &mut AccountsView) {
        ui.heading(get!("auth.page.home"));
        ui.add_space(5.0);
        let flagged = matches!(view.home.source, HomeSource::Flag | HomeSource::Offline { .. });
        let parsed = AuthConfig::from_arg(&self.home_text);
        ui.horizontal(|ui| {
            ui.add_enabled(!flagged, egui::TextEdit::singleline(&mut self.home_text).desired_width(320.0));
            let changed = parsed.as_ref().is_ok_and(|config| *config != view.home.config);
            if ui.add_enabled(!flagged && changed, egui::Button::new(get!("auth.page.save"))).clicked()
                && let Ok(config) = &parsed
            {
                match super::home::write_user(config) {
                    Ok(()) => {
                        view.home.config = config.clone();
                        view.home.source = HomeSource::Pack(crate::common::assets::USER_PACK.into());
                        self.problem = None;
                    }
                    Err(error) => self.problem = Some(get!("auth.page.not_saved", "reason", error)),
                }
            }
        });
        let source = match &view.home.source {
            HomeSource::Flag => get!("auth.page.from_flag"),
            HomeSource::Offline { .. } => get!("auth.page.offline"),
            HomeSource::Pack(pack) => get!("auth.page.from_pack", "pack", pack.file_name().map_or(pack.display().to_string(), |name| name.to_string_lossy().into_owned())),
            HomeSource::Nothing => get!("auth.page.from_nothing"),
        };
        ui.weak(source);
        if let Err(error) = &parsed {
            ui.colored_label(ui.visuals().error_fg_color, error.to_string());
        }
        if let Some(problem) = &self.problem {
            ui.colored_label(ui.visuals().error_fg_color, problem);
        }
    }

    fn list(&mut self, ui: &mut Ui, view: &mut AccountsView) {
        ui.heading(get!("auth.page.accounts"));
        ui.add_space(5.0);
        if view.accounts.accounts.is_empty() {
            ui.weak(get!("auth.page.none"));
            return;
        }
        egui::Grid::new("auth_accounts").num_columns(3).spacing([10.0, 8.0]).show(ui, |ui| {
            for account in &view.accounts.accounts {
                ui.label(&account.name);
                ui.weak(account.url.to_string());
                ui.horizontal(|ui| {
                    if ui.add_enabled(!view.calls.is_offline(), egui::Button::new(get!("auth.page.account_page"))).clicked() {
                        view.calls.web_code(account);
                    }
                    if ui.button(get!("auth.page.remove")).clicked() {
                        self.removing = Some(account.url.clone());
                    }
                });
                ui.end_row();
            }
        });
    }

    fn add(&mut self, ui: &mut Ui, view: &mut AccountsView) {
        ui.heading(get!("auth.page.add"));
        ui.add_space(5.0);
        let adding = view.sign_in.attempt().filter(|attempt| attempt.purpose == Purpose::Add).map(|attempt| attempt.phase.clone());
        let under_way = adding.as_ref().is_some_and(|phase| !matches!(phase, Phase::Failed(_)));
        let parsed = AuthUrl::parse(&self.add_text);
        ui.horizontal(|ui| {
            ui.add_enabled(!under_way, egui::TextEdit::singleline(&mut self.add_text).desired_width(320.0));
            if under_way {
                if adding == Some(Phase::Browser) && ui.button(get!("auth.open_browser_again")).clicked() {
                    view.sign_in.open_browser_again();
                }
                if ui.button(get!("auth.cancel")).clicked() {
                    view.sign_in.cancel();
                }
            } else if ui.add_enabled(parsed.is_ok() && !view.calls.is_offline(), egui::Button::new(get!("auth.page.sign_in"))).clicked()
                && let Ok(url) = parsed.clone()
            {
                view.sign_in.start(url, Purpose::Add);
            }
        });
        if let Some(attempt) = view.sign_in.attempt().filter(|attempt| attempt.purpose == Purpose::Add) {
            show_attempt(ui, attempt);
        } else if let (Err(error), false) = (&parsed, self.add_text.trim().is_empty()) {
            ui.colored_label(ui.visuals().error_fg_color, error.to_string());
        }
    }

    fn ask_about_removing(&mut self, ctx: &egui::Context, view: &mut AccountsView) {
        let Some(url) = self.removing.clone() else { return };
        let Some(account) = view.accounts.at(&url).cloned() else {
            self.removing = None;
            return;
        };
        egui::Modal::new(Id::new("auth_remove")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.heading(get!("auth.remove.heading"));
            ui.add_space(10.0);
            ui.label(get!("auth.remove.body", "name", account.name, "url", url.to_string()));
            ui.add_space(15.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(get!("auth.cancel")).clicked() {
                    self.removing = None;
                }
                if ui.button(get!("auth.remove.confirm")).clicked() {
                    view.calls.revoke(&account);
                    view.accounts.remove(&url);
                    self.removing = None;
                }
            });
        });
    }
}
