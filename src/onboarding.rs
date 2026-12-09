//! The first screen for somebody with no name saved: a name and a field of view, then on to the
//! main menu with the demo scene asked for. Reached from [`AppMode::Starting`], never from the main
//! menu, so the main menu's `OnEnter` never runs before it.

use bevy::prelude::*;
use bevy_egui::egui::{self, Id, LayerId, Ui, UiBuilder};
use bevy_egui::{EguiContexts, EguiPrimaryContextPass};

use crate::common::app_mode::AppMode;
use crate::common::file_menu::{FileAction, DEMO_SCENE};
use crate::common::player_settings::{self, PlayerSettings, NAME_LIMIT};
use crate::editor::panels::CurrentFilePath;
use crate::get;
use crate::startup_screen::AfterStartup;

const WIDTH: f32 = 320.0;

/// Add after `PlayerSettingsPlugin`: its saved name decides whether the process starts here.
pub struct OnboardingPlugin {
    /// The command line chose where to start, so the process starts in the map editor, where the
    /// start flags take it from.
    pub skip: bool,
}

impl Plugin for OnboardingPlugin {
    fn build(&self, app: &mut App) {
        let unnamed = app.world().get_resource::<PlayerSettings>().is_some_and(needs_onboarding);
        if !self.skip {
            let after = match unnamed {
                true => AppMode::Onboarding,
                false => AppMode::MainMenu,
            };
            app.insert_state(AppMode::Starting).insert_resource(AfterStartup(after));
        }
        app.init_resource::<Draft>()
            .add_systems(Update, follow_the_settings.run_if(in_state(AppMode::Onboarding)))
            .add_systems(EguiPrimaryContextPass, screen.run_if(in_state(AppMode::Onboarding)));
    }
}

pub fn needs_onboarding(settings: &PlayerSettings) -> bool {
    is_blank(&settings.name)
}

/// True for a name that [`PlayerSettings::cleaned`] would leave empty.
fn is_blank(name: &str) -> bool {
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

/// A system's first run sees every resource as changed, so this also seeds the draft on entry.
fn follow_the_settings(mut draft: ResMut<Draft>, settings: Option<Res<PlayerSettings>>) {
    if let Some(settings) = settings.filter(|settings| settings.is_changed()) {
        *draft = Draft::of(&settings);
    }
}

fn finish(draft: &Draft, settings: Option<&mut PlayerSettings>, current_file: &mut CurrentFilePath, next: &mut NextState<AppMode>) {
    if let Some(settings) = settings {
        let chosen = PlayerSettings { name: draft.name.clone(), field_of_view: draft.field_of_view, ..settings.clone() };
        *settings = chosen.cleaned();
    }
    current_file.request(FileAction::Demo(DEMO_SCENE));
    next.set(AppMode::MainMenu);
}

fn screen(
    mut contexts: EguiContexts,
    mut draft: ResMut<Draft>,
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

            ui.label(get!("onboarding.name"));
            let name = ui.add(
                egui::TextEdit::singleline(&mut draft.name).char_limit(NAME_LIMIT).desired_width(WIDTH),
            );
            crate::common::kick::strip_reserved_start(&mut draft.name);
            let named = !is_blank(&draft.name);
            go |= named && name.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.add_space(16.0);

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

            let button = egui::Button::new(get!("onboarding.continue")).min_size(egui::vec2(WIDTH * 0.5, 32.0));
            go |= ui.add_enabled(named, button).clicked();
        });
    });

    if go {
        finish(&draft, settings.map(ResMut::into_inner), &mut current_file, &mut next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_or_whitespace_name_needs_onboarding() {
        assert!(needs_onboarding(&PlayerSettings::default()));
        assert!(needs_onboarding(&PlayerSettings { name: "  \t".into(), ..default() }));
        assert!(!needs_onboarding(&PlayerSettings { name: "Ada".into(), ..default() }));
    }

    fn app(settings: PlayerSettings, skip: bool) -> App {
        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin).insert_resource(settings);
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
        finish(&draft, Some(&mut settings), &mut current_file, &mut next);
        assert_eq!(settings.name, "Ada");
        assert_eq!(settings.field_of_view, *player_settings::FIELD_OF_VIEW_RANGE.end());
        assert!(!settings.auto_reload, "a setting the screen does not ask for was overwritten");
        assert_eq!(current_file.requested(), Some(FileAction::Demo(DEMO_SCENE)));
        assert!(matches!(next, NextState::Pending(AppMode::MainMenu)));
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
