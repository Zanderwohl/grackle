//! The first screen: a sign-in at the home service where it is active and has no account here,
//! else a name for somebody with none saved; a field of view either way, then on to the main menu
//! with the demo scene asked for. Reached from [`AppMode::Starting`], never from the main menu, so
//! the main menu's `OnEnter` never runs before it.

use bevy::prelude::*;
use bevy_egui::egui::{self, Id, LayerId, Ui, UiBuilder};
use bevy_egui::{EguiContexts, EguiPrimaryContextPass};

use crate::common::app_mode::AppMode;
use crate::common::auth::accounts::Accounts;
use crate::common::auth::home::HomeService;
use crate::common::auth::page::show_attempt;
use crate::common::auth::sign_in::{Phase, Purpose, SignIn, SignedIn};
use crate::common::file_menu::{FileAction, DEMO_SCENE};
use crate::common::player_settings::{self, PlayerSettings, NAME_LIMIT};
use crate::editor::panels::CurrentFilePath;
use crate::get;
use crate::startup_screen::AfterStartup;

const WIDTH: f32 = 320.0;

/// Add after `PlayerSettingsPlugin` and `AuthPlugin`: the saved name, the home service and the
/// accounts decide whether the process starts here.
pub struct OnboardingPlugin {
    /// The command line chose where to start, so the process starts in the map editor, where the
    /// start flags take it from.
    pub skip: bool,
}

impl Plugin for OnboardingPlugin {
    fn build(&self, app: &mut App) {
        let world = app.world();
        let first = first_screen(world.get_resource(), world.get_resource(), world.get_resource());
        if !self.skip {
            let after = match first.filter(|_| !cfg!(target_arch = "wasm32")) {
                Some(_) => AppMode::Onboarding,
                None => AppMode::MainMenu,
            };
            app.insert_state(AppMode::Starting).insert_resource(AfterStartup(after));
        }
        app.add_message::<SignedIn>()
            .init_resource::<Draft>()
            .insert_resource(first.unwrap_or(Screen::Name))
            .add_systems(OnEnter(AppMode::Onboarding), start_signing_in)
            .add_systems(Update, (follow_the_settings, finish_when_signed_in).run_if(in_state(AppMode::Onboarding)))
            .add_systems(EguiPrimaryContextPass, screen.run_if(in_state(AppMode::Onboarding)));
    }
}

#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    SignIn,
    Name,
}

/// `None` goes straight to the main menu.
pub fn first_screen(settings: Option<&PlayerSettings>, home: Option<&HomeService>, accounts: Option<&Accounts>) -> Option<Screen> {
    if let Some(url) = home.and_then(|home| home.config.url()) {
        let signed_in = accounts.is_some_and(|accounts| accounts.at(url).is_some());
        return (!signed_in).then_some(Screen::SignIn);
    }
    settings.is_some_and(|settings| is_blank(&settings.name)).then_some(Screen::Name)
}

/// True for a name that [`PlayerSettings::cleaned`] would leave empty.
pub fn is_blank(name: &str) -> bool {
    !name.chars().any(|c| !c.is_whitespace() && !c.is_control())
}

/// Continue writes only these two fields, so changes applied in the Settings window meanwhile stay.
#[derive(Resource, Default)]
struct Draft {
    name: String,
    field_of_view: u32,
}

impl Draft {
    fn of(settings: &PlayerSettings) -> Self {
        Self { name: settings.name.clone(), field_of_view: settings.field_of_view }
    }
}

/// Seeds the draft on entry, then copies only the fields that change, so a name a sign-in sets
/// does not undo the field of view being chosen.
fn follow_the_settings(mut draft: ResMut<Draft>, settings: Option<Res<PlayerSettings>>, mut last: Local<Option<Draft>>) {
    let Some(settings) = settings else { return };
    let now = Draft::of(&settings);
    match last.as_ref() {
        None => *draft = Draft::of(&settings),
        Some(before) => {
            if before.name != now.name {
                draft.name = now.name.clone();
            }
            if before.field_of_view != now.field_of_view {
                draft.field_of_view = now.field_of_view;
            }
        }
    }
    *last = Some(now);
}

fn start_signing_in(screen: Res<Screen>, home: Option<Res<HomeService>>, sign_in: Option<ResMut<SignIn>>) {
    if let (Screen::SignIn, Some(url), Some(mut sign_in)) = (*screen, home.as_ref().and_then(|home| home.config.url()), sign_in) {
        sign_in.start(url.clone(), Purpose::Onboarding);
    }
}

/// The sign-in has set the name already, where none was saved.
fn finish_when_signed_in(
    mut signed_in: MessageReader<SignedIn>,
    draft: Res<Draft>,
    settings: Option<ResMut<PlayerSettings>>,
    mut current_file: ResMut<CurrentFilePath>,
    mut next: ResMut<NextState<AppMode>>,
) {
    if signed_in.read().any(|signed_in| signed_in.purpose == Purpose::Onboarding) {
        finish(&draft, false, settings.map(ResMut::into_inner), &mut current_file, &mut next);
    }
}

fn finish(draft: &Draft, with_name: bool, settings: Option<&mut PlayerSettings>, current_file: &mut CurrentFilePath, next: &mut NextState<AppMode>) {
    if let Some(settings) = settings {
        let name = match with_name {
            true => draft.name.clone(),
            false => settings.name.clone(),
        };
        let chosen = PlayerSettings { name, field_of_view: draft.field_of_view, ..settings.clone() };
        *settings = chosen.cleaned();
    }
    current_file.request(FileAction::Demo(DEMO_SCENE));
    next.set(AppMode::MainMenu);
}

#[allow(clippy::too_many_arguments)]
fn screen(
    mut contexts: EguiContexts,
    mut draft: ResMut<Draft>,
    mut which: ResMut<Screen>,
    mut sign_in: Option<ResMut<SignIn>>,
    home: Option<Res<HomeService>>,
    settings: Option<ResMut<PlayerSettings>>,
    mut current_file: ResMut<CurrentFilePath>,
    mut next: ResMut<NextState<AppMode>>,
) {
    let Ok(ctx) = contexts.ctx_mut() else { return };
    let ctx = ctx.clone();
    let mut window_ui = Ui::new(
        ctx.clone(),
        Id::new("grackle_onboarding_window"),
        UiBuilder::new().layer_id(LayerId::background()).max_rect(ctx.viewport_rect()),
    );

    let mut go = false;
    egui::CentralPanel::default().show(&mut window_ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.25).max(24.0));
            ui.label(egui::RichText::new(get!("onboarding.title")).size(72.0).strong());
            ui.add_space(40.0);

            let mut named = false;
            match *which {
                Screen::SignIn => {
                    signing_in(ui, sign_in.as_deref_mut(), home.as_deref());
                    ui.add_space(16.0);
                }
                Screen::Name => {
                    ui.label(get!("onboarding.name"));
                    let name = ui.add(
                        egui::TextEdit::singleline(&mut draft.name).char_limit(NAME_LIMIT).desired_width(WIDTH),
                    );
                    crate::common::kick::strip_reserved_start(&mut draft.name);
                    named = !is_blank(&draft.name);
                    go |= named && name.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.add_space(16.0);
                }
            }

            ui.label(get!("onboarding.field_of_view"));
            // `vertical_centered` puts a slider's track-and-number pair at the left; a fixed-width
            // row is centered.
            let row = egui::vec2(WIDTH, ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let number = ui.spacing().interact_size.x + ui.spacing().item_spacing.x;
                ui.spacing_mut().slider_width = WIDTH - number;
                ui.add(egui::Slider::new(&mut draft.field_of_view, player_settings::FIELD_OF_VIEW_RANGE).suffix("\u{b0}"));
            });
            ui.add_space(32.0);

            match *which {
                Screen::SignIn => {
                    let button = egui::Button::new(get!("onboarding.without_account")).min_size(egui::vec2(WIDTH * 0.5, 32.0));
                    if ui.add(button).clicked() {
                        if let Some(sign_in) = sign_in.as_deref_mut() {
                            sign_in.cancel();
                        }
                        *which = Screen::Name;
                    }
                }
                Screen::Name => {
                    let button = egui::Button::new(get!("onboarding.continue")).min_size(egui::vec2(WIDTH * 0.5, 32.0));
                    go |= ui.add_enabled(named, button).clicked();
                }
            }
        });
    });

    if go {
        finish(&draft, true, settings.map(ResMut::into_inner), &mut current_file, &mut next);
    }
}

fn signing_in(ui: &mut Ui, sign_in: Option<&mut SignIn>, home: Option<&HomeService>) {
    let (Some(sign_in), Some(url)) = (sign_in, home.and_then(|home| home.config.url())) else { return };
    ui.allocate_ui(egui::vec2(WIDTH * 1.5, 0.0), |ui| {
        ui.vertical_centered(|ui| match sign_in.attempt() {
            Some(attempt) => show_attempt(ui, attempt),
            None => {
                ui.label(get!("auth.status.browser", "url", url.to_string()));
            }
        });
    });
    ui.add_space(8.0);
    let phase = sign_in.attempt().map(|attempt| attempt.phase.clone());
    match phase {
        Some(Phase::Browser) => {
            if ui.button(get!("auth.open_browser_again")).clicked() {
                sign_in.open_browser_again();
            }
        }
        Some(Phase::Failed(_)) | None => {
            if ui.button(get!("auth.try_again")).clicked() {
                sign_in.start(url.clone(), Purpose::Onboarding);
            }
        }
        Some(Phase::Finishing) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use auth_token::{AuthConfig, AuthUrl};
    use crate::common::auth::accounts::Account;
    use crate::common::auth::home::HomeSource;

    #[test]
    fn a_blank_or_whitespace_name_needs_onboarding() {
        let screen = |name: &str| first_screen(Some(&PlayerSettings { name: name.into(), ..default() }), None, None);
        assert_eq!(screen(""), Some(Screen::Name));
        assert_eq!(screen("  \t"), Some(Screen::Name));
        assert_eq!(screen("Ada"), None);
    }

    #[test]
    fn an_active_home_service_without_an_account_signs_in_first() {
        let url = AuthUrl::parse("https://accounts.example").unwrap();
        let home = HomeService { config: AuthConfig::Active { url: url.clone() }, source: HomeSource::Nothing };
        let named = PlayerSettings { name: "Ada".into(), ..default() };
        let mut accounts = Accounts::default();
        assert_eq!(first_screen(Some(&named), Some(&home), Some(&accounts)), Some(Screen::SignIn));
        accounts.put(Account { url: AuthUrl::parse("https://other.example").unwrap(), token: "t".into(), id: "i".into(), name: "Ada".into() });
        assert_eq!(first_screen(Some(&named), Some(&home), Some(&accounts)), Some(Screen::SignIn), "another service's account counts for nothing");
        accounts.put(Account { url, token: "t".into(), id: "i".into(), name: "Ada".into() });
        assert_eq!(first_screen(Some(&PlayerSettings::default()), Some(&home), Some(&accounts)), None, "a signed-in player with a blank name is not asked for one");
        let inactive = HomeService { config: AuthConfig::Inactive, source: HomeSource::Nothing };
        assert_eq!(first_screen(Some(&named), Some(&inactive), Some(&Accounts::default())), None);
    }

    fn app(settings: PlayerSettings, skip: bool) -> App {
        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin).insert_resource(settings).init_resource::<CurrentFilePath>();
        app.add_plugins(OnboardingPlugin { skip });
        app.init_state::<AppMode>();
        app.update();
        app
    }

    #[test]
    fn continue_keeps_every_other_setting_opens_the_demo_and_goes_to_the_main_menu() {
        let mut settings = PlayerSettings { auto_reload: false, ..default() };
        let draft = Draft { name: "  Ada ".into(), field_of_view: 200 };
        let (mut current_file, mut next) = (CurrentFilePath::default(), NextState::<AppMode>::default());
        finish(&draft, true, Some(&mut settings), &mut current_file, &mut next);
        assert_eq!(settings.name, "Ada");
        assert_eq!(settings.field_of_view, *player_settings::FIELD_OF_VIEW_RANGE.end());
        assert!(!settings.auto_reload, "a setting the screen does not ask for was overwritten");
        assert_eq!(current_file.requested(), Some(FileAction::Demo(DEMO_SCENE)));
        assert!(matches!(next, NextState::Pending(AppMode::MainMenu)));
    }

    #[test]
    fn a_sign_in_keeps_the_signed_in_name_and_the_chosen_field_of_view() {
        let mut settings = PlayerSettings { name: "Ada".into(), ..default() };
        let draft = Draft { name: String::new(), field_of_view: 95 };
        let (mut current_file, mut next) = (CurrentFilePath::default(), NextState::<AppMode>::default());
        finish(&draft, false, Some(&mut settings), &mut current_file, &mut next);
        assert_eq!((settings.name.as_str(), settings.field_of_view), ("Ada", 95));
    }

    #[test]
    fn a_name_set_meanwhile_leaves_the_field_of_view_being_chosen() {
        let mut app = app(PlayerSettings::default(), false);
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Onboarding);
        app.update();
        app.world_mut().resource_mut::<Draft>().field_of_view = 101;
        app.world_mut().resource_mut::<PlayerSettings>().name = "Ada".into();
        app.update();
        let draft = app.world().resource::<Draft>();
        assert_eq!((draft.name.as_str(), draft.field_of_view), ("Ada", 101));
    }

    #[test]
    fn the_screen_shows_a_name_applied_from_the_settings_window() {
        let mut app = app(PlayerSettings::default(), false);
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Onboarding);
        app.update();
        app.world_mut().resource_mut::<PlayerSettings>().name = "Ada".into();
        app.update();
        assert_eq!(app.world().resource::<Draft>().name, "Ada");
    }

    /// A bare launch starts up, then goes to the main menu, after onboarding for somebody unnamed;
    /// a start flag skips all three and lands in the map editor, where the flags take it from.
    #[test]
    fn a_bare_launch_starts_up_into_the_main_menu_and_a_start_flag_skips_onboarding() {
        let mode = |app: &App| *app.world().resource::<State<AppMode>>().get();
        let after = |app: &App| app.world().get_resource::<AfterStartup>().map(|after| after.0);
        let named = PlayerSettings { name: "Ada".into(), ..default() };
        let unnamed_app = app(PlayerSettings::default(), false);
        assert_eq!((mode(&unnamed_app), after(&unnamed_app)), (AppMode::Starting, Some(AppMode::Onboarding)));
        let named_app = app(named.clone(), false);
        assert_eq!((mode(&named_app), after(&named_app)), (AppMode::Starting, Some(AppMode::MainMenu)));
        assert_eq!(mode(&app(PlayerSettings::default(), true)), AppMode::Editor);
        assert_eq!(mode(&app(named, true)), AppMode::Editor);
    }
}
