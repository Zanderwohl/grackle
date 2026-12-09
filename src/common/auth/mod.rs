//! The game's side of the auth service ([documentation/auth.md](../../../documentation/auth.md)):
//! the home service, the accounts signed in to, and signing in through the browser.

pub mod accounts;
pub mod add_service;
pub mod calls;
pub mod home;
pub mod join;
pub mod page;
pub mod server_key;
pub mod sign_in;

use auth_token::AuthConfig;
use bevy::prelude::*;
use bevy::window::WindowFocused;

use crate::common::player_settings::{PlayerSettings, Profile};
use accounts::{Account, Accounts, AccountsPath};
use calls::{Answer, AuthCalls, CallError};
use home::HomeService;
use sign_in::{Phase, Problem, SignIn, SignedIn};

/// Add before `OnboardingPlugin`, which asks the home service and the accounts where to start.
pub struct AuthPlugin {
    pub profile: Option<u8>,
    /// `--auth`.
    pub flag: Option<AuthConfig>,
    /// `--offline`: no service is called. The account list is read and kept, never refreshed.
    pub offline: bool,
}

impl Plugin for AuthPlugin {
    fn build(&self, app: &mut App) {
        let path = accounts::path(Profile(self.profile));
        let home = HomeService::load(self.flag.clone(), self.offline, &crate::common::assets::default_packs());
        let accounts = accounts::load(&path);
        if let home::HomeSource::Offline { home: pack_home } = &home.source {
            play_offline_as(app, accounts.offline_name(pack_home.as_ref()));
        }
        app.insert_resource(home)
            .insert_resource(accounts)
            .insert_resource(AccountsPath(path))
            .insert_resource(AuthCalls::new(self.offline))
            .insert_resource(SignIn::new(self.offline))
            .add_message::<SignedIn>()
            .add_systems(Startup, refresh_every_account)
            .add_systems(Update, (refresh_on_focus, trade_codes, read_answers, accounts::save_on_change).chain());
    }
}

/// Under an account's name where there is one; with none, a blank saved name goes to onboarding's
/// name screen. Set before the first frame, so `PlayerSettingsPlugin` does not save it for this.
fn play_offline_as(app: &mut App, name: Option<&str>) {
    info!("Offline: no auth service is called this run");
    let (Some(name), Some(mut settings)) = (name, app.world_mut().get_resource_mut::<PlayerSettings>()) else { return };
    info!("Offline, playing as {name}, the name of a signed-in account");
    settings.name = name.to_string();
}

pub fn refresh_every_account(accounts: Res<Accounts>, calls: Res<AuthCalls>) {
    for account in &accounts.accounts {
        calls.me(account);
    }
}

fn refresh_on_focus(mut focus: MessageReader<WindowFocused>, accounts: Res<Accounts>, calls: Res<AuthCalls>) {
    // Counted rather than `any`, which would leave the rest to be read again next frame.
    if focus.read().filter(|event| event.focused).count() > 0 {
        refresh_every_account(accounts, calls);
    }
}

fn trade_codes(mut sign_in: ResMut<SignIn>, calls: Res<AuthCalls>) {
    if let Some((url, code, verifier)) = sign_in.take_code() {
        calls.token(&url, &code, &verifier, &sign_in::label_for_session());
    }
}

fn read_answers(
    calls: Res<AuthCalls>,
    mut accounts: ResMut<Accounts>,
    mut sign_in: ResMut<SignIn>,
    mut signed_in: MessageWriter<SignedIn>,
    mut player: Option<ResMut<PlayerSettings>>,
    mut tickets: MessageWriter<join::TicketFetched>,
) {
    for answer in calls.drain() {
        match answer {
            Answer::Token { url, result } => match result {
                Ok((token, info)) => {
                    let Some(attempt) = sign_in.finishing(&url).map(|attempt| attempt.purpose) else { continue };
                    sign_in.finish();
                    info!("Signed in at {url} as {}", info.name);
                    if let Some(player) = player.as_mut().filter(|player| crate::onboarding::is_blank(&player.name)) {
                        player.name = info.name.clone();
                    }
                    accounts.put(Account { url: url.clone(), token, id: info.id, name: info.name });
                    signed_in.write(SignedIn { url, purpose: attempt });
                }
                Err(error) => {
                    if let Some(attempt) = sign_in.finishing(&url) {
                        warn!("Signing in at {url} failed: {error:?}");
                        attempt.phase = Phase::Failed(Problem::Call(error));
                    }
                }
            },
            Answer::Me { url, token, result } => {
                let Some(at) = accounts.accounts.iter().position(|account| account.url == url && account.token == token) else { continue };
                match result {
                    Ok(info) if info.name != accounts.accounts[at].name => accounts.accounts[at].name = info.name,
                    Ok(_) => {}
                    Err(CallError::Refused) => {
                        info!("{url} no longer knows the session for {}, so the account is removed", accounts.accounts[at].name);
                        accounts.accounts.remove(at);
                    }
                    Err(error) => debug!("Could not refresh the account at {url}: {error:?}"),
                }
            }
            Answer::Ticket { url, result } => {
                tickets.write(join::TicketFetched { url, result });
            }
            Answer::WebCode { url, result } => match result {
                Ok(page) => {
                    if let Err(error) = webbrowser::open(&page) {
                        warn!("Could not open the browser at the account page for {url}: {error}");
                    }
                }
                Err(error) => warn!("Could not open the account page at {url}: {error:?}"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_takes_an_accounts_name_and_otherwise_leaves_the_saved_one() {
        let mut app = App::new();
        app.insert_resource(PlayerSettings { name: "Saved".into(), ..default() });
        play_offline_as(&mut app, None);
        assert_eq!(app.world().resource::<PlayerSettings>().name, "Saved");
        play_offline_as(&mut app, Some("Ada"));
        assert_eq!(app.world().resource::<PlayerSettings>().name, "Ada");
    }
}
