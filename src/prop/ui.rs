//! The prop editor's panels.
//!
//! Its own `DockState` rather than tabs on
//! [`EditorPanels`](crate::editor::panels::EditorPanels), which is already at
//! Bevy's parameter limit. Laid out like the map editor so swapping modes does
//! not rearrange the window.
//!
//! Writes go through [`PropEditor::begin_gesture`] and
//! [`PropEditor::end_gesture`] rather than `edit`, because egui reports a drag
//! as a change every frame. The gesture closes when the pointer and the
//! keyboard are both idle, so typing a name is one undo step.

use crate::prop::feature::SweepOp;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use crate::common::field_edit::Look;
use bevy_egui::egui::{Id, LayerId, Ui, UiBuilder, UiKind, WidgetText};
use bevy_egui::{egui, EguiContexts};
use egui_dock::{DockArea, DockState, TabViewer};

use crate::common::app_mode::{mode_menu, AppMode};
use crate::common::edit_menu::{edit_menu, EditAction, EditAvailability};
use crate::common::file_menu::{dialog_directory, file_menu, DiscardQuestion, DocumentKind, FileAction};
use crate::common::recent_files::RecentFiles;
use crate::common::net::NetRole;
use crate::editor::multicam::{Insets, MulticamState};
use crate::get;
use crate::common::taunt::Taunts;
use crate::prop::archetype::{Archetype, PickupKind, PickupStyle};
use crate::prop::collider::{ColliderRole, ColliderShape};
use crate::prop::document::{self, Pick, PropDoc, PropEditor, PROP_EXTENSION};
use crate::prop::plane::{OriginPlane, PickedPlane, Plane, PlaneRef};
use crate::prop::reference::{Element, GeomRef, Located};
use crate::prop::region::{Arrangement, Region};
use crate::prop::curve::clamped_knots;
use crate::prop::sketch::{Sketch, SketchEntity, SketchId, SketchPoint};
use crate::prop::sketch_edit::{sketch_of, sketch_of_mut, SketchPick, SketchSession, SketchTool};
use crate::common::class::Class;
use crate::common::rotation::{aim_and_spin, euler_from_quat, from_aim_and_spin};
use crate::common::reorder;
use crate::common::list_row;
use crate::common::shortcuts::chords;
use crate::common::icons;
use crate::common::toolbar::{self, Joins, Segment};
use crate::prop::feature::{BodyRef, BooleanOp, End, FeatureOp, PatternKind, ProfileSource, PropFeatureId};
use crate::prop::figure::ScaleFigure;
use crate::prop::camera::ViewmodelPreview;
use crate::game::muzzle_flash::FlashPreview;
use crate::prop::gizmo::{DoomedPick, HoldHandles};
use crate::prop::hold::{Framing, MuzzleFlashSpec, MuzzleSpec};
use crate::prop::profile::{Placement, MAX_REVOLVE_STEPS, MIN_SIDES};
use crate::prop::solid::{Shape, MIN_EXTENT};
use crate::prop::surface::{Finish, PropTexture, Style, Surface};
use crate::prop::camera::FrameTheProp;
use crate::prop::view::PropBuild;
use crate::prop::construct::{Construct, Making};
use crate::prop::plane::PlaneDef;
use crate::prop::refs::{axis_name, AnyRef, CurveRef, DirectionRef, PointRef, Resolve};
use crate::prop::tool::add_making;
use crate::prop::tool::{
    advance, back, cancel, can_chain, can_move_on, chain, fill, is_ready, jump, prompt, put_down, sections, start, unpick,
    ActiveTool, Marks, Task, Tool,
};
use crate::prop::path::Orient;

/// What a file dialog came back with. A background thread, like the map
/// editor's, so not wasm-ready; reading props does not come through here.
enum DialogResult {
    Save(PathBuf),
    Open(PathBuf),
}

#[derive(Resource, Clone)]
pub struct PropFileDialog {
    result: Arc<Mutex<Option<DialogResult>>>,
}

impl Default for PropFileDialog {
    fn default() -> Self {
        Self { result: Arc::new(Mutex::new(None)) }
    }
}

enum PropTab {
    Features,
    Inspector,
    Bones,
    Context,
    Hold,
    Problems,
}

/// Model's feature handles and Fit's hold handles both sit at the prop's
/// origin, so only one workspace can be up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Workspace {
    #[default]
    Model,
    Fit,
}

#[derive(Resource)]
pub struct PropPanels {
    left: DockState<PropTab>,
    right_model: DockState<PropTab>,
    right_fit: DockState<PropTab>,
    bottom: DockState<PropTab>,
    workspace: Workspace,
    /// The class Fit last showed, restored on returning to Fit.
    fit_class: Option<Class>,
    menu_bar_height: f32,
    left_width: f32,
    right_width: f32,
    bottom_height: f32,
    discard: DiscardQuestion,
}

impl Default for PropPanels {
    fn default() -> Self {
        Self {
            left: DockState::new(vec![PropTab::Features]),
            right_model: DockState::new(vec![PropTab::Inspector, PropTab::Bones, PropTab::Context]),
            right_fit: DockState::new(vec![PropTab::Hold]),
            bottom: DockState::new(vec![PropTab::Problems]),
            workspace: Workspace::Model,
            fit_class: None,
            menu_bar_height: 0.0,
            left_width: 260.0,
            right_width: 300.0,
            bottom_height: 80.0,
            discard: DiscardQuestion::default(),
        }
    }
}

impl PropPanels {
    /// Fit always has a body; Model's comes from the prop's stand-in, written
    /// each frame by [`panels`]. Writes only on a difference, since a changed
    /// `ScaleFigure` rebuilds the rig.
    fn switch_to(&mut self, to: Workspace, figure: &mut ScaleFigure) {
        if self.workspace == to {
            return;
        }
        match to {
            Workspace::Fit => {
                let wanted = Some(self.fit_class.or(figure.0).unwrap_or(Class::Mercenary));
                if figure.0 != wanted {
                    figure.0 = wanted;
                }
            }
            Workspace::Model => self.fit_class = figure.0,
        }
        self.workspace = to;
    }
}

/// What the panels asked for this frame, so the systems that answer need not be
/// reachable from inside an egui closure.
#[derive(Default)]
struct PropRequests {
    file: Option<FileAction>,
    /// `true` frames the selection rather than the whole prop.
    frame: Option<bool>,
    mode: Option<AppMode>,
    workspace: Option<Workspace>,
    edit: Option<EditAction>,
    /// Something that would use the picked plane is hovered.
    preview_plane: bool,
    task: Option<Task>,
    /// Put the waiting tool down, as asked.
    cancel: bool,
    /// Put the waiting tool down because something else was done.
    put_down: bool,
    /// Finish the waiting tool with what it has.
    confirm: bool,
    /// Take this pick out of the selection, and out of the waiting tool's slot.
    unpick: Option<Pick>,
    /// The pick whose remove button the pointer is on.
    doomed: Option<Pick>,
    /// A section double-clicked: the slot or field to go to.
    jump: Option<usize>,
}

struct PropTabs<'a> {
    editor: &'a mut PropEditor,
    build: &'a PropBuild,
    plane: Option<Plane>,
    figure: &'a mut ScaleFigure,
    preview: &'a mut ViewmodelPreview,
    flash_preview: &'a mut FlashPreview,
    requests: &'a mut PropRequests,
    session: &'a mut SketchSession,
    tool: Option<Task>,
    marks: &'a Marks,
    taunts: Option<&'a Taunts>,
    lighting: &'a mut crate::prop::lighting::PropLighting,
}

impl<'a> TabViewer for PropTabs<'a> {
    type Tab = PropTab;

    fn id(&mut self, tab: &mut Self::Tab) -> Id {
        Id::new(match tab {
            PropTab::Features => "prop_features",
            PropTab::Inspector => "prop_inspector",
            PropTab::Bones => "prop_bones",
            PropTab::Context => "prop_context",
            PropTab::Hold => "prop_hold",
            PropTab::Problems => "prop_problems",
        })
    }

    fn title(&mut self, tab: &mut Self::Tab) -> WidgetText {
        match tab {
            PropTab::Features => get!("prop.panels.features").into(),
            PropTab::Inspector => get!("prop.panels.inspector").into(),
            PropTab::Bones => get!("prop.panels.bones").into(),
            PropTab::Context => get!("prop.panels.context").into(),
            PropTab::Hold => match self.editor.doc().archetype {
                Archetype::Hat => get!("prop.panels.hat").into(),
                _ => get!("prop.panels.hold").into(),
            },
            // The count in the title, so problems show while the tab is behind another.
            PropTab::Problems => match self.build.evaluated.problems.len() {
                0 => get!("prop.panels.problems").into(),
                count => get!("prop.panels.problems_count", "count", count).into(),
            },
        }
    }

    /// The Features tab scrolls its two lists apart; the tab's own scroll
    /// area would give them unbounded height and scroll them together.
    fn scroll_bars(&self, tab: &Self::Tab) -> [bool; 2] {
        match tab {
            PropTab::Features => [false, false],
            _ => [true, true],
        }
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        match tab {
            PropTab::Features => features_tab(ui, self.editor, self.build, self.session, self.requests, self.tool),
            PropTab::Inspector => match self.session.editing() {
                Some(sketch) => sketch_inspector(ui, self.editor, self.session, sketch),
                None => match self.tool {
                    Some(task) => wizard_inspector(ui, self.editor, self.build, self.requests, task, self.marks),
                    None => inspector(ui, self.editor, self.build, self.plane, self.requests, self.tool),
                },
            },
            PropTab::Bones => bones_ui(ui, self.editor, self.build),
            PropTab::Context => context_ui(ui, self.editor, self.lighting),
            PropTab::Hold => match self.editor.doc().archetype {
                Archetype::Held => {
                    let front = self.build.bounds().map(front_of);
                    hold(ui, self.editor, *self.figure, self.preview, self.flash_preview, front, self.taunts)
                }
                Archetype::Hat => hat_fit(ui, self.editor, *self.figure),
                // Nothing holds or wears a placed prop.
                _ => {}
            },
            PropTab::Problems => problems(ui, self.editor, self.build),
        }
    }
}

pub struct PropUiPlugin;

impl Plugin for PropUiPlugin {
    fn build(&self, app: &mut App) {
        crate::common::keybind::ensure(app);
        crate::common::recent_files::ensure(app);
        crate::common::file_problem::ensure(app);
        crate::common::library::ensure(app);
        app.init_resource::<PropPanels>()
            .init_resource::<PropFileDialog>()
            .init_resource::<DoomedPick>()
            .add_systems(
                bevy_egui::EguiPrimaryContextPass,
                (
                    panels,
                    crate::prop::picker::show_prop_library.run_if(crate::common::library::showing(DocumentKind::Prop)),
                )
                    .chain()
                    .run_if(in_state(AppMode::Prop)),
            )
            .add_systems(Update, prop_shortcuts.run_if(in_state(AppMode::Prop)))
            // Before the figure is stood up on entry, or another mode's choice stands a frame.
            .add_systems(
                OnEnter(AppMode::Prop),
                figure_on_entry.before(crate::prop::view::PropSceneSystems::Build),
            )
            // Left in, the animation editor would build the prop missing its
            // last features. `OnExit` runs before the next mode's `OnEnter`.
            .add_systems(OnExit(AppMode::Prop), |mut editor: ResMut<PropEditor>| {
                editor.roll_back_to(None);
            });
    }
}

/// Bundled to keep [`panels`] inside Bevy's parameter limit.
#[derive(bevy::ecs::system::SystemParam)]
struct Shared<'w> {
    // Optional: a build with no `NetPlugin` is a closed game, its own authority.
    role: Option<Res<'w, NetRole>>,
    taunts: Option<Res<'w, Taunts>>,
    recent: ResMut<'w, RecentFiles>,
    problems: ResMut<'w, crate::common::file_problem::FileProblems>,
    library: ResMut<'w, crate::common::library::Library>,
}

/// Bundled to keep [`panels`] inside Bevy's parameter limit.
#[derive(bevy::ecs::system::SystemParam)]
struct Previews<'w> {
    viewmodel: ResMut<'w, ViewmodelPreview>,
    flash: ResMut<'w, FlashPreview>,
    lighting: ResMut<'w, crate::prop::lighting::PropLighting>,
}

/// Bundled to keep [`panels`] inside Bevy's parameter limit.
#[derive(bevy::ecs::system::SystemParam)]
struct Handles<'w> {
    hold: ResMut<'w, HoldHandles>,
    modeling: ResMut<'w, crate::prop::stand_in::Modeling>,
}

/// Bundled to keep [`panels`] inside Bevy's parameter limit.
#[derive(bevy::ecs::system::SystemParam)]
struct Picking<'w> {
    plane: ResMut<'w, PickedPlane>,
    tool: ResMut<'w, ActiveTool>,
    doomed: ResMut<'w, DoomedPick>,
}

#[allow(clippy::too_many_arguments)]
fn panels(
    mut contexts: EguiContexts,
    mut layout: ResMut<PropPanels>,
    mut editor: ResMut<PropEditor>,
    build: Res<PropBuild>,
    mut picking: Picking,
    mut figure: ResMut<ScaleFigure>,
    mut handles: Handles,
    previews: Previews,
    mut multicam: ResMut<MulticamState>,
    windows: Query<&Window, With<PrimaryWindow>>,
    dialog: Res<PropFileDialog>,
    mut frame: MessageWriter<FrameTheProp>,
    mut next_mode: ResMut<NextState<AppMode>>,
    mut shared: Shared,
    mut exit: MessageWriter<AppExit>,
    mut session: ResMut<SketchSession>,
) {
    let Ok(ctx) = contexts.ctx_mut() else { return };
    let ctx = ctx.clone();

    let mut viewport_ui = Ui::new(
        ctx.clone(),
        Id::new("grackle_prop_viewport"),
        UiBuilder::new().layer_id(LayerId::background()).max_rect(ctx.viewport_rect()),
    );

    // Off unless this frame's Hold tab turns it back on, so a tab closed
    // mid-drag cannot leave the preview stuck on.
    let Previews { viewmodel: mut preview, flash: mut flash_preview, lighting: mut lighting_res } = previews;
    // Edited as a copy and written back only when it differs, or the file's save would see a
    // change every frame.
    let mut lighting = lighting_res.clone();
    if preview.on {
        preview.on = false;
    }

    let mut requests = PropRequests::default();
    let mut tabs = PropTabs {
        editor: &mut editor,
        build: &build,
        plane: picking.plane.plane,
        // Not cloned and written back: a write every frame would rebuild the
        // figure's rig every frame.
        figure: &mut figure,
        preview: &mut preview,
        flash_preview: &mut flash_preview,
        requests: &mut requests,
        session: &mut session,
        tool: picking.tool.task,
        marks: &picking.tool.marks,
        taunts: shared.taunts.as_deref(),
        lighting: &mut lighting,
    };
    let workspace = layout.workspace;

    layout.menu_bar_height = egui::Panel::top("prop_menu_bar")
        .resizable(false)
        .show(&mut viewport_ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                file_menu(ui, DocumentKind::Prop, shared.recent.of(DocumentKind::Prop), &mut tabs.requests.file);
                edit_menu(ui, edit_availability(tabs.editor), &mut tabs.requests.edit);
                // This system is gated on `AppMode::Prop`.
                mode_menu(
                    ui,
                    AppMode::Prop,
                    shared.role.as_deref(),
                    &mut tabs.requests.mode,
                );
                ui.separator();
                ui.label(match &tabs.editor.path {
                    Some(path) => path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    None => get!("prop.untitled"),
                });
                if tabs.editor.dirty {
                    ui.label("*");
                }
            });
            ui.separator();
            toolbar::row(ui, |ui| {
                // First and identical in every workspace, so it does not move.
                // A sketch being edited is neither, and picking either leaves it.
                let sketching = tabs.session.editing().is_some();
                let workspaces = [
                    (Workspace::Model, icons::FALLBACK, "prop.workspace.model"),
                    (Workspace::Fit, icons::FALLBACK, "prop.workspace.fit"),
                ];
                let segments = workspaces
                    .iter()
                    .map(|(candidate, icon, key)| Segment::new(icon, get!(key)).selected(!sketching && workspace == *candidate));
                if let Some(index) = toolbar::clicked(&toolbar::joined(ui, segments)) {
                    tabs.session.leave();
                    tabs.requests.workspace = Some(workspaces[index].0);
                }
                match (sketching, workspace) {
                    (true, _) => sketch_toolbar(ui, tabs.editor, &tabs.build.evaluated, tabs.session, &mut tabs.requests.frame),
                    (false, Workspace::Model) => {
                        toolbar(ui, tabs.editor, tabs.build, tabs.plane, tabs.requests, tabs.tool)
                    }
                    (false, Workspace::Fit) => fit_toolbar(ui, tabs.figure, &mut tabs.requests.frame),
                }
            });
            // Under the toolbar, since beside it there is no room. Drawn empty
            // in every workspace, so the viewports do not jump as a tool starts.
            toolbar::row_below(ui, |ui| {
                if let (false, Workspace::Model, Some(task)) = (tabs.session.editing().is_some(), workspace, tabs.tool) {
                    tool_status(ui, tabs.editor, tabs.build, tabs.requests, task, tabs.marks);
                }
            });
        })
        .response
        .rect
        .height();

    let dock_frame = crate::common::dock::dock_panel_frame(viewport_ui.style());
    layout.left_width = egui::Panel::left("prop_left")
        .resizable(true)
        .frame(dock_frame)
        .show(&mut viewport_ui, |ui| {
            DockArea::new(&mut layout.left)
                .id(Id::new("egui_dock::DockArea::prop_left"))
                .show_close_buttons(false)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .draggable_tabs(false)
                .show_inside(ui, &mut tabs);
            ui.allocate_rect(ui.available_rect_before_wrap(), egui::Sense::hover());
        })
        .response
        .rect
        .width();

    layout.right_width = egui::Panel::right("prop_right")
        .resizable(true)
        .frame(dock_frame)
        .show(&mut viewport_ui, |ui| {
            let right = match workspace {
                Workspace::Model => &mut layout.right_model,
                Workspace::Fit => &mut layout.right_fit,
            };
            DockArea::new(right)
                .id(Id::new("egui_dock::DockArea::prop_right"))
                .show_close_buttons(false)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .draggable_tabs(false)
                .show_inside(ui, &mut tabs);
            ui.allocate_rect(ui.available_rect_before_wrap(), egui::Sense::hover());
        })
        .response
        .rect
        .width();

    // Before the dock's bottom panel, so it sits beneath it.
    let status_height = egui::Panel::bottom("prop_status")
        .resizable(false)
        .show(&mut viewport_ui, |ui| status_line(ui, tabs.editor, tabs.build))
        .response
        .rect
        .height();

    layout.bottom_height = egui::Panel::bottom("prop_bottom")
        .resizable(true)
        .frame(dock_frame)
        .show(&mut viewport_ui, |ui| {
            DockArea::new(&mut layout.bottom)
                .id(Id::new("egui_dock::DockArea::prop_bottom"))
                .show_close_buttons(false)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .draggable_tabs(false)
                .show_inside(ui, &mut tabs);
        })
        .response
        .rect
        .height();

    drop(tabs);
    if *lighting_res != lighting {
        *lighting_res = lighting;
    }

    if !ctx.egui_is_using_pointer() && !ctx.egui_wants_keyboard_input() {
        editor.end_gesture();
    }

    handle_edit(requests.edit, &mut editor);

    if picking.plane.previewed != requests.preview_plane {
        picking.plane.previewed = requests.preview_plane;
    }
    if picking.doomed.0 != requests.doomed {
        picking.doomed.0 = requests.doomed.clone();
    }

    // After the panels, so a tool started this frame sees this frame's picks.
    let tool = &mut *picking.tool;
    if let Some(pick) = &requests.unpick {
        unpick(tool, &mut editor, &build.evaluated, pick);
    }
    if let Some(to) = requests.jump {
        jump(tool, &mut editor, &build.evaluated, &mut session, to);
    }
    if requests.cancel {
        cancel(tool, &mut editor);
    }
    if requests.put_down || requests.workspace.is_some() || session.editing().is_some() {
        put_down(tool);
    }
    if let Some(task) = requests.task {
        put_down(tool);
        start(task, tool, &mut editor, &build.evaluated, &mut session);
    }
    advance(tool, &mut editor, &build.evaluated, &mut session, requests.confirm);

    if let Some(to) = requests.workspace {
        layout.switch_to(to, &mut figure);
    }
    // Derived from the workspace every frame, never ticked.
    let fitting = layout.workspace == Workspace::Fit
        && matches!(editor.doc().archetype, Archetype::Held | Archetype::Hat);
    if handles.hold.0 != fitting {
        handles.hold.0 = fitting;
    }
    let modeling = layout.workspace == Workspace::Model;
    if handles.modeling.0 != modeling {
        handles.modeling.0 = modeling;
    }
    if modeling {
        figure_for_the_model(&editor, &mut figure);
    }

    if let Some(selected) = requests.frame {
        frame.write(FrameTheProp { selected });
    }
    // `mode_menu` never offers the current mode, so this is always a change.
    if let Some(mode) = requests.mode {
        next_mode.set(mode);
    }
    let quit = requests.file == Some(FileAction::Quit);
    if requests.file == Some(FileAction::Library) {
        shared.library.open(DocumentKind::Prop);
    }
    let asked = requests.file.or_else(|| shared.library.take(DocumentKind::Prop));
    let mut file = layout.discard.guard(asked, editor.dirty);
    if let Some(discarded) = layout.discard.show(&ctx) {
        file = Some(discarded);
    }
    handle_files(file, &mut editor, &dialog, &mut shared.recent, &mut shared.problems, DocumentKind::Prop);
    if quit {
        info!("Quitting from the File menu");
        exit.write(AppExit::Success);
    }

    if let Ok(window) = windows.single() {
        multicam.reserve(
            Insets {
                left: layout.left_width,
                right: layout.right_width,
                top: layout.menu_bar_height,
                bottom: layout.bottom_height + status_height,
            },
            window,
        );
    }
}

/// One line of the feature list, copied out before drawing so the closures
/// need not borrow the editor.
struct Row {
    id: PropFeatureId,
    sketch: bool,
    name: String,
    enabled: bool,
    /// How many features name this one or read one of its rows.
    dependants: usize,
    /// Operands and dependants: what this may not be dragged past.
    pins: Vec<PropFeatureId>,
    /// Indices in the finished list.
    legal: std::ops::RangeInclusive<usize>,
    operands: Vec<(PropFeatureId, String)>,
}

/// Points of height the divider between features and products takes.
const DIVIDER: f32 = 8.0;

/// Turns per second at full speed a bone starts with when it is set to spin.
const DEFAULT_SPIN_RATE: f32 = 8.0;

/// Neither list is dragged smaller than this share of the tab.
const LEAST_SHARE: f32 = 0.1;

/// The feature list above, the product list below, and a divider between
/// them dragged to share the height; the products' share is kept in egui's memory.
fn features_tab(
    ui: &mut Ui,
    editor: &mut PropEditor,
    build: &PropBuild,
    session: &mut SketchSession,
    requests: &mut PropRequests,
    tool: Option<Task>,
) {
    let share_id = Id::new("prop_products_share");
    let share: f32 = ui.data_mut(|data| *data.get_persisted_mut_or(share_id, 0.5));
    let room = (ui.available_height() - DIVIDER).max(1.0);
    let width = ui.available_width();
    let top = room * (1.0 - share);
    ui.allocate_ui_with_layout(egui::vec2(width, top), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_min_height(top);
        ui.set_max_height(top);
        feature_tree(ui, editor, build, session);
    });

    let (rect, divider) = ui.allocate_exact_size(egui::vec2(width, DIVIDER), egui::Sense::drag());
    let lit = divider.hovered() || divider.dragged();
    let stroke = match lit {
        true => ui.visuals().widgets.active.fg_stroke,
        false => ui.visuals().widgets.noninteractive.bg_stroke,
    };
    ui.painter().hline(rect.x_range(), rect.center().y, stroke);
    if lit {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if divider.dragged() {
        let moved = (share - divider.drag_delta().y / room).clamp(LEAST_SHARE, 1.0 - LEAST_SHARE);
        ui.data_mut(|data| data.insert_persisted(share_id, moved));
    }

    product_list(ui, editor, build, requests, tool);
}

/// Every body left standing. A click selects it, and with it the feature that
/// made it last; while a tool waits, a click picks it for the tool.
fn product_list(ui: &mut Ui, editor: &mut PropEditor, build: &PropBuild, requests: &mut PropRequests, tool: Option<Task>) {
    ui.label(egui::RichText::new(get!("prop.panels.products")).strong());
    let picked = editor.picked_bodies(&build.evaluated);
    let rows: Vec<(BodyRef, String)> =
        build.evaluated.bodies.iter().map(|(body, _)| (*body, editor.doc().product_name(*body, &build.evaluated))).collect();

    enum ProductAction {
        Click { body: BodyRef, extending: bool },
        Rename { body: BodyRef, name: String },
        ToggleHidden { body: BodyRef },
        Start { body: BodyRef, tool: Tool },
        PickGuide { guide: PropFeatureId },
        ToggleGuide { guide: PropFeatureId },
    }
    let mut action: Option<ProductAction> = None;
    egui::ScrollArea::vertical().id_salt("prop_products").auto_shrink([false, false]).show(ui, |ui| {
        if rows.is_empty() {
            ui.label(egui::RichText::new(get!("prop.products.none")).weak());
        }
        for (body, name) in &rows {
            let body = *body;
            let row_id = Id::new(("prop_product_row", body));
            let blank = |typed: &str| typed.is_empty().then(|| get!("prop.tree.name_blank"));
            let hidden = editor.is_hidden(body);
            // Faded as a feature past the rollback bar is, but not while its name is typed.
            let event = ui
                .scope(|ui| {
                    if hidden && !list_row::is_renaming(ui.ctx(), row_id) {
                        ui.multiply_opacity(0.4);
                    }
                    list_row::renamable_row(ui, row_id, picked.contains(&body), name.as_str(), None, blank)
                })
                .inner;
            match event {
                list_row::RowEvent::Row(response) => {
                    if response.clicked() {
                        let extending = ui.input(|input| input.modifiers.command || input.modifiers.ctrl);
                        action = Some(ProductAction::Click { body, extending });
                    }
                    response.context_menu(|ui| {
                        if ui.button(get!("prop.tree.rename")).clicked() {
                            ui.close_kind(UiKind::Menu);
                            list_row::begin_rename(ui.ctx(), row_id, name);
                        }
                        let verb = match hidden {
                            true => get!("prop.products.show"),
                            false => get!("prop.products.hide"),
                        };
                        if ui.button(verb).clicked() {
                            ui.close_kind(UiKind::Menu);
                            action = Some(ProductAction::ToggleHidden { body });
                        }
                        ui.separator();
                        for verb in [Tool::Move, Tool::Rotate, Tool::Duplicate, Tool::Delete] {
                            if ui.button(verb.name()).clicked() {
                                ui.close_kind(UiKind::Menu);
                                action = Some(ProductAction::Start { body, tool: verb });
                            }
                        }
                    });
                }
                list_row::RowEvent::Renamed(typed) => action = Some(ProductAction::Rename { body, name: typed }),
                list_row::RowEvent::Renaming | list_row::RowEvent::PutBack => {}
            }
        }

        // Shown and hidden here only; a sketch or plane is removed by deleting its feature.
        let name_of = |id: PropFeatureId| editor.doc().feature(id).map(|feature| (id, feature.name.clone()));
        let sketches: Vec<_> = build.evaluated.sketches.iter().filter_map(|placed| name_of(placed.id)).collect();
        let planes: Vec<_> = build.evaluated.planes.iter().filter_map(|datum| name_of(datum.id.feature()?)).collect();
        let picked = editor.picked_features(&build.evaluated);
        for (label, salt, guides) in [("prop.products.sketches", "prop_product_sketches", sketches), ("prop.products.planes", "prop_product_planes", planes)] {
            if guides.is_empty() {
                continue;
            }
            egui::CollapsingHeader::new(get!(label)).id_salt(salt).show(ui, |ui| {
                for (guide, name) in &guides {
                    let hidden = editor.is_guide_hidden(*guide);
                    let response = ui
                        .scope(|ui| {
                            if hidden {
                                ui.multiply_opacity(0.4);
                            }
                            list_row::row(ui, picked.contains(guide), name.as_str(), None)
                        })
                        .inner;
                    if response.clicked() {
                        action = Some(ProductAction::PickGuide { guide: *guide });
                    }
                    response.context_menu(|ui| {
                        let verb = match hidden {
                            true => get!("prop.products.show"),
                            false => get!("prop.products.hide"),
                        };
                        if ui.button(verb).clicked() {
                            ui.close_kind(UiKind::Menu);
                            action = Some(ProductAction::ToggleGuide { guide: *guide });
                        }
                    });
                }
            });
        }
    });

    match action {
        Some(ProductAction::Click { body, extending }) => match tool.is_some() || extending {
            true => editor.toggle(Pick::Body(body)),
            false => editor.select_pick(Pick::Body(body)),
        },
        Some(ProductAction::Rename { body, name }) => editor.edit(|doc| doc.name_product(body, &name, &build.evaluated)),
        Some(ProductAction::ToggleHidden { body }) => editor.toggle_hidden(body, &build.evaluated),
        Some(ProductAction::PickGuide { guide }) => editor.select(guide),
        Some(ProductAction::ToggleGuide { guide }) => editor.toggle_guide_hidden(guide),
        // With the product picked, the tool has what it needs and finishes as it starts.
        Some(ProductAction::Start { body, tool }) => {
            editor.select_pick(Pick::Body(body));
            requests.task = Some(Task::Make(tool));
        }
        None => {}
    }
}

fn feature_tree(ui: &mut Ui, editor: &mut PropEditor, build: &PropBuild, session: &mut SketchSession) {
    // `PropDoc::dependants` and `legal_range` per row, from one plan rather than one per row.
    let features = &editor.doc().features;
    let index_of: std::collections::HashMap<PropFeatureId, usize> =
        features.iter().enumerate().map(|(at, feature)| (feature.id, at)).collect();
    let relations = editor.doc().relations();
    let entries: Vec<Row> = features
        .iter()
        .enumerate()
        .map(|(at, feature)| {
            let (depends, dependants) = relations.get(&feature.id).map_or((&[][..], &[][..]), |(a, b)| (a.as_slice(), b.as_slice()));
            let legal = crate::common::reorder::legal_range(
                features.len(),
                at,
                depends.iter().filter_map(|operand| index_of.get(operand).copied()),
                dependants.iter().filter_map(|dependant| index_of.get(dependant).copied()),
            );
            Row {
                id: feature.id,
                sketch: matches!(feature.op, FeatureOp::Sketch { .. }),
                name: feature.name.clone(),
                enabled: feature.enabled,
                dependants: dependants.len(),
                pins: depends.iter().chain(dependants).copied().collect(),
                legal,
                operands: feature
                    .op
                    .consumes()
                    .into_iter()
                    .map(|id| {
                        let name = editor.doc().feature(id).map(|f| f.name.clone());
                        (id, name.unwrap_or_else(|| get!("prop.inspector.missing", "id", id)))
                    })
                    .collect(),
            }
        })
        .collect();
    // Weak only once every body a feature made is eaten.
    let live: Vec<PropFeatureId> = build.evaluated.bodies.iter().map(|(body, _)| body.feature).collect();
    let broken: Vec<PropFeatureId> =
        build.evaluated.problems.iter().map(|problem| problem.feature).collect();

    // Copied out, and changes deferred to after the closures, so `editor` is
    // not borrowed across them.
    let selected = editor.primary_feature(&build.evaluated);
    let also_selected: Vec<PropFeatureId> =
        editor.picked_features(&build.evaluated).into_iter().filter(|id| Some(*id) != selected).collect();
    let mut select: Option<(PropFeatureId, RowClick)> = None;
    let mut pending: Option<Box<dyn FnOnce(&mut PropEditor)>> = None;

    // Rebuilt every frame, so no drag state can go stale.
    let mut rects: Vec<(PropFeatureId, egui::Rect)> = Vec::new();
    let mut dragging: Option<usize> = None;
    let mut dropped = false;
    let mut edit_sketch: Option<PropFeatureId> = None;

    // The rollback bar sits after this row; with no rollback, after the last.
    let rollback = editor.rollback();
    let bar_after = rollback
        .and_then(|id| entries.iter().position(|row| row.id == id))
        .unwrap_or(entries.len().saturating_sub(1));
    let mut bar = reorder::BarDrag::default();
    // Each row with the operand lines under it, for where the bar lands.
    let mut spans: Vec<(PropFeatureId, egui::Rect)> = Vec::new();
    // An open sketch stops the view without moving the bar; rows past it are
    // unevaluated, so drawn like rows past the bar.
    let peeked_after = editor.peek().and_then(|id| entries.iter().position(|row| row.id == id));
    let shown_after = peeked_after.map_or(bar_after, |peek| peek.min(bar_after));

    egui::ScrollArea::vertical().id_salt("prop_feature_rows").auto_shrink([false, false]).show(ui, |ui| {
        for (at, row) in entries.iter().enumerate() {
            let Row { id, enabled, dependants, sketch, .. } = *row;
            let name = &row.name;

            // Reserved before the row and filled after: the fill depends on a
            // hover the row has not reported yet, and painting later without
            // reserving would cover the name.
            let background = ui.painter().add(egui::Shape::Noop);

            // The row is the widget and the name plain text: egui hit-tests
            // only widgets that sense clicks, so a hover-only label lets clicks
            // through. A `Ui`'s own response is `Sense::hover()` and never
            // reports `secondary_clicked()`, hence the `.interact`.
            let past_the_bar = at > shown_after;
            let row_id = Id::new(("prop_feature_row", id));
            let renaming = list_row::is_renaming(ui.ctx(), row_id);
            let mut renamed: Option<String> = None;
            let drawn = ui
                .horizontal(|ui| {
                    if renaming {
                        let blank = |typed: &str| typed.is_empty().then(|| get!("prop.tree.name_blank"));
                        if let list_row::RowEvent::Renamed(typed) = list_row::renamable_row(ui, row_id, true, name.as_str(), None, blank) {
                            renamed = Some(typed);
                        }
                        return;
                    }
                    // Faded, since struck and weak already mean suppressed
                    // and eaten.
                    if past_the_bar {
                        ui.multiply_opacity(0.4);
                    }
                    // Struck through: suppressed. Weak: eaten by a later
                    // feature. Orange: broken.
                    let mut text = egui::RichText::new(if broken.contains(&id) {
                        format!("{name}  {}", get!("prop.problems.marker"))
                    } else {
                        name.clone()
                    });
                    if !enabled {
                        text = text.strikethrough();
                    }
                    if broken.contains(&id) {
                        text = text.color(egui::Color32::from_rgb(230, 130, 80));
                    } else if !live.contains(&id) && !past_the_bar {
                        // Past the bar nothing was evaluated, so not being
                        // live says nothing about being eaten.
                        text = text.weak();
                    }

                    // A selectable label senses click-and-drag, which puts it
                    // back in the hit-test ahead of the row.
                    ui.add(egui::Label::new(text).selectable(false));
                    // Otherwise `horizontal` shrinks to the text, and so does
                    // the grabbable area.
                    ui.allocate_space(egui::vec2(ui.available_width(), 0.0));

                })
                .response;
            // The field takes the clicks while renaming, so the row senses none.
            let response = match renaming {
                true => drawn,
                false => drawn.interact(egui::Sense::click_and_drag()),
            };
            if let Some(typed) = renamed {
                pending = Some(Box::new(move |editor: &mut PropEditor| {
                    editor.edit(|doc| {
                        doc.rename(id, &typed);
                    });
                }));
            }

            rects.push((id, response.rect));
            // `dragged` stays true for the row the drag began on after the
            // pointer leaves it.
            if response.dragged() {
                dragging = Some(at);
            }
            if response.drag_stopped() {
                dragging = Some(at);
                dropped = true;
            }
            if response.clicked() {
                let extending = ui.input(|input| input.modifiers.command || input.modifiers.ctrl);
                select = Some((id, if extending { RowClick::Toggle } else { RowClick::Only }));
            }
            if sketch && response.double_clicked() {
                edit_sketch = Some(id);
            }

            // Selection outranks hover, or a chosen row dims when pointed at.
            let fill = if response.dragged() {
                Some(ui.visuals().widgets.active.weak_bg_fill)
            } else if selected == Some(id) {
                Some(ui.visuals().selection.bg_fill)
            } else if also_selected.contains(&id) {
                // Picked but not primary.
                Some(ui.visuals().selection.bg_fill.gamma_multiply(0.45))
            } else if response.hovered() {
                Some(ui.visuals().widgets.hovered.weak_bg_fill)
            } else {
                None
            };
            if let Some(fill) = fill {
                ui.painter().set(
                    background,
                    egui::Shape::rect_filled(
                        response.rect,
                        ui.visuals().widgets.active.corner_radius,
                        fill,
                    ),
                );
            }

            response.context_menu(|ui| {
                // Right-click selects, unless already in the selection, so a
                // Ctrl-clicked pair is not thrown away.
                if selected != Some(id) && !also_selected.contains(&id) {
                    select = Some((id, RowClick::Only));
                }

                if sketch && ui.button(get!("prop.sketch.edit")).clicked() {
                    ui.close_kind(UiKind::Menu);
                    edit_sketch = Some(id);
                }

                if ui.button(get!("prop.tree.rename")).clicked() {
                    ui.close_kind(UiKind::Menu);
                    list_row::begin_rename(ui.ctx(), row_id, name);
                }

                // Names the action, not the state: a state label reads as a
                // checkbox with no box.
                let action = match enabled {
                    true => get!("prop.tree.suppress"),
                    false => get!("prop.tree.unsuppress"),
                };
                if ui.button(action).clicked() {
                    ui.close_kind(UiKind::Menu);
                    pending = Some(Box::new(move |editor: &mut PropEditor| {
                        editor.edit(|doc| {
                            if let Some(feature) = doc.feature_mut(id) {
                                feature.enabled = !enabled;
                            }
                        });
                    }));
                }

                let roll_here = match at > bar_after {
                    true => get!("prop.tree.roll_forward_here"),
                    false => get!("prop.tree.roll_back_here"),
                };
                if at != bar_after && ui.button(roll_here).clicked() {
                    ui.close_kind(UiKind::Menu);
                    pending = Some(Box::new(move |editor: &mut PropEditor| {
                        editor.roll_back_to(Some(id));
                    }));
                }
                if rollback.is_some() && ui.button(get!("prop.tree.roll_to_end")).clicked() {
                    ui.close_kind(UiKind::Menu);
                    pending = Some(Box::new(|editor: &mut PropEditor| editor.roll_back_to(None)));
                }

                ui.separator();

                // Only for what consumes nothing: a boolean's copy would find
                // its operands already eaten by the original.
                let copyable = editor.doc().feature(id).is_some_and(|feature| feature.op.consumes().is_empty());
                if ui
                    .add_enabled(copyable, egui::Button::new(get!("prop.tree.duplicate")))
                    .clicked()
                {
                    ui.close_kind(UiKind::Menu);
                    let name = get!("prop.tree.copy_of", "name", name);
                    pending = Some(Box::new(move |editor: &mut PropEditor| {
                        if let Some(copy) = editor.edit(|doc| doc.duplicate(id, name)) {
                            // Keep the copy above the bar too.
                            if editor.rollback() == Some(id) {
                                editor.roll_back_to(Some(copy));
                            }
                            editor.select(copy);
                        }
                    }));
                }

                // Starts from the body's current surface, so adding it changes
                // nothing yet.
                let standing = build.evaluated.bodies.iter().find(|(body, _)| body.feature == id);
                let repaint = ui.add_enabled(
                    standing.is_some(),
                    egui::Button::new(get!("prop.tree.repaint")),
                );
                let repaint = repaint.on_disabled_hover_text(get!("prop.tree.repaint_eaten"));
                if repaint.clicked() {
                    ui.close_kind(UiKind::Menu);
                    let surface = standing.map(|(_, solid)| solid.dominant_surface()).unwrap_or_default();
                    let targets: Vec<BodyRef> =
                        build.evaluated.bodies.iter().map(|(body, _)| *body).filter(|body| body.feature == id).collect();
                    pending = Some(Box::new(move |editor: &mut PropEditor| {
                        let added = editor.add(FeatureOp::Paint { targets, surface });
                        editor.select(added);
                    }));
                }

                ui.separator();

                let delete = ui.button(get!("prop.tree.delete"));
                // Warned before deleting, not after.
                let delete = match dependants {
                    0 => delete,
                    count => delete.on_hover_text(get!(
                        "prop.tree.delete_breaks",
                        "count",
                        count
                    )),
                };
                if delete.clicked() {
                    ui.close_kind(UiKind::Menu);
                    pending = Some(Box::new(move |editor: &mut PropEditor| {
                        editor.edit(|doc| doc.remove(id));
                        editor.forget_missing();
                    }));
                }
            });

            // What this feature ate, listed under it. The rows stay in document
            // order, which reordering needs.
            let mut span = response.rect;
            for (operand, operand_name) in &row.operands {
                let line = ui.horizontal(|ui| {
                    if past_the_bar {
                        ui.multiply_opacity(0.4);
                    }
                    ui.add_space(16.0);
                    let text = egui::RichText::new(format!("· {operand_name}")).weak().small();
                    let line = ui.add(egui::Label::new(text).selectable(false).sense(egui::Sense::click()));
                    if line.clicked() {
                        select = Some((*operand, RowClick::Only));
                    }
                });
                span = span.union(line.response.rect);
            }
            spans.push((id, span));

            if at == bar_after {
                bar = reorder::rollback_bar(ui, ui.id(), rollback.is_some());
            }
        }

        if let Some(anchor) = reorder::drop_the_bar(ui, ui.id(), &spans, bar) {
            pending = Some(Box::new(move |editor: &mut PropEditor| {
                editor.roll_back_to(Some(anchor));
            }));
        }

        // After every row has reported its rect.
        let cancelled = reorder::cancelled(ui, ui.id(), dragging.is_some());
        if let Some(at) = dragging
            && !cancelled
        {
            let row = &entries[at];
            let target = reorder::show_the_drop(ui, &rects, &row.id, &row.pins, &row.legal);
            if dropped {
                let id = row.id;
                pending = Some(Box::new(move |editor: &mut PropEditor| {
                    editor.edit(|doc| doc.move_to(id, target));
                }));
            }
        }
    });

    match select {
        Some((id, RowClick::Only)) => editor.select(id),
        Some((id, RowClick::Toggle)) => editor.toggle_selected(id),
        None => {}
    }
    if let Some(id) = edit_sketch {
        editor.select(id);
        session.enter(id);
    }
    if let Some(action) = pending {
        action(editor);
    }
}

#[derive(Clone, Copy)]
enum RowClick {
    Only,
    /// Ctrl/Cmd held.
    Toggle,
}

fn marking_placement(editor: &PropEditor, built: &crate::prop::feature::Evaluated) -> (Placement, [f32; 2]) {
    let mut turn = Quat::IDENTITY;
    let mut bounds = None;
    if let Some(Pick::Geom(reference)) = editor.primary()
        && let Some(Located::Face { facets, normal }) = crate::prop::refs::flat_face(reference, &built.scope())
    {
        let up = if normal.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
        let right = up.cross(normal).normalize();
        turn = Quat::from_mat3(&Mat3::from_cols(right, normal.cross(right), normal));
        for vertex in facets.into_iter().flatten() {
            let p = turn.inverse() * vertex;
            let (lo, hi) = bounds.get_or_insert((p, p));
            *lo = lo.min(p);
            *hi = hi.max(p);
        }
    }
    let fallback = || built.bounds_of_bodies(&editor.picked_bodies(built)).or_else(|| built.bounds());
    let (lo, hi) = bounds.or_else(fallback).unwrap_or((Vec3::splat(-0.1), Vec3::splat(0.1)));
    let center = (lo + hi) * 0.5;
    let origin = turn * Vec3::new(center.x, center.y, hi.z);
    let angles = crate::common::rotation::euler_from_quat(turn);
    let size = [((hi.x - lo.x) * 0.8).max(0.01), ((hi.y - lo.y) * 0.6).max(0.01)];
    (Placement::new(origin.to_array(), angles.to_array()), size)
}

/// The verbs under the menu bar, each a [`Task`], so none is grayed out.
/// Framing is here rather than in a menu so it is one click away after losing
/// the prop.
fn toolbar(
    ui: &mut Ui,
    editor: &mut PropEditor,
    build: &PropBuild,
    plane: Option<Plane>,
    requests: &mut PropRequests,
    active: Option<Task>,
) {
    let mut added: Option<FeatureOp> = None;

    let shapes = [
        Shape::boxed([0.1, 0.1, 0.3]),
        Shape::prism(8, 0.04, 0.4),
        Shape::cone(8, 0.05, 0.1),
        Shape::sphere(8, 5, 0.04),
        Shape::wedge([0.1, 0.1, 0.2]),
    ];
    let shape_name = |index: usize| (shapes[index].icon(), shapes[index].name());
    if let Some(index) = toolbar::split_button(ui, "prop_solid", shapes.len(), shape_name, None, Joins::NONE) {
        added = Some(FeatureOp::Primitive {
            shape: shapes[index].clone(),
            placement: Placement::default(),
            surface: Surface::default(),
        });
    }
    let marking = |index| match index {
        0 => ("lettering", get!("prop.features.text")),
        _ => ("decal_picture", get!("editor.features.decal.title")),
    };
    if let Some(kind) = toolbar::split_button(ui, "prop_marking", 2, marking, None, Joins::NONE) {
        let (placement, size) = marking_placement(editor, &build.evaluated);
        let depth = 0.02;
        added = Some(match kind {
            0 => FeatureOp::Text { text: crate::common::field::Field::of(&get!("prop.features.text")), font: Default::default(), ink: [255; 3], size, depth, placement },
            _ => FeatureOp::Decal { picture: "relay_north_freight.png".into(), size, depth, placement },
        });
    }
    tool_family(ui, "prop_sweep", &[Tool::Extrude, Tool::Revolve, Tool::Sweep, Tool::Loft], active, requests);

    let colliders = ColliderShape::defaults();
    let collider_name = |index: usize| (colliders[index].icon(), colliders[index].name());
    if let Some(index) = toolbar::split_button(ui, "prop_collider", colliders.len(), collider_name, None, Joins::NONE) {
        added = Some(FeatureOp::Collider {
            roles: ColliderRole::defaults(editor.doc().archetype),
            hurt_per_second: crate::prop::collider::DEFAULT_HURT_PER_SECOND,
            shape: colliders[index].clone(),
            placement: Placement::at(0.0, colliders[index].half_extents().y, 0.0),
        });
    }
    // Starts from a picked body's look, so a color already set can be shared.
    if toolbar::button(ui, "paint_swatches", get!("prop.features.material"), false, Joins::NONE).clicked() {
        let picked = editor.picked_bodies(&build.evaluated);
        let standing = build.evaluated.bodies.iter().find(|(body, _)| picked.contains(body));
        let surface = standing.map(|(_, solid)| solid.dominant_surface()).unwrap_or_default();
        added = Some(FeatureOp::Material { surface: Surface { material: None, ..surface } });
    }

    if toolbar::button(ui, "assignments", get!("prop.features.variables"), false, Joins::NONE).clicked() {
        let (mut rows, mut next_row) = (Vec::new(), 0);
        crate::editor::variables::add_row(&mut rows, &mut next_row, "v0", "0");
        added = Some(FeatureOp::Variables { next_row, rows });
    }

    tool_family(ui, "prop_combine", &BooleanOp::ALL.map(Tool::Combine), active, requests);
    tool_button(ui, Tool::Mirror, active, requests, Joins::NONE);
    tool_family(ui, "prop_move", &[Tool::Move, Tool::Rotate, Tool::Duplicate, Tool::Delete], active, requests);
    tool_family(ui, "prop_pattern", &[Tool::LinearPattern, Tool::RadialPattern], active, requests);

    toolbar::cluster(ui, |ui| {
        let plane_tool = tool_button(ui, Tool::Plane, active, requests, Joins::RIGHT);
        requests.preview_plane |= plane_tool.hovered() && plane.is_some();
        tool_button(ui, Tool::Axis, active, requests, Joins::BOTH);
        tool_button(ui, Tool::Point, active, requests, Joins::BOTH);
        tool_button(ui, Tool::Sketch, active, requests, Joins::LEFT);
    });

    let framable = build.evaluated.bounds_of_bodies(&editor.picked_bodies(&build.evaluated)).is_some();
    let frames = [
        Segment::new("film_camera", get!("prop.menu.frame")),
        Segment::new("film_camera", get!("prop.menu.frame_selected")).enabled(framable),
    ];
    match toolbar::clicked(&toolbar::joined(ui, frames)) {
        Some(0) => requests.frame = Some(false),
        Some(_) => requests.frame = Some(true),
        None => {}
    }

    if let Some(op) = added {
        requests.put_down = true;
        let id = editor.add(op);
        editor.select(id);
    }
}

/// The active tool's name, what it asks for, and Next or Done and Cancel, on a
/// row of their own under the toolbar.
fn tool_status(ui: &mut Ui, editor: &mut PropEditor, build: &PropBuild, requests: &mut PropRequests, task: Task, marks: &Marks) {
    let filled = fill(task, editor.picks(), marks, editor.doc(), &build.evaluated);
    ui.label(egui::RichText::new(task.name(editor.doc())).strong());
    // Always all three, so nothing after them moves as they enable.
    let next = can_move_on(task, &filled, marks, editor.doc(), &build.evaluated);
    let ready = is_ready(task, &filled, editor.doc(), &build.evaluated);
    let segments = [
        Segment::new("chevron_right", get!("prop.tool.next")).enabled(next),
        Segment::new("check_mark", get!("prop.tool.done")).enabled(ready && !next),
        Segment::new("trash_can", get!("prop.tool.cancel")),
    ];
    match toolbar::clicked(&toolbar::joined(ui, segments)) {
        Some(2) => requests.cancel = true,
        Some(_) => requests.confirm = true,
        None => {}
    }
    let asked = prompt(task, &filled, marks, editor.doc(), &build.evaluated);
    ui.label(egui::RichText::new(asked).color(ui.visuals().warn_fg_color));
    if can_chain(task, &filled, editor.doc())
        && toolbar::clicked(&toolbar::joined(ui, [Segment::new("square_along_path", get!("prop.tool.chain"))])).is_some()
    {
        chain(task, marks, editor, &build.evaluated);
    }
}

/// Lit while its tool is waiting on picks; clicking it then puts it down.
fn tool_button(ui: &mut Ui, tool: Tool, active: Option<Task>, requests: &mut PropRequests, joins: Joins) -> egui::Response {
    let up = active == Some(Task::Make(tool));
    let button = toolbar::button(ui, tool.icon(), tool.name(), up, joins);
    if button.clicked() {
        choose_tool(tool, active, requests);
    }
    button
}

fn tool_family(ui: &mut Ui, id: &str, tools: &[Tool], active: Option<Task>, requests: &mut PropRequests) {
    let up = tools.iter().position(|tool| active == Some(Task::Make(*tool)));
    if let Some(index) = toolbar::split_button(ui, id, tools.len(), |index| (tools[index].icon(), tools[index].name()), up, Joins::NONE) {
        choose_tool(tools[index], active, requests);
    }
}

fn choose_tool(tool: Tool, active: Option<Task>, requests: &mut PropRequests) {
    let task = Task::Make(tool);
    match active == Some(task) {
        true => requests.cancel = true,
        false => requests.task = Some(task),
    }
}

fn frame_button(ui: &mut Ui, frame: &mut Option<bool>) {
    if toolbar::button(ui, "film_camera", get!("prop.menu.frame"), false, Joins::NONE).clicked() {
        *frame = Some(false);
    }
}

fn sketch_toolbar(
    ui: &mut Ui,
    editor: &mut PropEditor,
    evaluated: &crate::prop::feature::Evaluated,
    session: &mut SketchSession,
    frame: &mut Option<bool>,
) {
    let Some(id) = session.editing() else { return };
    if toolbar::button(ui, "check_mark", get!("prop.sketch.finish"), false, Joins::NONE).clicked() {
        session.leave();
        return;
    }
    let tools = [
        (SketchTool::Select, "cursor", "prop.sketch.select"),
        (SketchTool::Line, "diagonal_line", "prop.sketch.line"),
        (SketchTool::Arc, "arc_dots", "prop.sketch.arc"),
        (SketchTool::Circle, "circle_dot", "prop.sketch.circle"),
        (SketchTool::Bezier, "curve_handles", "prop.sketch.bezier"),
        (SketchTool::Nurbs, "curve_hull", "prop.sketch.nurbs"),
        (SketchTool::Erase, "eraser", "prop.sketch.erase"),
        (SketchTool::Use, "cube_to_line", "prop.sketch.use"),
        (SketchTool::Midpoint, "line_midpoint", "prop.sketch.midpoint"),
    ];
    let segments = tools.iter().map(|(tool, icon, key)| Segment::new(icon, get!(key)).selected(session.tool() == *tool));
    match toolbar::clicked(&toolbar::joined(ui, segments)).map(|index| tools[index].0) {
        Some(SketchTool::Midpoint) => session.midpoint(editor),
        Some(tool) => session.set_tool(tool),
        None => {}
    }
    if session.tool().open_ended() {
        let done = Segment::new("check_mark", get!("prop.tool.done")).enabled(session.can_finish_curve());
        if toolbar::clicked(&toolbar::joined(ui, [done])).is_some() {
            session.finish_curve(editor);
        }
    }
    if session.tool() == SketchTool::Use {
        let count = session.using().len();
        let copy = Segment::new("check_mark", get!("prop.sketch.use_picked", "count", count)).enabled(count > 0);
        if toolbar::clicked(&toolbar::joined(ui, [copy])).is_some() {
            session.use_picked(editor, evaluated);
        }
    }

    let lines: Vec<SketchId> = session
        .picks
        .iter()
        .filter_map(|pick| match pick {
            SketchPick::Line(id) => Some(*id),
            SketchPick::Point(_) => None,
        })
        .collect();
    let all_construction = sketch_of(editor.doc(), id).is_some_and(|sketch| {
        sketch.entities.iter().filter(|entity| lines.contains(&entity.id())).all(|entity| entity.construction())
    });
    let edits = [
        Segment::new("hammer", get!("prop.sketch.construction")).enabled(!lines.is_empty()),
        Segment::new("trash_can", get!("prop.sketch.delete")).enabled(!session.picks.is_empty()),
    ];
    match toolbar::clicked(&toolbar::joined(ui, edits)) {
        Some(0) => editor.edit(|doc| {
            if let Some(sketch) = sketch_of_mut(doc, id) {
                for line in &lines {
                    sketch.set_construction(*line, !all_construction);
                }
            }
        }),
        Some(_) => {
            let ids: Vec<SketchId> = session.picks.iter().map(|pick| pick.id()).collect();
            editor.edit(|doc| sketch_of_mut(doc, id).map(|sketch| sketch.remove(&ids)));
            session.picks.clear();
        }
        None => {}
    }
    frame_button(ui, frame);
}

/// A point's numbers are editable, which is how a corner is put somewhere exact.
fn sketch_inspector(ui: &mut Ui, editor: &mut PropEditor, session: &mut SketchSession, id: PropFeatureId) {
    let Some(sketch) = sketch_of(editor.doc(), id).cloned() else { return };
    let arrangement = session.arrangement(&sketch);
    section(ui, "drawing", get!("prop.inspector.sections.drawing"), |ui| {
        ui.label(get!("prop.inspector.drawing", "points", sketch.points.len(), "lines", sketch.entities.len()));
        ui.label(get!("prop.sketch.regions", "count", arrangement.regions.len()));
    });
    if !sketch.regions.is_empty() {
        let mut action = None;
        section(ui, "sketch_regions", get!("prop.inspector.sections.swept_regions"), |ui| {
            let ids: Vec<SketchId> = sketch.regions.iter().map(|region| region.id).collect();
            action = region_rows(ui, &sketch, arrangement, id, &ids, None);
        });
        if let Some(action) = action {
            apply_region_action(editor, action);
        }
    }
    if session.picks.is_empty() {
        return;
    }
    let mut moved: Option<SketchPoint> = None;
    let mut edited: Option<SketchEntity> = None;
    let mut dropped = None;
    section(ui, "sketch_picks", get!("prop.inspector.picked", "count", session.picks.len()), |ui| {
        for pick in &session.picks {
            ui.horizontal(|ui| {
                match *pick {
                    SketchPick::Point(point) => {
                        ui.label(get!("prop.sketch.point", "id", point));
                        if let Some(found) = sketch.points.iter().find(|found| found.id == point) {
                            let mut edited = found.clone();
                            let [x, y] = &mut edited.at;
                            let mut changed = crate::common::field_edit::number_edit(ui, x, &get!("prop.inspector.axis_x"), prop_meters());
                            changed |= crate::common::field_edit::number_edit(ui, y, &get!("prop.inspector.axis_y"), prop_meters());
                            if changed {
                                moved = Some(edited);
                            }
                        }
                    }
                    SketchPick::Line(line) => {
                        if let Some(entity) = sketch.entities.iter().find(|entity| entity.id() == line) {
                            if let Some(changed) = entity_row(ui, &sketch, entity) {
                                edited = Some(changed);
                            }
                        }
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(get!("prop.picks.remove")).clicked() {
                        dropped = Some(*pick);
                    }
                });
            });
        }
    });
    if let Some(point) = moved {
        editor.begin_gesture();
        if let Some(sketch) = sketch_of_mut(editor.doc_mut(), id) {
            sketch.set_point(point);
        }
    }
    if let Some(entity) = edited {
        editor.begin_gesture();
        if let Some(sketch) = sketch_of_mut(editor.doc_mut(), id)
            && let Some(slot) = sketch.entities.iter_mut().find(|slot| slot.id() == entity.id())
        {
            *slot = entity;
        }
    }
    if let Some(pick) = dropped {
        session.toggle(pick);
    }
}

/// A picked line or curve: its name and length, and what of it is a number
/// rather than a point. Returns the entity as edited, if it was.
fn entity_row(ui: &mut Ui, sketch: &Sketch, entity: &SketchEntity) -> Option<SketchEntity> {
    let id = entity.id();
    let label = match entity {
        SketchEntity::Line { .. } => get!("prop.sketch.line_label", "id", id),
        SketchEntity::Arc { .. } => get!("prop.sketch.arc_label", "id", id),
        SketchEntity::Circle { .. } => get!("prop.sketch.circle_label", "id", id),
        SketchEntity::Bezier { .. } => get!("prop.sketch.bezier_label", "id", id),
        SketchEntity::Nurbs { .. } => get!("prop.sketch.nurbs_label", "id", id),
    };
    let mut edited = entity.clone();
    let mut changed = false;
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label(label);
            if let Some(curve) = sketch.curve(id) {
                let length: f32 = curve.facets().windows(2).map(|f| f[0].distance(f[1])).sum();
                ui.label(format!("{length:.4} m"));
            }
        });
        match &mut edited {
            SketchEntity::Line { .. } | SketchEntity::Bezier { .. } => {}
            SketchEntity::Arc { clockwise, .. } => {
                changed |= ui.checkbox(clockwise, get!("prop.sketch.clockwise")).changed();
            }
            SketchEntity::Circle { radius, .. } => {
                changed |= crate::common::field_edit::number_edit(ui, radius, &get!("prop.inspector.radius"), prop_meters().range(MIN_EXTENT as f64..=f64::MAX));
            }
            SketchEntity::Nurbs { degree, points, weights, knots, .. } => {
                let most = points.len().saturating_sub(1).max(1) as u32;
                ui.horizontal(|ui| {
                    ui.label(get!("prop.sketch.degree"));
                    if ui.add(egui::Slider::new(degree, 1..=most)).changed() {
                        // A new degree needs a new count of knots.
                        *knots = clamped_knots(points.len(), *degree as usize);
                        changed = true;
                    }
                });
                ui.label(get!("prop.sketch.weights"));
                ui.horizontal_wrapped(|ui| {
                    for weight in weights.iter_mut() {
                        changed |= ui.add(egui::DragValue::new(weight).speed(0.01).range(0.01..=100.0)).changed();
                    }
                });
                ui.label(get!("prop.sketch.knots"));
                ui.horizontal_wrapped(|ui| {
                    for i in 0..knots.len() {
                        // Kept between its neighbors, so the knots never decrease.
                        let low = if i == 0 { f32::MIN } else { knots[i - 1] };
                        let high = if i + 1 == knots.len() { f32::MAX } else { knots[i + 1] };
                        let mut value = knots[i];
                        if ui.add(egui::DragValue::new(&mut value).speed(0.01)).changed() {
                            knots[i] = value.clamp(low, high);
                            changed = true;
                        }
                    }
                });
            }
        }
    });
    changed.then_some(edited)
}

/// The plane the picks make, unless they are one plane, which Use plane
/// would only offset. Shared by the toolbar's Plane and the Inspector's Use
/// plane, so they are offered together.
fn plane_making(editor: &PropEditor, build: &PropBuild) -> Option<Making> {
    if let [Pick::Plane(_)] = editor.picks() {
        return None;
    }
    Construct::Plane.making(editor.picks(), &build.evaluated.scope())
}

fn add_plane(editor: &mut PropEditor, making: &Making, evaluated: &crate::prop::feature::Evaluated) {
    let id = add_making(editor, making, evaluated);
    editor.select(id);
}

pub(crate) fn edit_availability(editor: &PropEditor) -> EditAvailability {
    EditAvailability {
        undo: editor.can_undo(),
        redo: editor.can_redo(),
        revert: editor.path.is_some() && editor.dirty,
    }
}

/// Answers both the Edit menu and its chords. Shared with the animation editor,
/// whose clips live in the same file.
pub(crate) fn handle_edit(action: Option<EditAction>, editor: &mut PropEditor) {
    match action {
        Some(EditAction::Undo) => editor.undo(),
        Some(EditAction::Redo) => editor.redo(),
        Some(EditAction::Revert) => revert_from_disk(editor),
        None => {}
    }
}

/// One undo step. `std::fs` is fine here because this is the authoring side;
/// the game reads props through `Assets`.
fn revert_from_disk(editor: &mut PropEditor) {
    let Some(path) = editor.path.clone() else { return };
    match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|text| {
        document::parse(&text).map_err(|e| e.to_string())
    }) {
        Ok(saved) => {
            info!("Reverted the prop to {path:?}");
            editor.revert_to(saved);
        }
        Err(e) => error!("Reverting to {}: {e}", path.display()),
    }
}

fn inspector(
    ui: &mut Ui,
    editor: &mut PropEditor,
    build: &PropBuild,
    plane: Option<Plane>,
    requests: &mut PropRequests,
    tool: Option<Task>,
) {
    let listed = editor.picks().len() > 1;
    if listed {
        selection_list(ui, editor, build, requests);
    }
    let making = plane.and(plane_making(editor, build));
    let offered = making.is_some();
    if let Some(making) = making {
        let use_plane = ui.button(get!("prop.picks.use_plane"));
        requests.preview_plane |= use_plane.hovered();
        if use_plane.clicked() {
            add_plane(editor, &making, &build.evaluated);
        }
    }
    if listed || offered {
        ui.separator();
    }
    match editor.primary().cloned() {
        // A re-pick clears the selection to take the pick; the feature stays
        // up, with its Pick button lit.
        None => match tool {
            Some(Task::Repick { feature, .. }) => feature_inspector(ui, editor, build, feature, requests, tool),
            _ => prop_overview(ui, editor, build),
        },
        Some(Pick::Body(body)) => feature_inspector(ui, editor, build, body.feature, requests, tool),
        Some(Pick::Plane(PlaneRef::Feature(id)) | Pick::DatumAxis(id) | Pick::DatumPoint(id)) => {
            feature_inspector(ui, editor, build, id, requests, tool)
        }
        Some(Pick::Plane(PlaneRef::Origin(which))) => origin_plane_inspector(ui, which),
        Some(pick @ (Pick::Axis(_) | Pick::SketchCurve { .. } | Pick::SketchPoint { .. } | Pick::Seam(_) | Pick::Junction(_))) => {
            line_inspector(ui, editor, build, &pick)
        }
        Some(Pick::Region { sketch, region }) => {
            section(ui, "element", get!("prop.inspector.sections.element"), |ui| {
                let label = pick_label(editor, build, &Pick::Region { sketch, region: region.clone() });
                ui.label(egui::RichText::new(label).strong());
                let area = build.evaluated.sketch(sketch).and_then(|placed| placed.arrangement.find(&region));
                if let Some(found) = area {
                    ui.horizontal(|ui| {
                        ui.label(get!("prop.inspector.area"));
                        ui.label(format!("{:.6} m²", found.area()));
                    });
                }
            });
            // A sweep picked beside the region can be re-pointed at it, whichever
            // was picked last.
            let sweeps: Vec<(PropFeatureId, String, Vec<SketchId>)> = editor
                .picks()
                .iter()
                .filter_map(|pick| pick.feature(&build.evaluated))
                .fold(Vec::new(), |mut ids: Vec<PropFeatureId>, id| {
                    // A body and one of its faces are one sweep picked twice.
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                    ids
                })
                .into_iter()
                .filter_map(|id| {
                    let feature = editor.doc().feature(id)?;
                    let (_, regions) = feature.op.sketch_regions().into_iter().find(|(on, _)| *on == sketch)?;
                    Some((id, feature.name.clone(), regions))
                })
                .collect();
            let mut action = None;
            for (id, name, regions) in sweeps {
                section(ui, &format!("sweep_regions_{id}"), name, |ui| {
                    action = action.take().or(sweep_regions(ui, editor, build, sketch, &regions));
                });
            }
            if let Some(action) = action {
                apply_region_action(editor, action);
            }
        }
        Some(Pick::Geom(reference)) => {
            element_inspector(ui, editor, build, &reference);
            // A face stands for its body, so the body's numbers follow.
            if let Some(body) = Pick::Geom(reference).body(&build.evaluated) {
                feature_inspector(ui, editor, build, body.feature, requests, tool);
            }
        }
    }
}

fn selection_list(ui: &mut Ui, editor: &PropEditor, build: &PropBuild, requests: &mut PropRequests) {
    ui.label(egui::RichText::new(get!("prop.inspector.picked", "count", editor.picks().len())).weak());
    let primary = editor.primary().cloned();
    egui::ScrollArea::vertical().id_salt("prop_picks").max_height(160.0).show(ui, |ui| {
        for pick in editor.picks() {
            let strong = Some(pick) == primary.as_ref();
            pick_row(ui, editor, build, pick, strong, requests);
        }
    });
}

/// A pick's name and an [x] that removes it, drawn red in the view while hovered.
fn pick_row(ui: &mut Ui, editor: &PropEditor, build: &PropBuild, pick: &Pick, strong: bool, requests: &mut PropRequests) {
    ui.horizontal(|ui| {
        let text = egui::RichText::new(pick_label(editor, build, pick));
        ui.label(match strong {
            true => text.strong(),
            false => text,
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let remove = ui.small_button(get!("prop.picks.remove"));
            if remove.hovered() {
                requests.doomed = Some(pick.clone());
            }
            if remove.clicked() {
                requests.unpick = Some(pick.clone());
            }
        });
    });
}

/// A section per slot, the current one outlined.
fn wizard_inspector(
    ui: &mut Ui,
    editor: &mut PropEditor,
    build: &PropBuild,
    requests: &mut PropRequests,
    task: Task,
    marks: &Marks,
) {
    let doc = editor.doc();
    let filled = fill(task, editor.picks(), marks, doc, &build.evaluated);
    let heading = match task {
        Task::Make(_) => task.name(doc),
        Task::Repick { feature, .. } => feature_name(editor, feature),
    };
    ui.label(egui::RichText::new(heading).heading());
    for section in sections(task, &filled, marks, doc, &build.evaluated) {
        let stroke = match section.current {
            true => ui.visuals().selection.stroke,
            // Drawn either way, so the sections do not shift as the outline moves.
            false => egui::Stroke::new(ui.visuals().selection.stroke.width, egui::Color32::TRANSPARENT),
        };
        // Registered under the contents, so the [x] buttons keep their clicks.
        let scope = egui::UiBuilder::new().id_salt(("wizard_section", section.step)).sense(egui::Sense::click());
        let area = ui
            .scope_builder(scope, |ui| {
                egui::Frame::group(ui.style()).stroke(stroke).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(egui::RichText::new(section.title).strong());
                    if section.picks.is_empty() {
                        ui.label(egui::RichText::new(get!("prop.tool.none_selected")).weak());
                    }
                    for pick in &section.picks {
                        match section.live {
                            true => pick_row(ui, editor, build, pick, false, requests),
                            false => {
                                ui.label(pick_label(editor, build, pick));
                            }
                        }
                    }
                });
            })
            .response;
        if area.double_clicked() && !section.current {
            requests.jump = Some(section.step);
        }
    }
}

fn feature_name(editor: &PropEditor, id: PropFeatureId) -> String {
    editor.doc().feature(id).map(|feature| feature.name.clone()).unwrap_or_else(|| get!("prop.inspector.missing", "id", id))
}

/// A body by its product name; see [`PropDoc::product_name`].
fn body_name(editor: &PropEditor, build: &PropBuild, body: BodyRef) -> String {
    editor.doc().product_name(body, &build.evaluated)
}

/// Elements are counted from one, as a person counts corners.
fn pick_label(editor: &PropEditor, build: &PropBuild, pick: &Pick) -> String {
    let name = |id: PropFeatureId| feature_name(editor, id);
    let reference = match pick {
        Pick::Body(body) => return body_name(editor, build, *body),
        Pick::Plane(PlaneRef::Feature(id)) | Pick::DatumAxis(id) | Pick::DatumPoint(id) => {
            return name(*id);
        }
        Pick::Plane(PlaneRef::Origin(which)) => return which.name(),
        Pick::Region { sketch, .. } => return get!("prop.picks.region", "sketch", name(*sketch)),
        Pick::SketchCurve { sketch, entity } => {
            let label = get!("prop.picks.sketch_line", "sketch", name(*sketch), "id", *entity);
            let curve = CurveRef::Sketch { sketch: *sketch, entity: *entity };
            return match curve.resolve(&build.evaluated.scope()) {
                Some(_) => label,
                None => get!("prop.picks.absent", "pick", label),
            };
        }
        Pick::SketchPoint { sketch, point } => {
            let label = get!("prop.picks.sketch_point", "sketch", name(*sketch), "id", *point);
            let at = PointRef::Sketch { sketch: *sketch, point: *point };
            return match at.resolve(&build.evaluated.scope()) {
                Some(_) => label,
                None => get!("prop.picks.absent", "pick", label),
            };
        }
        Pick::Axis(axis) => return axis_name(*axis),
        Pick::Seam(seam) => {
            let face = |face: &GeomRef| pick_label(editor, build, &Pick::Geom(face.clone()));
            let label = get!("prop.picks.seam", "a", face(&seam.faces[0]), "b", face(&seam.faces[1]), "index", seam.index + 1);
            return match build.evaluated.scope().seam(seam) {
                Some(_) => label,
                None => get!("prop.picks.absent", "pick", label),
            };
        }
        Pick::Junction(junction) => {
            let face = |face: &GeomRef| pick_label(editor, build, &Pick::Geom(face.clone()));
            let [a, b, c] = &junction.faces;
            let label = get!("prop.picks.junction", "a", face(a), "b", face(b), "c", face(c));
            return match build.evaluated.scope().junction(junction) {
                Some(_) => label,
                None => get!("prop.picks.absent", "pick", label),
            };
        }
        Pick::Geom(reference) => reference,
    };
    let source = reference.source.copies.iter().fold(name(reference.source.feature), |base, copy| {
        get!("prop.picks.copy", "base", base, "by", name(copy.by), "index", copy.index)
    });
    let label = match reference.element {
        Element::Point(index) => get!("prop.picks.point", "source", source, "index", index + 1),
        Element::Edge(index) => get!("prop.picks.edge", "source", source, "index", index + 1),
        Element::Face(index) => get!("prop.picks.face", "source", source, "index", index + 1),
    };
    match build.evaluated.locate(reference) {
        Some(_) => label,
        None => get!("prop.picks.absent", "pick", label),
    }
}

/// Read-only: an element is wherever its feature put it.
fn element_inspector(ui: &mut Ui, editor: &PropEditor, build: &PropBuild, reference: &GeomRef) {
    let triple = |v: Vec3| format!("{:.4}, {:.4}, {:.4} m", v.x, v.y, v.z);
    section(ui, "element", get!("prop.inspector.sections.element"), |ui| {
        ui.label(egui::RichText::new(pick_label(editor, build, &Pick::Geom(reference.clone()))).strong());
        if let Some(body) = build.evaluated.body_of(reference) {
            ui.horizontal(|ui| {
                ui.label(get!("prop.inspector.on_body"));
                ui.label(pick_label(editor, build, &Pick::Body(body)));
            });
        }
        match build.evaluated.locate(reference) {
            Some(Located::Point(p)) => {
                ui.horizontal(|ui| {
                    ui.label(get!("prop.inspector.position"));
                    ui.label(triple(p));
                });
            }
            Some(Located::Edge(a, b)) => {
                ui.horizontal(|ui| {
                    ui.label(get!("prop.inspector.from"));
                    ui.label(triple(a));
                });
                ui.horizontal(|ui| {
                    ui.label(get!("prop.inspector.to"));
                    ui.label(triple(b));
                });
                ui.horizontal(|ui| {
                    ui.label(get!("prop.inspector.length"));
                    ui.label(format!("{:.4} m", a.distance(b)));
                });
            }
            Some(Located::Face { normal, .. }) => {
                ui.horizontal(|ui| {
                    ui.label(get!("prop.inspector.normal"));
                    ui.label(format!("{:.4}, {:.4}, {:.4}", normal.x, normal.y, normal.z));
                });
            }
            None => {}
        }
    });
}

/// A sketch's point or curve, or an origin axis: read-only, like an element.
fn line_inspector(ui: &mut Ui, editor: &PropEditor, build: &PropBuild, pick: &Pick) {
    let triple = |v: Vec3| format!("{:.4}, {:.4}, {:.4}", v.x, v.y, v.z);
    section(ui, "element", get!("prop.inspector.sections.element"), |ui| {
        ui.label(egui::RichText::new(pick_label(editor, build, pick)).strong());
        let scope = build.evaluated.scope();
        if let Some(at) = pick.as_point().and_then(|point| point.resolve(&scope)) {
            ui.horizontal(|ui| {
                ui.label(get!("prop.inspector.position"));
                ui.label(format!("{} m", triple(at)));
            });
            return;
        }
        let Some(curve) = pick.as_curve().and_then(|curve| curve.resolve(&scope)) else { return };
        let Some((a, b)) = curve.line() else {
            ui.horizontal(|ui| {
                ui.label(get!("prop.inspector.length"));
                ui.label(format!("{:.4} m", curve.length()));
            });
            return;
        };
        ui.horizontal(|ui| {
            ui.label(get!("prop.inspector.direction"));
            ui.label(triple((b - a).normalize_or_zero()));
        });
        if let Pick::SketchCurve { .. } = pick {
            ui.horizontal(|ui| {
                ui.label(get!("prop.inspector.length"));
                ui.label(format!("{:.4} m", a.distance(b)));
            });
        }
    });
}

/// The field's name with Pick at the right, then each referent on a line of its own.
fn reference_row(
    ui: &mut Ui,
    label: String,
    shown: Vec<String>,
    feature: PropFeatureId,
    field: usize,
    tool: Option<Task>,
    requests: &mut PropRequests,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let task = Task::Repick { feature, field };
            let picking = tool == Some(task);
            if ui.selectable_label(picking, get!("prop.inspector.repick")).clicked() {
                match picking {
                    true => requests.cancel = true,
                    false => requests.task = Some(task),
                }
            }
        });
    });
    ui.indent(("reference_rows", feature, field), |ui| {
        if shown.is_empty() {
            ui.label(egui::RichText::new(get!("prop.tool.none_selected")).weak());
        }
        for referent in shown {
            ui.label(egui::RichText::new(referent).strong());
        }
    });
}

/// An origin plane is not a feature: nothing about it can be edited.
fn origin_plane_inspector(ui: &mut Ui, which: OriginPlane) {
    let plane = which.plane();
    let triple = |v: Vec3| format!("{:.4}, {:.4}, {:.4}", v.x, v.y, v.z);
    section(ui, "placement", get!("prop.inspector.sections.placement"), |ui| {
        ui.label(egui::RichText::new(which.name()).strong());
        ui.horizontal(|ui| {
            ui.label(get!("prop.inspector.normal"));
            ui.label(triple(*plane.normal));
        });
    });
}

/// Sections come in a fixed order so a number is in the same place on every
/// kind of feature. Section ids are per section, not per feature, so folding
/// one folds it everywhere.
fn feature_inspector(
    ui: &mut Ui,
    editor: &mut PropEditor,
    build: &PropBuild,
    selected: PropFeatureId,
    requests: &mut PropRequests,
    tool: Option<Task>,
) {
    if editor.doc().index_of(selected).is_none() {
        prop_overview(ui, editor, build);
        return;
    }
    // Drawn against a copy: calling `PropEditor::doc_mut` marks the document
    // changed, which would rebuild the viewport and mark it dirty every frame.
    let Some(mut edited) = editor.doc().feature(selected).cloned() else { return };
    // Every field picked in the viewport, labeled before the document is
    // borrowed: its label, what it names now, and its index for a re-pick.
    let region_label = |sketch: PropFeatureId, region: SketchId| {
        let label = build
            .evaluated
            .sketch(sketch)
            .and_then(|placed| placed.sketch.region(region))
            .map(|entry| entry.label.clone())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| get!("prop.sketch.region_label", "id", region));
        format!("{} {}", feature_name(editor, sketch), label)
    };
    let any_labels = |reference: &AnyRef| match (reference, Pick::of_any(reference)) {
        (AnyRef::Regions { sketch, entries }, _) => entries.iter().map(|region| region_label(*sketch, *region)).collect(),
        (AnyRef::Point(PointRef::Expression { base }), _) => vec![base.source().trim_start_matches('=').to_owned()],
        (_, Some(pick)) => vec![pick_label(editor, build, &pick)],
        (_, None) => vec![get!("prop.picks.origin")],
    };
    let profile_rows: Vec<(String, Vec<String>)> = match &edited.op {
        FeatureOp::Loft { profiles, .. } => profiles
            .iter()
            .map(|profile| {
                let start = match &profile.start {
                    Some(point) => any_labels(&AnyRef::Point(point.clone())),
                    None => vec![get!("prop.loft.nearest")],
                };
                (region_label(profile.sketch, profile.region), start)
            })
            .collect(),
        _ => vec![],
    };
    // What every field names now, one line per referent, by index; empty while unset.
    let shown: Vec<Vec<String>> =
        edited.op.fields().iter().map(|field| field.refs.iter().flat_map(any_labels).collect()).collect();
    let rows: Vec<(String, Vec<String>, usize)> = edited
        .op
        .fields()
        .iter()
        .enumerate()
        .filter(|(_, field)| field.picked)
        .map(|(index, field)| (get!(field.label), shown[index].clone(), index))
        .collect();
    let datum = build.evaluated.datum(PlaneRef::Feature(selected));
    let sketch_name = match &edited.op {
        FeatureOp::Extrude { profile, .. } | FeatureOp::Revolve { profile, .. } | FeatureOp::Sweep { profile, .. } => {
            profile.sketch().map(|sketch| feature_name(editor, sketch))
        }
        _ => None,
    };
    // Standing bodies this feature made, with their names, for the Product section.
    let products: Vec<(BodyRef, String)> = build
        .evaluated
        .bodies
        .iter()
        .map(|(body, _)| *body)
        .filter(|body| body.feature == selected)
        .map(|body| (body, editor.doc().product_name(body, &build.evaluated)))
        .collect();
    let mut renamed: Option<(BodyRef, String)> = None;
    let mut feature_renamed: Option<String> = None;
    let pivot = build.evaluated.pivots.iter().find(|(id, _)| *id == selected).map(|(_, at)| *at);
    let materials = materials_before(editor.doc(), selected);
    publish_material_choices(ui.ctx(), &materials);
    let feature = &mut edited;
    let mut region_action: Option<RegionAction> = None;

    let mut changed = false;
    egui::ScrollArea::vertical().show(ui, |ui| {
        section(ui, "feature", get!("prop.inspector.sections.feature"), |ui| {
            ui.horizontal(|ui| {
                ui.label(get!("prop.inspector.kind"));
                ui.label(feature.op.type_name());
            });
            ui.horizontal(|ui| {
                ui.label(get!("prop.inspector.name"));
                // Renamed when the field is left: renaming per keystroke would refuse a partial name
                // that another feature has.
                let draft_id = Id::new(("feature_name_draft", selected));
                let mut text = ui.data(|data| data.get_temp::<String>(draft_id)).unwrap_or_else(|| feature.name.clone());
                let field = ui.add(egui::TextEdit::singleline(&mut text).id_salt(("feature_name", selected)));
                if field.lost_focus() {
                    ui.data_mut(|data| data.remove::<String>(draft_id));
                    if !ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                        feature_renamed = Some(text);
                    }
                } else if field.has_focus() {
                    ui.data_mut(|data| data.insert_temp(draft_id, text));
                }
            });
            // Positive, unlike the tree's "Suppress": a menu item names an
            // action, a checkbox names a state.
            changed |= ui.checkbox(&mut feature.enabled, get!("prop.inspector.active")).changed();
        });
        if feature.op.makes_body() {
            section(ui, "product", get!("prop.inspector.sections.product"), |ui| {
                if products.is_empty() {
                    ui.label(egui::RichText::new(get!("prop.inspector.product_consumed")).weak());
                }
                for (body, name) in &products {
                    ui.horizontal(|ui| {
                        ui.label(get!("prop.inspector.name"));
                        // Typed into a draft, kept while the field has focus and
                        // given to the product when it is left.
                        let draft_id = Id::new(("product_name_draft", *body));
                        let mut text = ui.data(|data| data.get_temp::<String>(draft_id)).unwrap_or_else(|| name.clone());
                        let field = ui.add(egui::TextEdit::singleline(&mut text).id_salt(("product_name", *body)));
                        if field.lost_focus() {
                            ui.data_mut(|data| data.remove::<String>(draft_id));
                            // Escape puts the name back.
                            if !ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                                renamed = Some((*body, text));
                            }
                        } else if field.has_focus() {
                            ui.data_mut(|data| data.insert_temp(draft_id, text));
                        }
                    });
                }
            });
        }
        if !rows.is_empty() {
            section(ui, "references", get!("prop.inspector.sections.references"), |ui| {
                for (label, shown, index) in &rows {
                    reference_row(ui, label.clone(), shown.clone(), selected, *index, tool, requests);
                }
            });
        }

        let main = feature.op.main_axis();
        if let FeatureOp::Text { size, depth, placement, .. } | FeatureOp::Decal { size, depth, placement, .. } = &mut feature.op {
            section(ui, "placement", get!("prop.inspector.sections.placement"), |ui| {
                changed |= placement_ui(ui, placement, main);
                let [width, height] = size;
                for (label, value) in [(get!("editor.features.decal.width"), width), (get!("editor.features.decal.height"), height),
                                       (get!("editor.features.decal.depth"), depth)] {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        changed |= ui.add(egui::DragValue::new(value).speed(0.005).range(0.001..=1000.0).suffix(" m")).changed();
                    });
                }
            });
        }
        match &mut feature.op {
            FeatureOp::Text { text, font, ink, .. } => {
                use crate::prop::feature::Lettering;
                egui::ComboBox::from_label(get!("prop.features.typeface")).selected_text(font.name()).show_ui(ui, |ui| {
                    for face in [Lettering::Typewriter, Lettering::Slab] {
                        changed |= ui.selectable_value(font, face, face.name()).changed();
                    }
                });
                let mut source = text.source().to_owned();
                if ui.text_edit_multiline(&mut source).changed() {
                    text.set_source(source);
                    changed = true;
                }
                changed |= ui.color_edit_button_srgb(ink).changed();
            }
            FeatureOp::Decal { picture, .. } => {
                egui::ComboBox::from_label(get!("editor.features.decal.picture")).selected_text(&*picture).show_ui(ui, |ui| {
                    for name in crate::editor::decal::pictures_on_disk() {
                        changed |= ui.selectable_value(picture, name.clone(), name).changed();
                    }
                });
                changed |= ui.text_edit_singleline(picture).changed();
            }
            FeatureOp::Collider { roles, hurt_per_second, shape, placement } => {
                section(ui, "shape", get!("prop.inspector.sections.shape"), |ui| {
                    changed |= collider_shape_ui(ui, shape);
                });
                section(ui, "placement", get!("prop.inspector.sections.placement"), |ui| {
                    changed |= placement_ui(ui, placement, main);
                });
                section(ui, "roles", get!("prop.inspector.sections.roles"), |ui| {
                    for role in ColliderRole::ALL {
                        let mut playing = roles.contains(&role);
                        if ui.checkbox(&mut playing, role.name()).changed() {
                            changed = true;
                            match playing {
                                true => roles.insert(role),
                                false => roles.remove(&role),
                            };
                        }
                        if role == ColliderRole::Hurts && playing {
                            ui.horizontal(|ui| {
                                ui.add_space(ui.spacing().indent);
                                ui.label(get!("prop.collider.hurt_per_second"));
                                changed |= ui
                                    .add(egui::DragValue::new(hurt_per_second).range(1..=1000).speed(1))
                                    .changed();
                            });
                        }
                    }
                });
            }
            FeatureOp::Primitive { shape, placement, surface } => {
                section(ui, "shape", get!("prop.inspector.sections.shape"), |ui| {
                    changed |= shape_ui(ui, shape);
                });
                section(ui, "placement", get!("prop.inspector.sections.placement"), |ui| {
                    changed |= placement_ui(ui, placement, main);
                });
                section(ui, "material", get!("prop.inspector.sections.material"), |ui| {
                    changed |= surface_ui(ui, surface, &materials);
                });
            }
            FeatureOp::Sweep { profile, orient, twist, scale, op, targets, surface, .. } => {
                if let ProfileSource::Regions { sketch, regions } = profile {
                    section(ui, "drawing", get!("prop.inspector.sections.drawing"), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(get!("prop.inspector.sketch"));
                            ui.label(sketch_name.clone().unwrap_or_default());
                        });
                        region_action = sweep_regions(ui, editor, build, *sketch, regions);
                    });
                }
                section(ui, "extent", get!("prop.inspector.sections.extent"), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(get!("prop.sweep.orient"));
                        for candidate in Orient::ALL {
                            changed |= ui.selectable_value(orient, candidate, candidate.name()).changed();
                        }
                    });
                    changed |= crate::common::field_edit::number_edit(ui, twist, &get!("prop.sweep.twist"), Look::degrees());
                    changed |= crate::common::field_edit::number_edit(ui, scale, &get!("prop.sweep.scale"), Look::default().suffix(get!("editor.units.times")).range(0.01..=f64::MAX));
                });
                section(ui, "result", get!("prop.inspector.sections.result"), |ui| {
                    changed |= sweep_op_ui(ui, op, targets, selected, 2, requests);
                });
                section(ui, "material", get!("prop.inspector.sections.material"), |ui| {
                    changed |= surface_ui(ui, surface, &materials);
                });
            }
            FeatureOp::Loft { closed, op, targets, profiles, surface } => {
                section(ui, "profiles", get!("prop.inspector.sections.profiles"), |ui| {
                    for (index, ((name, start), profile)) in profile_rows.iter().zip(profiles.iter_mut()).enumerate() {
                        ui.label(egui::RichText::new(format!("{}. {name}", index + 1)).strong());
                        ui.indent(("loft_profile", index), |ui| {
                            reference_row(ui, get!("prop.loft.start"), start.clone(), selected, index + 1, tool, requests);
                            if profile.start.is_some() && ui.small_button(get!("prop.loft.clear_start")).clicked() {
                                profile.start = None;
                                changed = true;
                            }
                        });
                    }
                    changed |= ui.checkbox(closed, get!("prop.loft.closed")).changed();
                });
                section(ui, "result", get!("prop.inspector.sections.result"), |ui| {
                    changed |= sweep_op_ui(ui, op, targets, selected, profiles.len() + 1, requests);
                });
                section(ui, "material", get!("prop.inspector.sections.material"), |ui| {
                    changed |= surface_ui(ui, surface, &materials);
                });
            }
            FeatureOp::Extrude { profile, taper, op, targets, end, other, direction, surface } => {
                if let ProfileSource::Regions { sketch, regions } = profile {
                    section(ui, "drawing", get!("prop.inspector.sections.drawing"), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(get!("prop.inspector.sketch"));
                            ui.label(sketch_name.clone().unwrap_or_default());
                        });
                        region_action = sweep_regions(ui, editor, build, *sketch, regions);
                    });
                }
                section(ui, "extent", get!("prop.inspector.sections.extent"), |ui| {
                    let along = match direction {
                        Some(_) => shown[1].clone(),
                        None => vec![get!("prop.extrude.normal")],
                    };
                    reference_row(ui, get!("prop.inspector.direction"), along, selected, 1, tool, requests);
                    if direction.is_some() && ui.small_button(get!("prop.extrude.clear")).clicked() {
                        *direction = None;
                        changed = true;
                    }
                    ui.separator();
                    ui.label(get!("prop.extrude.side"));
                    changed |= end_ui(ui, end, &shown[2], selected, 2, tool, requests);
                    let mut both = other.is_some();
                    if ui.checkbox(&mut both, get!("prop.extrude.other_side")).changed() {
                        // A copied up-to or through-all would end where the
                        // first side does, leaving nothing between.
                        let start = match end {
                            End::Distance { .. } => end.clone(),
                            End::UpTo { .. } | End::ThroughAll => End::Distance { distance: crate::common::field::Field::of(&End::DEFAULT_DISTANCE) },
                        };
                        *other = both.then_some(start);
                        changed = true;
                    }
                    if let Some(other) = other {
                        changed |= end_ui(ui, other, &shown[3], selected, 3, tool, requests);
                    }
                    ui.separator();
                    changed |= crate::common::field_edit::number_edit(ui, taper, &get!("prop.extrude.taper"), Look::degrees().range(-80.0..=80.0));
                });
                section(ui, "result", get!("prop.inspector.sections.result"), |ui| {
                    changed |= sweep_op_ui(ui, op, targets, selected, 4, requests);
                });
                section(ui, "material", get!("prop.inspector.sections.material"), |ui| {
                    changed |= surface_ui(ui, surface, &materials);
                });
            }
            FeatureOp::Revolve { profile, degrees, steps, symmetric, op, targets, surface, .. } => {
                if let ProfileSource::Regions { sketch, regions } = profile {
                    section(ui, "drawing", get!("prop.inspector.sections.drawing"), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(get!("prop.inspector.sketch"));
                            ui.label(sketch_name.clone().unwrap_or_default());
                        });
                        region_action = sweep_regions(ui, editor, build, *sketch, regions);
                    });
                }
                section(ui, "extent", get!("prop.inspector.sections.extent"), |ui| {
                    changed |= crate::common::field_edit::number_edit(ui, degrees, &get!("prop.inspector.degrees"), Look::degrees());
                    let range = MIN_SIDES as f64..=MAX_REVOLVE_STEPS as f64;
                    changed |= crate::common::field_edit::number_edit(ui, steps, &get!("prop.inspector.steps"), Look::default().range(range));
                    changed |= ui.checkbox(symmetric, get!("prop.inspector.symmetric")).changed();
                });
                section(ui, "result", get!("prop.inspector.sections.result"), |ui| {
                    changed |= sweep_op_ui(ui, op, targets, selected, 2, requests);
                });
                section(ui, "material", get!("prop.inspector.sections.material"), |ui| {
                    changed |= surface_ui(ui, surface, &materials);
                });
            }
            boolean @ (FeatureOp::Union { .. } | FeatureOp::Subtract { .. } | FeatureOp::Intersect { .. }) => {
                section(ui, "operands", get!("prop.inspector.sections.operands"), |ui| {
                    if let FeatureOp::Union { keep_tools, .. } | FeatureOp::Subtract { keep_tools, .. } | FeatureOp::Intersect { keep_tools, .. } =
                        boolean
                    {
                        changed |= ui.checkbox(keep_tools, get!("prop.inspector.keep_tools")).changed();
                    }
                    let mut op = match boolean {
                        FeatureOp::Union { .. } => BooleanOp::Union,
                        FeatureOp::Subtract { .. } => BooleanOp::Subtract,
                        _ => BooleanOp::Intersect,
                    };
                    ui.horizontal(|ui| {
                        ui.label(get!("prop.inspector.operation"));
                        for candidate in BooleanOp::ALL {
                            if ui.selectable_value(&mut op, candidate, candidate.name()).changed() {
                                *boolean = reshaped(boolean, candidate);
                                changed = true;
                            }
                        }
                    });
                });
            }
            FeatureOp::Mirror { offset, keep_original, .. } => {
                section(ui, "mirror", get!("prop.inspector.sections.mirror"), |ui| {
                    changed |= crate::common::field_edit::number_edit(ui, offset, &get!("prop.inspector.offset"), prop_meters());
                    changed |= ui
                        .checkbox(keep_original, get!("prop.inspector.keep_original"))
                        .changed();
                });
            }
            FeatureOp::Transform { keep_original, by, .. } => {
                section(ui, "transform", get!("prop.inspector.sections.transform"), |ui| {
                    changed |= crate::common::field_edit::parts_edit(ui, &mut by.origin, &get!("prop.transform.offset"), &xyz(), prop_meters());
                    changed |= crate::common::field_edit::parts_edit(ui, &mut by.rotation, &get!("prop.transform.rotation"), &xyz(), Look::degrees());
                    if let Some(pivot) = pivot {
                        ui.horizontal(|ui| {
                            ui.label(get!("prop.transform.pivot"));
                            ui.label(format!("{:.4}, {:.4}, {:.4} m", pivot.x, pivot.y, pivot.z));
                        });
                    }
                    changed |= ui.checkbox(keep_original, get!("prop.inspector.keep_original")).changed();
                });
            }
            FeatureOp::Rotate { keep_original, degrees, .. } => {
                section(ui, "rotate", get!("prop.inspector.sections.rotate"), |ui| {
                    changed |= crate::common::field_edit::number_edit(ui, degrees, &get!("prop.inspector.degrees"), Look::degrees());
                    changed |= ui.checkbox(keep_original, get!("prop.inspector.keep_original")).changed();
                });
            }
            FeatureOp::Variables { next_row, rows } => {
                let shown = build.evaluated.rows.iter().find(|(id, _)| *id == selected).map_or(&[][..], |(_, shown)| shown);
                section(ui, "variables", get!("prop.inspector.sections.variables"), |ui| {
                    changed |= crate::editor::variables::rows_ui(ui, rows, next_row, shown, true);
                });
            }
            FeatureOp::Material { surface } => {
                section(ui, "material", get!("prop.inspector.sections.material"), |ui| {
                    changed |= finish_ui(ui, surface);
                    changed |= texture_ui(ui, surface);
                });
            }
            FeatureOp::Paint { surface, .. } => {
                section(ui, "material", get!("prop.inspector.sections.material"), |ui| {
                    changed |= surface_ui(ui, surface, &materials);
                });
            }
            FeatureOp::Pattern { count, along, .. } => {
                section(ui, "pattern", get!("prop.inspector.sections.pattern"), |ui| {
                    changed |= pattern_ui(ui, count, along);
                });
            }
            FeatureOp::Sketch { sketch, .. } => {
                section(ui, "drawing", get!("prop.inspector.sections.drawing"), |ui| {
                    ui.label(get!(
                        "prop.inspector.drawing",
                        "points",
                        sketch.points.len(),
                        "lines",
                        sketch.entities.len()
                    ));
                });
            }
            FeatureOp::Plane { def } => {
                section(ui, "through", get!("prop.inspector.sections.through"), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(get!("prop.inspector.made"));
                        ui.label(plane_def_name(def));
                    });
                    match def {
                        PlaneDef::Offset { distance, .. } => {
                            changed |= crate::common::field_edit::number_edit(ui, distance, &get!("prop.inspector.distance"), prop_meters());
                        }
                        PlaneDef::Angle { degrees, .. } => {
                            changed |= crate::common::field_edit::number_edit(ui, degrees, &get!("prop.inspector.angle"), Look::degrees());
                        }
                        PlaneDef::Through { .. } | PlaneDef::Midplane { .. } => {}
                    }
                });
                if let Some(datum) = datum {
                    let triple = |v: Vec3| format!("{:.4}, {:.4}, {:.4}", v.x, v.y, v.z);
                    section(ui, "placement", get!("prop.inspector.sections.placement"), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(get!("prop.inspector.origin"));
                            ui.label(triple(datum.plane.origin));
                        });
                        ui.horizontal(|ui| {
                            ui.label(get!("prop.inspector.normal"));
                            ui.label(triple(*datum.plane.normal));
                        });
                    });
                }
            }
            // Its only field, the targets, is drawn as Pick rows above.
            FeatureOp::Delete { .. } => {}
            FeatureOp::Axis { .. } | FeatureOp::Point { .. } => {
                let triple = |v: Vec3| format!("{:.4}, {:.4}, {:.4}", v.x, v.y, v.z);
                section(ui, "placement", get!("prop.inspector.sections.placement"), |ui| {
                    if let Some(axis) = build.evaluated.axes.iter().find(|axis| axis.id == selected) {
                        ui.horizontal(|ui| {
                            ui.label(get!("prop.inspector.origin"));
                            ui.label(triple(axis.a));
                        });
                        ui.horizontal(|ui| {
                            ui.label(get!("prop.inspector.direction"));
                            ui.label(triple((axis.b - axis.a).normalize_or_zero()));
                        });
                    }
                    if let Some(point) = build.evaluated.points.iter().find(|point| point.id == selected) {
                        ui.horizontal(|ui| {
                            ui.label(get!("prop.inspector.position"));
                            ui.label(triple(point.at));
                        });
                    }
                });
            }
        }
    });

    if changed {
        editor.begin_gesture();
        if let Some(slot) = editor.doc_mut().feature_mut(selected) {
            *slot = edited;
        }
    }
    if let Some(name) = feature_renamed {
        editor.edit(|doc| {
            doc.rename(selected, &name);
        });
    }
    if let Some(action) = region_action {
        apply_region_action(editor, action);
    }
    if let Some((body, name)) = renamed {
        editor.edit(|doc| doc.name_product(body, &name, &build.evaluated));
    }
}

/// A change to one of a sketch's region entries, which every sweep naming it
/// sees.
enum RegionAction {
    Repoint { sketch: PropFeatureId, region: SketchId, to: Region },
    Relabel { sketch: PropFeatureId, region: SketchId, label: String },
}

fn apply_region_action(editor: &mut PropEditor, action: RegionAction) {
    match action {
        RegionAction::Repoint { sketch, region, to } => {
            editor.edit(|doc| sketch_of_mut(doc, sketch).map(|drawn| drawn.repoint_region(region, &to)));
        }
        // Through a gesture, so typing a label is one undo step.
        RegionAction::Relabel { sketch, region, label } => {
            editor.begin_gesture();
            if let Some(entry) = sketch_of_mut(editor.doc_mut(), sketch)
                .and_then(|drawn| drawn.regions.iter_mut().find(|entry| entry.id == region))
            {
                entry.label = label;
            }
        }
    }
}

/// `drawn` and `arrangement` are whichever the caller is showing (the build
/// for a sweep, the document while the sketch is open), so the list agrees
/// with the hatching drawn beside it.
fn region_rows(
    ui: &mut Ui,
    drawn: &Sketch,
    arrangement: &Arrangement,
    sketch: PropFeatureId,
    regions: &[SketchId],
    picked: Option<&Region>,
) -> Option<RegionAction> {
    let mut action = None;
    for &id in regions {
        let Some(entry) = drawn.region(id) else { continue };
        let found = arrangement.resolve(&entry.name(), Vec2::from_array(entry.hint));
        ui.horizontal(|ui| {
            let mut label = entry.label.clone();
            let hint = get!("prop.sketch.region_label", "id", id);
            if ui.add(egui::TextEdit::singleline(&mut label).hint_text(hint).desired_width(120.0)).changed() {
                action = Some(RegionAction::Relabel { sketch, region: id, label });
            }
            if found.is_none() {
                ui.colored_label(ui.visuals().warn_fg_color, get!("prop.region.missing"));
            }
            if let Some(to) = picked.filter(|to| to.name.bounds != entry.bounds) {
                if ui.small_button(get!("prop.region.use_picked")).clicked() {
                    action = Some(RegionAction::Repoint { sketch, region: id, to: to.clone() });
                }
            }
            // Offered, never taken: after a merge the region at the old spot
            // is bigger than the one that was meant.
            let there = found.is_none().then(|| arrangement.region_at(Vec2::from_array(entry.hint))).flatten();
            if let Some(to) = there {
                if ui.small_button(get!("prop.region.use_here")).clicked() {
                    action = Some(RegionAction::Repoint { sketch, region: id, to: to.clone() });
                }
            }
        });
    }
    action
}

/// A row can be re-pointed at the one region picked on the same sketch.
fn sweep_regions(
    ui: &mut Ui,
    editor: &PropEditor,
    build: &PropBuild,
    sketch: PropFeatureId,
    regions: &[SketchId],
) -> Option<RegionAction> {
    ui.label(get!("prop.inspector.regions", "count", regions.len()));
    let picked: Vec<&Region> = editor
        .picks()
        .iter()
        .filter_map(|pick| match pick {
            Pick::Region { sketch: on, region } if *on == sketch => {
                build.evaluated.sketch(sketch)?.arrangement.find(region)
            }
            _ => None,
        })
        .collect();
    let placed = build.evaluated.sketch(sketch)?;
    region_rows(ui, &placed.sketch, &placed.arrangement, sketch, regions, match picked[..] {
        [one] => Some(one),
        _ => None,
    })
}

fn section(ui: &mut Ui, id: &str, title: String, body: impl FnOnce(&mut Ui)) {
    egui::CollapsingHeader::new(egui::RichText::new(title).strong())
        .id_salt(("prop_section", id))
        .default_open(true)
        .show(ui, body);
}

fn prop_overview(ui: &mut Ui, editor: &mut PropEditor, build: &PropBuild) {
    let mut name_key = editor.doc().name_key.clone();
    let mut changed = false;

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.label(egui::RichText::new(get!("prop.inspector.nothing")).weak());
        section(ui, "prop", get!("prop.inspector.sections.prop"), |ui| {
            ui.horizontal(|ui| {
                ui.label(get!("prop.inspector.name_key"));
                changed |= ui.text_edit_singleline(&mut name_key).changed();
            });
            // Resolved, so a mistyped key shows as `<key>` here.
            ui.horizontal(|ui| {
                ui.label(get!("prop.inspector.shown_as"));
                ui.label(egui::RichText::new(get!(name_key)).italics());
            });
            ui.horizontal(|ui| {
                ui.label(get!("prop.inspector.file"));
                ui.label(editor.saved_name().map(str::to_owned).unwrap_or_else(|| get!("prop.untitled")));
            });
        });
        archetype_sections(ui, editor);
        section(ui, "size", get!("prop.inspector.sections.size"), |ui| {
            if let Some((min, max)) = build.bounds() {
                let size = max - min;
                ui.label(format!("{:.3} × {:.3} × {:.3} m", size.x, size.y, size.z));
            }
            ui.label(get!("prop.stats.features", "count", editor.doc().features.len()));
            ui.label(get!("prop.stats.bodies", "count", build.evaluated.bodies.len()));
            ui.label(get!("prop.stats.triangles", "count", build.triangle_count()));
        });
    });

    if changed {
        editor.begin_gesture();
        editor.doc_mut().name_key = name_key;
    }
}

/// Shows only the sections the archetype reads; the others stay in the file.
fn archetype_sections(ui: &mut Ui, editor: &mut PropEditor) {
    section(ui, "archetype", get!("prop.inspector.sections.archetype"), |ui| {
        let mut archetype = editor.doc().archetype;
        egui::ComboBox::from_id_salt("prop_archetype")
            .selected_text(archetype.name())
            .show_ui(ui, |ui| {
                for candidate in Archetype::ALL {
                    ui.selectable_value(&mut archetype, candidate, candidate.name());
                }
            });
        if archetype != editor.doc().archetype {
            editor.edit(|doc| doc.archetype = archetype);
        }
    });

    let archetype = editor.doc().archetype;
    if archetype == Archetype::Breakable {
        section(ui, "breakable", get!("prop.inspector.sections.breakable"), |ui| {
            let mut health = editor.doc().breakable.health;
            let changed = ui
                .horizontal(|ui| {
                    ui.label(get!("prop.breakable.health"));
                    ui.add(egui::DragValue::new(&mut health).speed(1.0).range(1..=100_000)).changed()
                })
                .inner;
            if changed {
                editor.begin_gesture();
                editor.doc_mut().breakable.health = health;
            }
        });
    }
    if archetype == Archetype::Pickup {
        section(ui, "pickup", get!("prop.inspector.sections.pickup"), |ui| pickup_ui(ui, editor));
    }
}

fn pickup_ui(ui: &mut Ui, editor: &mut PropEditor) {
    let mut pickup = editor.doc().pickup;
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(get!("prop.inspector.kind"));
        egui::ComboBox::from_id_salt("prop_pickup_kind")
            .selected_text(pickup.kind.name())
            .show_ui(ui, |ui| {
                for kind in PickupKind::ALL {
                    changed |= ui.selectable_value(&mut pickup.kind, kind, kind.name()).changed();
                }
            });
    });
    ui.horizontal(|ui| {
        ui.label(get!("prop.pickup.style"));
        egui::ComboBox::from_id_salt("prop_pickup_style")
            .selected_text(pickup.style.name())
            .show_ui(ui, |ui| {
                for style in PickupStyle::ALL {
                    changed |= ui.selectable_value(&mut pickup.style, style, style.name()).changed();
                }
            });
    });
    let mut percent = pickup.amount * 100.0;
    // Written back only when dragged: through `* 100 / 100` an `f32` need not
    // come back as itself, and the file would gain digits nobody typed.
    if ui
        .horizontal(|ui| {
            ui.label(get!("prop.pickup.amount"));
            ui.add(egui::DragValue::new(&mut percent).speed(1.0).range(0.0..=100.0).suffix("%"))
                .changed()
        })
        .inner
    {
        pickup.amount = percent / 100.0;
        changed = true;
    }
    changed |= ui
        .horizontal(|ui| {
            ui.label(get!("prop.pickup.respawn"));
            ui.add(egui::DragValue::new(&mut pickup.respawn).speed(0.1).range(0.0..=600.0).suffix("s"))
                .changed()
        })
        .inner;
    if matches!(pickup.kind, PickupKind::Armor | PickupKind::Flag) {
        ui.label(egui::RichText::new(get!("prop.pickup.unbuilt")).weak());
    }
    if changed {
        editor.begin_gesture();
        editor.doc_mut().pickup = pickup;
    }
}

/// Adding and removing are whole steps; dragging a number is a gesture.
/// Parts are the bodies standing at the end of the feature list.
fn bones_ui(ui: &mut Ui, editor: &mut PropEditor, build: &PropBuild) {
    let mut bones = editor.doc().bones.clone();
    let mut changed = false;
    let mut renamed: Option<(String, String)> = None;
    let mut remove = None;
    let bodies: Vec<(BodyRef, String)> =
        build.evaluated.bodies.iter().map(|(body, _)| (*body, body_name(editor, build, *body))).collect();
    // Ticked for the bone a body rides on, which may come through a feature it ate.
    let riding = crate::prop::rig::bone_of_each_body(editor.shown(), &bones, &build.evaluated);
    let lineages: Vec<Vec<PropFeatureId>> =
        bodies.iter().map(|(body, _)| crate::prop::rig::lineage(body.feature, editor.shown())).collect();

    egui::ScrollArea::vertical().show(ui, |ui| {
        for index in 0..bones.len() {
            let others_named = |name: &str, names: &[String]| {
                names.iter().enumerate().any(|(other, named)| other != index && named == name)
            };
            let taken: Vec<String> = bones.iter().map(|bone| bone.name.clone()).collect();
            let earlier: Vec<String> = bones[..index].iter().map(|bone| bone.name.clone()).collect();
            let bone = &mut bones[index];
            ui.push_id(("prop_bone", index), |ui| {
                ui.horizontal(|ui| {
                    ui.label(get!("prop.inspector.name"));
                    // Carried on leaving the field, from the name on entering it, so a name typed
                    // past another bone's takes none of its tracks.
                    let response = ui.text_edit_singleline(&mut bone.name);
                    let started = ui.id().with("name_when_entered");
                    if response.gained_focus() {
                        let was = taken[index].clone();
                        ui.data_mut(|data| data.insert_temp(started, was));
                    }
                    changed |= response.changed();
                    if response.lost_focus()
                        && let Some(was) = ui.data_mut(|data| data.remove_temp::<String>(started))
                        && was != bone.name
                        && !others_named(&was, &taken)
                        && !others_named(&bone.name, &taken)
                    {
                        changed = true;
                        renamed = Some((was, bone.name.clone()));
                    }
                    if ui.button(get!("prop.inspector.remove_point")).on_hover_text(get!("prop.bones.remove")).clicked() {
                        remove = Some(index);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(get!("prop.bones.parent"));
                    let shown = bone.parent.clone().unwrap_or_else(|| get!("prop.bones.no_parent"));
                    egui::ComboBox::from_id_salt("parent").selected_text(shown).show_ui(ui, |ui| {
                        changed |= ui.selectable_value(&mut bone.parent, None, get!("prop.bones.no_parent")).changed();
                        for name in &earlier {
                            changed |= ui.selectable_value(&mut bone.parent, Some(name.clone()), name).changed();
                        }
                    });
                });
                changed |= vec3_ui(ui, get!("prop.bones.pivot"), &mut bone.pivot, 0.001, "m");
                changed |= ui.checkbox(&mut bone.round, get!("prop.bones.round")).changed();
                ui.horizontal(|ui| {
                    let mut spins = bone.spins.is_some();
                    if ui.checkbox(&mut spins, get!("prop.bones.spins")).changed() {
                        bone.spins = spins.then_some(DEFAULT_SPIN_RATE);
                        changed = true;
                    }
                    if let Some(rate) = bone.spins.as_mut() {
                        changed |= ui
                            .add(egui::DragValue::new(rate).speed(0.1).suffix(get!("prop.bones.turns_per_second")))
                            .changed();
                    }
                });
                ui.label(get!("prop.bones.parts"));
                for (body, (id, name)) in bodies.iter().enumerate() {
                    let mut bound = riding[body] == Some(index);
                    if ui.checkbox(&mut bound, name).changed() {
                        changed = true;
                        match bound {
                            true => bone.parts.push(id.feature),
                            // Whichever binding reached it.
                            false => bone.parts.retain(|part| !lineages[body].contains(part)),
                        }
                    }
                }
                // Bindings that reach no body: kept, since a later edit may bring the body back.
                let gone: Vec<PropFeatureId> = bone
                    .parts
                    .iter()
                    .copied()
                    .filter(|part| !lineages.iter().any(|lineage| lineage.contains(part)))
                    .collect();
                for part in gone {
                    let name = editor.doc().feature(part).map_or_else(|| part.to_string(), |f| f.name.clone());
                    let mut bound = true;
                    if ui.checkbox(&mut bound, egui::RichText::new(name).weak()).changed() {
                        changed = true;
                        bone.parts.retain(|kept| *kept != part);
                    }
                }
                ui.separator();
            });
        }

        for problem in crate::prop::rig::problems(&bones) {
            ui.label(
                egui::RichText::new(format!("{} {problem}", get!("prop.problems.marker")))
                    .color(egui::Color32::from_rgb(230, 130, 80)),
            );
        }

        if ui.button(get!("prop.bones.add")).clicked() {
            let picked: Vec<BodyRef> =
                editor.picks().iter().filter_map(|pick| pick.body(&build.evaluated)).collect();
            let pivot = build.evaluated.bounds_of_bodies(&picked).map_or(Vec3::ZERO, |(min, max)| (min + max) / 2.0);
            let name = (1..)
                .map(|n| get!("prop.bones.default_name", "number", n))
                .find(|name| !bones.iter().any(|bone| &bone.name == name))
                .unwrap_or_default();
            editor.edit(|doc| {
                let parts = picked.iter().map(|body| body.feature).collect();
                doc.bones.push(crate::prop::rig::PropBone { parts, ..crate::prop::rig::PropBone::new(name, pivot) })
            });
            changed = false;
            remove = None;
        }
    });

    if let Some(index) = remove {
        editor.edit(|doc| {
            let gone = doc.bones.remove(index).name;
            for bone in &mut doc.bones {
                if bone.parent.as_deref() == Some(gone.as_str()) {
                    bone.parent = None;
                }
            }
            if let Some(muzzle) = doc.muzzle.as_mut()
                && muzzle.bone.as_deref() == Some(gone.as_str())
            {
                muzzle.bone = None;
            }
        });
        return;
    }
    if changed {
        editor.begin_gesture();
        let doc = editor.doc_mut();
        if let Some((was, now)) = renamed {
            for bone in &mut bones {
                if bone.parent.as_deref() == Some(was.as_str()) {
                    bone.parent = Some(now.clone());
                }
            }
            if let Some(muzzle) = doc.muzzle.as_mut()
                && muzzle.bone.as_deref() == Some(was.as_str())
            {
                muzzle.bone = Some(now.clone());
            }
            for clip in doc.animations.clips.values_mut() {
                for track in &mut clip.tracks {
                    if let crate::common::skeleton::clip::Channel::PropBone { bone, .. }
                    | crate::common::skeleton::clip::Channel::PropBoneOffset { bone, .. } = &mut track.channel
                        && *bone == was
                    {
                        *bone = now.clone();
                    }
                }
            }
        }
        doc.bones = bones;
    }
}

/// The override checkbox edits the entry for the class standing in the viewport.
fn hat_fit(ui: &mut Ui, editor: &mut PropEditor, figure: ScaleFigure) {
    let base = editor.doc().hat.clone();
    let mut edited = base.for_class(figure.0);
    let mut changed = false;

    egui::ScrollArea::vertical().show(ui, |ui| {
        if let Some(class) = figure.0
            && let Some(per_class) = override_toggle(ui, "hat_class", class, &base.per_class)
        {
            editor.edit(|doc| doc.hat.per_class = per_class);
        }
        section(ui, "hat_fit", get!("prop.hat.on_the_head"), |ui| {
            changed |= vec3_ui(ui, get!("prop.inspector.offset"), &mut edited.offset, 0.001, "m");
            changed |= degrees_ui(ui, get!("prop.inspector.rotation"), &mut edited.rotation);
            changed |= drag(ui, get!("prop.hat.scale"), &mut edited.scale, 0.005, "×");
        });
    });

    if changed {
        editor.begin_gesture();
        editor.doc_mut().hat = base.applied(figure.0, &edited);
    }
}

/// Written only on a difference: a changed `ScaleFigure` rebuilds the rig.
fn figure_for_the_model(editor: &PropEditor, figure: &mut ResMut<ScaleFigure>) {
    let wanted = crate::prop::stand_in::model_figure(editor.doc());
    if figure.0 != wanted {
        figure.0 = wanted;
    }
}

fn figure_on_entry(layout: Res<PropPanels>, editor: Res<PropEditor>, mut figure: ResMut<ScaleFigure>) {
    if layout.workspace == Workspace::Model {
        figure_for_the_model(&editor, &mut figure);
    }
}

/// Turning it off keeps the class and the place, so turning it back on puts it where it was.
fn stand_in_ui(ui: &mut Ui, editor: &mut PropEditor) {
    use crate::prop::stand_in::StandIn;
    let placed = editor.doc().archetype.is_placed();
    let saved = editor.doc().stand_in;
    let mut edited = saved.unwrap_or(StandIn { shown: false, ..StandIn::beside(placed) });

    {
        let mut shown = edited.shown;
        if ui.checkbox(&mut shown, get!("prop.stand_in.shown")).changed() {
            editor.edit(|doc| doc.stand_in = Some(StandIn { shown, ..edited }));
            edited.shown = shown;
        }
        ui.add_enabled_ui(edited.shown, |ui| {
            let mut class = edited.class;
            ui.horizontal(|ui| {
                ui.label(get!("prop.stand_in.class"));
                egui::ComboBox::from_id_salt("prop_stand_in_class").selected_text(class.name()).show_ui(ui, |ui| {
                    for candidate in Class::known().into_iter() {
                        ui.selectable_value(&mut class, candidate, candidate.name());
                    }
                });
            });
            if class != edited.class {
                editor.edit(|doc| doc.stand_in = Some(StandIn { class, ..edited }));
                edited.class = class;
            }

            // A held or worn prop's figure stands where the hold or the hat puts it, a character's
            // at the origin.
            if !crate::prop::stand_in::placed_by_hand(editor.doc().archetype) {
                return;
            }
            let mut moved = edited;
            let mut degrees = moved.yaw.to_degrees();
            let mut changed = vec3_ui(ui, get!("prop.stand_in.feet"), &mut moved.at, 0.01, "m");
            if drag(ui, get!("prop.stand_in.turn"), &mut degrees, 1.0, "°") {
                moved.yaw = degrees.to_radians();
                changed = true;
            }
            if changed {
                editor.begin_gesture();
                editor.doc_mut().stand_in = Some(moved);
            }

            if ui.button(get!("prop.stand_in.beside")).clicked() {
                let StandIn { at, yaw, .. } = StandIn::beside(placed);
                editor.edit(|doc| doc.stand_in = Some(StandIn { at, yaw, ..edited }));
            }
        });
    }
}

fn context_ui(ui: &mut Ui, editor: &mut PropEditor, lighting: &mut crate::prop::lighting::PropLighting) {
    use crate::prop::lighting::{LightPreset, PropLighting};
    egui::ScrollArea::vertical().show(ui, |ui| {
        section(ui, "stand_in", get!("prop.context.stand_in"), |ui| stand_in_ui(ui, editor));
        section(ui, "presets", get!("prop.context.light_presets"), |ui| {
            // The lights before the last preset, kept until they are edited past it.
            let id = egui::Id::new("prop_context_before_preset");
            let before = ui.data(|d| d.get_temp::<(PropLighting, PropLighting)>(id));
            ui.horizontal_wrapped(|ui| {
                for preset in LightPreset::ALL {
                    if ui.button(preset.name()).clicked() {
                        let applied = preset.lighting();
                        ui.data_mut(|d| d.insert_temp(id, (lighting.clone(), applied.clone())));
                        *lighting = applied;
                    }
                }
                if let Some((before, applied)) = before {
                    if *lighting != applied {
                        ui.data_mut(|d| d.remove::<(PropLighting, PropLighting)>(id));
                    } else if ui.button(get!("prop.context.undo_preset")).clicked() {
                        *lighting = before;
                        ui.data_mut(|d| d.remove::<(PropLighting, PropLighting)>(id));
                    }
                }
            });
        });
        section(ui, "sun", get!("prop.context.sun"), |ui| {
            egui::Grid::new("prop_context_sun").num_columns(2).show(ui, |ui| {
                ui.label(get!("prop.context.azimuth"));
                ui.add(egui::DragValue::new(&mut lighting.sun.azimuth).range(0.0..=360.0).speed(1.0).suffix("°").clamp_existing_to_range(false));
                ui.end_row();
                ui.label(get!("prop.context.altitude"));
                ui.add(egui::DragValue::new(&mut lighting.sun.altitude).range(-90.0..=90.0).speed(0.5).suffix("°").clamp_existing_to_range(false));
                ui.end_row();
                ui.label(get!("prop.context.intensity"));
                ui.add(egui::DragValue::new(&mut lighting.sun_intensity).range(0.0..=100_000.0).speed(10.0).suffix(" lx").clamp_existing_to_range(false));
                ui.end_row();
                ui.label(get!("prop.context.ambient"));
                ui.add(egui::DragValue::new(&mut lighting.ambient).range(0.0..=5_000.0).speed(1.0).clamp_existing_to_range(false));
                ui.end_row();
            });
        });
        section(ui, "lamps", get!("prop.context.lamps"), |ui| {
            for (index, lamp) in lighting.lamps.iter_mut().enumerate() {
                ui.label(egui::RichText::new(get!("prop.context.lamp", "number", index + 1)).strong());
                vec3_ui(ui, get!("prop.context.position"), &mut lamp.at, 0.05, " m");
                ui.horizontal(|ui| {
                    ui.label(get!("prop.context.intensity"));
                    ui.add(egui::DragValue::new(&mut lamp.intensity).range(0.0..=100_000_000.0).speed(5_000.0).suffix(" lm").clamp_existing_to_range(false));
                });
                ui.horizontal(|ui| {
                    ui.label(get!("prop.context.color"));
                    ui.color_edit_button_rgb(&mut lamp.color);
                });
                ui.add_space(4.0);
            }
        });
    });
}

/// The class picked here is both the figure and the per-class override the
/// Hold panel edits.
fn fit_toolbar(ui: &mut Ui, figure: &mut ScaleFigure, frame: &mut Option<bool>) {
    ui.label(get!("prop.scene.figure"));
    egui::ComboBox::from_id_salt("prop_fit_class")
        .selected_text(figure.0.map(|class| class.name()).unwrap_or_default())
        .show_ui(ui, |ui| {
            for class in Class::known().into_iter() {
                ui.selectable_value(&mut figure.0, Some(class), class.name());
            }
        });
    frame_button(ui, frame);
}

/// Meters ahead of the grip a muzzle starts on a prop with no geometry.
const EMPTY_MUZZLE_REACH: f32 = 0.3;

/// The middle of the bounds' `-Z` face: forward is `-Z`, so a barrel ends there.
fn front_of((min, max): (Vec3, Vec3)) -> Vec3 {
    let middle = (min + max) / 2.0;
    Vec3::new(middle.x, middle.y, min.z)
}

/// The checkbox keeps the sizes when turned off, so turning it back on puts them back.
fn flash_ui(ui: &mut Ui, flash: &mut Option<MuzzleFlashSpec>, preview: &mut FlashPreview) {
    let mut on = flash.is_some_and(|flash| flash.enabled);
    if ui.checkbox(&mut on, get!("prop.hold.muzzle_flash")).changed() {
        flash.get_or_insert_default().enabled = on;
    }
    let Some(spec) = flash.as_mut() else { return };
    ui.add_enabled_ui(spec.enabled, |ui| {
        egui::Grid::new("prop_muzzle_flash").num_columns(2).show(ui, |ui| {
            let row = |ui: &mut Ui, label: String, value: &mut f32, speed: f64, most: f32, suffix: &str| {
                ui.label(label);
                ui.add(egui::DragValue::new(value).speed(speed).range(0.001..=most).suffix(suffix));
                ui.end_row();
            };
            row(ui, get!("prop.hold.flash_length"), &mut spec.length, 0.002, 5.0, " m");
            row(ui, get!("prop.hold.flash_radius"), &mut spec.radius, 0.001, 2.0, " m");
            row(ui, get!("prop.hold.flash_base"), &mut spec.base, 0.0005, 1.0, " m");
            row(ui, get!("prop.hold.flash_seconds"), &mut spec.seconds, 0.002, 2.0, " s");
        });
        preview_ui(ui, preview, spec.seconds);
    });
}

fn preview_ui(ui: &mut Ui, preview: &mut FlashPreview, seconds: f32) {
    ui.checkbox(&mut preview.shown, get!("prop.hold.flash_preview"));
    ui.add_enabled_ui(preview.shown, |ui| {
        ui.horizontal(|ui| {
            let mut still = preview.still;
            ui.selectable_value(&mut still, false, get!("prop.hold.flash_continuous"));
            ui.selectable_value(&mut still, true, get!("prop.hold.flash_still"));
            if still != preview.still {
                preview.set_still(still, seconds);
            }
        });
        if preview.still {
            ui.horizontal(|ui| {
                ui.label(get!("prop.hold.flash_time"));
                ui.add(egui::Slider::new(&mut preview.clock, 0.0..=seconds.max(0.01)).suffix(" s").max_decimals(3));
            });
        } else {
            let icon = match preview.paused {
                true => "▶",
                false => "⏸",
            };
            if ui.button(icon).clicked() {
                preview.paused = !preview.paused;
            }
        }
    });
}

/// A key with no entry in `taunts.toml` is still shown, so it can be seen and cleared.
fn taunt_ui(ui: &mut Ui, editor: &mut PropEditor, taunts: Option<&Taunts>) {
    let mut taunt = editor.doc().taunt.clone();
    let none = get!("prop.hold.no_taunt");
    egui::ComboBox::from_id_salt("prop_taunt")
        .selected_text(taunt.clone().unwrap_or_else(|| none.clone()))
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut taunt, None, none);
            for entry in taunts.map_or(&[][..], |taunts| &taunts.0[..]) {
                ui.selectable_value(&mut taunt, Some(entry.key.clone()), &entry.key);
            }
        });
    if taunt != editor.doc().taunt {
        editor.edit(|doc| doc.taunt = taunt);
    }
}

/// The override checkbox edits the entry for the class standing in the viewport.
fn hold(
    ui: &mut Ui,
    editor: &mut PropEditor,
    figure: ScaleFigure,
    preview: &mut ViewmodelPreview,
    flash_preview: &mut FlashPreview,
    front: Option<Vec3>,
    taunts: Option<&Taunts>,
) {
    let base = editor.doc().hold.clone();

    let mut changed = false;
    let mut edited = base.for_class(figure.0);
    // Not per class: a viewmodel is a screen framing, not a property of a body.
    let mut viewmodel = editor.doc().viewmodel;
    let mut view_changed = false;

    egui::ScrollArea::vertical().show(ui, |ui| {
        if let Some(class) = figure.0
            && let Some(per_class) = override_toggle(ui, "hold_class", class, &base.per_class)
        {
            editor.edit(|doc| doc.hold.per_class = per_class);
        }

        section(ui, "hold_grip", get!("prop.hold.grip"), |ui| {
            ui.label(get!("prop.hold.trigger_hand"));
            changed |= vec3_ui(ui, get!("prop.hold.at"), &mut edited.grip, 0.001, "m");
            changed |= degrees_ui(ui, get!("prop.inspector.rotation"), &mut edited.grip_rotation);

            ui.separator();
            changed |= ui.checkbox(&mut edited.two_handed, get!("prop.hold.two_handed")).changed();
            ui.add_enabled_ui(edited.two_handed, |ui| {
                changed |= vec3_ui(ui, get!("prop.hold.at"), &mut edited.support, 0.001, "m");
                changed |=
                    degrees_ui(ui, get!("prop.inspector.rotation"), &mut edited.support_rotation);
            });
        });

        let bones: Vec<String> = editor.doc().bones.iter().map(|bone| bone.name.clone()).collect();
        section(ui, "hold_muzzle", get!("prop.hold.muzzle"), |ui| {
            let mut muzzle = editor.doc().muzzle.clone();
            let mut has = muzzle.is_some();
            if ui.checkbox(&mut has, get!("prop.hold.has_muzzle")).changed() {
                // Not on the grip, whose handles would sit on top of its own
                // and win every tie.
                let at = front.unwrap_or(edited.grip() + Vec3::NEG_Z * EMPTY_MUZZLE_REACH);
                muzzle = has.then_some(MuzzleSpec { at: at.to_array(), bone: None, flash: None });
            }
            if let Some(muzzle) = muzzle.as_mut() {
                vec3_ui(ui, get!("prop.hold.at"), &mut muzzle.at, 0.001, "m");
                ui.horizontal(|ui| {
                    ui.label(get!("prop.hold.muzzle_bone"));
                    let shown = muzzle.bone.clone().unwrap_or_else(|| get!("prop.bones.no_parent"));
                    egui::ComboBox::from_id_salt("prop_muzzle_bone").selected_text(shown).show_ui(ui, |ui| {
                        ui.selectable_value(&mut muzzle.bone, None, get!("prop.bones.no_parent"));
                        for bone in &bones {
                            ui.selectable_value(&mut muzzle.bone, Some(bone.clone()), bone);
                        }
                    });
                });
                ui.separator();
                flash_ui(ui, &mut muzzle.flash, flash_preview);
            }
            if muzzle != editor.doc().muzzle {
                editor.begin_gesture();
                editor.doc_mut().muzzle = muzzle;
            }
        });

        section(ui, "hold_taunt", get!("prop.hold.taunt"), |ui| taunt_ui(ui, editor, taunts));

        section(ui, "hold_carry", get!("prop.hold.carry"), |ui| {
            // In arm lengths, not meters. Fine speed because the useful range
            // is under one arm.
            changed |= vec3_ui(ui, get!("prop.hold.offset"), &mut edited.carry, 0.005, "");
            changed |= degrees_ui(ui, get!("prop.inspector.rotation"), &mut edited.carry_rotation);
        });

        // Outside the fold, so a folded section leaves the preview off.
        let mut holding = false;
        section(ui, "hold_viewmodel", get!("prop.hold.viewmodel"), |ui| {
            let mut own = viewmodel.framing();
            let (changed, held) = framing_ui(ui, &mut own);
            if changed {
                viewmodel.set_framing(own);
                view_changed = true;
            }
            holding |= held;
        });

        let mut sighting = false;
        section(ui, "hold_sighted", get!("prop.hold.sighted"), |ui| {
            let mut has = viewmodel.sighted.is_some();
            if ui.checkbox(&mut has, get!("prop.hold.has_sighted")).changed() {
                // Starts where the weapon already is, so turning it on moves nothing.
                viewmodel.sighted = has.then_some(viewmodel.framing());
                view_changed = true;
            }
            let Some(sighted) = viewmodel.sighted.as_mut() else { return };
            let (changed, held) = framing_ui(ui, sighted);
            view_changed |= changed;
            sighting |= held;
        });

        let on = holding || sighting;
        if preview.on != on || preview.sighted != sighting {
            preview.on = on;
            preview.sighted = sighting;
        }
    });

    if view_changed {
        editor.begin_gesture();
        editor.doc_mut().viewmodel = viewmodel;
    }

    if !changed {
        return;
    }
    editor.begin_gesture();
    let applied = base.applied(figure.0, &edited);
    editor.doc_mut().hold = applied;
}

/// Returns the per-class map to write back, when ticked or unticked.
fn override_toggle<T: Default + Clone>(
    ui: &mut Ui,
    id: &str,
    class: Class,
    per_class: &BTreeMap<String, T>,
) -> Option<BTreeMap<String, T>> {
    let key = Class::key(class);
    let mut toggled = None;
    section(ui, id, class.name(), |ui| {
        let mut on = per_class.contains_key(&key);
        if ui.checkbox(&mut on, get!("prop.hold.override_for", "class", class.name())).changed() {
            let mut per_class = per_class.clone();
            match on {
                true => {
                    per_class.insert(key.clone(), T::default());
                }
                false => {
                    per_class.remove(&key);
                }
            }
            toggled = Some(per_class);
        }
    });
    toggled
}

fn degrees_ui(ui: &mut Ui, label: String, radians: &mut [f32; 3]) -> bool {
    let mut degrees = radians.map(f32::to_degrees);
    if vec3_ui(ui, label, &mut degrees, 1.0, "°") {
        *radians = degrees.map(f32::to_radians);
        return true;
    }
    false
}

fn status_line(ui: &mut Ui, editor: &PropEditor, build: &PropBuild) {
    ui.horizontal(|ui| {
        let names: Vec<String> = editor.picks().iter().map(|pick| pick_label(editor, build, pick)).collect();
        ui.label(match names.is_empty() {
            true => get!("prop.inspector.nothing"),
            false => get!("prop.stats.selected", "names", names.join(", ")),
        });
        if let Some(name) = editor.rollback().and_then(|id| editor.doc().feature(id)).map(|f| f.name.clone()) {
            ui.separator();
            ui.label(
                egui::RichText::new(get!("prop.stats.rolled_back", "name", name))
                    .color(ui.visuals().warn_fg_color),
            );
        }
        ui.separator();
        ui.label(get!("prop.stats.bodies", "count", build.evaluated.bodies.len()));
        ui.separator();
        ui.label(get!("prop.stats.triangles", "count", build.triangle_count()));
        if let Some((min, max)) = build.bounds() {
            ui.separator();
            let size = max - min;
            ui.label(format!("{:.3} × {:.3} × {:.3} m", size.x, size.y, size.z));
        }
        // Otherwise a viewport lagging a drag looks broken.
        if build.settling() {
            ui.separator();
            ui.label(egui::RichText::new(get!("prop.stats.settling")).weak());
        }
    });
}

fn problems(ui: &mut Ui, editor: &mut PropEditor, build: &PropBuild) {
    if build.evaluated.problems.is_empty() {
        ui.label(get!("prop.problems.none"));
        return;
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        for problem in &build.evaluated.problems {
            let name = editor
                .doc()
                .feature(problem.feature)
                .map(|feature| feature.name.clone())
                .unwrap_or_else(|| problem.feature.to_string());
            if ui
                .selectable_label(
                    editor.primary_feature(&build.evaluated) == Some(problem.feature),
                    egui::RichText::new(format!(
                        "{} {name}: {}",
                        get!("prop.problems.marker"),
                        problem.message,
                    ))
                        .color(egui::Color32::from_rgb(230, 130, 80)),
                )
                .clicked()
            {
                editor.select(problem.feature);
            }
        }
    });
}

/// As [`drag`], also returning whether the box is held.
/// Whether a field changed, and whether one is held, which puts the view at the eye.
fn framing_ui(ui: &mut Ui, framing: &mut Framing) -> (bool, bool) {
    let (mut changed, mut held) = (false, false);
    // `across` is a fraction of the frustum at its depth, not meters.
    ui.horizontal(|ui| {
        ui.label(get!("prop.hold.across"));
        for (component, axis) in framing.across.iter_mut().zip(["x", "y"]) {
            let response =
                ui.add(egui::DragValue::new(component).speed(0.01).range(-2.0..=2.0).prefix(format!("{axis} ")));
            changed |= response.changed();
            held |= response.dragged() || response.has_focus();
        }
    });
    let (depth_changed, depth_held) = held_drag(ui, get!("prop.hold.depth"), &mut framing.depth, 0.005, "m");
    changed |= depth_changed;
    held |= depth_held;

    let mut degrees = framing.rotation.map(f32::to_degrees);
    let (turned, turn_held) = held_vec3(ui, get!("prop.inspector.rotation"), &mut degrees, 1.0, "°");
    if turned {
        framing.rotation = degrees.map(f32::to_radians);
        changed = true;
    }
    (changed, held | turn_held)
}

fn held_drag(
    ui: &mut Ui,
    label: String,
    value: &mut f32,
    speed: f64,
    suffix: &str,
) -> (bool, bool) {
    ui.horizontal(|ui| {
        ui.label(label);
        let response = ui.add(egui::DragValue::new(value).speed(speed).suffix(suffix));
        (response.changed(), response.dragged() || response.has_focus())
    })
    .inner
}

fn held_vec3(
    ui: &mut Ui,
    label: String,
    value: &mut [f32; 3],
    speed: f64,
    suffix: &str,
) -> (bool, bool) {
    let mut changed = false;
    let mut holding = false;
    ui.horizontal(|ui| {
        ui.label(label);
        for (component, axis) in value.iter_mut().zip(["x", "y", "z"]) {
            let response = ui.add(
                egui::DragValue::new(component)
                    .speed(speed)
                    .prefix(format!("{axis} "))
                    .suffix(suffix),
            );
            changed |= response.changed();
            holding |= response.dragged() || response.has_focus();
        }
    });
    (changed, holding)
}

fn drag(ui: &mut Ui, label: String, value: &mut f32, speed: f64, suffix: &str) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::DragValue::new(value).speed(speed).suffix(suffix)).changed()
    })
    .inner
}

fn vec3_ui(ui: &mut Ui, label: String, value: &mut [f32; 3], speed: f64, suffix: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        for (component, axis) in value.iter_mut().zip(["x", "y", "z"]) {
            changed |= ui
                .add(egui::DragValue::new(component).speed(speed).prefix(format!("{axis} ")).suffix(suffix))
                .changed();
        }
    });
    changed
}

/// Cosine above which an aim lights an axis button; an aim between the axes
/// lights none.
const ON_AXIS_COS: f32 = 0.9999;

/// Orientation is edited as "points along" and "spin" about `main`
/// ([`FeatureOp::main_axis`]), because the Euler answer to "point down −Z"
/// depends on rotation order.
fn placement_ui(ui: &mut Ui, placement: &mut Placement, main: Vec3) -> bool {
    let mut changed = crate::common::field_edit::parts_edit(ui, &mut placement.origin, &get!("prop.inspector.origin"), &xyz(), prop_meters());

    // Read from the stored rotation, which an expression does not have until it resolves.
    if placement.rotation.expression().is_none() {
        let (aim, spin) = aim_and_spin(placement.rotation(), main);
        let mut wanted: Option<(Vec3, f32)> = None;

        ui.horizontal(|ui| {
            ui.label(get!("prop.inspector.points_along"));
            let directions = [
                ("+X", Vec3::X),
                ("−X", Vec3::NEG_X),
                ("+Y", Vec3::Y),
                ("−Y", Vec3::NEG_Y),
                ("+Z", Vec3::Z),
                ("−Z", Vec3::NEG_Z),
            ];
            for (label, direction) in directions {
                let current = aim.dot(direction) > ON_AXIS_COS;
                if ui.selectable_label(current, label).clicked() && !current {
                    wanted = Some((direction, spin));
                }
            }
        });

        ui.horizontal(|ui| {
            ui.label(get!("prop.inspector.spin"));
            let mut degrees = spin.to_degrees();
            if ui.add(egui::DragValue::new(&mut degrees).speed(1.0).suffix("°")).changed() {
                wanted = Some((aim, degrees.to_radians()));
            }
        });

        if let Some((aim, spin)) = wanted {
            placement.set_euler(tidy_angles(euler_from_quat(from_aim_and_spin(main, aim, spin))));
            changed = true;
        }
    }

    egui::CollapsingHeader::new(get!("prop.inspector.euler"))
        .id_salt("prop_section_euler")
        .default_open(false)
        .show(ui, |ui| {
            changed |= crate::common::field_edit::parts_edit(ui, &mut placement.rotation, &get!("prop.inspector.rotation"), &xyz(), Look::degrees());
        });
    changed
}

/// Snaps the residue of a quaternion round trip to zero, so the file says
/// `0.0` rather than `-0.00000004`.
fn tidy_angles(angles: Vec3) -> Vec3 {
    angles.map(|angle| if angle.abs() < 1e-6 { 0.0 } else { angle })
}

/// Lengths in a prop are centimeters, so a drag goes down to millimeters.
fn prop_meters() -> Look {
    Look::meters().finest(0.001)
}

fn sides_look() -> Look {
    Look::default().range(MIN_SIDES as f64..=128.0)
}

fn xyz() -> [(usize, String); 3] {
    [(0, get!("prop.inspector.axis_x")), (1, get!("prop.inspector.axis_y")), (2, get!("prop.inspector.axis_z"))]
}

const PROP_MATERIALS: crate::common::picker::PickerKind = crate::common::picker::PickerKind::new("prop_material");

/// A material feature a surface may name: one standing, enabled, before the feature edited.
struct MaterialChoice {
    id: PropFeatureId,
    name: String,
    surface: Surface,
}

fn materials_before(doc: &PropDoc, selected: PropFeatureId) -> Vec<MaterialChoice> {
    doc.features
        .iter()
        .take_while(|feature| feature.id != selected)
        .filter(|feature| feature.enabled)
        .filter_map(|feature| match &feature.op {
            FeatureOp::Material { surface } => Some(MaterialChoice { id: feature.id, name: feature.name.clone(), surface: *surface }),
            _ => None,
        })
        .collect()
}

fn swatch(surface: &Surface) -> egui::Color32 {
    let [r, g, b] = surface.tint.0.map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8);
    egui::Color32::from_rgb(r, g, b)
}

fn publish_material_choices(ctx: &egui::Context, materials: &[MaterialChoice]) {
    use crate::material::prop_textures::{preview, want_preview};
    let choices = materials
        .iter()
        .map(|material| {
            let picture = material.surface.texture.and_then(|texture| {
                want_preview(ctx, texture.name.as_str());
                preview(ctx, texture.name.as_str())
            });
            crate::common::picker::Choice {
                label: material.name.clone(),
                preview: picture,
                tint: Some(swatch(&material.surface)),
                badge: Some(material.surface.style.name()),
                ..crate::common::picker::Choice::named(material.id.0.to_string())
            }
        })
        .collect();
    PROP_MATERIALS.publish(ctx, choices);
}

/// Its own style and tint, or a material feature's; switching keeps the other.
fn surface_ui(ui: &mut Ui, surface: &mut Surface, materials: &[MaterialChoice]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let mut named = surface.material.is_some();
        changed |= ui.selectable_value(&mut named, false, get!("prop.inspector.custom_surface")).changed();
        let offered = !materials.is_empty() || named;
        changed |= ui
            .add_enabled_ui(offered, |ui| ui.selectable_value(&mut named, true, get!("prop.inspector.material_surface")))
            .inner
            .changed();
        surface.material = match (named, surface.material) {
            (false, _) => None,
            (true, Some(id)) => Some(id),
            (true, None) => materials.last().map(|material| material.id),
        };
    });
    let Some(id) = surface.material else {
        return finish_ui(ui, surface) | changed;
    };
    ui.horizontal(|ui| {
        ui.label(get!("prop.inspector.material"));
        let current = id.0.to_string();
        let missing = get!("prop.inspector.missing_material");
        if let Some(Some(pick)) =
            crate::common::picker::picker_button_or_missing(ui, PROP_MATERIALS, Some(&current), None, &missing)
            && let Ok(number) = pick.parse()
        {
            changed |= surface.material != Some(PropFeatureId(number));
            surface.material = Some(PropFeatureId(number));
        }
    });
    changed
}

/// Style, the numbers of a custom one, and the tint.
fn finish_ui(ui: &mut Ui, surface: &mut Surface) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(get!("prop.inspector.style"));
        let was = surface.style;
        for style in Style::ALL {
            changed |= ui.selectable_value(&mut surface.style, style, style.name()).changed();
        }
        // A custom finish starts from the preset it was switched from.
        if surface.style == Style::Custom && surface.finish.is_none() {
            surface.finish = Some(was.preset().unwrap_or_default());
        }
    });
    if surface.style == Style::Custom {
        let finish = surface.finish.get_or_insert_with(Finish::default);
        let textured = surface.texture.is_some();
        // A texture's own maps decide metallic and roughness; see `Surface::material`.
        for (label, value, enabled) in [
            (get!("prop.inspector.metallic"), &mut finish.metallic, !textured),
            (get!("prop.inspector.roughness"), &mut finish.roughness, !textured),
            (get!("prop.inspector.reflectance"), &mut finish.reflectance, true),
        ] {
            ui.horizontal(|ui| {
                ui.label(label);
                changed |= ui.add_enabled(enabled, egui::Slider::new(value, 0.0..=1.0)).changed();
            });
        }
    }
    ui.horizontal(|ui| {
        ui.label(get!("prop.inspector.tint"));
        changed |= crate::common::color_edit::srgb_button(ui, &mut surface.tint.0).changed();
    });
    changed
}

fn texture_ui(ui: &mut Ui, surface: &mut Surface) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(get!("prop.inspector.texture"));
        let mut name = surface.texture.map(|texture| texture.name.as_str().to_owned());
        if crate::material::prop_textures::texture_button(ui, &mut name) {
            changed = true;
            // How it is laid on is about the prop's shape, not the texture, so a new pick keeps it.
            let old = surface.texture;
            surface.texture = name.map(|name| {
                let new = PropTexture::named(&name);
                let kept = old.map(|old| old.params.get().clone()).unwrap_or_default();
                let params = crate::common::material_ref::InternedParams::new(&crate::material::picker::kept_for(ui.ctx(), &name, kept));
                old.map_or(PropTexture { params, ..new }, |old| PropTexture { name: new.name, params, ..old })
            });
        }
    });
    if let Some(texture) = &mut surface.texture {
        let mut params = texture.params.get().clone();
        if crate::material::picker::params_ui(ui, texture.name.as_str(), &mut params, false) {
            texture.params = crate::common::material_ref::InternedParams::new(&params);
            changed = true;
        }
        ui.horizontal(|ui| {
            ui.label(get!("prop.inspector.texture_tile"));
            changed |= ui
                .add(egui::DragValue::new(&mut texture.tile).speed(0.005).range(PropTexture::MIN_TILE..=100.0).suffix(" m"))
                .changed();
        });
        let turns = &mut texture.turns;
        for (label, turn) in [("XY", &mut turns.xy), ("XZ", &mut turns.xz), ("YZ", &mut turns.yz)] {
            ui.horizontal(|ui| {
                ui.label(get!("prop.inspector.texture_turn", "plane", label));
                for choice in crate::prop::surface::QuarterTurn::ALL {
                    changed |= ui.selectable_value(turn, choice, format!("{}°", choice.degrees())).changed();
                }
            });
        }
    }
    changed
}

fn collider_shape_ui(ui: &mut Ui, shape: &mut ColliderShape) -> bool {
    let mut changed = false;
    match shape {
        ColliderShape::Box { size } => {
            let least = crate::prop::solid::MIN_EXTENT as f64 * 2.0;
            changed |= crate::common::field_edit::parts_edit(ui, size, &get!("prop.inspector.size"), &xyz(), prop_meters().range(least..=f64::MAX));
        }
        ColliderShape::Sphere { radius } => {
            changed |= crate::common::field_edit::number_edit(ui, radius, &get!("prop.inspector.radius"), prop_meters().range(crate::prop::solid::MIN_EXTENT as f64..=f64::MAX));
        }
        ColliderShape::Capsule { radius, height } => {
            let least = crate::prop::solid::MIN_EXTENT as f64;
            changed |= crate::common::field_edit::number_edit(ui, radius, &get!("prop.inspector.radius"), prop_meters().range(least..=f64::MAX));
            // Never shorter than its two caps.
            let caps = radius.value().map_or(least, |radius| radius as f64 * 2.0);
            changed |= crate::common::field_edit::number_edit(ui, height, &get!("prop.inspector.height"), prop_meters().range(caps..=f64::MAX));
        }
    }
    changed
}

fn shape_ui(ui: &mut Ui, shape: &mut Shape) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(get!("prop.inspector.shape"));
        ui.label(shape.name());
    });
    match shape {
        Shape::Box { size } | Shape::Wedge { size } => {
            changed |= crate::common::field_edit::parts_edit(ui, size, &get!("prop.inspector.size"), &xyz(), prop_meters());
        }
        Shape::Prism { sides, radius, height } | Shape::Cone { sides, radius, height } => {
            changed |= crate::common::field_edit::number_edit(ui, sides, &get!("prop.inspector.sides"), sides_look());
            changed |= crate::common::field_edit::number_edit(ui, radius, &get!("prop.inspector.radius"), prop_meters());
            changed |= crate::common::field_edit::number_edit(ui, height, &get!("prop.inspector.height"), prop_meters());
        }
        Shape::Sphere { sides, rings, radius } => {
            changed |= crate::common::field_edit::number_edit(ui, sides, &get!("prop.inspector.sides"), sides_look());
            changed |= crate::common::field_edit::number_edit(ui, rings, &get!("prop.inspector.rings"), Look::default().range(2.0..=64.0));
            changed |= crate::common::field_edit::number_edit(ui, radius, &get!("prop.inspector.radius"), prop_meters());
        }
    }
    changed
}

/// Every copy is a boolean union, so this is a cost cap.
const MAX_PATTERN_COPIES: u32 = 64;

/// Switching between linear and radial keeps the line.
fn plane_def_name(def: &PlaneDef) -> String {
    match def {
        PlaneDef::Through { .. } => get!("prop.planes.through"),
        PlaneDef::Offset { .. } => get!("prop.planes.offset"),
        PlaneDef::Angle { .. } => get!("prop.planes.angle"),
        PlaneDef::Midplane { .. } => get!("prop.planes.midplane"),
    }
}

fn pattern_ui(ui: &mut Ui, count: &mut crate::common::field::Field<u32>, along: &mut PatternKind) -> bool {
    let range = 1.0..=MAX_PATTERN_COPIES as f64;
    let mut changed = crate::common::field_edit::number_edit(ui, count, &get!("prop.inspector.copies"), Look::default().range(range));
    ui.horizontal(|ui| {
        // A row along a curve turns about it; anything else turns about Y.
        let curve = match along {
            PatternKind::Linear { direction, .. } => direction.curve().cloned(),
            PatternKind::Radial { axis, .. } => Some(axis.clone()),
        };
        let linear = matches!(along, PatternKind::Linear { .. });
        if ui.selectable_label(linear, get!("prop.inspector.pattern_linear")).clicked() && !linear {
            let curve = curve.clone().unwrap_or(CurveRef::Axis { axis: crate::prop::feature::Axis::X });
            *along = PatternKind::Linear { spacing: crate::common::field::Field::of(&0.05), direction: DirectionRef::Along { curve } };
            changed = true;
        }
        if ui.selectable_label(!linear, get!("prop.inspector.pattern_radial")).clicked() && linear {
            *along = PatternKind::Radial { degrees: crate::common::field::Field::of(&360.0), axis: curve.unwrap_or(CurveRef::Axis { axis: crate::prop::feature::Axis::Y }) };
            changed = true;
        }
    });
    match along {
        PatternKind::Linear { spacing, .. } => {
            changed |= crate::common::field_edit::number_edit(ui, spacing, &get!("prop.inspector.spacing"), prop_meters());
        }
        PatternKind::Radial { degrees, .. } => {
            changed |= crate::common::field_edit::number_edit(ui, degrees, &get!("prop.inspector.degrees"), Look::degrees());
        }
    }
    changed
}

/// Choosing an operation with no target starts picking targets, as choosing
/// "Up to" starts picking a bound; choosing a new body forgets them.
fn sweep_op_ui(
    ui: &mut Ui,
    op: &mut SweepOp,
    targets: &mut Vec<BodyRef>,
    feature: PropFeatureId,
    field: usize,
    requests: &mut PropRequests,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(get!("prop.inspector.operation"));
        for candidate in SweepOp::ALL {
            changed |= ui.selectable_value(op, candidate, candidate.name()).changed();
        }
    });
    if changed && crate::prop::tool::chose_operation(*op, targets) {
        requests.task = Some(Task::Repick { feature, field });
    }
    changed
}

/// A boolean as another operation, keeping its operands in order: the first
/// is a subtraction's target and the rest its tools.
fn reshaped(op: &FeatureOp, to: BooleanOp) -> FeatureOp {
    let (all, keep_tools): (Vec<BodyRef>, bool) = match op {
        FeatureOp::Union { bodies, keep_tools } | FeatureOp::Intersect { bodies, keep_tools } => (bodies.clone(), *keep_tools),
        FeatureOp::Subtract { targets, tools, keep_tools } => (targets.iter().chain(tools).copied().collect(), *keep_tools),
        _ => return op.clone(),
    };
    match to {
        BooleanOp::Union => FeatureOp::Union { keep_tools, bodies: all },
        BooleanOp::Intersect => FeatureOp::Intersect { keep_tools, bodies: all },
        BooleanOp::Subtract => {
            let mut targets = all;
            let tools = targets.split_off(targets.len().min(1));
            FeatureOp::Subtract { keep_tools, targets, tools }
        }
    }
}

/// Choosing "Up to" starts a pick, since an up-to end needs something to go
/// up to.
fn end_ui(
    ui: &mut Ui,
    end: &mut End,
    shown: &[String],
    feature: PropFeatureId,
    field: usize,
    tool: Option<Task>,
    requests: &mut PropRequests,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let distance = matches!(end, End::Distance { .. });
        if ui.selectable_label(distance, get!("prop.extrude.distance")).clicked() && !distance {
            *end = End::Distance { distance: crate::common::field::Field::of(&End::DEFAULT_DISTANCE) };
            changed = true;
        }
        let up_to = matches!(end, End::UpTo { .. });
        if ui.selectable_label(up_to, get!("prop.extrude.up_to")).clicked() && !up_to {
            requests.task = Some(Task::Repick { feature, field });
        }
        let through = matches!(end, End::ThroughAll);
        if ui.selectable_label(through, get!("prop.extrude.through_all")).clicked() && !through {
            *end = End::ThroughAll;
            changed = true;
        }
    });
    match end {
        End::Distance { distance } => changed |= crate::common::field_edit::number_edit(ui, distance, &get!("prop.inspector.distance"), prop_meters()),
        End::UpTo { .. } => reference_row(ui, get!("prop.extrude.up_to"), shown.to_vec(), feature, field, tool, requests),
        End::ThroughAll => {}
    }
    changed
}

/// The path written, if it was written now rather than asked for.
pub fn save_or_ask(editor: &mut PropEditor, dialog: &PropFileDialog) -> Option<PathBuf> {
    let Some(path) = editor.path.clone() else {
        ask_where_to_save(editor, dialog);
        return None;
    };
    match document::save(&path, editor.doc()) {
        Ok(()) => {
            info!("Saved the prop to {}", path.display());
            editor.mark_saved(path.clone());
            Some(path)
        }
        Err(e) => {
            error!("Could not save the prop: {e}");
            None
        }
    }
}

/// `titled` is false for a demo, so a save asks where rather than writing over the shipped file.
/// Written straight away, so it is in the Library and a Save does not ask where.
fn create_prop(editor: &mut PropEditor, item: &crate::common::library::NewItem, recent: &mut RecentFiles, kind: DocumentKind) {
    let mut doc = PropDoc::new("prop.untitled");
    if let crate::common::library::NewExtra::Prop(archetype) = item.extra {
        doc.archetype = archetype;
        if archetype == Archetype::Character {
            doc.stand_in = Some(crate::prop::stand_in::StandIn::at_the_origin(Class::Mercenary));
        }
    }
    let made = item.make_folder().and_then(|()| document::save(&item.path, &doc).map_err(|e| e.to_string()));
    match made {
        Ok(()) => {
            info!("Made the prop {}", item.path.display());
            recent.saved(kind, &item.path);
            editor.open(doc, Some(item.path.clone()));
        }
        Err(e) => error!("Could not make the prop {}: {e}", item.path.display()),
    }
}

fn open_prop(editor: &mut PropEditor, problems: &mut crate::common::file_problem::FileProblems, path: PathBuf, titled: bool) {
    match std::fs::read_to_string(&path) {
        Ok(text) => match document::parse(&text) {
            Ok(doc) => {
                info!("Opened the prop {}", path.display());
                editor.open(doc, titled.then_some(path));
            }
            Err(e) => problems.could_not_open(&path, e),
        },
        Err(e) => problems.could_not_open(&path, e),
    }
}

pub fn ask_where_to_save(editor: &PropEditor, dialog: &PropFileDialog) {
    let slot = dialog.result.clone();
    let existing = editor.path.clone();
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(move || {
        let mut chooser = rfd::AsyncFileDialog::new()
            .add_filter("Grackle Prop", &[PROP_EXTENSION])
            .set_file_name(format!("untitled.{PROP_EXTENSION}"));
        if let Some(directory) = dialog_directory(existing.as_deref(), document::PROPS_DIR) {
            chooser = chooser.set_directory(directory);
        }
        if let Some(handle) = pollster::block_on(chooser.save_file()) {
            *slot.lock().unwrap() = Some(DialogResult::Save(handle.path().to_path_buf()));
        }
    });
}

/// Chords go through the menus' handlers, so a chord and its menu entry are
/// one action.
#[allow(clippy::too_many_arguments)]
fn prop_shortcuts(
    actions: Res<crate::common::keybind::Actions>,
    dialog: Res<PropFileDialog>,
    mut editor: ResMut<PropEditor>,
    mut frame: MessageWriter<FrameTheProp>,
    mut tool: ResMut<ActiveTool>,
    build: Res<PropBuild>,
    mut session: ResMut<SketchSession>,
    mut recent: ResMut<RecentFiles>,
    mut problems: ResMut<crate::common::file_problem::FileProblems>,
) {
    use crate::common::keybind::Action;
    if tool.task.is_some() {
        if actions.just_pressed(Action::Cancel) {
            back(&mut tool, &mut editor, &build.evaluated);
        } else if actions.just_pressed(Action::Confirm) {
            advance(&mut tool, &mut editor, &build.evaluated, &mut session, true);
        }
    }
    let chords = chords(&actions);
    handle_edit(
        match (chords.redo, chords.undo) {
            (true, _) => Some(EditAction::Redo),
            (false, true) => Some(EditAction::Undo),
            _ => None,
        },
        &mut editor,
    );
    // `FrameTheProp` falls back to the whole prop with nothing picked.
    if actions.just_pressed(Action::FrameProp) {
        frame.write(FrameTheProp { selected: true });
    }
    if let Some(action) = FileAction::from_chords(chords) {
        handle_files(Some(action), &mut editor, &dialog, &mut recent, &mut problems, DocumentKind::Prop);
    }
}

/// New, open and save. Also called by the animation editor, since a prop's
/// clips live in its `.gpp`; `kind` is whose Recent list a save joins. Quit is handled by the
/// caller.
pub(crate) fn handle_files(
    action: Option<FileAction>,
    editor: &mut PropEditor,
    dialog: &PropFileDialog,
    recent: &mut RecentFiles,
    problems: &mut crate::common::file_problem::FileProblems,
    kind: DocumentKind,
) {
    if action == Some(FileAction::New) {
        editor.open(PropDoc::new("prop.untitled"), None);
    }
    match &action {
        Some(FileAction::OpenPath(path)) => open_prop(editor, problems, path.clone(), true),
        Some(FileAction::Demo(demo)) => open_prop(editor, problems, PathBuf::from(demo.path), false),
        Some(FileAction::Create(item)) => create_prop(editor, item, recent, kind),
        _ => {}
    }

    if let Some(result) = dialog.result.lock().unwrap().take() {
        match result {
            DialogResult::Save(path) => match document::save(&path, editor.doc()) {
                Ok(()) => {
                    info!("Saved the prop to {}", path.display());
                    recent.saved(kind, &path);
                    editor.mark_saved(path);
                }
                Err(e) => error!("Could not save the prop: {e}"),
            },
            DialogResult::Open(path) => open_prop(editor, problems, path, true),
        }
    }

    if action == Some(FileAction::Save) {
        if let Some(path) = save_or_ask(editor, dialog) {
            recent.saved(kind, &path);
        }
    } else if action == Some(FileAction::SaveAs) {
        ask_where_to_save(editor, dialog);
    }

    if action == Some(FileAction::Open) {
        let slot = dialog.result.clone();
        let from = dialog_directory(editor.path.as_deref(), document::PROPS_DIR);
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::spawn(move || {
            let mut chooser = rfd::AsyncFileDialog::new().add_filter("Grackle Prop", &[PROP_EXTENSION]);
            if let Some(from) = from {
                chooser = chooser.set_directory(from);
            }
            if let Some(handle) = pollster::block_on(chooser.pick_file()) {
                *slot.lock().unwrap() = Some(DialogResult::Open(handle.path().to_path_buf()));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails if Fit can show nobody, or if Fit forgets its class across a trip
    /// to Model.
    #[test]
    fn workspaces_hand_the_figure_back() {
        let mut layout = PropPanels::default();
        let mut figure = ScaleFigure(None);

        layout.switch_to(Workspace::Fit, &mut figure);
        assert_eq!(figure.0, Some(Class::Mercenary), "Fit is never fitted to nobody");
        let other = Class::known().into_iter().find(|class| *class != Class::Mercenary);
        figure.0 = other.or(Some(Class::Mercenary));
        let fitted = figure.0;

        layout.switch_to(Workspace::Model, &mut figure);

        layout.switch_to(Workspace::Fit, &mut figure);
        assert_eq!(figure.0, fitted, "Fit remembers who it was fitting");
    }

    /// Fails if Model's figure does not follow the prop's stand-in on entry, so another mode's
    /// choice would stand there.
    #[test]
    fn model_shows_the_stand_in_as_its_figure() {
        use bevy::ecs::system::RunSystemOnce;
        use crate::prop::stand_in::StandIn;
        let mut doc = PropDoc::new("prop.untitled");
        doc.stand_in = Some(StandIn { class: Class::Heavy, ..StandIn::beside(false) });
        let mut editor = PropEditor::default();
        editor.open(doc, None);

        let mut world = World::new();
        world.insert_resource(PropPanels::default());
        world.insert_resource(editor);
        world.insert_resource(ScaleFigure(Some(Class::Raptor)));
        world.run_system_once(figure_on_entry).unwrap();
        assert_eq!(world.resource::<ScaleFigure>().0, Some(Class::Heavy));

        world.resource_mut::<PropEditor>().edit(|doc| doc.archetype = Archetype::Obstacle);
        world.run_system_once(figure_on_entry).unwrap();
        assert_eq!(world.resource::<ScaleFigure>().0, None, "a placed prop's body is the free stand-in");
    }
}
