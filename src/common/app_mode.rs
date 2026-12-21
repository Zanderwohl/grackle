use bevy::prelude::*;
use bevy_egui::egui;
use bevy_egui::egui::UiKind;
use strum::IntoEnumIterator;
use strum_macros::EnumIter;

use crate::common::net::NetRole;
use crate::get;

/// One binary and one `World` for every mode, so swapping is a state
/// transition rather than a reload. See CLAUDE.md, "Editor and game in one
/// process".
///
/// Across the wire only "playing or not" exists ([`MatchMode`]); the authoring
/// modes are indistinguishable there.
///
/// [`MatchMode`]: crate::common::match_state::MatchMode
/// Declaration order is menu order.
#[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumIter)]
pub enum AppMode {
    #[default]
    Editor,
    Prop,
    /// The timeline over a weapon's clips. Its own mode rather than a prop
    /// editor tab because it wants the whole window and a body.
    Animation,
    /// A class's body: its proportions, posed by any clip, holding any weapon. Edits are not saved.
    Character,
    /// A texture-graph: a surface for the map, edited on its own.
    Material,
    /// Every pack's weapons, a file each under `weapons/`.
    Weapon,
    /// One pack's strings for one language.
    Lang,
    Play,
    /// The first screen of the `grackle` binary.
    MainMenu,
    /// A name and a field of view, for somebody with no name saved. Never offered by the Mode menu.
    Onboarding,
    /// Between connecting to a server and its first screen: fetching its files and building them.
    /// Never offered by the Mode menu. See [`crate::common::joining`].
    Joining,
    /// The first screen of a bare launch, up while the first frames compile pipelines and bake,
    /// then on to the main menu or onboarding. Never offered by the Mode menu. See
    /// [`crate::startup_screen`].
    Starting,
}

impl AppMode {
    /// Ask this rather than matching variants, so a new authoring mode joins
    /// in one place.
    pub fn is_authoring(self) -> bool {
        matches!(
            self,
            AppMode::Editor
                | AppMode::Prop
                | AppMode::Animation
                | AppMode::Character
                | AppMode::Material
                | AppMode::Weapon
                | AppMode::Lang
        )
    }

    /// Whether the four 3D viewports are drawn. The character, material, weapon and lang
    /// editors take the whole window.
    pub fn shows_the_viewports(self) -> bool {
        self.is_authoring() && !matches!(self, AppMode::Character | AppMode::Material | AppMode::Weapon | AppMode::Lang)
    }

    /// For gizmo overlays: the prop modes hide the world's entities, but a
    /// gizmo is not an entity, so hiding does not reach it.
    pub fn shows_the_world(self) -> bool {
        matches!(self, AppMode::Editor | AppMode::Play)
    }

    /// Whether bodies are stepped, weapons fire and damage lands: a round, and the weapon editor's
    /// range, which plays the same systems on puppets. Seating, scoring and respawning are still
    /// a round's alone.
    pub fn simulates(self) -> bool {
        matches!(self, AppMode::Play | AppMode::Weapon)
    }

    /// The two prop modes share one scene: stage, lights, framed cameras and
    /// the hidden world.
    pub fn shows_a_prop(self) -> bool {
        matches!(self, AppMode::Prop | AppMode::Animation)
    }

    pub fn name(self) -> String {
        match self {
            AppMode::Editor => get!("app_mode.editor"),
            AppMode::Prop => get!("app_mode.prop"),
            AppMode::Animation => get!("app_mode.animation"),
            AppMode::Character => get!("app_mode.character"),
            AppMode::Material => get!("app_mode.material"),
            AppMode::Weapon => get!("app_mode.weapon"),
            AppMode::Lang => get!("app_mode.lang"),
            AppMode::MainMenu => get!("app_mode.main_menu"),
            AppMode::Play => get!("app_mode.play"),
            AppMode::Onboarding => get!("app_mode.onboarding"),
            AppMode::Joining => get!("app_mode.joining"),
            AppMode::Starting => get!("app_mode.starting"),
        }
    }

    /// The current mode is never selectable: `NextState::set` runs the
    /// transition even for the same state, and re-entering Play restarts the
    /// round. Entering or leaving Play needs authority. While networked only
    /// the map editor and Play are offered, for now; `None` is no network
    /// layer, a closed game.
    pub fn selectable_from(self, current: AppMode, role: Option<&NetRole>) -> bool {
        if cfg!(target_arch = "wasm32") && self.is_authoring() { return false; }
        if self == current || (role.is_some_and(NetRole::is_online) && !self.offered_networked()) {
            return false;
        }
        if self == AppMode::Play || current == AppMode::Play {
            return role.is_none_or(NetRole::edits_the_map);
        }
        true
    }

    /// Onboarding, joining and starting are passed through, never chosen.
    pub fn in_the_menu(self) -> bool {
        !matches!(self, AppMode::Onboarding | AppMode::Joining | AppMode::Starting)
    }

    /// Joining is not offered, but a client is in it while networked.
    pub fn offered_networked(self) -> bool {
        matches!(self, AppMode::Editor | AppMode::Play | AppMode::Joining)
    }
}

/// `in_state` can only name one variant; this covers every authoring mode.
pub fn authoring(mode: Res<State<AppMode>>) -> bool {
    mode.get().is_authoring()
}

pub fn simulating(mode: Res<State<AppMode>>) -> bool {
    mode.get().simulates()
}

pub fn showing_a_prop(mode: Res<State<AppMode>>) -> bool {
    mode.get().shows_a_prop()
}

pub fn showing_the_world(mode: Res<State<AppMode>>) -> bool {
    mode.get().shows_the_world()
}

pub fn showing_the_viewports(mode: Res<State<AppMode>>) -> bool {
    mode.get().shows_the_viewports()
}

/// The menu bar's Mode pulldown. Beside the enum because both editors show
/// it, so a new mode cannot be offered from one menu bar and not the other.
pub fn mode_menu(
    ui: &mut egui::Ui,
    current: AppMode,
    role: Option<&NetRole>,
    request: &mut Option<AppMode>,
) {
    ui.menu_button(get!("app_mode.menu.title"), |ui| {
        for mode in AppMode::iter().filter(|mode| mode.in_the_menu()) {
            if matches!(mode, AppMode::Play | AppMode::MainMenu) {
                ui.separator();
            }
            let enabled = mode.selectable_from(current, role);
            let entry = ui.add_enabled(enabled, egui::Button::new(mode.name()));
            if entry.clicked() {
                ui.close_kind(UiKind::Menu);
                *request = Some(mode);
            }
            // Distinguishes why from "you are already here".
            if !enabled && mode != current {
                let why = match role.is_some_and(NetRole::is_online) && !mode.offered_networked() {
                    true => get!("app_mode.menu.not_while_networked"),
                    false => get!("app_mode.menu.server_decides"),
                };
                entry.on_disabled_hover_text(why);
            }
        }
    });
}

/// The mode Play was last entered from, which F5 and the pause menu go back to. Written only by
/// [`remember_where_play_came_from`].
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CameFrom(pub AppMode);

impl CameFrom {
    /// A host stays online after a round, so it cannot go back to a mode not offered networked.
    pub fn after_a_round(self, role: Option<&NetRole>) -> AppMode {
        let online = role.is_some_and(NetRole::is_online);
        match self.0 {
            AppMode::Play | AppMode::Onboarding | AppMode::Joining | AppMode::Starting => AppMode::Editor,
            mode if online && !mode.offered_networked() => AppMode::Editor,
            mode => mode,
        }
    }
}

/// The mode a client was in when it joined, which it goes back to when it leaves: the main menu,
/// not the map editor it then waited in. The host's window is a client of its own server, so it is
/// recorded on hosting too. Written only by [`remember_where_a_client_joined_from`].
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JoinedFrom(pub AppMode);

impl JoinedFrom {
    /// No longer a client, so nothing is barred for being networked.
    pub fn after_leaving(self) -> AppMode {
        if cfg!(target_arch = "wasm32") { return AppMode::MainMenu; }
        CameFrom(self.0).after_a_round(None)
    }
}

/// Ordered after `apply_net_requests`, so it runs in the frame the role changes, before
/// `back_to_the_map_editor_when_networked`'s transition lands.
pub fn remember_where_a_client_joined_from(
    role: Option<Res<NetRole>>,
    mode: Res<State<AppMode>>,
    mut joined: ResMut<JoinedFrom>,
    mut was_client: Local<bool>,
) {
    let client = role.is_some_and(|role| role.takes_the_servers_world());
    if client && !*was_client {
        joined.0 = *mode.get();
    }
    *was_client = client;
}

pub fn remember_where_play_came_from(
    mut transitions: MessageReader<StateTransitionEvent<AppMode>>,
    mut came_from: ResMut<CameFrom>,
) {
    for transition in transitions.read() {
        if transition.entered == Some(AppMode::Play)
            && let Some(from) = transition.exited.filter(|from| *from != AppMode::Play)
        {
            came_from.0 = from;
        }
    }
}

/// `--play`. A resource rather than a different initial state, so starting in
/// Play still goes through `OnEnter(AppMode::Play)`.
#[derive(Resource, Debug, Clone, Copy, Default)]
pub struct StartInPlay(pub bool);

/// Frames [`start_in_play`] waits for rooms before starting without any.
const GIVE_UP_AFTER: u32 = 8;

/// Waits for rooms to exist: features become entities only after
/// `sync_entities`, and entering Play earlier builds an empty collision world.
pub fn start_in_play(
    start: Res<StartInPlay>,
    // A hosted server waits for its window to ask, after the window's bakes.
    role: Option<Res<crate::common::net::NetRole>>,
    dedicated: Option<Res<crate::common::net::Dedicated>>,
    mut next: ResMut<NextState<AppMode>>,
    mut waited: Local<u32>,
    mut done: Local<bool>,
    rooms: Query<(), With<crate::tool::room::Room>>,
) {
    if !start.0 || *done || (dedicated.is_none() && role.is_some_and(|role| role.serves())) {
        return;
    }
    *waited += 1;
    if rooms.is_empty() && *waited < GIVE_UP_AFTER {
        return;
    }
    if rooms.is_empty() {
        warn!("Starting in Play with no rooms baked; the map may be empty");
    }
    info!("Starting in Play, as the command line asked");
    next.set(AppMode::Play);
    *done = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails if the current mode is offered, which for Play restarts the round.
    #[test]
    fn the_mode_you_are_in_is_never_offered() {
        for mode in AppMode::iter() {
            assert!(!mode.selectable_from(mode, None), "{mode:?} offered itself");
        }
    }

    /// Fails if map gizmo overlays would draw in the prop modes.
    #[test]
    fn the_prop_editor_is_not_a_view_of_the_world() {
        assert!(AppMode::Editor.shows_the_world());
        assert!(AppMode::Play.shows_the_world());
        assert!(!AppMode::Prop.shows_the_world());
        assert!(!AppMode::Animation.shows_the_world());
        assert!(!AppMode::Character.shows_the_world());
        assert!(!AppMode::Material.shows_the_world());
        assert!(!AppMode::Weapon.shows_the_world());
        assert!(!AppMode::Lang.shows_the_world());
        assert!(!AppMode::MainMenu.shows_the_world());
    }

    /// Fails if the material editor's full-window panels are drawn over live viewports, or if
    /// Play gets the editor's four.
    #[test]
    fn only_the_scene_editors_show_the_viewports() {
        for mode in AppMode::iter() {
            let expected = matches!(mode, AppMode::Editor | AppMode::Prop | AppMode::Animation);
            assert_eq!(mode.shows_the_viewports(), expected, "{mode:?}");
        }
    }

    #[test]
    fn both_prop_modes_are_a_view_of_a_prop() {
        assert!(AppMode::Prop.shows_a_prop());
        assert!(AppMode::Animation.shows_a_prop());
        assert!(!AppMode::Editor.shows_a_prop());
        assert!(!AppMode::Play.shows_a_prop());
    }

    #[test]
    fn networked_only_the_map_editor_and_play_are_offered() {
        let host = NetRole::Host { port: 1 };
        let client = NetRole::Client { host: "example".into(), port: 1 };
        for role in [&host, &client] {
            for mode in [AppMode::Prop, AppMode::Animation, AppMode::Character, AppMode::Material, AppMode::Weapon, AppMode::Lang, AppMode::MainMenu] {
                assert!(!mode.selectable_from(AppMode::Editor, Some(role)), "{mode:?} offered to {role:?}");
            }
            // A host that was modeling when it started hosting can still get back.
            assert!(AppMode::Editor.selectable_from(AppMode::Prop, Some(role)));
        }
        assert!(AppMode::Play.selectable_from(AppMode::Editor, Some(&host)));
        assert!(AppMode::Prop.selectable_from(AppMode::Editor, Some(&NetRole::Solo)));
        assert!(AppMode::Prop.selectable_from(AppMode::Editor, None));
    }

    /// Fails if the Mode menu's order drifts: the authoring modes, Play, then the main menu.
    #[test]
    fn the_menu_lists_the_editors_then_play_then_the_main_menu() {
        let modes: Vec<AppMode> = AppMode::iter().filter(|mode| mode.in_the_menu()).collect();
        assert_eq!(
            modes,
            [
                AppMode::Editor,
                AppMode::Prop,
                AppMode::Animation,
                AppMode::Character,
                AppMode::Material,
                AppMode::Weapon,
                AppMode::Lang,
                AppMode::Play,
                AppMode::MainMenu,
            ],
        );
        assert!(AppMode::MainMenu.selectable_from(AppMode::Editor, None));
        assert!(AppMode::Editor.selectable_from(AppMode::MainMenu, None));
        assert!(!AppMode::MainMenu.is_authoring());
    }

    /// Fails if leaving a round goes anywhere but where it was entered from, or sends a host to a
    /// mode it would be bounced out of.
    #[test]
    fn leaving_a_round_goes_back_where_it_came_from() {
        assert_eq!(CameFrom(AppMode::Editor).after_a_round(None), AppMode::Editor);
        assert_eq!(CameFrom(AppMode::Prop).after_a_round(Some(&NetRole::Solo)), AppMode::Prop);
        assert_eq!(CameFrom(AppMode::MainMenu).after_a_round(None), AppMode::MainMenu);
        assert_eq!(CameFrom(AppMode::Prop).after_a_round(Some(&NetRole::Listen { port: 1 })), AppMode::Editor);
        assert_eq!(CameFrom(AppMode::Onboarding).after_a_round(None), AppMode::Editor);
    }

    /// Fails if the record changes on anything but entering Play.
    #[test]
    fn entering_play_remembers_the_mode_it_left() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(AppMode::MainMenu)
            .init_resource::<CameFrom>()
            .add_systems(Update, remember_where_play_came_from);
        for mode in [AppMode::Editor, AppMode::Play, AppMode::Editor, AppMode::Prop] {
            app.world_mut().resource_mut::<NextState<AppMode>>().set(mode);
            app.update();
        }
        assert_eq!(*app.world().resource::<CameFrom>(), CameFrom(AppMode::Editor));
    }

    /// Fails if a client that joined from the main menu is remembered as joining from the map
    /// editor it is bounced to, or a later join keeps the first one's mode.
    #[test]
    fn a_client_remembers_the_mode_it_joined_from() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(AppMode::MainMenu)
            .insert_resource(NetRole::Solo)
            .init_resource::<JoinedFrom>()
            .add_systems(Update, remember_where_a_client_joined_from);
        app.update();
        app.insert_resource(NetRole::Client { host: "elsewhere".into(), port: 1 });
        app.update();
        // As `back_to_the_map_editor_when_networked` does in the frame the role changes.
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Editor);
        app.update();
        assert_eq!(app.world().resource::<JoinedFrom>().after_leaving(), AppMode::MainMenu);

        app.insert_resource(NetRole::Solo);
        app.update();
        app.insert_resource(NetRole::Client { host: "elsewhere".into(), port: 1 });
        app.update();
        assert_eq!(app.world().resource::<JoinedFrom>().after_leaving(), AppMode::Editor);

        // Back to the main menu, then hosting from the map editor: losing the server's thread
        // goes back to the map editor, not to where the last join started.
        app.insert_resource(NetRole::Solo);
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::MainMenu);
        app.update();
        app.insert_resource(NetRole::Client { host: "elsewhere".into(), port: 1 });
        app.update();
        app.insert_resource(NetRole::Solo);
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Editor);
        app.update();
        app.update();
        #[cfg(not(target_arch = "wasm32"))]
        {
            app.insert_resource(NetRole::Host { port: 1 });
            app.update();
            assert_eq!(app.world().resource::<JoinedFrom>().after_leaving(), AppMode::Editor, "a host keeps the last join's mode");
        }
    }

    /// Both halves: a client that could leave a round would walk out of the
    /// one everybody else is playing.
    #[test]
    fn only_the_authority_starts_or_ends_a_round() {
        let host = NetRole::Host { port: 1 };
        let client = NetRole::Client { host: "example".into(), port: 1 };
        assert!(AppMode::Play.selectable_from(AppMode::Editor, Some(&host)));
        assert!(!AppMode::Play.selectable_from(AppMode::Editor, Some(&client)));
        assert!(AppMode::Editor.selectable_from(AppMode::Play, Some(&host)));
        assert!(!AppMode::Editor.selectable_from(AppMode::Play, Some(&client)));
        for authoring in [AppMode::Editor, AppMode::Prop, AppMode::Animation] {
            assert!(AppMode::Play.selectable_from(authoring, None));
            assert!(authoring.selectable_from(AppMode::Play, None));
        }
    }
}

/// A browser may enter the map viewer while following a host. Check before Bevy
/// applies transitions so shortcuts and disconnects obey the same rule as the menu.
#[cfg(target_arch = "wasm32")]
pub fn restrict_browser_editor(
    current: Option<Res<State<AppMode>>>,
    role: Res<NetRole>,
    mut next: ResMut<NextState<AppMode>>,
) {
    let destination = match *next {
        NextState::Pending(mode) | NextState::PendingIfDifferent(mode) => Some(mode),
        NextState::Unchanged => current.as_deref().map(|state| *state.get()),
    };
    if destination.is_some_and(|mode| !browser_can_display(mode, &role))
    {
        next.set(AppMode::MainMenu);
    }
}

#[cfg(any(target_arch = "wasm32", test))]
fn browser_can_display(mode: AppMode, role: &NetRole) -> bool {
    !mode.is_authoring() || (mode == AppMode::Editor && role.takes_the_servers_files())
}

#[cfg(test)]
#[test]
fn browser_follows_the_hosts_editor_and_cannot_edit_offline() {
    let client = NetRole::Client { host: "arena".into(), port: 27100 };
    assert!(!client.edits_the_map());
    for mode in AppMode::iter().filter(|mode| mode.is_authoring()) {
        assert_eq!(browser_can_display(mode, &client), mode == AppMode::Editor);
        assert!(!browser_can_display(mode, &NetRole::Solo));
    }
    assert!(browser_can_display(AppMode::Joining, &client));
    assert!(browser_can_display(AppMode::Play, &client));
}
