//! The character editor's window: the menu bar, the Animations tab on the left, the Proportions
//! tab on the right, and the View and Silhouette in the middle, drawn from their cameras' images.

use bevy::prelude::*;
use bevy_egui::egui::{self, Id, LayerId, Ui, UiBuilder};
use bevy_egui::{EguiContexts, EguiTextureHandle};
use egui_dock::{DockArea, DockState, TabViewer};
use strum::IntoEnumIterator;

use super::{centimeters, clips_for_rig, set_height_keeping_lengths, share_of, shown_name, CharacterEditor, GaitSpeed, Layout, Orbit, Pane, Studio, ViewRects};
use crate::anim::body::BodyClips;
use crate::common::app_mode::{mode_menu, AppMode};
use crate::common::class::{Class, ClassBuilds};
use crate::common::edit_menu::{edit_menu, EditAction, EditAvailability};
use crate::common::list_row::row;
use crate::common::net::NetRole;
use crate::common::skeleton::rig::Proportions;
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
}

impl Default for CharacterPanels {
    fn default() -> Self {
        Self { left: DockState::new(vec![CharacterTab::Animations]), right: DockState::new(vec![CharacterTab::Proportions]) }
    }
}

/// Wide on purpose: a mapper trying a shape out should not meet a wall first.
const HEIGHT_CM: std::ops::RangeInclusive<f32> = 30.0..=400.0;
const LENGTH_CM: std::ops::RangeInclusive<f32> = 5.0..=200.0;
const HEAD_CM: std::ops::RangeInclusive<f32> = 5.0..=100.0;
const HALF_WIDTH_CM: std::ops::RangeInclusive<f32> = 2.0..=100.0;
const MULTIPLIER: std::ops::RangeInclusive<f32> = 0.1..=5.0;

/// A humanoid's lengths, each a share of its height shown in centimeters.
type ShareField = (&'static str, fn(&mut Proportions) -> &mut f32, std::ops::RangeInclusive<f32>);

const LENGTHS: [ShareField; 6] = [
    ("hip_height", |p| &mut p.hip_height, LENGTH_CM),
    ("torso_length", |p| &mut p.torso_length, LENGTH_CM),
    ("arm_length", |p| &mut p.arm_length, LENGTH_CM),
    ("head_length", |p| &mut p.head_length, HEAD_CM),
    ("shoulder_half_width", |p| &mut p.shoulder_half_width, HALF_WIDTH_CM),
    ("hip_half_width", |p| &mut p.hip_half_width, HALF_WIDTH_CM),
];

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
            if row(ui, self.editor.clip.is_none(), get!("character_editor.a_pose"), None).clicked() {
                self.editor.clip = None;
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
        ui.separator();

        let build = &mut self.editor.build;
        let label = |key: &str| get!(&format!("character_editor.proportions.{key}"));
        let (cm, times) = (get!("character_editor.units.cm"), get!("character_editor.units.times"));
        let mut height = build.proportions.height * 100.0;
        let file_rig = build.rig.as_ref().is_some_and(|rig| self.builds.rigs.contains_key(rig));
        if slider(ui, &label("height"), &mut height, HEIGHT_CM, &cm) {
            match file_rig {
                // A rig file's bone groups are scales, not lengths, so the whole rig grows.
                true => build.proportions.height = height / 100.0,
                false => set_height_keeping_lengths(&mut build.proportions, height / 100.0),
            }
        }
        let height = build.proportions.height;
        match build.rig.as_ref().and_then(|rig| self.builds.rigs.get(rig)) {
            // A rig file reads only `height` and `girth`, and lengthens each bone group by its scale.
            Some(rig) => {
                slider(ui, &label("girth"), &mut build.proportions.girth, MULTIPLIER, &times);
                let groups: std::collections::BTreeSet<&str> = rig.bones.iter().filter_map(|bone| bone.group.as_deref()).collect();
                for group in groups {
                    let mut scale = build.scales.get(group).copied().unwrap_or(1.0);
                    let name = get!("character_editor.proportions.group", "group", group);
                    if slider(ui, &name, &mut scale, MULTIPLIER, &times) {
                        build.scales.insert(group.to_owned(), scale);
                    }
                }
            }
            None => {
                for (key, field, range) in LENGTHS {
                    let share = field(&mut build.proportions);
                    let mut shown = centimeters(*share, height);
                    if slider(ui, &label(key), &mut shown, range, &cm) {
                        *share = share_of(shown, height);
                    }
                }
                slider(ui, &label("girth"), &mut build.proportions.girth, MULTIPLIER, &times);
                slider(ui, &label("belly"), &mut build.proportions.belly, MULTIPLIER, &times);
            }
        }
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
    (builds, clips, catalog): (Res<ClassBuilds>, Res<BodyClips>, Option<Res<WeaponCatalog>>),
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
            // Nothing in this mode is a file yet, so the File menu holds only Quit.
            ui.menu_button(get!("file.menu.title"), |ui| {
                if ui.button(get!("file.menu.quit")).clicked() {
                    ui.close_kind(egui::UiKind::Menu);
                    quit = true;
                }
            });
            let available = EditAvailability { undo: editor.can_undo(), redo: editor.can_redo(), revert: false };
            edit_menu(ui, available, &mut edit);
            mode_menu(ui, AppMode::Character, role.as_deref(), &mut mode);
            ui.separator();
            ui.label(editor.class.name());
        });
    });

    let mut tabs = Tabs { editor: &mut editor, builds: &builds, clips: &clips, catalog: catalog.as_deref() };
    let CharacterPanels { left, right } = &mut *panels;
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
        // Nothing is saved, so the menu grays Revert out.
        Some(EditAction::Revert) | None => {}
    }
}

/// Through the menu's handler, so a chord and its menu entry are one action.
fn character_shortcuts(actions: Res<crate::common::keybind::Actions>, mut editor: ResMut<CharacterEditor>) {
    let chords = crate::common::shortcuts::chords(&actions);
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

        let label = match pane {
            Pane::View => get!("character_editor.views.view"),
            Pane::Silhouette => get!("character_editor.views.silhouette"),
        };
        let solo = layout != Layout::Both;
        let at = egui::Rect::from_min_size(rect.min + egui::vec2(8.0, 8.0), egui::vec2(120.0, 24.0));
        let button = ui.put(at, egui::Button::new(label).selected(solo));
        if button.clicked() {
            editor.layout = editor.layout.clicked(pane);
        }
    }
    if layout == Layout::Both {
        painter.vline(middle.center().x, middle.y_range(), ui.visuals().widgets.noninteractive.bg_stroke);
    }
}
