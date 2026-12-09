//! The window asking whether to add an account at a server's auth service, shown after the client
//! has left that server for want of one. Add runs the sign-in and joins the same server again;
//! Cancel adds nothing.

use auth_token::AuthUrl;
use bevy::prelude::*;
use bevy_egui::egui;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass};

use super::join::NeedsAccount;
use super::page::show_attempt;
use super::sign_in::{Phase, Purpose, SignIn, SignedIn};
use crate::common::app_mode::{AppMode, JoinedFrom};
use crate::common::net::NetRequest;
use crate::get;

#[derive(Resource, Default)]
pub struct AddService {
    asking: Option<Asking>,
}

struct Asking {
    url: AuthUrl,
    again: Option<NetRequest>,
}

impl AddService {
    pub fn is_open(&self) -> bool {
        self.asking.is_some()
    }
}

/// Window binaries only: it draws with egui and signs in through the browser.
pub struct AddServicePlugin;

impl Plugin for AddServicePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AddService>()
            .add_systems(Update, (ask, join_again).chain())
            .add_systems(EguiPrimaryContextPass, window);
    }
}

/// The client is mid-join, so it goes back to where it joined from, as a lost link does.
fn ask(
    mut needs: MessageReader<NeedsAccount>,
    mut add: ResMut<AddService>,
    mut sign_in: ResMut<SignIn>,
    joined: Option<Res<JoinedFrom>>,
    mode: Res<State<AppMode>>,
    mut next: ResMut<NextState<AppMode>>,
) {
    let Some(need) = needs.read().last() else { return };
    if sign_in.attempt().is_some_and(|attempt| attempt.purpose == Purpose::ForServer) {
        sign_in.cancel();
    }
    add.asking = Some(Asking { url: need.url.clone(), again: need.again.clone() });
    let back = joined.as_deref().copied().unwrap_or_default().after_leaving();
    if *mode.get() != back {
        next.set(back);
    }
}

fn join_again(mut signed_in: MessageReader<SignedIn>, mut add: ResMut<AddService>, mut requests: MessageWriter<NetRequest>) {
    let Some(asking) = add.asking.as_ref() else {
        signed_in.clear();
        return;
    };
    if signed_in.read().any(|signed| signed.purpose == Purpose::ForServer && signed.url == asking.url) {
        if let Some(again) = asking.again.clone() {
            requests.write(again);
        }
        add.asking = None;
    }
}

fn window(mut contexts: EguiContexts, mut add: ResMut<AddService>, mut sign_in: ResMut<SignIn>) {
    let Some(asking) = &add.asking else { return };
    let Ok(ctx) = contexts.ctx_mut() else { return };
    let ours = sign_in.attempt().filter(|attempt| attempt.purpose == Purpose::ForServer && attempt.service == asking.url);
    let phase = ours.map(|attempt| attempt.phase.clone());
    let (url, had_ours) = (asking.url.clone(), ours.is_some());
    let (mut add_it, mut cancel, mut again) = (false, false, false);
    egui::Window::new(get!("auth.add.title"))
        .id(egui::Id::new("auth_add_service"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.viewport_rect().center())
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.vertical_centered(|ui| {
                ui.heading(get!("auth.add.title"));
                // The URL in full: a hostile server could name a look-alike service.
                ui.label(get!("auth.add.question", "url", asking.url.to_string()));
                if let Some(attempt) = ours {
                    ui.add_space(6.0);
                    show_attempt(ui, attempt);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    match phase {
                        None => add_it = ui.button(get!("auth.add.add")).clicked(),
                        Some(Phase::Browser) => again = ui.button(get!("auth.open_browser_again")).clicked(),
                        Some(Phase::Failed(_)) => add_it = ui.button(get!("auth.try_again")).clicked(),
                        Some(Phase::Finishing) => {}
                    }
                    cancel = ui.button(get!("auth.cancel")).clicked();
                });
            });
        });
    if add_it {
        sign_in.start(url, Purpose::ForServer);
    }
    if again {
        sign_in.open_browser_again();
    }
    if cancel {
        if had_ours {
            sign_in.cancel();
        }
        add.asking = None;
    }
}
