use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use crate::common::app_mode::{mode_menu, AppMode};
use crate::common::edit_menu::{edit_menu, EditAction, EditAvailability};
use crate::common::file_menu::{dialog_directory, file_menu, DiscardQuestion, DocumentKind, FileAction};
use crate::common::recent_files::RecentFiles;
use bevy::window::PrimaryWindow;
use bevy_egui::{egui, EguiPrimaryContextPass, EguiContexts};
use bevy_egui::egui::{Id, LayerId, Ui, UiBuilder, WidgetText};
use egui_dock::{DockArea, DockState, TabViewer};
use strum::IntoEnumIterator;
use strum_macros::Display;
use crate::common::mode::GameMode;
use crate::common::music::MusicLibrary;
use crate::common::movement_rules::SprintPolicy;
use crate::common::sky::{SkyTime, LEAST_AMBIENT};
use crate::common::shortcuts::chords;
use crate::common::toolbar;
use crate::common::net::{NetRequest, NetRole};
use crate::common::net_transport::NetStatus;
use crate::constants::{BLUEPRINTS_DIR, MAP_BLUEPRINT_EXTENSION};
use crate::editor::editable::{EditEvent, FeatureId, FeatureTimeline};
use crate::editor::map_metadata::MapMetadata;
use crate::common::palette::{Palette, RoleNameRefused, RolePaint};
use crate::common::team::Team;
use crate::material::picker::{material_button, material_names};
use crate::editor::multicam::MulticamState;
use crate::editor::net_menu::{hosting_label, network_menu, ConnectDialog};
use crate::editor::save::{self, LoadedBlueprint};
use crate::editor::rounds_panel::{RoundsTab, RoundsView};
use crate::get;
use crate::tool::Tools;
use crate::tool::bake_job::BakeProgress;
use crate::common::round_settings::{BotSkill, RoundSettings, ServerListing, MOST_SLOTS};
use crate::tool::bake_progress::{self, Step};
use crate::tool::bakes::{BakePlugin, BakeCommands, DumpEcs, EcsDump, RoomBake};
use crate::common::path_open::{PathOpen, RequestPathOpen};
use crate::tool::cell_bake::CellPanel;
use crate::tool::sun_bake::{BakeSunlight, ClearSunlight, SunBake};
use crate::tool::postcard_bake::PostcardPanel;
use crate::tool::nav_overlay::{NavCommands, NavPanel};
use crate::tool::map_wizard::MapWizard;
use crate::tool::show::{ShowPlugin, GizmoVisibility};
use crate::tool::room::{CalculateRoomGeometry, ClearRoomGeometry};

enum DialogResult {
    SavePath(PathBuf),
    OpenPath(PathBuf),
}

/// Shared by Save As and by a Save with no path. The thread and `pollster` are the wasm problem
/// `CLAUDE.md` lists.
fn ask_where_to_save(current_file: &CurrentFilePath) {
    let slot = current_file.dialog_result.clone();
    let existing = current_file.path.clone();
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(move || {
        let mut dialog = rfd::AsyncFileDialog::new()
            .add_filter("Grackle Map Blueprint", &[MAP_BLUEPRINT_EXTENSION]);
        // Never into a kept pack: its files are the server's, described by its `pack.toml`.
        let from = existing.as_deref().filter(|path| !crate::common::pack_info::in_a_kept_pack(path));
        if let Some(directory) = dialog_directory(from, BLUEPRINTS_DIR) {
            dialog = dialog.set_directory(directory);
        }
        dialog = match existing.as_ref().and_then(|existing| existing.file_name()) {
            Some(name) => dialog.set_file_name(name.to_string_lossy().to_string()),
            None => dialog.set_file_name(format!("Untitled.{MAP_BLUEPRINT_EXTENSION}")),
        };
        if let Some(handle) = pollster::block_on(dialog.save_file()) {
            *slot.lock().unwrap() = Some(DialogResult::SavePath(handle.path().to_path_buf()));
        }
    });
}

/// The map editor's file and undo chords. Its own system because [`EditorPanels::ui`] is at Bevy's
/// parameter limit; the request goes through `CurrentFilePath` so the menu's code answers it.
fn file_shortcuts(
    actions: Res<crate::common::keybind::Actions>,
    mut current_file: ResMut<CurrentFilePath>,
) {
    if let Some(action) = FileAction::from_chords(chords(&actions)) {
        // Only on `Some`: a frame with nothing held must not clear a request the menu made this frame.
        current_file.requested_op = Some(action);
    }
}

#[derive(Resource, Clone)]
pub struct CurrentFilePath {
    pub path: Option<PathBuf>,
    dialog_result: Arc<Mutex<Option<DialogResult>>>,
    deferred_room_bake: u8,
    /// Set by the keyboard, taken by the panel.
    requested_op: Option<FileAction>,
    discard: DiscardQuestion,
}

impl CurrentFilePath {
    /// Answered by the map editor's panel the next frame it runs.
    pub fn request(&mut self, op: FileAction) {
        self.requested_op = Some(op);
    }

    #[cfg(test)]
    pub(crate) fn requested(&self) -> Option<FileAction> {
        self.requested_op.clone()
    }
}

impl Default for CurrentFilePath {
    fn default() -> Self {
        Self {
            path: None,
            dialog_result: Arc::new(Mutex::new(None)),
            deferred_room_bake: 0,
            requested_op: None,
            discard: DiscardQuestion::default(),
        }
    }
}

/// A top panel sizes to its contents and a `DockArea` asks for almost nothing, so the default is
/// stated as the tab bar plus two rows of buttons.
const TAB_BAR_HEIGHT: f32 = 26.0;
const MENU_BAR_PROGRESS_WIDTH: f32 = 120.0;
const TOOLBAR_ROW_HEIGHT: f32 = toolbar::BUTTON_HEIGHT + toolbar::ROW_PADDING * 2.0;
const TOOLBAR_DEFAULT_HEIGHT: f32 = TAB_BAR_HEIGHT + TOOLBAR_ROW_HEIGHT * 2.0;
const TOOLBAR_MIN_HEIGHT: f32 = TAB_BAR_HEIGHT + TOOLBAR_ROW_HEIGHT;

enum TabKinds {
    Tools,
    Bakes,
    Show,
    Metadata,
    /// How the server runs a round: its listing, slots, and bots to fill them.
    Server,
    /// The feature list with its rollback bar, and the selected feature's editor beneath.
    Features,
    /// Recorded rounds, as tables.
    Rounds,
}

/// The panels' writes, and one read, bundled because `ui` hit Bevy's
/// sixteen-parameter limit.
#[derive(SystemParam)]
struct PanelMessages<'w> {
    rounds: RoundsTab<'w>,
    music: Res<'w, MusicLibrary>,
    round: ResMut<'w, RoundSettings>,
    listing: ResMut<'w, ServerListing>,
    room: MessageWriter<'w, CalculateRoomGeometry>,
    clear_room: MessageWriter<'w, ClearRoomGeometry>,
    dump_ecs: MessageWriter<'w, DumpEcs>,
    room_bake: ResMut<'w, RoomBake>,
    sun_bake: ResMut<'w, SunBake>,
    bake_progress: Res<'w, BakeProgress>,
    ecs_dump: Res<'w, EcsDump>,
    open_path: MessageWriter<'w, RequestPathOpen>,
    nav: NavPanel<'w>,
    cells: CellPanel<'w>,
    sun_messages: (MessageWriter<'w, BakeSunlight>, MessageWriter<'w, ClearSunlight>),
    postcards: PostcardPanel<'w>,
    edits: MessageWriter<'w, EditEvent>,
    net: MessageWriter<'w, NetRequest>,
    exit: MessageWriter<'w, AppExit>,
    mode: ResMut<'w, NextState<AppMode>>,
    recent: ResMut<'w, RecentFiles>,
    library: ResMut<'w, crate::common::library::Library>,
    problems: ResMut<'w, crate::common::file_problem::FileProblems>,
}

#[derive(Default)]
struct PendingEditEvents {
    events: Vec<EditEvent>,
}

struct TabViewerAndResources<'a> {
    current_tool: &'a State<Tools>,
    next_tool: &'a mut NextState<Tools>,
    editor_features: &'a mut FeatureTimeline,
    map_metadata: &'a mut MapMetadata,
    multicam_state: &'a mut MulticamState,
    bake_commands: &'a mut BakeCommands,
    bake_progress: &'a BakeProgress,
    ecs_dump: &'a EcsDump,
    nav_commands: &'a mut NavCommands,
    gizmo_visibility: &'a mut GizmoVisibility,
    pending_edits: &'a mut PendingEditEvents,
    retarget_request: &'a mut Option<(FeatureId, String)>,
    wizard: &'a mut MapWizard,
    /// Whether the Features panel changed the timeline, which it holds with
    /// change detection bypassed.
    timeline_touched: bool,
    /// Whether the Metadata panel changed the map's settings, held with change detection bypassed
    /// as the timeline is.
    metadata_touched: bool,
    /// A client watches the server's map, so its panels are read-only.
    spectating: bool,
    rounds: RoundsView<'a>,
    music: &'a MusicLibrary,
    round: &'a mut RoundSettings,
    listing: &'a mut ServerListing,
}

impl<'a> TabViewer for TabViewerAndResources<'a> {
    type Tab = TabKinds;

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        egui::Id::new(match tab {
            TabKinds::Tools => "tools".to_owned(),
            TabKinds::Bakes => "bakes".to_owned(),
            TabKinds::Show => "show".to_owned(),
            TabKinds::Metadata => "metadata".to_owned(),
            TabKinds::Server => "server".to_owned(),
            TabKinds::Features => "features".to_owned(),
            TabKinds::Rounds => "rounds".to_owned(),
        })
    }

    fn title(&mut self, tab: &mut Self::Tab) -> WidgetText {
        match tab {
            TabKinds::Tools => { get!("tools.title").into() }
            TabKinds::Bakes => { get!("bakes.title").into() }
            TabKinds::Show => { get!("show.title").into() }
            TabKinds::Metadata => { get!("editor.metadata.title").into() }
            TabKinds::Server => { get!("editor.round.title").into() }
            TabKinds::Features => { get!("editor.timeline.title").into() }
            TabKinds::Rounds => { get!("editor.rounds.title").into() }
        }
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        if self.spectating {
            ui.disable();
        }
        match tab {
            TabKinds::Tools => {
                Tools::ui(ui, self.current_tool, self.next_tool);
                crate::tool::map_wizard::status_ui(ui, self.current_tool.get(), self.wizard, self.editor_features);
            }
            TabKinds::Bakes => {
                *self.bake_commands = BakePlugin::ui(ui, self.bake_commands, self.nav_commands, self.bake_progress, self.ecs_dump);
            }
            TabKinds::Show => {
                ShowPlugin::ui(ui, self.multicam_state, self.gizmo_visibility);
            }
            TabKinds::Metadata => {
                // Compared only while the tab is drawn, which is the only time it can edit.
                let before = self.map_metadata.clone();
                map_metadata_panel_ui(ui, self.map_metadata, self.music);
                self.metadata_touched |= *self.map_metadata != before;
            }
            TabKinds::Server => {
                round_panel_ui(ui, self.round, self.listing);
            }
            TabKinds::Features => {
                self.timeline_touched |= FeatureTimeline::ui(
                    ui,
                    self.editor_features,
                    &mut self.pending_edits.events,
                    self.retarget_request,
                );
            }
            TabKinds::Rounds => {
                self.rounds.ui(ui);
            }
        }
    }
}

pub struct EditorPanelPlugin;
impl Plugin for EditorPanelPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::keybind::ensure(app);
        crate::common::recent_files::ensure(app);
        crate::common::library::ensure(app);
        crate::common::file_problem::ensure(app);
        app
            .init_resource::<EditorPanels>()
            .init_resource::<RoundSettings>()
            .init_resource::<ServerListing>()
            .init_resource::<MusicLibrary>()
            .init_resource::<CurrentFilePath>()
            .add_plugins(crate::editor::rounds_panel::RoundArchivePlugin)
            .add_systems(Startup, EditorPanels::set_multicam_size)
            .add_systems(Startup, (crate::common::assets::create_the_user_pack, crate::common::trash::empty_old_trash).run_if(|| !cfg!(target_arch = "wasm32")))
            .add_systems(Update, crate::common::pack_info::credit_the_player)
            .add_systems(EguiPrimaryContextPass, EditorPanels::ui.run_if(in_state(AppMode::Editor)))
            .add_systems(
                EguiPrimaryContextPass,
                crate::tool::postcard_bake::show_map_library
                    .after(EditorPanels::ui)
                    .run_if(in_state(AppMode::Editor))
                    .run_if(crate::common::library::showing(DocumentKind::Map)),
            )
            .init_resource::<crate::tool::postcard_bake::MapPreviews>()
            .add_systems(
                EguiPrimaryContextPass,
                crate::tool::postcard_bake::free_map_previews
                    .after(crate::tool::postcard_bake::show_map_library)
                    .run_if(not(crate::common::library::showing(DocumentKind::Map))),
            )
            // Before the panel, so a chord is answered this frame.
            .add_systems(Update, file_shortcuts.run_if(in_state(AppMode::Editor)).run_if(crate::common::net::edits_the_map))
        ;
    }
}

#[derive(Hash, PartialEq, Eq, Clone, Copy, Display)]
pub enum EditorPanelLocation {
    Left,
    Right,
    Bottom,
    Top,
}

#[derive(Resource)]
pub struct EditorPanels {
    top_tabs: DockState<TabKinds>,
    toolbar_height: f32,
    menu_bar_height: f32,
    top_height: f32,
    bottom_tabs: DockState<TabKinds>,
    bottom_height: f32,
    left_tabs: DockState<TabKinds>,
    left_width: f32,
    right_tabs: DockState<TabKinds>,
    right_width: f32,
}

pub enum PanelError {
    PanelWithKeyAlreadyExists(String),
    SectionDoesNotExist(String),
    PanelDoesNotExist(String),
}

impl Default for EditorPanels {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorPanels {
    pub fn new() -> Self {
        let default_top_tabs = vec![TabKinds::Tools,];
        let default_left_tabs = vec![TabKinds::Features, TabKinds::Bakes,];
        let default_right_tabs = vec![TabKinds::Show, TabKinds::Metadata, TabKinds::Server];
        let default_bottom_tabs = vec![TabKinds::Rounds];
        
        Self {
            top_tabs: DockState::new(default_top_tabs),
            toolbar_height: 20.0,
            menu_bar_height: 0.0,
            top_height: TOOLBAR_DEFAULT_HEIGHT,
            bottom_tabs: DockState::new(default_bottom_tabs),
            bottom_height: 30.0,
            left_tabs: DockState::new(default_left_tabs),
            left_width: 40.0,
            right_tabs: DockState::new(default_right_tabs),
            right_width: 40.0,
        }
    }

    fn ui(
        mut panels: ResMut<Self>,
        mut contexts: EguiContexts,
        mut multicam_state: ResMut<MulticamState>,
        windows: Query<&Window, With<PrimaryWindow>>,

        current_tool: Res<State<Tools>>,
        mut next_tool: ResMut<NextState<Tools>>,
        mut editor_features: ResMut<FeatureTimeline>,
        mut gizmo_visibility: ResMut<GizmoVisibility>,
        mut messages: PanelMessages,
        mut wizard: ResMut<MapWizard>,
        mut current_file: ResMut<CurrentFilePath>,
        mut map_metadata: ResMut<MapMetadata>,
        net_role: Res<NetRole>,
        net_status: Res<NetStatus>,
        mut connect_dialog: ResMut<ConnectDialog>,
    ) {
        let ctx = contexts.ctx_mut();
        if ctx.is_err() {
            warn!("panels::ui: no egui context: {}", ctx.unwrap_err());
            return;
        }
        let ctx = ctx.unwrap();

        // egui 0.36 hangs top-level panels off a root `Ui` covering the viewport instead of off the
        // `Context` directly.
        let mut viewport_ui = Ui::new(
            ctx.clone(),
            Id::new("grackle_editor_viewport"),
            UiBuilder::new()
                .layer_id(LayerId::background())
                .max_rect(ctx.viewport_rect()),
        );

        if map_metadata.authors_ui_needs_sync() {
            map_metadata.sync_authors_ui_buffer_from_authors();
        }
        
        let mut bake_commands = BakeCommands { auto: messages.room_bake.auto(), auto_cells: messages.cells.auto(), auto_sun: messages.sun_bake.auto(), light: messages.sun_bake.mode(), auto_postcards: messages.postcards.auto(), ..default() };
        let mut nav_commands = messages.nav.commands();
        let mut pending_edits = PendingEditEvents::default();
        let mut retarget_request: Option<(FeatureId, String)> = None;
        let mut loaded_blueprint: Option<LoadedBlueprint> = None;

        // Read before taking: a write marks the path changed, which a host sends its map on.
        let requested = if current_file.requested_op.is_some() { current_file.requested_op.take() } else { None };
        // A client's map is the server's: a request queued before it joined (onboarding asks for
        // the demo scene) would stand a map over it that the server never corrects.
        let mut pending_file_op: Option<FileAction> =
            requested.or_else(|| messages.library.take(DocumentKind::Map)).filter(|_| net_role.edits_the_map());
        let mut wanted_mode: Option<AppMode> = None;
        let mut pending_edit: Option<EditAction> = None;
        // Read before the viewer borrows the timeline for the rest of the frame.
        let edit_available = EditAvailability {
            undo: editor_features.can_undo(),
            redo: editor_features.can_redo(),
            revert: current_file.path.is_some() && editor_features.is_dirty(),
        };
        let dirty = editor_features.is_dirty();
        
        let mut viewer = TabViewerAndResources  {
            current_tool: & *current_tool,
            next_tool: &mut *next_tool,
            // Bypassed, and marked below only if the Features panel said it
            // changed something. Borrowed mutably for the whole frame, it
            // read as changed every frame — so the undo checkpoint serialized
            // the map on every idle frame and `map_sync`'s pre-filter never
            // filtered anything.
            editor_features: editor_features.bypass_change_detection(),
            // Bypassed for the same reason as the timeline: watchers publish rules, rebuild the
            // manifest and resend settings on every change.
            map_metadata: map_metadata.bypass_change_detection(),
            multicam_state: &mut *multicam_state,
            bake_commands: &mut bake_commands,
            bake_progress: &messages.bake_progress,
            ecs_dump: &messages.ecs_dump,
            nav_commands: &mut nav_commands,
            gizmo_visibility: &mut *gizmo_visibility,
            pending_edits: &mut pending_edits,
            retarget_request: &mut retarget_request,
            wizard: &mut wizard,
            timeline_touched: false,
            metadata_touched: false,
            spectating: !net_role.edits_the_map(),
            rounds: messages.rounds.view(),
            music: &messages.music,
            // Through `bypass_change_detection`: held every frame, it would read as changed every
            // frame.
            round: messages.round.bypass_change_detection(),
            listing: messages.listing.bypass_change_detection(),
        };

        panels.menu_bar_height = egui::Panel::top("menu_bar")
            .resizable(false)
            .show(&mut viewport_ui, |ui| {
                egui::MenuBar::new().ui(ui, |ui| {
                    ui.add_enabled_ui(net_role.edits_the_map(), |ui| {
                        file_menu(ui, DocumentKind::Map, messages.recent.of(DocumentKind::Map), &mut pending_file_op);
                    });
                    // Live for a client too, whose Settings hold its name; it can undo nothing.
                    let edit_available = if net_role.edits_the_map() { edit_available } else { EditAvailability::default() };
                    edit_menu(ui, edit_available, &mut pending_edit);
                    ui.add_enabled_ui(net_role.edits_the_map(), |ui| {
                        // `Editor` spelled out: this system is gated on it.
                        mode_menu(ui, AppMode::Editor, Some(&net_role), &mut wanted_mode);
                    });
                    // Live, so a client can leave.
                    network_menu(
                        ui,
                        &net_role,
                        &net_status,
                        &mut connect_dialog,
                        &mut messages.net,
                    );
                    if dirty {
                        ui.separator();
                        ui.label("*");
                    }
                    // Right to left: the hosting line hard against the right edge, any bake left of it.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let hosting = hosting_label(ui, &net_role, &net_status);
                        if let Some(step) = Step::current(&messages.bake_progress) {
                            if hosting {
                                ui.separator();
                            }
                            bake_progress::bar(ui, step.within(), MENU_BAR_PROGRESS_WIDTH);
                            ui.add(egui::Label::new(step.line()).truncate());
                        }
                    });
                });
            })
            .response
            .rect
            .height();

        let dock_frame = crate::common::dock::dock_panel_frame(viewport_ui.style());
        panels.top_height = egui::Panel::top("top_panel")
            .resizable(true)
            .frame(dock_frame)
            .default_size(TOOLBAR_DEFAULT_HEIGHT)
            .min_size(TOOLBAR_MIN_HEIGHT)
            .show(&mut viewport_ui, |ui| {
                DockArea::new(&mut panels.top_tabs)
                    .id(egui::Id::new("egui_dock::DockArea::top"))
                    .show_close_buttons(false)
                    .show_leaf_close_all_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    .draggable_tabs(false)
                    .show_inside(ui, &mut viewer);
            })
            .response
            .rect
            .height();
        panels.left_width = egui::Panel::left("left_panel")
            .resizable(true)
            .frame(dock_frame)
            .show(&mut viewport_ui, |ui| {
                DockArea::new(&mut panels.left_tabs)
                    .id(egui::Id::new("egui_dock::DockArea::left"))
                    .show_close_buttons(false)
                    .show_leaf_close_all_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    .draggable_tabs(false)
                    .show_inside(ui, &mut viewer);
                ui.allocate_rect(ui.available_rect_before_wrap(), egui::Sense::hover());
            })
            .response
            .rect
            .width();
        panels.right_width = egui::Panel::right("right_panel")
            .resizable(true)
            .frame(dock_frame)
            .show(&mut viewport_ui, |ui| {
                DockArea::new(&mut panels.right_tabs)
                    .id(egui::Id::new("egui_dock::DockArea::right"))
                    .show_close_buttons(false)
                    .show_leaf_close_all_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    .draggable_tabs(false)
                    .show_inside(ui, &mut viewer);
                ui.allocate_rect(ui.available_rect_before_wrap(), egui::Sense::hover());
            })
            .response
            .rect
            .width();
        panels.bottom_height = egui::Panel::bottom("bottom_panel")
            .resizable(true)
            .frame(dock_frame)
            .show(&mut viewport_ui, |ui| {
                DockArea::new(&mut panels.bottom_tabs)
                    .id(egui::Id::new("egui_dock::DockArea::bottom"))
                    .show_close_buttons(false)
                    .show_leaf_close_all_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    .draggable_tabs(false)
                    .show_inside(ui, &mut viewer);
            })
            .response
            .rect
            .height();

        let timeline_touched = viewer.timeline_touched;
        let metadata_touched = viewer.metadata_touched;
        drop(viewer);
        if timeline_touched {
            editor_features.set_changed();
        }
        if metadata_touched {
            map_metadata.set_changed();
        }

        // `set`, not `set_if_neq`: `mode_menu` never offers the mode already in force.
        if let Some(mode) = wanted_mode {
            messages.mode.set(mode);
        }

        let dialog_result = current_file.dialog_result.lock().unwrap().take();
        if let Some(result) = dialog_result {
            match result {
                DialogResult::SavePath(path) => {
                    match save::save(&path, &editor_features, &map_metadata) {
                        Ok(()) => {
                            info!("Saved the map to {}", path.display());
                            messages.recent.saved(DocumentKind::Map, &path);
                            current_file.path = Some(path);
                            editor_features.mark_saved(&map_metadata);
                        }
                        Err(e) => error!("Could not save the map: {e}"),
                    }
                }
                DialogResult::OpenPath(path) => {
                    match save::load(&path) {
                        Ok(loaded) => {
                            info!("Opened the map {}", path.display());
                            loaded_blueprint = Some(loaded);
                            current_file.path = Some(path);
                        }
                        Err(e) => messages.problems.could_not_open(&path, e),
                    }
                }
            }
        }

        if pending_file_op.is_some() {
            pending_file_op = current_file.discard.guard(pending_file_op, editor_features.is_dirty());
        }
        if current_file.discard.is_up()
            && let Some(discarded) = current_file.discard.show(ctx)
        {
            pending_file_op = Some(discarded);
        }
        if let Some(op) = pending_file_op {
            match op {
                // Untitled, so a save asks where rather than writing over the shipped file.
                FileAction::New | FileAction::Demo(_) => {
                    let template = match &op {
                        FileAction::Demo(demo) => PathBuf::from(demo.path),
                        _ => PathBuf::from(format!("assets/default/{BLUEPRINTS_DIR}/new.{MAP_BLUEPRINT_EXTENSION}")),
                    };
                    match save::load(&template) {
                        Ok(loaded) => {
                            info!("Opened the template {} as a new map", template.display());
                            loaded_blueprint = Some(loaded);
                            current_file.path = None;
                        }
                        Err(e) => messages.problems.could_not_open(&template, e),
                    }
                }
                FileAction::OpenPath(path) => match save::load(&path) {
                    Ok(loaded) => {
                        info!("Opened the map {}", path.display());
                        loaded_blueprint = Some(loaded);
                        current_file.path = Some(path);
                    }
                    Err(e) => messages.problems.could_not_open(&path, e),
                },
                // A kept map is the server's copy, so saving it asks where, as a new map does.
                FileAction::Save => match current_file.path.clone().filter(|path| !crate::common::pack_info::in_a_kept_pack(path)) {
                    Some(path) => match save::save(&path, &editor_features, &map_metadata) {
                        Ok(()) => {
                            info!("Saved the map to {}", path.display());
                            messages.recent.saved(DocumentKind::Map, &path);
                            editor_features.mark_saved(&map_metadata);
                        }
                        Err(e) => error!("Could not save the map: {e}"),
                    },
                    None => ask_where_to_save(&current_file),
                },
                FileAction::SaveAs => ask_where_to_save(&current_file),
                FileAction::Library => messages.library.open(DocumentKind::Map),
                FileAction::Create(item) => {
                    let template = PathBuf::from(format!("assets/default/{BLUEPRINTS_DIR}/new.{MAP_BLUEPRINT_EXTENSION}"));
                    let made = save::load(&template).and_then(|mut loaded| {
                        if let crate::common::library::NewExtra::Map(mode) = item.extra {
                            loaded.metadata.game_mode = mode;
                        }
                        item.make_folder()?;
                        save::save(&item.path, &loaded.timeline, &loaded.metadata)?;
                        Ok(loaded)
                    });
                    match made {
                        Ok(loaded) => {
                            info!("Made the map {}", item.path.display());
                            messages.recent.saved(DocumentKind::Map, &item.path);
                            loaded_blueprint = Some(loaded);
                            current_file.path = Some(item.path);
                        }
                        Err(e) => error!("Could not make the map {}: {e}", item.path.display()),
                    }
                }
                // No unsaved-changes prompt yet.
                FileAction::Quit => {
                    info!("Quitting from the File menu");
                    messages.exit.write(AppExit::Success);
                }
                FileAction::Open => {
                    let slot = current_file.dialog_result.clone();
                    let from = dialog_directory(current_file.path.as_deref(), BLUEPRINTS_DIR);
                    #[cfg(not(target_arch = "wasm32"))]
                    std::thread::spawn(move || {
                        let mut dialog = rfd::AsyncFileDialog::new()
                            .add_filter("Grackle Map Blueprint", &[MAP_BLUEPRINT_EXTENSION]);
                        if let Some(from) = from {
                            dialog = dialog.set_directory(from);
                        }
                        let handle = pollster::block_on(dialog.pick_file());
                        if let Some(h) = handle {
                            *slot.lock().unwrap() = Some(DialogResult::OpenPath(h.path().to_path_buf()));
                        }
                    });
                }
            }
        }

        // Revert is one undo step: only the features that differ from the file are rebuilt.
        match pending_edit {
            Some(EditAction::Undo) => editor_features.undo(&mut map_metadata),
            Some(EditAction::Redo) => editor_features.redo(&mut map_metadata),
            Some(EditAction::Revert) => {
                if let Some(path) = current_file.path.clone() {
                    match save::load(&path) {
                        Ok(loaded) => {
                            info!("Reverted the map to {}", path.display());
                            editor_features.replace_as_edit(loaded.timeline, &loaded.metadata, &mut map_metadata);
                            current_file.deferred_room_bake = 2;
                        }
                        Err(e) => error!("Could not revert the map: {e}"),
                    }
                }
            }
            None => {}
        }

        if let Some(loaded) = loaded_blueprint {
            editor_features.adopt(loaded.timeline);
            *map_metadata = loaded.metadata;
            current_file.deferred_room_bake = 2;
        }

        // Deferred until the adopted features have entities.
        if current_file.deferred_room_bake > 0 {
            current_file.deferred_room_bake -= 1;
            if current_file.deferred_room_bake == 0 {
                messages.room.write(CalculateRoomGeometry);
            }
        }

        if bake_commands.auto != messages.room_bake.auto() {
            messages.room_bake.set_auto(bake_commands.auto);
        }
        if bake_commands.auto_sun != messages.sun_bake.auto() {
            messages.sun_bake.set_auto(bake_commands.auto_sun);
        }
        if bake_commands.light != messages.sun_bake.mode() {
            messages.sun_bake.set_mode(bake_commands.light);
        }
        if bake_commands.bake_sunlight {
            messages.sun_messages.0.write(BakeSunlight);
        }
        if bake_commands.clear_sunlight {
            messages.sun_messages.1.write(ClearSunlight);
        }
        messages.cells.apply(bake_commands.auto_cells, bake_commands.bake_cells, bake_commands.clear_cells);
        messages.postcards.apply(bake_commands.auto_postcards, bake_commands.bake_postcards, bake_commands.clear_postcards);
        if bake_commands.calculate_room_geometry {
            messages.room.write(CalculateRoomGeometry);
        }
        if bake_commands.clear_room_geometry {
            messages.clear_room.write(ClearRoomGeometry);
        }
        messages.nav.apply(&nav_commands);
        if bake_commands.dump_ecs {
            messages.dump_ecs.write(DumpEcs);
        }
        if bake_commands.reveal_ecs_dump
            && let Some(path) = messages.ecs_dump.written.clone()
        {
            messages.open_path.write(RequestPathOpen { path, how: PathOpen::Reveal });
        }

        if let Some((feature_id, label)) = retarget_request {
            // `set_if_different`, not `set`: a same-state `set` still runs the transition, and
            // starting a tool clears the wizard, re-target and all.
            if label == crate::editor::mirror::PICK_SOURCES {
                wizard.pick_sources(feature_id);
                next_tool.set_if_different(Tools::MirrorSources);
            } else if label == crate::editor::path::EXTEND {
                let tool = editor_features.get_feature(&feature_id).and_then(|feature| feature.object().path()).map_or(Tools::Path, |path| path.lay().tool());
                wizard.extend_path(feature_id);
                next_tool.set_if_different(tool);
            } else {
                wizard.retarget(feature_id, label);
                next_tool.set_if_different(Tools::Retarget);
            }
        }

        for event in pending_edits.events.drain(..) {
            messages.edits.write(event);
        }

        Self::set_multicam_size(panels, multicam_state, windows);
    }

    fn set_multicam_size(
        panels: ResMut<Self>,
        mut multicam_state: ResMut<MulticamState>,
        windows: Query<&Window, With<PrimaryWindow>>,
    ) {
        let Ok(window) = windows.single() else {
            return;
        };

        multicam_state.reserve(
            crate::editor::multicam::Insets {
                left: panels.left_width,
                right: panels.right_width,
                top: panels.toolbar_height + panels.menu_bar_height + panels.top_height,
                bottom: panels.bottom_height,
            },
            window,
        );
    }
}

/// What ticking Time limit starts at, in seconds.
const DEFAULT_TIME_LIMIT: f32 = 600.0;
/// What ticking Frag limit starts at.
const DEFAULT_FRAG_LIMIT: u32 = 20;

fn round_panel_ui(ui: &mut egui::Ui, settings: &mut RoundSettings, listing: &mut ServerListing) {
    egui::Grid::new("editor_round_server_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
        ui.label(get!("editor.round.name"));
        ui.add(egui::TextEdit::singleline(&mut listing.name).char_limit(crate::common::lan_discovery::NAME_CHARS).desired_width(f32::INFINITY));
        ui.end_row();
        ui.label(get!("editor.round.motd"));
        ui.add(egui::TextEdit::singleline(&mut listing.motd).char_limit(crate::common::lan_discovery::MOTD_CHARS).desired_width(f32::INFINITY));
        ui.end_row();
    });
    if ui.checkbox(&mut listing.relayed, get!("editor.round.relayed")).changed() && !listing.relayed { listing.listed = false; }
    if ui.checkbox(&mut listing.listed, get!("editor.round.listed")).changed() && listing.listed { listing.relayed = true; }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(link) = crate::common::relay_native::host_invite()
        && ui.button(get!("server_browser.copy_invite")).clicked() {
        ui.ctx().copy_text(link);
    }
    ui.checkbox(&mut listing.discoverable, get!("editor.round.discoverable"));

    section_heading(ui, get!("editor.round.slots"));
    ui.add(egui::DragValue::new(&mut settings.slots).range(1..=MOST_SLOTS));

    section_heading(ui, get!("editor.round.bots"));
    ui.checkbox(&mut settings.bots_enabled, get!("editor.round.bots_enabled"));
    ui.add_enabled_ui(settings.bots_enabled, |ui| bot_settings_ui(ui, settings));

    section_heading(ui, get!("editor.round.time"));
    ui.horizontal(|ui| {
        let mut limited = settings.time_limit.is_some();
        if ui.checkbox(&mut limited, get!("editor.round.time_limit")).changed() {
            settings.time_limit = limited.then_some(DEFAULT_TIME_LIMIT);
        }
        if let Some(limit) = settings.time_limit.as_mut() {
            ui.add(egui::DragValue::new(limit).range(1.0..=f32::MAX).speed(1.0).max_decimals(0).suffix(get!("editor.round.seconds_suffix")));
        }
    });
    ui.horizontal(|ui| {
        let mut limited = settings.frag_limit.is_some();
        if ui.checkbox(&mut limited, get!("editor.round.frag_limit")).changed() {
            settings.frag_limit = limited.then_some(DEFAULT_FRAG_LIMIT);
        }
        if let Some(limit) = settings.frag_limit.as_mut() {
            ui.add(egui::DragValue::new(limit).range(1..=u32::MAX).speed(0.2));
        }
    });
    for (length, key) in [
        (&mut settings.pre_game_length, "editor.round.pre_game_length"),
        (&mut settings.post_game_length, "editor.round.post_game_length"),
        (&mut settings.between_rounds_length, "editor.round.between_rounds_length"),
        (&mut settings.respawn_time, "editor.round.respawn_time"),
    ] {
        ui.horizontal(|ui| {
            ui.label(get!(key));
            ui.add(egui::DragValue::new(length).range(0.0..=f32::MAX).speed(1.0).max_decimals(0).suffix(get!("editor.round.seconds_suffix")));
        });
    }
}

fn section_heading(ui: &mut egui::Ui, text: String) {
    ui.add_space(SECTION_GAP);
    ui.heading(text);
}

const SECTION_GAP: f32 = 12.0;

fn bot_settings_ui(ui: &mut egui::Ui, settings: &mut RoundSettings) {
    ui.checkbox(&mut settings.bot_fill, get!("editor.round.bot_fill"));
    ui.checkbox(&mut settings.bot_only_matches, get!("editor.round.bot_only_matches"));
    let skill_name = BotSkill::name;
    egui::ComboBox::from_label(get!("editor.round.skill.title")).selected_text(skill_name(settings.bot_skill)).show_ui(ui, |ui| {
        for skill in BotSkill::ALL {
            ui.selectable_value(&mut settings.bot_skill, skill, skill_name(skill));
        }
    });
}

fn map_metadata_panel_ui(ui: &mut egui::Ui, meta: &mut MapMetadata, music: &MusicLibrary) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("editor_map_metadata_grid")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .striped(true)
            .show(ui, |ui| {
                ui.label(get!("editor.metadata.display_name"));
                let mut name = meta.display_name.clone().unwrap_or_default();
                let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY));
                // Trimmed only once the field is left, or typing "2 Fort" would eat the space.
                if r.lost_focus() {
                    name = name.trim().to_owned();
                }
                if r.changed() || r.lost_focus() {
                    let name = (!name.trim().is_empty()).then_some(name);
                    if meta.display_name != name {
                        meta.display_name = name;
                    }
                }
                ui.end_row();

                ui.label(get!("editor.metadata.game_mode"));
                ui.vertical(|ui| {
                    egui::ComboBox::from_id_salt("editor_map_game_mode")
                        .selected_text(format!("{}", meta.game_mode))
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            for mode in GameMode::iter() {
                                ui.selectable_value(&mut meta.game_mode, mode, format!("{}", mode));
                            }
                        });
                });
                ui.end_row();

                ui.label(get!("editor.metadata.sky"));
                egui::ComboBox::from_id_salt("editor_map_sky")
                    .selected_text(format!("{}", meta.sky))
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        for sky in SkyTime::iter() {
                            ui.selectable_value(&mut meta.sky, sky, format!("{}", sky));
                        }
                    });
                ui.end_row();

                ui.label(get!("editor.metadata.fog"));
                ui.horizontal(|ui| {
                    let mut enabled = meta.fog_distance > 0;
                    if ui.checkbox(&mut enabled, "").changed() {
                        meta.fog_distance = if enabled { MapMetadata::DEFAULT_FOG_DISTANCE } else { 0 };
                    }
                    if enabled {
                        ui.add(egui::DragValue::new(&mut meta.fog_distance).range(1..=10000).suffix(" m"));
                    }
                });
                ui.end_row();

                ui.label(get!("editor.metadata.sun_altitude"));
                ui.add(egui::DragValue::new(&mut meta.sun.altitude).range(0.0..=90.0).speed(0.5).suffix("°"));
                ui.end_row();

                ui.label(get!("editor.metadata.sun_azimuth"));
                ui.add(egui::DragValue::new(&mut meta.sun.azimuth).range(0.0..=360.0).speed(1.0).suffix("°"));
                ui.end_row();

                ui.label(get!("editor.metadata.ambient"));
                ui.add(egui::DragValue::new(&mut meta.brightness.ambient).range(LEAST_AMBIENT..=2000.0).speed(1.0));
                ui.end_row();

                ui.label(get!("editor.metadata.sun_brightness"));
                ui.add(egui::DragValue::new(&mut meta.brightness.sun).range(0.0..=20000.0).speed(10.0));
                ui.end_row();

                ui.label(get!("editor.metadata.sky_brightness"));
                ui.add(egui::DragValue::new(&mut meta.brightness.sky).range(0.0..=10000.0).speed(5.0));
                ui.end_row();

                ui.label(get!("editor.metadata.authors"));
                ui.vertical(|ui| {
                    let r = ui.add(
                        egui::TextEdit::multiline(meta.authors_ui_text_mut())
                            .desired_width(ui.available_width())
                            .desired_rows(4)
                            .hint_text("anonymous"),
                    );
                    if r.changed() {
                        meta.apply_authors_ui_text_edit();
                    }
                    if r.lost_focus() {
                        meta.normalize_authors_ui_text();
                    }
                });
                ui.end_row();
            });

        ui.add_space(8.0);
        ui.heading(get!("editor.metadata.postcards"));
        egui::Grid::new("editor_map_postcards_grid")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .striped(true)
            .show(ui, |ui| {
                for (index, slot) in meta.postcards.iter_mut().enumerate() {
                    ui.label(get!("editor.metadata.postcard_slot", "number", index + 1));
                    crate::tool::postcard_bake::postcard_button(ui, slot);
                    ui.end_row();
                }
            });

        ui.add_space(8.0);
        ui.heading(get!("editor.metadata.movement"));
        egui::Grid::new("editor_map_movement_grid")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .striped(true)
            .show(ui, |ui| {
                ui.label(get!("editor.metadata.sprint"));
                egui::ComboBox::from_id_salt("editor_map_sprint")
                    .selected_text(format!("{}", meta.movement.sprint))
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        for policy in SprintPolicy::iter() {
                            ui.selectable_value(&mut meta.movement.sprint, policy, format!("{}", policy));
                        }
                    });
                ui.end_row();

                ui.label(get!("editor.metadata.gravity"));
                ui.add(
                    egui::DragValue::new(&mut meta.movement.gravity)
                        .range(0.0..=100.0)
                        .speed(0.1)
                        .suffix(" m/s²"),
                );
                ui.end_row();
            });

        ui.add_space(8.0);
        ui.heading(get!("editor.metadata.palette.title"));
        palette_ui(ui, &mut meta.palette);

        ui.add_space(8.0);
        ui.heading(get!("editor.metadata.music.title"));
        music_ui(ui, &mut meta.music, music);
    });
}

/// The map's track list. A track no pack here holds stays listed, in the error color, since the
/// server's packs may differ from this machine's.
fn music_ui(ui: &mut egui::Ui, list: &mut Vec<String>, library: &MusicLibrary) {
    let mut remove = None;
    for (index, path) in list.iter().enumerate() {
        ui.horizontal(|ui| {
            if ui.button("×").clicked() {
                remove = Some(index);
            }
            let label = library.label(path);
            match library.track(path) {
                Some(_) => ui.label(label),
                None => ui.colored_label(ui.visuals().error_fg_color, label).on_hover_text(get!("editor.metadata.music.missing")),
            };
        });
    }
    if let Some(index) = remove {
        list.remove(index);
    }
    let unlisted: Vec<&str> = library.tracks().map(|track| track.path.as_str()).filter(|path| !list.iter().any(|listed| listed == path)).collect();
    ui.horizontal(|ui| {
        ui.add_enabled_ui(!unlisted.is_empty(), |ui| {
            egui::ComboBox::from_id_salt("editor_map_music_add")
                .selected_text(get!("editor.metadata.music.add"))
                .width((ui.available_width() - 60.0).max(80.0))
                .show_ui(ui, |ui| {
                    for path in &unlisted {
                        if ui.selectable_label(false, library.label(path)).clicked() {
                            list.push((*path).to_owned());
                        }
                    }
                });
            if ui.button(get!("editor.metadata.music.add_all")).clicked() {
                list.extend(unlisted.iter().map(|path| (*path).to_owned()));
            }
        });
    });
}

/// A role's name is committed when its field is left: renamed per keystroke, the role would move
/// through the sorted list under the cursor and lose the field's focus.
fn palette_ui(ui: &mut egui::Ui, palette: &mut Palette) {
    let materials = known_materials(ui);
    let is_material = |name: &str| materials.contains(name);
    let refusals_id = egui::Id::new("palette_refusals");
    let mut refusals = ui.data(|data| data.get_temp::<RoleRefusals>(refusals_id)).unwrap_or_default();
    refusals.retain(|role, _| palette.roles.contains_key(role));
    let mut rename = None;
    let mut remove = None;
    for (name, paint) in palette.roles.iter_mut() {
        ui.push_id(name, |ui| {
            ui.separator();
            ui.horizontal(|ui| {
                let buffer = ui.id().with("name");
                let mut text = ui.data(|data| data.get_temp::<String>(buffer)).unwrap_or_else(|| name.clone());
                let field = ui.add(egui::TextEdit::singleline(&mut text).desired_width(ui.available_width() - 30.0));
                if field.gained_focus() {
                    refusals.remove(name);
                }
                if field.lost_focus() {
                    ui.data_mut(|data| data.remove_temp::<String>(buffer));
                    let text = text.trim();
                    if !text.is_empty() && text != name {
                        rename = Some((name.clone(), text.to_owned()));
                    }
                } else if field.has_focus() {
                    ui.data_mut(|data| data.insert_temp(buffer, text));
                }
                if ui.button("×").clicked() {
                    remove = Some(name.clone());
                }
            });
            let error = ui.visuals().error_fg_color;
            if is_material(name) {
                ui.colored_label(error, get!("editor.metadata.palette.shadows_material", "name", name));
            }
            match refusals.get(name) {
                Some((typed, RoleNameRefused::Material)) => {
                    ui.colored_label(error, get!("editor.metadata.palette.material_named", "name", typed));
                }
                Some((typed, RoleNameRefused::Taken)) => {
                    ui.colored_label(error, get!("editor.metadata.palette.role_named", "name", typed));
                }
                None => {}
            }
            egui::Grid::new("sides").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                for team in Team::ALL {
                    ui.label(team.name());
                    let mut material = paint.sides.get(&team).cloned();
                    if material_button(ui, &mut material, false, &crate::common::map_materials::MapMaterials::default()) {
                        match material {
                            Some(material) => paint.sides.insert(team, material),
                            None => paint.sides.remove(&team),
                        };
                    }
                    ui.end_row();
                }
                ui.label(get!("editor.metadata.palette.unsided"));
                material_button(ui, &mut paint.unsided, false, &crate::common::map_materials::MapMaterials::default());
                ui.end_row();
            });
        });
    }
    if let Some(name) = remove {
        palette.roles.remove(&name);
        refusals.remove(&name);
    }
    if let Some((from, to)) = rename {
        match palette.may_name_a_role(&to, is_material) {
            Ok(()) => {
                if let Some(paint) = palette.roles.remove(&from) {
                    palette.roles.insert(to, paint);
                }
            }
            Err(why) => {
                refusals.insert(from, (to, why));
            }
        }
    }
    ui.separator();
    if ui.button(get!("editor.metadata.palette.add")).clicked() {
        let base = get!("editor.metadata.palette.new_role");
        let name = std::iter::once(base.clone())
            .chain((2..).map(|n| format!("{base} {n}")))
            .find(|name| palette.may_name_a_role(name, is_material).is_ok())
            .expect("an unbounded sequence of names has a free one");
        palette.roles.insert(name, RolePaint::default());
    }
    ui.data_mut(|data| data.insert_temp(refusals_id, refusals));
}

/// By role: the name typed for it and why it was refused.
type RoleRefusals = BTreeMap<String, (String, RoleNameRefused)>;

/// Listed again at most every two seconds, since listing reads every pack's folder.
fn known_materials(ui: &egui::Ui) -> BTreeSet<String> {
    let id = egui::Id::new("palette_materials");
    let now = ui.input(|input| input.time);
    if let Some((at, names)) = ui.data(|data| data.get_temp::<(f64, BTreeSet<String>)>(id))
        && now - at < 2.0
    {
        return names;
    }
    let names = material_names();
    ui.data_mut(|data| data.insert_temp(id, (now, names.clone())));
    names
}


