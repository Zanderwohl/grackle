//! The character editor's window: the menu bar, the Animations tab on the left, the Proportions
//! tab on the right, and the View and Silhouette in the middle, drawn from their cameras' images.

use bevy::prelude::*;
use bevy_egui::egui::{self, Id, LayerId, Ui, UiBuilder};
use bevy_egui::{EguiContexts, EguiTextureHandle};
use egui_dock::{DockArea, DockState, TabViewer};
use strum::IntoEnumIterator;

use super::{clips_for_rig, rig_name_problem, shown_name, CharacterEditor, FileRequest, GaitSpeed, Layout, Orbit, Pane, Studio, ViewRects};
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
}

#[derive(Resource)]
struct CharacterPanels {
    left: DockState<CharacterTab>,
    right: DockState<CharacterTab>,
    /// The name being typed for a copy of the rig, while that question is up.
    save_rig_as: Option<String>,
}

impl Default for CharacterPanels {
    fn default() -> Self {
        Self {
            left: DockState::new(vec![CharacterTab::Animations]),
            right: DockState::new(vec![CharacterTab::Proportions]),
            save_rig_as: None,
        }
    }
}

/// Wide on purpose: a mapper trying a shape out should not meet a wall first.
const LENGTH_CM: std::ops::RangeInclusive<f32> = 1.0..=200.0;
const SCALE: std::ops::RangeInclusive<f32> = 0.2..=2.0;
const MULTIPLIER: std::ops::RangeInclusive<f32> = 0.1..=5.0;

struct Tabs<'a> {
    editor: &'a mut CharacterEditor,
    builds: &'a ClassBuilds,
    clips: &'a BodyClips,
    catalog: Option<&'a WeaponCatalog>,
}

impl TabViewer for Tabs<'_> {
    type Tab = CharacterTab;

    fn id(&mut self, tab: &mut CharacterTab) -> Id {
        Id::new(match tab {
            CharacterTab::Animations => "character_animations",
            CharacterTab::Proportions => "character_proportions",
        })
    }

    fn title(&mut self, tab: &mut CharacterTab) -> egui::WidgetText {
        match tab {
            CharacterTab::Animations => get!("character_editor.tabs.animations").into(),
            CharacterTab::Proportions => get!("character_editor.tabs.proportions").into(),
        }
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut CharacterTab) {
        match tab {
            CharacterTab::Animations => self.animations_ui(ui),
            CharacterTab::Proportions => {
                egui::ScrollArea::vertical().show(ui, |ui| self.proportions_ui(ui));
            }
        }
    }
}

impl Tabs<'_> {
    fn animations_ui(&mut self, ui: &mut Ui) {
        let half = (ui.available_height() - ui.spacing().interact_size.y * 2.0).max(80.0) * 0.5;
        let names = clips_for_rig(&self.clips.names(), self.editor.build.kind());
        egui::ScrollArea::vertical().id_salt("character_clips").max_height(half).auto_shrink([false, false]).show(ui, |ui| {
            if row(ui, self.editor.clip.is_none() && !self.editor.natural, get!("character_editor.a_pose"), None).clicked() {
                self.editor.clip = None;
                self.editor.natural = false;
            }
            if row(ui, self.editor.clip.is_none() && self.editor.natural, get!("character_editor.natural_posture"), None).clicked() {
                self.editor.clip = None;
                self.editor.natural = true;
            }
            for name in names {
                let selected = self.editor.clip.as_deref() == Some(name.as_str());
                if row(ui, selected, shown_name(&name), None).clicked() {
                    self.editor.clip = Some(name);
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

    fn proportions_ui(&mut self, ui: &mut Ui) {
        egui::ComboBox::from_label(get!("character_editor.class"))
            .selected_text(self.editor.class.name())
            .show_ui(ui, |ui| {
                for class in Class::iter() {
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

        let skeleton = self.editor.skeleton(self.builds);
        ui.label(get!("character_editor.constraints.title"));
        let none = get!("character_editor.constraints.none");
        egui::ComboBox::from_label(get!("character_editor.constraints.joint"))
            .selected_text(self.editor.joint.as_deref().map_or_else(|| none.clone(), bone_label))
            .show_ui(ui, |ui| {
                if ui.selectable_label(self.editor.joint.is_none(), none).clicked() {
                    self.editor.joint = None;
                }
                for bone in skeleton.bones().iter().filter(|bone| bone.parent.is_some()) {
                    let chosen = self.editor.joint.as_deref() == Some(bone.name);
                    if ui.selectable_label(chosen, bone_label(bone.name)).clicked() {
                        self.editor.joint = Some(bone.name.to_owned());
                    }
                }
            });
        ui.checkbox(&mut self.editor.show_all_constraints, get!("character_editor.constraints.show_all"));
        ui.separator();

        let height = skeleton.height();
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
fn length_label(name: &str) -> String {
    let words = name.replace('_', " ");
    let mut letters = words.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// A bone's name as a rig file writes it, `upper_arm.l` or `tail.2`, read as words.
fn bone_label(name: &str) -> String {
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
    mut orbit: ResMut<Orbit>,
    mut rects: ResMut<ViewRects>,
    studio: Res<Studio>,
    (builds, clips, catalog, assets): (Res<ClassBuilds>, Res<BodyClips>, Option<Res<WeaponCatalog>>, Res<crate::common::assets::Assets>),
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
                    panels.save_rig_as = Some(String::new());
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
            let star = if unsaved { "*" } else { "" };
            ui.label(format!("{} · {}{star}", editor.class.name(), editor.build.rig));
            if let Some(why) = &editor.save_error {
                ui.colored_label(ui.visuals().error_fg_color, why);
            }
        });
    });

    save_rig_as_question(&ctx, &mut panels.save_rig_as, &mut editor, &assets);
    let mut tabs = Tabs { editor: &mut editor, builds: &builds, clips: &clips, catalog: catalog.as_deref() };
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

/// The name for a copy of the rig in the user pack, refused as it is typed while taken or not a
/// file name.
fn save_rig_as_question(ctx: &egui::Context, typing: &mut Option<String>, editor: &mut CharacterEditor, assets: &crate::common::assets::Assets) {
    let Some(name) = typing.as_mut() else { return };
    let mut close = false;
    egui::Window::new(get!("character_editor.save_rig_as.title"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label(get!("character_editor.save_rig_as.copies", "rig", editor.build.rig.as_str()));
            let field = ui.text_edit_singleline(name);
            field.request_focus();
            let problem = rig_name_problem(name, assets);
            if let Some(problem) = &problem {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            }
            ui.horizontal(|ui| {
                let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.add_enabled(problem.is_none(), egui::Button::new(get!("file.menu.save"))).clicked() || (enter && problem.is_none()) {
                    editor.request = Some(FileRequest::SaveRigAs(name.clone()));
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
        panels.save_rig_as = Some(String::new());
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
        let delta = response.drag_delta();
        let sliding = response.dragged_by(egui::PointerButton::Middle)
            || (response.dragged() && ui.input(|input| input.modifiers.shift));
        if sliding {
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
