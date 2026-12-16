//! The character editor's window: the menu bar, the Animations tab on the left, the Proportions
//! tab on the right, and the View and Silhouette in the middle, drawn from their cameras' images.

use bevy::prelude::*;
use bevy_egui::egui::{self, Id, LayerId, Ui, UiBuilder};
use bevy_egui::{EguiContexts, EguiTextureHandle};
use egui_dock::{DockArea, DockState, TabViewer};

use super::{class_name_problem, rig_name_problem, shown_name, CharacterEditor, FileRequest, GaitSpeed, Layout, Orbit, Pane, Studio, ViewRects};
use crate::anim::body::BodyClips;
use crate::common::app_mode::{mode_menu, AppMode};
use crate::common::class::{Class, ClassBuilds};
use crate::common::edit_menu::{edit_menu, EditAction, EditAvailability};
use crate::common::list_row::row;
use crate::common::net::NetRole;
use crate::common::weapon::WeaponCatalog;
use crate::get;

pub struct CharacterUiPlugin;

impl Plugin for CharacterUiPlugin {
    fn build(&self, app: &mut App) {
        crate::common::keybind::ensure(app);
        app.init_resource::<CharacterPanels>()
            .add_systems(bevy_egui::EguiPrimaryContextPass, panels.run_if(in_state(AppMode::Character)))
            .add_systems(Update, character_shortcuts.run_if(in_state(AppMode::Character)));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharacterTab {
    Animations,
    Proportions,
    Rig,
    Model,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Naming {
    Rig,
    Class,
}

#[derive(Resource)]
struct CharacterPanels {
    left: DockState<CharacterTab>,
    right: DockState<CharacterTab>,
    /// The name being typed for a copy of the rig or the class, while that question is up.
    naming: Option<(Naming, String)>,
}

impl Default for CharacterPanels {
    fn default() -> Self {
        Self {
            left: DockState::new(vec![CharacterTab::Animations]),
            right: DockState::new(vec![CharacterTab::Proportions, CharacterTab::Rig, CharacterTab::Model]),
            naming: None,
        }
    }
}

/// Wide on purpose: a mapper trying a shape out should not meet a wall first.
const LENGTH_CM: std::ops::RangeInclusive<f32> = 1.0..=200.0;
const SCALE: std::ops::RangeInclusive<f32> = 0.2..=2.0;
const MULTIPLIER: std::ops::RangeInclusive<f32> = 0.1..=5.0;

struct Tabs<'a> {
    editor: &'a mut CharacterEditor,
    report: Option<super::drop::Report>,
    builds: &'a ClassBuilds,
    clips: &'a BodyClips,
    catalog: Option<&'a WeaponCatalog>,
    model: &'a super::model::CharacterModel,
    /// The body's, built from the draft rig.
    skeleton: &'a crate::common::skeleton::rig::Skeleton,
}

impl TabViewer for Tabs<'_> {
    type Tab = CharacterTab;

    fn id(&mut self, tab: &mut CharacterTab) -> Id {
        Id::new(match tab {
            CharacterTab::Animations => "character_animations",
            CharacterTab::Proportions => "character_proportions",
            CharacterTab::Rig => "character_rig",
            CharacterTab::Model => "character_model",
        })
    }

    fn title(&mut self, tab: &mut CharacterTab) -> egui::WidgetText {
        match tab {
            CharacterTab::Animations => get!("character_editor.tabs.animations").into(),
            CharacterTab::Proportions => get!("character_editor.tabs.proportions").into(),
            CharacterTab::Rig => get!("character_editor.tabs.rig").into(),
            CharacterTab::Model => get!("character_editor.tabs.model").into(),
        }
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut CharacterTab) {
        match tab {
            CharacterTab::Animations => self.animations_ui(ui),
            CharacterTab::Proportions => {
                egui::ScrollArea::vertical().show(ui, |ui| self.proportions_ui(ui));
            }
            CharacterTab::Rig => {
                self.editor.editing_rig = true;
                egui::ScrollArea::vertical().show(ui, |ui| super::rig_tab::rig_ui(ui, self.editor, self.builds, self.clips, self.report));
            }
            CharacterTab::Model => {
                self.editor.editing_parts = true;
                egui::ScrollArea::vertical().show(ui, |ui| self.model_ui(ui));
            }
        }
    }
}

impl Tabs<'_> {
    fn animations_ui(&mut self, ui: &mut Ui) {
        let half = (ui.available_height() - ui.spacing().interact_size.y * 2.0).max(80.0) * 0.5;
        egui::ScrollArea::vertical().id_salt("character_clips").max_height(half).auto_shrink([false, false]).show(ui, |ui| {
            if row(ui, self.editor.clip.is_none() && !self.editor.natural, get!("character_editor.a_pose"), None).clicked() {
                self.editor.clip = None;
                self.editor.natural = false;
            }
            if row(ui, self.editor.clip.is_none() && self.editor.natural, get!("character_editor.natural_posture"), None).clicked() {
                self.editor.clip = None;
                self.editor.natural = true;
            }
            let editor = &mut *self.editor;
            for name in &editor.notes.played {
                let selected = editor.clip.as_deref() == Some(name.as_str());
                if row(ui, selected, shown_name(name), None).clicked() {
                    editor.clip = Some(name.clone());
                }
            }
        });
        ui.separator();
        ui.label(get!("character_editor.held_weapon"));
        egui::ScrollArea::vertical().id_salt("character_weapons").auto_shrink([false, false]).show(ui, |ui| {
            if row(ui, self.editor.weapon.is_none(), get!("character_editor.no_weapon"), None).clicked() {
                self.editor.weapon = None;
            }
            let mut weapons: Vec<(String, _)> = self
                .catalog
                .map(|catalog| catalog.weapons().iter().map(|weapon| (get!(&weapon.name_key), weapon.id)).collect())
                .unwrap_or_default();
            weapons.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, id) in weapons {
                if row(ui, self.editor.weapon == Some(id), name, None).clicked() {
                    self.editor.weapon = Some(id);
                }
            }
        });
    }

    fn model_ui(&mut self, ui: &mut Ui) {
        use super::model::{bind, body_of, bone_of, nearest_bones, names};
        let current = self.editor.build.model.clone();
        let mut chosen = current.clone();
        egui::ComboBox::from_label(get!("character_editor.model.model"))
            .selected_text(chosen.clone().unwrap_or_else(|| get!("character_editor.model.none")))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut chosen, None, get!("character_editor.model.none"));
                let listed = self.model.choices().iter().cloned().chain(current.clone().filter(|name| !self.model.choices().contains(name)));
                for name in listed {
                    ui.selectable_value(&mut chosen, Some(name.clone()), name);
                }
            });
        if self.model.choices().is_empty() {
            ui.weak(get!("character_editor.model.no_characters"));
        }
        if chosen != current {
            // Parts name the old model's bodies, which mean nothing in another.
            self.editor.build.model = chosen;
            self.editor.build.parts.clear();
            self.editor.part = None;
        }
        let Some(name) = self.editor.build.model.clone() else { return };
        let pieces = match self.model.pieces(&name) {
            None => return,
            Some(Err(why)) => {
                ui.colored_label(ui.visuals().error_fg_color, get!("character_editor.model.unreadable", "name", &name, "why", why));
                return;
            }
            Some(Ok(pieces)) => pieces,
        };
        let skeleton = self.skeleton;
        ui.horizontal(|ui| {
            if ui.button(get!("character_editor.model.auto")).clicked() {
                for (piece, bone) in pieces.iter().zip(nearest_bones(skeleton, pieces)) {
                    bind(&mut self.editor.build, piece.body, Some(bone));
                }
            }
            if ui.add_enabled(!self.editor.build.parts.is_empty(), egui::Button::new(get!("character_editor.model.clear"))).clicked() {
                self.editor.build.parts.clear();
            }
        });
        if let Some(picked) = self.editor.part.and_then(|body| pieces.iter().find(|piece| piece.body == body)) {
            ui.label(get!("character_editor.model.pick_bone", "name", &picked.name));
        }
        ui.separator();

        let bones: Vec<&'static str> = skeleton.bones().iter().map(|bone| bone.name).collect();
        let unbound = get!("character_editor.model.unbound");
        egui::Grid::new("character_model_parts").num_columns(2).striped(true).show(ui, |ui| {
            for piece in pieces {
                let picked = self.editor.part == Some(piece.body);
                if ui.selectable_label(picked, &piece.name).clicked() {
                    self.editor.part = (!picked).then_some(piece.body);
                }
                let riding = bone_of(&self.editor.build, piece.body).map(str::to_owned);
                let mut wanted = riding.clone();
                egui::ComboBox::from_id_salt(("character_part_bone", piece.body))
                    .selected_text(wanted.as_deref().map(super::ui::bone_label).unwrap_or_else(|| unbound.clone()))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut wanted, None, unbound.clone());
                        for bone in &bones {
                            ui.selectable_value(&mut wanted, Some((*bone).to_owned()), bone_label(bone));
                        }
                    });
                if wanted != riding {
                    bind(&mut self.editor.build, piece.body, wanted.as_deref());
                }
                ui.end_row();
            }
        });

        // A part whose body the model no longer has, as after a feature is deleted.
        let missing: Vec<crate::common::skeleton::rig::Part> = self
            .editor
            .build
            .parts
            .iter()
            .filter(|part| !pieces.iter().any(|piece| names(part, piece.body)))
            .cloned()
            .collect();
        for part in missing {
            ui.horizontal(|ui| {
                let body = body_of(&part);
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    get!("character_editor.model.missing", "body", get!("character_editor.model.body_number", "id", part.feature), "bone", bone_label(&part.bone)),
                );
                if ui.small_button(get!("character_editor.model.remove")).clicked() {
                    bind(&mut self.editor.build, body, None);
                }
            });
        }
    }

    fn proportions_ui(&mut self, ui: &mut Ui) {
        egui::ComboBox::from_label(get!("character_editor.class"))
            .selected_text(self.editor.class.name())
            .show_ui(ui, |ui| {
                for class in Class::known().into_iter() {
                    if ui.selectable_label(self.editor.class == class, class.name()).clicked() && self.editor.class != class {
                        self.editor.choose_class(class, self.builds);
                    }
                }
            });
        ui.label(get!("character_editor.speed.title"));
        for speed in GaitSpeed::ALL {
            ui.radio_value(&mut self.editor.speed, speed, get!(speed.name_key()));
        }
        ui.checkbox(&mut self.editor.show_controller, get!("character_editor.show_controller"));
        ui.checkbox(&mut self.editor.show_hitboxes, get!("character_editor.show_hitboxes"));
        ui.checkbox(&mut self.editor.show_bones, get!("character_editor.show_bones"));
        ui.separator();

        let height = self.skeleton.height();
        let build = &mut self.editor.build;
        let label = |key: &str| get!(&format!("character_editor.proportions.{key}"));
        let (cm, times) = (get!("character_editor.units.cm"), get!("character_editor.units.times"));
        ui.label(get!("character_editor.proportions.height", "cm", format!("{:.1}", height * 100.0)));
        slider(ui, &label("scale"), &mut build.scale, SCALE, &times);
        let file = self.builds.rigs.get(&build.rig).unwrap_or_else(|| crate::common::skeleton::rig::humanoid_file());
        for entry in &file.lengths {
            let meters = file.length(build, &entry.name).unwrap_or(entry.length);
            let mut shown = meters * build.scale * 100.0;
            if slider(ui, &length_label(&entry.name), &mut shown, LENGTH_CM, &cm) {
                build.lengths.insert(entry.name.clone(), shown / 100.0 / build.scale.max(f32::EPSILON));
            }
        }
        slider(ui, &label("girth"), &mut build.girth, MULTIPLIER, &times);
        slider(ui, &label("belly"), &mut build.belly, MULTIPLIER, &times);
    }
}

/// A length's name as a rig file writes it, `snake_case`, read as words.
pub(super) fn length_label(name: &str) -> String {
    let words = name.replace('_', " ");
    let mut letters = words.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// A bone's name as a rig file writes it, `upper_arm.l` or `tail.2`, read as words.
pub(super) fn bone_label(name: &str) -> String {
    let (base, suffix) = name.split_once('.').unwrap_or((name, ""));
    let base = length_label(base);
    match suffix {
        "" => base,
        "l" => get!("character_editor.sides.left", "name", base),
        "r" => get!("character_editor.sides.right", "name", base),
        other => format!("{base} {other}"),
    }
}

fn slider(ui: &mut Ui, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>, suffix: &str) -> bool {
    ui.label(label);
    ui.add(egui::Slider::new(value, range).suffix(suffix).max_decimals(3)).changed()
}

#[allow(clippy::too_many_arguments)]
fn panels(
    mut contexts: EguiContexts,
    mut editor: ResMut<CharacterEditor>,
    mut panels: ResMut<CharacterPanels>,
    mut lineup: ResMut<super::lineup::Lineup>,
    mut orbit: ResMut<Orbit>,
    mut rects: ResMut<ViewRects>,
    studio: Res<Studio>,
    (builds, clips, catalog, assets, model, bodies): (
        Res<ClassBuilds>,
        Res<BodyClips>,
        Option<Res<WeaponCatalog>>,
        Res<crate::common::assets::Assets>,
        Res<super::model::CharacterModel>,
        Query<&crate::common::skeleton::rig::Skeleton, With<super::CharacterBody>>,
    ),
    mut next_mode: ResMut<NextState<AppMode>>,
    // Optional: a build with no `NetPlugin` is a closed game, its own authority.
    role: Option<Res<NetRole>>,
    mut exit: MessageWriter<AppExit>,
) {
    let textures = studio.images.clone().map(|image| image.map(|image| contexts.add_image(EguiTextureHandle::Weak(image.id()))));
    let Ok(ctx) = contexts.ctx_mut() else { return };
    let ctx = ctx.clone();
    let mut window_ui = Ui::new(
        ctx.clone(),
        Id::new("grackle_character_window"),
        UiBuilder::new().layer_id(LayerId::background()).max_rect(ctx.viewport_rect()),
    );

    let mut mode = None;
    let mut edit = None;
    let mut quit = false;
    egui::Panel::top("character_menu_bar").resizable(false).show(&mut window_ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            let unsaved = editor.unsaved(&builds);
            ui.menu_button(get!("file.menu.title"), |ui| {
                if ui.add_enabled(unsaved, egui::Button::new(get!("file.menu.save"))).clicked() {
                    ui.close_kind(egui::UiKind::Menu);
                    editor.request = Some(FileRequest::Save);
                }
                if ui.button(get!("character_editor.save_rig_as.menu")).clicked() {
                    ui.close_kind(egui::UiKind::Menu);
                    panels.naming = Some((Naming::Rig, String::new()));
                }
                if ui.button(get!("character_editor.new_class.menu")).clicked() {
                    ui.close_kind(egui::UiKind::Menu);
                    panels.naming = Some((Naming::Class, String::new()));
                }
                ui.separator();
                if ui.button(get!("file.menu.quit")).clicked() {
                    ui.close_kind(egui::UiKind::Menu);
                    quit = true;
                }
            });
            let available = EditAvailability { undo: editor.can_undo(), redo: editor.can_redo(), revert: unsaved };
            edit_menu(ui, available, &mut edit);
            mode_menu(ui, AppMode::Character, role.as_deref(), &mut mode);
            ui.separator();
            ui.toggle_value(&mut lineup.open, get!("character_editor.lineup.title"));
            let star = if unsaved { "*" } else { "" };
            ui.label(format!("{} · {}{star}", editor.class.name(), editor.build.rig));
            if let Some(why) = &editor.save_error {
                ui.colored_label(ui.visuals().error_fg_color, why);
            }
        });
    });

    name_question(&ctx, &mut panels.naming, &mut editor, &assets);
    editor.editing_parts = false;
    editor.editing_rig = false;
    if lineup.open {
        rects.rects = [None; 2];
        editor.pointer = super::bones::ViewPointer::default();
        lineup.panel(&mut window_ui, textures[0]);
    } else {
        // Until the body is stood up, on the frame the mode opens.
        let drafted;
        let skeleton = match bodies.single() {
            Ok(skeleton) => skeleton,
            Err(_) => {
                drafted = editor.skeleton(&builds);
                &drafted
            }
        };
        let mut tabs = Tabs {
            report: studio.drop_report(),
            editor: &mut editor,
            builds: &builds,
            clips: &clips,
            catalog: catalog.as_deref(),
            model: &model,
            skeleton,
        };
        let CharacterPanels { left, right, .. } = &mut *panels;
        let dock_frame = crate::common::dock::dock_panel_frame(window_ui.style());
        egui::Panel::left("character_left").resizable(true).default_size(260.0).frame(dock_frame).show(&mut window_ui, |ui| {
            DockArea::new(left)
                .id(Id::new("egui_dock::DockArea::character_left"))
                .show_close_buttons(false)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .draggable_tabs(false)
                .show_inside(ui, &mut tabs);
        });
        egui::Panel::right("character_right").resizable(true).default_size(320.0).frame(dock_frame).show(&mut window_ui, |ui| {
            DockArea::new(right)
                .id(Id::new("egui_dock::DockArea::character_right"))
                .show_close_buttons(false)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .draggable_tabs(false)
                .show_inside(ui, &mut tabs);
        });

        let middle = window_ui.available_rect_before_wrap();
        rects.pixels_per_point = ctx.pixels_per_point();
        views(&mut window_ui, middle, &mut editor, &mut orbit, &mut rects, textures);

    }

    editor.checkpoint_when_idle(!ctx.egui_is_using_pointer() && !ctx.egui_wants_keyboard_input());
    handle_edit(edit, &mut editor);
    if let Some(mode) = mode {
        next_mode.set(mode);
    }
    if quit {
        info!("Quitting from the File menu");
        exit.write(AppExit::Success);
    }
}

fn handle_edit(action: Option<EditAction>, editor: &mut CharacterEditor) {
    match action {
        Some(EditAction::Undo) => editor.undo(),
        Some(EditAction::Redo) => editor.redo(),
        Some(EditAction::Revert) => editor.request = Some(FileRequest::Revert),
        None => {}
    }
}

/// The name for a copy of the rig or the class in the user pack, refused as it is typed while
/// taken or not a key.
fn name_question(ctx: &egui::Context, typing: &mut Option<(Naming, String)>, editor: &mut CharacterEditor, assets: &crate::common::assets::Assets) {
    let Some((naming, name)) = typing.as_mut() else { return };
    let naming = *naming;
    let (title, copies) = match naming {
        Naming::Rig => (get!("character_editor.save_rig_as.title"), get!("character_editor.save_rig_as.copies", "rig", editor.build.rig.as_str())),
        Naming::Class => (get!("character_editor.new_class.title"), get!("character_editor.new_class.copies", "class", editor.class.name())),
    };
    let mut close = false;
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label(copies);
            let field = ui.text_edit_singleline(name);
            field.request_focus();
            let problem = match naming {
                Naming::Rig => rig_name_problem(name, assets),
                Naming::Class => class_name_problem(name, assets),
            };
            if let Some(problem) = &problem {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            }
            ui.horizontal(|ui| {
                let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.add_enabled(problem.is_none(), egui::Button::new(get!("file.menu.save"))).clicked() || (enter && problem.is_none()) {
                    editor.request = Some(match naming {
                        Naming::Rig => FileRequest::SaveRigAs(name.clone()),
                        Naming::Class => FileRequest::NewClass(name.clone()),
                    });
                    close = true;
                }
                if ui.button(get!("character_editor.save_rig_as.cancel")).clicked() || ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        });
    if close {
        *typing = None;
    }
}

/// Through the menu's handler, so a chord and its menu entry are one action.
fn character_shortcuts(
    actions: Res<crate::common::keybind::Actions>,
    builds: Res<ClassBuilds>,
    mut editor: ResMut<CharacterEditor>,
    mut panels: ResMut<CharacterPanels>,
) {
    let chords = crate::common::shortcuts::chords(&actions);
    if chords.save && editor.unsaved(&builds) {
        editor.request = Some(FileRequest::Save);
    }
    if chords.save_as {
        panels.naming = Some((Naming::Rig, String::new()));
    }
    handle_edit(
        match (chords.redo, chords.undo) {
            (true, _) => Some(EditAction::Redo),
            (false, true) => Some(EditAction::Undo),
            _ => None,
        },
        &mut editor,
    );
}

/// Side by side, or the one whose label was clicked filling the middle. A drag in either turns
/// both cameras, the middle button or Shift slides them, and the wheel zooms.
fn views(
    ui: &mut Ui,
    middle: egui::Rect,
    editor: &mut CharacterEditor,
    orbit: &mut Orbit,
    rects: &mut ViewRects,
    textures: [Option<egui::TextureId>; 2],
) {
    let halves = middle.split_left_right_at_fraction(0.5);
    let layout = editor.layout;
    let full = |pane: Pane| match layout {
        Layout::Both => match pane {
            Pane::View => halves.0,
            Pane::Silhouette => halves.1,
        },
        _ => middle,
    };
    let painter = ui.painter_at(middle);
    editor.pointer = super::bones::ViewPointer::default();
    for pane in Pane::BOTH {
        let index = pane.index();
        if !layout.shows(pane) {
            rects.rects[index] = None;
            continue;
        }
        let rect = full(pane);
        rects.rects[index] = Some(rect);
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        match pane {
            Pane::View => {
                if let Some(texture) = textures[index] {
                    painter.image(texture, rect, uv, egui::Color32::WHITE);
                }
            }
            Pane::Silhouette => {
                // 75% white, and the body black by its alpha alone.
                painter.rect_filled(rect, 0.0, egui::Color32::from_gray(191));
                if let Some(texture) = textures[index] {
                    painter.image(texture, rect, uv, egui::Color32::BLACK);
                }
            }
        }

        let response = ui.interact(rect, Id::new(("character_view", index)), egui::Sense::click_and_drag());
        if pane == Pane::View
            && editor.editing_parts
            && response.clicked()
            && let Some(at) = response.interact_pointer_pos()
        {
            let from = at - rect.center();
            editor.click = Some(super::model::ViewClick {
                at: Vec2::new(from.x / (rect.width() * 0.5), -from.y / (rect.height() * 0.5)),
                aspect: rect.width() / rect.height().max(1.0),
                points_high: rect.height(),
            });
        }
        let shift = ui.input(|input| input.modifiers.shift);
        let mut on_the_handle = false;
        if pane == Pane::View {
            // Decided as the drag starts, so a drag that leaves the handle keeps it.
            let id = Id::new("character_handle_drag");
            let mut dragging = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
            if response.drag_started_by(egui::PointerButton::Primary) && editor.handle_hovered && !shift {
                dragging = true;
            }
            if !response.dragged_by(egui::PointerButton::Primary) {
                dragging = false;
            }
            ui.data_mut(|data| data.insert_temp(id, dragging));
            let at = response.hover_pos().or_else(|| dragging.then(|| ui.ctx().pointer_latest_pos()).flatten());
            let over = at.map(|at| {
                let from = at - rect.center();
                super::model::ViewClick {
                    at: Vec2::new(from.x / (rect.width() * 0.5), -from.y / (rect.height() * 0.5)),
                    aspect: rect.width() / rect.height().max(1.0),
                    points_high: rect.height(),
                }
            });
            editor.pointer = super::bones::ViewPointer { over, dragging };
            on_the_handle = dragging;
        }
        let delta = response.drag_delta();
        let sliding = response.dragged_by(egui::PointerButton::Middle) || (response.dragged() && shift);
        if on_the_handle {
        } else if sliding {
            let meters_per_point = 2.0 * orbit.distance * (super::FOV * 0.5).tan() / rect.height().max(1.0);
            orbit.slide(Vec2::new(-delta.x, delta.y) * meters_per_point);
        } else if response.dragged() {
            orbit.turn(Vec2::new(delta.x, delta.y) * 0.008);
        }
        if response.hovered() {
            let scroll = ui.input(|input| input.smooth_scroll_delta.y);
            if scroll != 0.0 {
                orbit.zoom(scroll / 50.0);
            }
        }

        // Where a click on the Bevy UI label lands.
        let size = rects.labels[index];
        if size.x > 0.0 {
            use crate::editor::multicam::{LABEL_INSET, SIDE_TOGGLE_PADDING};
            let at = egui::Rect::from_min_size(
                rect.min + egui::Vec2::splat(LABEL_INSET - SIDE_TOGGLE_PADDING),
                egui::vec2(size.x, size.y) + egui::Vec2::splat(2.0 * SIDE_TOGGLE_PADDING),
            );
            let label = ui.interact(at, Id::new(("character_view_label", index)), egui::Sense::click());
            if label.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                editor.layout = editor.layout.clicked(pane);
            }
        }
    }
    if layout == Layout::Both {
        painter.vline(middle.center().x, middle.y_range(), ui.visuals().widgets.noninteractive.bg_stroke);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bone_is_named_in_words_with_its_side() {
        assert_eq!(bone_label("pelvis"), "Pelvis");
        assert_eq!(bone_label("upper_arm.l"), get!("character_editor.sides.left", "name", "Upper arm"));
        assert_eq!(bone_label("thigh.r"), get!("character_editor.sides.right", "name", "Thigh"));
        assert_eq!(bone_label("tail.2"), "Tail 2");
    }
}
