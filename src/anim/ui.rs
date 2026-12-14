//! The animation editor's panels. Laid out like the prop editor's so the window does not rearrange
//! when swapping modes; the bottom is reserved for the strip and not drawn (see [`panels`]).

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::egui::{Id, LayerId, Ui, UiBuilder, UiKind, WidgetText};
use bevy_egui::{egui, EguiContexts};
use egui_dock::{DockArea, DockState, TabViewer};

use crate::anim::timeline::{KeyAt, TimelineCursor, TimelineSelection, TimelineView};
use crate::anim::body::{BodyClipDialog, BodyClips};
use crate::anim::{edit_selected, selected_clip, AnimEditor, ClipSource};
use crate::common::skeleton::clip::{
    Axis, ChainRef, Channel, Clip, ClipProblem, Clock, Combine, Controller, Key, Lane, Space, StateAnimation, Timing, Track,
    Unit,
};
use crate::common::skeleton::play::{HandleKind, Layer, TrackHandle, KEY_ON_THE_PLAYHEAD};
use crate::common::skeleton::state::AnimationState;
use crate::common::skeleton::Interpolation;
use strum::IntoEnumIterator;
use crate::common::app_mode::{mode_menu, AppMode};
use crate::common::list_row::{begin_rename, confirm_delete, renamable_row, row, RowEvent};
use crate::common::assets::Assets;
use crate::common::file_menu::{file_menu, DiscardQuestion, DocumentKind, FileAction};
use crate::common::recent_files::RecentFiles;
use crate::common::class::Class;
use crate::common::net::NetRole;
use crate::editor::multicam::{Insets, MulticamState};
use crate::get;
use crate::prop::document::PropEditor;
use crate::prop::ui::PropFileDialog;
use crate::prop::figure::{Anchor, FigureStage, ScaleFigure};
use crate::common::edit_menu::{edit_menu, EditAction, EditAvailability};

/// No minimum: `egui::Panel` has none. The layout pass switches the root off when there is no room.
const DEFAULT_STRIP: f32 = 180.0;

/// Inset for egui's resize handle, so grabbing the splitter is not also grabbing a key on the first
/// track.
const SPLITTER_BAND: f32 = 6.0;

const PROBLEM_COLOR: egui::Color32 = egui::Color32::from_rgb(220, 140, 60);

enum AnimTab {
    Clips,
    /// One panel, since a key's numbers mean nothing without its track's space and unit.
    Inspector,
    Problems,
}

#[derive(Resource)]
pub struct AnimPanels {
    left: DockState<AnimTab>,
    right: DockState<AnimTab>,
    menu_bar_height: f32,
    left_width: f32,
    right_width: f32,
    timeline_height: f32,
    discard: DiscardQuestion,
    deleting: Option<Doomed>,
    lane_menu: Option<LaneMenu>,
    /// Whether egui is actively using the pointer (a menu open, a widget mid-drag), not merely over a
    /// panel. The strip is a panel's rect, so "over egui" is true across all of it.
    pub egui_wants_pointer: bool,
}

impl Default for AnimPanels {
    fn default() -> Self {
        AnimPanels {
            left: DockState::new(vec![AnimTab::Clips]),
            right: DockState::new(vec![
                AnimTab::Inspector,
                // On the right, since the bottom is the strip.
                AnimTab::Problems,
            ]),
            menu_bar_height: 0.0,
            discard: DiscardQuestion::default(),
            deleting: None,
            lane_menu: None,
            left_width: 220.0,
            right_width: 300.0,
            timeline_height: DEFAULT_STRIP,
            egui_wants_pointer: false,
        }
    }
}

pub struct AnimUiPlugin;

impl Plugin for AnimUiPlugin {
    fn build(&self, app: &mut App) {
        crate::common::keybind::ensure(app);
        crate::common::recent_files::ensure(app);
        crate::common::file_problem::ensure(app);
        crate::common::library::ensure(app);
        app.init_resource::<AnimPanels>()
            .init_resource::<BodyClipDialog>()
            .add_systems(
                bevy_egui::EguiPrimaryContextPass,
                (
                    panels,
                    crate::prop::picker::show_prop_library
                        .run_if(crate::common::library::showing(DocumentKind::Prop)),
                )
                    .chain()
                    .run_if(in_state(AppMode::Animation)),
            )
            .add_systems(Update, anim_shortcuts.run_if(in_state(AppMode::Animation)));
    }
}

/// Bundled because `panels` is near Bevy's parameter limit.
#[derive(bevy::ecs::system::SystemParam)]
struct AnimFiles<'w, 's> {
    /// A prop's clips are in its `.gpp`, so this is the prop editor's own dialog.
    prop: Res<'w, PropFileDialog>,
    body: Res<'w, BodyClipDialog>,
    assets: Res<'w, Assets>,
    builds: Res<'w, crate::common::class::ClassBuilds>,
    layer_claims: Res<'w, crate::common::skeleton::play::LayerClaims>,
    layer_blends: Res<'w, crate::common::skeleton::play::LayerBlends>,
    exit: MessageWriter<'w, AppExit>,
    rigs: Local<'s, crate::anim::PreviewRigCache>,
    recent: ResMut<'w, RecentFiles>,
    problems: ResMut<'w, crate::common::file_problem::FileProblems>,
    library: ResMut<'w, crate::common::library::Library>,
    clipboard: Option<ResMut<'w, bevy_egui::EguiClipboard>>,
    handle_grab: Res<'w, crate::anim::handles::KeyHandleGrab>,
    readings: Res<'w, crate::prop::figure::FigureReadings>,
}

struct AnimTabs<'a> {
    editor: &'a mut PropEditor,
    body: &'a mut BodyClips,
    anim: &'a mut AnimEditor,
    figure: &'a mut ScaleFigure,
    builds: &'a crate::common::class::ClassBuilds,
    builds_changed: bevy::ecs::change_detection::Tick,
    rigs: &'a crate::anim::PreviewRigCache,
    layer_claims: &'a crate::common::skeleton::play::LayerClaims,
    layer_blends: &'a crate::common::skeleton::play::LayerBlends,
    stage: &'a mut FigureStage,
    cursor: &'a mut TimelineCursor,
    selection: &'a TimelineSelection,
    /// The strip's clip at the playhead, as the figure poses it: what a free axis reads.
    handles: &'a [TrackHandle],
    /// What the clip is measured against, for carrying a track into another frame.
    frames: Option<&'a crate::prop::figure::FrameReading>,
    mode: &'a mut Option<AppMode>,
    /// Answered outside the closure that drew the menu.
    file: Option<FileAction>,
    edit: Option<EditAction>,
    /// Set when an edit moved the one picked key, to where it landed.
    reselect: Option<KeyAt>,
    /// Cleared outside the drawing closures, which hold the selection by shared reference.
    clear_keys: bool,
    /// Written outside the drawing closures, as `clear_keys` is.
    select_keys: Option<std::collections::BTreeSet<KeyAt>>,
    /// Asked about outside the dock, once the tabs are dropped.
    deleting: Option<Doomed>,
}

/// What a listing's Delete asks about.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Doomed {
    /// An entry in the open `.gpp`.
    PropClip(String),
    /// A clip file, moved to the trash when the body clips are saved.
    BodyClip(String),
    /// An entry in `taunts.toml`.
    Taunt(String),
}

impl Doomed {
    fn name(&self) -> &str {
        match self {
            Doomed::PropClip(name) | Doomed::BodyClip(name) | Doomed::Taunt(name) => name,
        }
    }
}

#[derive(Debug, Clone)]
struct LaneMenu {
    track: usize,
    lane: Lane,
    /// The key's time, or where on the lane was clicked, snapped as a drag is.
    time: f32,
    key: Option<KeyAt>,
    /// What was on the clipboard as the menu opened, if it was keys.
    clipboard: Option<crate::anim::key_menu::CopiedKeys>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaneAction {
    Add,
    Duplicate,
    Copy,
    Paste,
    Delete,
}

fn taken(typed: &str, name: &str, siblings: &[String]) -> Option<String> {
    if typed.is_empty() {
        return Some(get!("library.new.no_name"));
    }
    (typed != name && siblings.iter().any(|had| had == typed)).then(|| get!("anim.library.taken", "name", typed))
}

impl TabViewer for AnimTabs<'_> {
    type Tab = AnimTab;

    fn id(&mut self, tab: &mut AnimTab) -> Id {
        Id::new(match tab {
            AnimTab::Clips => "anim_clips",
            AnimTab::Inspector => "anim_inspector",
            AnimTab::Problems => "anim_problems",
        })
    }

    fn title(&mut self, tab: &mut AnimTab) -> WidgetText {
        match tab {
            AnimTab::Clips => get!("anim.panels.library"),
            AnimTab::Inspector => get!("anim.panels.inspector"),
            AnimTab::Problems => get!("anim.panels.problems"),
        }
        .into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut AnimTab) {
        match tab {
            AnimTab::Clips => self.library(ui),
            AnimTab::Inspector => self.inspector(ui),
            AnimTab::Problems => self.problems(ui),
        }
    }
}

impl AnimTabs<'_> {
    fn clip(&self) -> Option<Clip> {
        selected_clip(self.anim, self.editor, self.body)
    }

    /// The rig on screen: the one whose clip is picked, or the figure's class's.
    fn rig(&self) -> crate::anim::SharedRig {
        let class = self.figure.0.unwrap_or(Class::Mercenary);
        self.rigs.preview(self.anim, self.body, self.builds, self.builds_changed, class)
    }

    fn edit(&mut self, change: impl FnOnce(&mut Clip)) {
        edit_selected(self.anim, self.editor, self.body, change);
    }

    /// Grouped by file. This is the source selector: picking a clip picks the document Save writes and
    /// Ctrl+Z walks.
    fn library(&mut self, ui: &mut Ui) {
        let prop_names: Vec<String> = self.editor.doc().animations.clips.keys().cloned().collect();
        let body_names: Vec<String> = self.body.names();

        let weapon_title = format!(
            "{} — {}",
            get!("anim.library.weapon"),
            prop_file_name(self.editor),
        );
        egui::CollapsingHeader::new(weapon_title)
            .id_salt("anim_library_weapon")
            .default_open(true)
            .show(ui, |ui| {
                for name in &prop_names {
                    self.library_row(ui, ClipSource::Prop, name, &prop_names);
                }
                // The names the game plays a prop's clips by, offered until they exist.
                for wanted in PLAYED_PROP_CLIPS {
                    if !prop_names.iter().any(|name| name == wanted) {
                        self.unmade_row(ui, ClipSource::Prop, wanted, wanted.to_string());
                    }
                }
                if ui.small_button("+").on_hover_text(get!("anim.library.new_clip")).clicked() {
                    let name = unused_name("clip", &prop_names);
                    self.make_clip(ClipSource::Prop, &name, String::new());
                }
            });

        egui::CollapsingHeader::new(get!("anim.library.body"))
            .id_salt("anim_library_body")
            .default_open(true)
            .show(ui, |ui| {
                // Every state, with or without a clip, since a state with none still plays its built-in pose.
                self.state_rows(ui, None, &body_names);
            });

        // Each other rig's states, filed as `<rig>/<state>`, so it can be animated before a class
        // is built on it.
        let rigs: Vec<String> = self.body.rigs().keys().cloned().collect();
        for rig in rigs {
            egui::CollapsingHeader::new(get!("anim.library.rig", "rig", &rig))
                .id_salt(("anim_library_rig", &rig))
                .default_open(false)
                .show(ui, |ui| self.state_rows(ui, Some(&rig), &body_names));
        }

        egui::CollapsingHeader::new(get!("anim.library.taunts"))
            .id_salt("anim_library_taunts")
            .default_open(true)
            .show(ui, |ui| self.taunt_rows(ui));

        egui::CollapsingHeader::new(get!("anim.library.named"))
            .id_salt("anim_library_named")
            .default_open(true)
            .show(ui, |ui| {
                let named: Vec<String> = self
                    .body
                    .animations()
                    .keys()
                    .filter(|name| BodyClips::state_of(name).is_none())
                    .cloned()
                    .collect();
                for name in &named {
                    self.library_row(ui, ClipSource::Body, name, &body_names);
                }
                if ui.small_button("+").on_hover_text(get!("anim.library.new_clip")).clicked() {
                    let name = unused_name("clip", &body_names);
                    self.make_clip(ClipSource::Body, &name, String::new());
                }
            });
    }

    fn taunt_rows(&mut self, ui: &mut Ui) {
        // Read up front because the rows edit the document they are drawn from.
        let taunts: Vec<(String, bool)> = self
            .body
            .taunts()
            .iter()
            .map(|(key, spec)| (key.clone(), self.body.get(&spec.clip).is_none()))
            .collect();
        let keys: Vec<String> = taunts.iter().map(|(key, _)| key.clone()).collect();
        for (key, missing) in &taunts {
            let missing = *missing;
            let picked = self.anim.taunt.as_deref() == Some(key.as_str());
            let mut label = egui::RichText::new(key);
            if missing {
                label = label.color(PROBLEM_COLOR);
            }
            let id = Id::new(("anim_taunt_row", key));
            let problem = |typed: &str| taken(typed, key, &keys);
            match renamable_row(ui, id, picked, label, None, problem) {
                RowEvent::Row(row) => {
                    if row.clicked() {
                        self.pick_taunt(key);
                    }
                    row.context_menu(|ui| {
                        if ui.button(get!("anim.library.rename")).clicked() {
                            begin_rename(ui.ctx(), id, key);
                            ui.close_kind(UiKind::Menu);
                        }
                        if ui.button(get!("anim.library.duplicate")).clicked() {
                            let copy = unused_name(&format!("{key}_"), &keys);
                            let original = key.clone();
                            self.body.edit_taunts(|taunts| {
                                if let Some(at) = taunts.iter().position(|(named, _)| *named == original) {
                                    let spec = taunts[at].1.clone();
                                    taunts.insert(at + 1, (copy.clone(), spec));
                                }
                            });
                            self.pick_taunt(&copy);
                            begin_rename(ui.ctx(), Id::new(("anim_taunt_row", &copy)), &copy);
                            ui.close_kind(UiKind::Menu);
                        }
                        ui.separator();
                        if ui.button(get!("anim.library.delete")).clicked() {
                            self.deleting = Some(Doomed::Taunt(key.clone()));
                            ui.close_kind(UiKind::Menu);
                        }
                    });
                }
                RowEvent::Renamed(typed) if typed != *key => {
                    let from = key.clone();
                    self.body.edit_taunts(|taunts| {
                        if let Some((named, _)) = taunts.iter_mut().find(|(named, _)| *named == from) {
                            *named = typed.clone();
                        }
                    });
                    if self.anim.taunt.as_deref() == Some(key.as_str()) {
                        self.anim.taunt = Some(typed);
                    }
                }
                RowEvent::Renamed(_) | RowEvent::Renaming | RowEvent::PutBack => {}
            }
        }
        if ui.small_button("+").on_hover_text(get!("anim.library.new_taunt")).clicked() {
            let key = unused_name("taunt", &keys);
            let clip = format!("taunt_{key}");
            self.body.edit_taunts(|taunts| {
                taunts.push((key.clone(), crate::common::taunt::TauntSpec::new(clip.clone())));
            });
            if self.body.get(&clip).is_none() {
                let name_key = String::new();
                let made = Clip { name_key, length: 1.0, ..Clip::default() };
                self.body.edit(|clips| clips.insert(clip.clone(), made.into()));
            }
            self.pick_taunt(&key);
        }
    }

    fn pick_taunt(&mut self, key: &str) {
        let clip = self.body.taunt(key).map(|spec| spec.clip.clone());
        match clip.filter(|clip| self.body.get(clip).is_some()) {
            Some(clip) => self.pick(ClipSource::Body, &clip),
            // So Ctrl+Z walks the document the taunt is in.
            None => self.anim.source = ClipSource::Body,
        }
        self.anim.taunt = Some(key.to_string());
    }

    fn library_row(&mut self, ui: &mut Ui, source: ClipSource, name: &str, siblings: &[String]) {
        let picked = self.anim.source == source && self.anim.selected.as_deref() == Some(name);
        let label = match source {
            ClipSource::Body => BodyClips::state_of(name)
                .map_or_else(|| name.to_string(), |state| state.name()),
            ClipSource::Prop => name.to_string(),
        };
        let id = Id::new(("anim_clip_row", source == ClipSource::Prop, name));
        let row = match renamable_row(ui, id, picked, label, None, |typed| taken(typed, name, siblings)) {
            RowEvent::Row(row) => row,
            RowEvent::Renamed(typed) => {
                if typed != name {
                    self.rename_prop_clip(name, &typed);
                }
                return;
            }
            RowEvent::Renaming | RowEvent::PutBack => return,
        };
        if row.clicked() && !picked {
            self.pick(source, name);
        }
        row.context_menu(|ui| {
            if source == ClipSource::Prop {
                if ui.button(get!("anim.library.rename")).clicked() {
                    begin_rename(ui.ctx(), id, name);
                    ui.close_kind(UiKind::Menu);
                }
                if ui.button(get!("anim.library.duplicate")).clicked() {
                    let copy = unused_name(&format!("{name}_"), siblings);
                    if let Some(clip) = self.editor.doc().animations.get(name).cloned() {
                        self.editor.begin_gesture();
                        self.editor.doc_mut().animations.clips.insert(copy.clone(), clip);
                        self.pick(ClipSource::Prop, &copy);
                        begin_rename(ui.ctx(), Id::new(("anim_clip_row", true, &copy)), &copy);
                    }
                    ui.close_kind(UiKind::Menu);
                }
                ui.separator();
                if ui.button(get!("anim.library.delete")).clicked() {
                    self.deleting = Some(Doomed::PropClip(name.to_string()));
                    ui.close_kind(UiKind::Menu);
                }
            } else if BodyClips::state_of(name).is_none() {
                // No rename: whatever plays it names it. No revert: there is no built-in.
                if ui.button(get!("anim.library.duplicate")).clicked() {
                    let copy = unused_name(&format!("{name}_"), siblings);
                    if let Some(clip) = self.body.get(name).cloned() {
                        self.body.edit(|clips| clips.insert(copy.clone(), clip.into()));
                        self.pick(ClipSource::Body, &copy);
                    }
                    ui.close_kind(UiKind::Menu);
                }
                ui.separator();
                if ui.button(get!("anim.library.delete")).clicked() {
                    self.deleting = Some(Doomed::BodyClip(name.to_string()));
                    ui.close_kind(UiKind::Menu);
                }
            } else {
                // A body clip's name is its state, so there is no rename; deleting reverts the state to its built-in
                // pose.
                if ui.button(get!("anim.library.blend")).clicked() {
                    let state = name.to_string();
                    self.body.edit(|clips| {
                        if let Some(animation) = clips.get_mut(&state) {
                            crate::anim::body::blend_by_heading(animation);
                        }
                    });
                    // The straight-ahead variant is the original clip.
                    self.pick(ClipSource::Body, &crate::anim::body::variant_name(name, 1));
                    ui.close_kind(UiKind::Menu);
                }
                if ui.button(get!("anim.library.revert")).clicked() {
                    let name = name.to_string();
                    self.body.edit(|clips| clips.remove(&name));
                    ui.close_kind(UiKind::Menu);
                }
            }
        });
    }

    /// Every state, with or without a clip, since a state with none still plays something.
    fn state_rows(
        &mut self,
        ui: &mut Ui,
        rig: Option<&str>,
        siblings: &[String],
    ) {
        for state in AnimationState::iter() {
            let name = match rig {
                Some(rig) => format!("{rig}/{}", state.clip_name()),
                None => state.clip_name().to_string(),
            };
            // Only the headings are copied out, because the rows edit the document they are drawn from.
            let headings = match self.body.animations().get(&name) {
                None => None,
                Some(StateAnimation::Single(_)) => Some(None),
                Some(StateAnimation::Blend(variants)) => {
                    Some(Some(variants.iter().map(|variant| variant.heading).collect::<Vec<f32>>()))
                }
            };
            match headings {
                None => self.unmade_row(ui, ClipSource::Body, &name, format!("animation.states.{}", state.clip_name())),
                Some(None) => self.library_row(ui, ClipSource::Body, &name, siblings),
                Some(Some(headings)) => self.blend_rows(ui, &name, state, &headings),
            }
        }
    }

    fn blend_rows(&mut self, ui: &mut Ui, name: &str, state: AnimationState, headings: &[f32]) {
        let header = row(ui, false, state.name(), None);
        header.context_menu(|ui| {
            if ui.button(get!("anim.library.revert")).clicked() {
                let name = name.to_string();
                self.body.edit(|clips| clips.remove(&name));
                ui.close_kind(UiKind::Menu);
            }
        });

        ui.indent(("anim_variants", name), |ui| {
            for (index, heading) in headings.iter().enumerate() {
                let address = crate::anim::body::variant_name(name, index);
                let picked = self.anim.source == ClipSource::Body
                    && self.anim.selected.as_deref() == Some(address.as_str());
                let label = get!(
                    "anim.library.variant",
                    "heading",
                    format!("{:+.0}°", heading.to_degrees())
                );
                let variant = row(ui, picked, label, None);
                if variant.clicked() && !picked {
                    self.pick(ClipSource::Body, &address);
                }
                variant.context_menu(|ui| {
                    if ui.button(get!("anim.library.duplicate")).clicked() {
                        let mut landed = None;
                        self.body.edit(|clips| {
                            if let Some(StateAnimation::Blend(variants)) = clips.get_mut(name) {
                                landed = Some(crate::anim::body::duplicate_variant(variants, index));
                            }
                        });
                        if let Some(landed) = landed {
                            self.pick(ClipSource::Body, &crate::anim::body::variant_name(name, landed));
                        }
                        ui.close_kind(UiKind::Menu);
                    }
                    // Removing the last variant is reverting the state, which the state's own menu offers.
                    if ui
                        .add_enabled(headings.len() > 1, egui::Button::new(get!("anim.library.remove_variant")))
                        .clicked()
                    {
                        self.body.edit(|clips| {
                            if let Some(StateAnimation::Blend(variants)) = clips.get_mut(name) {
                                variants.remove(index);
                            }
                        });
                        self.clear_keys = true;
                        ui.close_kind(UiKind::Menu);
                    }
                });
            }
        });
    }

    fn unmade_row(&mut self, ui: &mut Ui, source: ClipSource, name: &str, name_key: String) {
        ui.horizontal(|ui| {
            let label = match source {
                ClipSource::Body => BodyClips::state_of(name)
                    .map_or_else(|| name.to_string(), |state| state.name()),
                ClipSource::Prop => name.to_string(),
            };
            ui.add(egui::Label::new(egui::RichText::new(label).weak()).selectable(false))
                .on_hover_text(get!("anim.library.built_in"));
            if ui
                .small_button("+")
                .on_hover_text(get!("anim.library.animate"))
                .clicked()
            {
                self.make_clip(source, name, name_key);
            }
        });
    }

    fn make_clip(&mut self, source: ClipSource, name: &str, name_key: String) {
        let clip = Clip { name_key, length: 1.0, ..Clip::default() };
        match source {
            ClipSource::Prop => {
                self.editor.begin_gesture();
                self.editor.doc_mut().animations.clips.insert(name.to_string(), clip);
            }
            ClipSource::Body => {
                let name = name.to_string();
                self.body.edit(|clips| clips.insert(name, clip.into()));
            }
        }
        self.pick(source, name);
    }

    fn rename_prop_clip(&mut self, from: &str, to: &str) {
        self.editor.begin_gesture();
        let clips = &mut self.editor.doc_mut().animations.clips;
        if let Some(clip) = clips.remove(from) {
            clips.insert(to.to_string(), clip);
        }
        if self.anim.source == ClipSource::Prop && self.anim.selected.as_deref() == Some(from) {
            self.anim.selected = Some(to.to_string());
        }
    }

    fn pick(&mut self, source: ClipSource, name: &str) {
        self.anim.source = source;
        self.anim.selected = Some(name.to_string());
        self.anim.taunt = None;
        // Track and key indices mean nothing in another clip.
        self.anim.track = None;
        self.clear_keys = true;
    }

    /// Shown as deep as the selection reaches: clip, then track, then keys.
    fn inspector(&mut self, ui: &mut Ui) {
        if let Some(key) = self.anim.taunt.clone() {
            egui::CollapsingHeader::new(format!("{} — {key}", get!("anim.section.taunt")))
                .id_salt("anim_section_taunt")
                .default_open(true)
                .show(ui, |ui| self.taunt_section(ui, &key));
        }

        let Some(clip) = self.clip() else {
            ui.label(get!("anim.no_clips"));
            return;
        };

        let name = self.anim.selected.clone().unwrap_or_default();
        egui::CollapsingHeader::new(format!("{} — {name}", get!("anim.section.clip")))
            .id_salt("anim_section_clip")
            .default_open(true)
            .show(ui, |ui| self.clip_section(ui, &clip));

        let picked = self.anim.track.and_then(|index| clip.tracks.get(index));
        let title = match picked {
            Some(track) => format!(
                "{} — {}",
                get!("anim.section.track"),
                crate::anim::timeline::track_name(track),
            ),
            None => get!("anim.section.track"),
        };
        egui::CollapsingHeader::new(title)
            .id_salt("anim_section_track")
            .default_open(true)
            .show(ui, |ui| self.track_section(ui, &clip));

        egui::CollapsingHeader::new(get!("anim.section.key"))
            .id_salt("anim_section_key")
            .default_open(true)
            .show(ui, |ui| self.key(ui));
    }

    fn taunt_section(&mut self, ui: &mut Ui, key: &str) {
        use crate::common::taunt::{TauntLength, TauntMovement, TauntTurning, TauntWeapon};
        let Some(spec) = self.body.taunt(key).cloned() else { return };
        let mut edited = spec.clone();

        egui::Grid::new("anim_taunt").num_columns(2).show(ui, |ui| {
            ui.label(get!("anim.label.taunt_clip"));
            ui.horizontal(|ui| {
                let clips: Vec<String> = self
                    .body
                    .animations()
                    .keys()
                    .filter(|name| BodyClips::state_of(name).is_none())
                    .cloned()
                    .collect();
                egui::ComboBox::from_id_salt("anim_taunt_clip")
                    .selected_text(edited.clip.clone())
                    .show_ui(ui, |ui| {
                        for name in &clips {
                            ui.selectable_value(&mut edited.clip, name.clone(), name);
                        }
                    });
                let looping = self.body.get(&spec.clip).is_some_and(|clip| clip.looping);
                if looping && spec.length != TauntLength::UntilAgain {
                    ui.colored_label(PROBLEM_COLOR, get!("anim.taunt.clip_loops"));
                }
                if self.body.get(&spec.clip).is_none() {
                    ui.colored_label(PROBLEM_COLOR, get!("anim.taunt.no_clip"));
                    if ui.small_button("+").on_hover_text(get!("anim.library.animate")).clicked() {
                        let name = spec.clip.clone();
                        let made = Clip { length: 1.0, ..Clip::default() };
                        self.body.edit(|clips| clips.insert(name, made.into()));
                        self.pick_taunt(key);
                    }
                }
            });
            ui.end_row();

            // Another rig's clip for this taunt: without one, a body on that rig is not offered it.
            let rigs: Vec<String> = self.body.rigs().keys().cloned().collect();
            for rig in rigs {
                ui.label(get!("anim.label.taunt_rig_clip", "rig", &rig));
                let prefix = format!("{rig}/");
                let candidates: Vec<String> = self
                    .body
                    .animations()
                    .keys()
                    .filter(|name| name.starts_with(&prefix) && BodyClips::state_of(name).is_none())
                    .cloned()
                    .collect();
                let mut chosen = edited.rigs.get(&rig).cloned();
                egui::ComboBox::from_id_salt(("anim_taunt_rig", &rig))
                    .selected_text(chosen.clone().unwrap_or_else(|| get!("anim.taunt.not_offered")))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut chosen, None, get!("anim.taunt.not_offered"));
                        for name in &candidates {
                            ui.selectable_value(&mut chosen, Some(name.clone()), name);
                        }
                    });
                match chosen {
                    Some(clip) => {
                        edited.rigs.insert(rig, clip);
                    }
                    None => {
                        edited.rigs.remove(&rig);
                    }
                }
                ui.end_row();
            }

            ui.label(get!("anim.label.claims"));
            ui.horizontal_wrapped(|ui| {
                let rig = self.rig();
                let mut names: Vec<&str> = rig.anatomy().region_names.iter().map(|(name, _)| *name).collect();
                // Claims of another rig's regions stay listed, so they can be let go of.
                let foreign: Vec<String> =
                    edited.claims.iter().filter(|name| !names.contains(&name.as_str())).cloned().collect();
                names.extend(foreign.iter().map(String::as_str));
                for name in names {
                    let mut claimed = edited.claims.iter().any(|had| had == name);
                    let mut label = egui::RichText::new(region_label(name));
                    if foreign.iter().any(|other| other == name) {
                        label = label.color(PROBLEM_COLOR);
                    }
                    if ui.checkbox(&mut claimed, label).changed() {
                        match claimed {
                            true => edited.claims.push(name.to_string()),
                            false => edited.claims.retain(|had| had != name),
                        }
                    }
                }
            });
            ui.end_row();

            ui.label(get!("anim.label.movement"));
            ui.horizontal(|ui| {
                let mut kind = match edited.movement {
                    TauntMovement::Free => 0,
                    TauntMovement::Stopped => 1,
                    TauntMovement::Slowed(_) => 2,
                };
                let before = kind;
                ui.selectable_value(&mut kind, 0, get!("anim.taunt.free"));
                ui.selectable_value(&mut kind, 1, get!("anim.taunt.stopped"));
                ui.selectable_value(&mut kind, 2, get!("anim.taunt.slowed"));
                if kind != before {
                    edited.movement = match kind {
                        0 => TauntMovement::Free,
                        1 => TauntMovement::Stopped,
                        _ => TauntMovement::Slowed(0.5),
                    };
                }
                if let TauntMovement::Slowed(factor) = &mut edited.movement {
                    let mut percent = *factor * 100.0;
                    if ui
                        .add(egui::DragValue::new(&mut percent).speed(1.0).range(0.0..=100.0).suffix(get!("anim.suffix.percent")))
                        .changed()
                    {
                        *factor = percent / 100.0;
                    }
                }
            });
            ui.end_row();

            ui.label(get!("anim.label.turning"));
            ui.horizontal(|ui| {
                let mut kind = match edited.turning {
                    TauntTurning::Free => 0,
                    TauntTurning::Locked => 1,
                    TauntTurning::AtMost(_) => 2,
                };
                let before = kind;
                ui.selectable_value(&mut kind, 0, get!("anim.taunt.free"));
                ui.selectable_value(&mut kind, 1, get!("anim.taunt.locked"));
                ui.selectable_value(&mut kind, 2, get!("anim.taunt.at_most"));
                if kind != before {
                    edited.turning = match kind {
                        0 => TauntTurning::Free,
                        1 => TauntTurning::Locked,
                        _ => TauntTurning::AtMost(90.0),
                    };
                }
                if let TauntTurning::AtMost(degrees) = &mut edited.turning {
                    ui.add(egui::DragValue::new(degrees).speed(1.0).range(0.0..=720.0).suffix(get!("anim.suffix.degrees_per_second")));
                }
            });
            ui.end_row();

            ui.label(get!("anim.label.taunt_weapon"));
            ui.horizontal(|ui| {
                ui.selectable_value(&mut edited.weapon, TauntWeapon::Shown, get!("anim.taunt.shown"));
                ui.selectable_value(&mut edited.weapon, TauntWeapon::Hidden, get!("anim.taunt.hidden"));
            });
            ui.end_row();

            ui.label(get!("anim.label.taunt_icon"));
            ui.horizontal(|ui| {
                let mut name = edited.icon.clone().unwrap_or_default();
                if ui.add(egui::TextEdit::singleline(&mut name).desired_width(140.0)).changed() {
                    let name = name.trim();
                    edited.icon = (!name.is_empty()).then(|| name.to_string());
                }
                let found = |icon: &str| {
                    crate::common::assets::default_packs().iter().any(|pack| pack.join(format!("icons/{icon}.svg")).is_file())
                };
                if let Some(icon) = edited.icon.as_deref()
                    && !found(icon)
                {
                    ui.colored_label(PROBLEM_COLOR, get!("anim.taunt.no_icon", "icon", icon));
                }
            });
            ui.end_row();

            ui.label(get!("anim.label.taunt_length"));
            ui.horizontal(|ui| {
                let mut kind = match edited.length {
                    TauntLength::Clip => 0,
                    TauntLength::Seconds(_) => 1,
                    TauntLength::UntilAgain => 2,
                };
                let before = kind;
                ui.selectable_value(&mut kind, 0, get!("anim.taunt.clip_length"));
                ui.selectable_value(&mut kind, 1, get!("anim.taunt.seconds"));
                ui.selectable_value(&mut kind, 2, get!("anim.taunt.until_again"));
                let clip_length = self.body.get(&edited.clip).map(|clip| clip.length);
                if kind != before {
                    edited.length = match kind {
                        0 => TauntLength::Clip,
                        1 => TauntLength::Seconds(clip_length.unwrap_or(1.0)),
                        _ => TauntLength::UntilAgain,
                    };
                }
                match &mut edited.length {
                    TauntLength::Seconds(seconds) => {
                        ui.add(egui::DragValue::new(seconds).speed(0.01).range(0.01..=600.0).max_decimals(3).suffix(get!("anim.suffix.seconds")));
                    }
                    TauntLength::Clip => {
                        if let Some(length) = clip_length {
                            ui.weak(format!("{length:.3}{}", get!("anim.suffix.seconds")));
                        }
                    }
                    TauntLength::UntilAgain => {}
                }
            });
            ui.end_row();

            ui.label(get!("anim.label.taunt_view"));
            ui.horizontal(|ui| {
                let mut set = edited.view.is_some();
                ui.selectable_value(&mut set, false, get!("anim.taunt.view_as_it_was"));
                ui.selectable_value(&mut set, true, get!("anim.taunt.view_from"));
                if set != edited.view.is_some() {
                    edited.view = set.then_some(180.0);
                }
                if let Some(degrees) = &mut edited.view {
                    ui.add(egui::DragValue::new(degrees).speed(1.0).range(-180.0..=180.0).suffix(get!("anim.suffix.degrees")));
                }
            });
            ui.end_row();
        });

        if edited != spec {
            self.body.begin_gesture();
            if let Some(stored) = self.body.taunt_mut(key) {
                *stored = edited.clone();
            }
            if edited.clip != spec.clip {
                self.pick_taunt(key);
            }
        }
    }

    fn clip_section(&mut self, ui: &mut Ui, clip: &Clip) {
        if self.anim.source == ClipSource::Body {
            if let Some((state, Some(index))) = self
                .anim
                .selected
                .as_deref()
                .map(crate::anim::body::address)
                .map(|(state, index)| (state.to_string(), index))
            {
                let heading = match self.body.animations().get(&state) {
                    Some(StateAnimation::Blend(variants)) => variants.get(index).map(|v| v.heading),
                    _ => None,
                };
                if let Some(heading) = heading {
                    ui.horizontal(|ui| {
                        ui.label(get!("anim.label.heading"));
                        let mut degrees = heading.to_degrees();
                        if ui
                            .add(egui::DragValue::new(&mut degrees).speed(0.5).range(-180.0..=180.0).suffix("°"))
                            .changed()
                        {
                            self.body.begin_gesture();
                            if let Some(StateAnimation::Blend(variants)) =
                                self.body.doc_mut().get_mut(&state)
                            {
                                if let Some(variant) = variants.get_mut(index) {
                                    variant.heading = degrees.to_radians();
                                }
                            }
                        }
                    });
                }
            }
        }

        let (layer, claims) = self.played_as();
        if layer != Layer::Locomotion {
            ui.horizontal_wrapped(|ui| {
                ui.label(get!("anim.label.claims"));
                let rig = self.rig();
                let names: Vec<String> = rig.anatomy().names_of(claims).map(region_label).collect();
                ui.label(names.join(", "));
            });

            // Unticked uses the layer's blend from `layers.toml`.
            let layer_blend = self.layer_blends.of(layer, None);
            let mut changed: Option<(Option<f32>, Option<f32>)> = None;
            egui::Grid::new("anim_clip_blends").num_columns(2).show(ui, |ui| {
                for (label, own, default, is_in) in [
                    ("anim.label.blend_in", clip.blend_in, layer_blend.blend_in, true),
                    ("anim.label.blend_out", clip.blend_out, layer_blend.blend_out, false),
                ] {
                    ui.label(get!(label));
                    ui.horizontal(|ui| {
                        let mut stated = own.is_some();
                        if ui.checkbox(&mut stated, "").changed() {
                            let value = stated.then_some(own.unwrap_or(default));
                            changed = Some(if is_in { (value, clip.blend_out) } else { (clip.blend_in, value) });
                        }
                        let mut seconds = own.unwrap_or(default);
                        let field = ui.add_enabled(
                            stated,
                            egui::DragValue::new(&mut seconds).speed(0.01).range(0.0..=5.0).max_decimals(3).suffix(get!("anim.suffix.seconds")),
                        );
                        if field.changed() {
                            changed = Some(if is_in { (Some(seconds), clip.blend_out) } else { (clip.blend_in, Some(seconds)) });
                        }
                    });
                    ui.end_row();
                }
            });
            if let Some((blend_in, blend_out)) = changed {
                self.edit(|clip| {
                    clip.blend_in = blend_in;
                    clip.blend_out = blend_out;
                });
            }
        }

        // Saved as data, since the file is rewritten on every save and a comment would not survive.
        ui.label(get!("anim.label.note"));
        let mut note = clip.note.clone();
        if ui
            .add(egui::TextEdit::multiline(&mut note).desired_rows(2).desired_width(f32::INFINITY))
            .changed()
        {
            self.edit(|clip| clip.note = note);
        }
    }

    /// Along the top of the strip, since these set its scale.
    fn transport(&mut self, ui: &mut Ui) {
        let Some(clip) = self.clip() else {
            ui.label(get!("anim.no_clips"));
            return;
        };

        let playing = self.cursor.playing;
        if ui
            .selectable_label(playing, if playing { "⏸" } else { "▶" })
            .clicked()
        {
            crate::anim::toggle_playback(self.cursor, &clip);
        }

        let mut time = self.cursor.time;
        if ui
            .add(
                egui::DragValue::new(&mut time)
                    .speed(0.005)
                    .range(0.0..=clip.length)
                    .max_decimals(3),
            )
            .changed()
        {
            self.cursor.time = time;
            self.cursor.playing = false;
        }
        ui.label("/");

        let mut edited = clip.clone();
        let mut changed = false;
        changed |= ui
            .add(
                egui::DragValue::new(&mut edited.length)
                    .speed(0.01)
                    .range(0.01..=600.0)
                    .max_decimals(3),
            )
            .on_hover_text(get!("anim.label.length"))
            .changed();
        egui::ComboBox::from_id_salt("anim_clock")
            .selected_text(get!(clock_key(edited.clock)))
            .show_ui(ui, |ui| {
                for clock in [Clock::Seconds, Clock::Stride, Clock::Shared] {
                    changed |= ui
                        .selectable_value(&mut edited.clock, clock, get!(clock_key(clock)))
                        .changed();
                }
            });
        changed |= ui.checkbox(&mut edited.looping, get!("anim.label.looping")).changed();
        if changed {
            self.edit(|clip| {
                clip.length = edited.length;
                clip.clock = edited.clock;
                clip.looping = edited.looping;
            });
        }

        if self.anim.source == ClipSource::Body
            && self.anim.selected.as_deref().is_some_and(|name| name.contains('#'))
        {
            ui.separator();
            let mut blending = self.anim.blend_preview.is_some();
            if ui.checkbox(&mut blending, get!("anim.label.blend_preview")).changed() {
                self.anim.blend_preview = blending.then_some(0.0);
            }
            if let Some(heading) = self.anim.blend_preview.as_mut() {
                let mut degrees = heading.to_degrees();
                if ui
                    .add(egui::DragValue::new(&mut degrees).speed(0.5).range(-180.0..=180.0).suffix("°"))
                    .changed()
                {
                    *heading = degrees.to_radians();
                }
            }
        }

        ui.separator();
        let mut snap = !self.anim.free_drag;
        if ui.checkbox(&mut snap, get!("anim.label.snap")).changed() {
            self.anim.free_drag = !snap;
        }

        ui.separator();
        let mut made: Option<Channel> = None;
        let rig = self.rig();
        let prop_bones = self.editor.doc().bones.clone();
        ui.menu_button(get!("anim.add_track"), |ui| {
            for (label, entry) in new_tracks(&rig, &prop_bones) {
                match entry {
                    NewTrack::One(channel) => {
                        if ui.button(get!(label)).clicked() {
                            made = Some(channel);
                            ui.close();
                        }
                    }
                    NewTrack::Choose(options) if options.is_empty() => {}
                    NewTrack::Choose(options) => {
                        ui.menu_button(get!(label), |ui| {
                            for (option, channel) in options {
                                if ui.button(option).clicked() {
                                    made = Some(channel);
                                    ui.close();
                                }
                            }
                        });
                    }
                }
            }
        });
        if let Some(channel) = made {
            let mut landed = None;
            self.edit(|clip| {
                clip.tracks.push(Track {
                    combine: Combine::Replace,
                    space: Space::Body,
                    unit: Unit::Meters,
                    enabled: true,
                    timing: Default::default(),
                    channel,
                });
                landed = Some(clip.tracks.len() - 1);
            });
            self.anim.track = landed;
            self.clear_keys = true;
        }
    }

    /// egui rather than Bevy UI because a header is controls. egui paints after the UI pass, and the
    /// strip's input ignores the names column, so the two cannot both answer one click.
    ///
    /// `strip` is in Bevy logical pixels; `zoom` converts it to egui points.
    fn track_headers(&mut self, ui: &mut Ui, strip: Rect, zoom: f32) {
        use crate::anim::timeline::{row_of, row_top, track_name, NAMES_WIDTH, ROW_HEIGHT};
        let Some(clip) = self.clip() else { return };
        let rig = self.rig();
        let problems = self.problems_of(&clip, &rig);

        let points = |x: f32, y: f32| egui::pos2(x / zoom, y / zoom);
        let mut asked: Option<(usize, crate::anim::TrackOp)> = None;
        let mut reframed: Option<(usize, Space)> = None;
        let mut picked_header: Option<(usize, Lane)> = None;

        for (slot, track) in clip.tracks.iter().enumerate() {
            let Some(first) = row_of(&clip, slot, Lane::Place) else { continue };
            let lanes = track.channel.lanes();
            let top = strip.min.y + row_top(first);
            if top + ROW_HEIGHT * lanes.len() as f32 > strip.max.y {
                break;
            }
            let rect = egui::Rect::from_min_max(
                points(strip.min.x, top),
                points(strip.min.x + NAMES_WIDTH - 1.0, top + ROW_HEIGHT * lanes.len() as f32),
            );

            let row = ui.interact(rect, Id::new(("anim_header", slot)), egui::Sense::click());
            if row.clicked() {
                // Which lane's row was clicked, so Set Key keys that lane.
                let lane = row
                    .interact_pointer_pos()
                    .map(|at| ((at.y * zoom - top) / ROW_HEIGHT) as usize)
                    .and_then(|index| lanes.get(index).copied())
                    .unwrap_or(Lane::Place);
                picked_header = Some((slot, lane));
            }
            row.context_menu(|ui| {
                if matches!(track.channel, Channel::Effector { .. } | Channel::Weapon { .. } | Channel::LookAt { .. }) {
                    ui.menu_button(get!("anim.label.space"), |ui| {
                        let mut offer = |ui: &mut Ui, space: Space, label: String| {
                            let mut on = track.space == space;
                            if ui.checkbox(&mut on, label).clicked() {
                                if track.space != space {
                                    reframed = Some((slot, space));
                                }
                                ui.close_kind(UiKind::Menu);
                            }
                        };
                        for space in [Space::Body, Space::Carry, Space::Shoulders, Space::Weapon, Space::Grip, Space::Eye] {
                            offer(ui, space, space_label(space));
                        }
                        ui.menu_button(get!("anim.space.bone"), |ui| {
                            for bone in rig.bones() {
                                offer(ui, Space::Bone(crate::common::skeleton::clip::BoneRef(bone.name)), bone.name.to_string());
                            }
                        });
                    });
                    ui.separator();
                }
                for op in [
                    crate::anim::TrackOp::Toggle,
                    crate::anim::TrackOp::Duplicate,
                    crate::anim::TrackOp::MoveUp,
                    crate::anim::TrackOp::MoveDown,
                    crate::anim::TrackOp::Remove,
                ] {
                    if ui.button(get!(op.name_key(track.enabled))).clicked() {
                        asked = Some((slot, op));
                        ui.close_kind(UiKind::Menu);
                    }
                }
            });

            let mut notes: Vec<String> = problems
                .iter()
                .filter(|problem| problem.track == Some(slot))
                .map(|problem| problem.message.clone())
                .collect();
            if self.handles.iter().any(|handle| handle.track == slot && handle.short_of.is_some()) {
                notes.push(get!("anim.out_of_reach"));
            }
            let picked = self.anim.track == Some(slot);

            for (index, lane) in lanes.iter().enumerate() {
                let lane_top = top + ROW_HEIGHT * index as f32;
                let lane_rect = egui::Rect::from_min_max(
                    points(strip.min.x, lane_top),
                    points(strip.min.x + NAMES_WIDTH - 1.0, lane_top + ROW_HEIGHT),
                );
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(lane_rect.shrink2(egui::vec2(4.0 / zoom, 0.0)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if index == 0 {
                            let mut on = track.enabled;
                            if ui.checkbox(&mut on, "").changed() {
                                asked = Some((slot, crate::anim::TrackOp::Toggle));
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if lanes.len() > 1 {
                                let name = egui::RichText::new(get!(lane.name_key())).size(10.0);
                                let name = match picked && self.anim.lane == *lane {
                                    true => name,
                                    false => name.weak(),
                                };
                                ui.add(egui::Label::new(name).selectable(false));
                            }
                            if index == 0 && !notes.is_empty() {
                                ui.colored_label(PROBLEM_COLOR, "⚠").on_hover_text(notes.join("\n"));
                            }
                            if index == 0 {
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    let name = egui::RichText::new(track_name(track)).size(11.0);
                                    let name = match (track.enabled, picked) {
                                        (false, _) => name.weak(),
                                        (true, true) => name.strong(),
                                        (true, false) => name,
                                    };
                                    ui.add(egui::Label::new(name).selectable(false).truncate());
                                });
                            }
                        });
                    },
                );
            }
        }

        if let Some((slot, space)) = reframed {
            self.reframe(slot, space);
        }
        if let Some((slot, lane)) = picked_header {
            // A header picks only the track, so the Inspector cannot show one track's settings above another's
            // key.
            self.anim.track = Some(slot);
            self.anim.lane = lane;
            self.clear_keys = true;
        }
        if let Some((slot, op)) = asked {
            let mut landed = None;
            self.edit(|clip| landed = crate::anim::apply_track_op(clip, slot, op));
            // Every op but a toggle moves rows under the index-addressed key selection.
            if op != crate::anim::TrackOp::Toggle {
                self.clear_keys = true;
            }
            self.anim.track = landed;
        }
    }

    /// Each picked key of a track with a frame is put in `space`, which is starred as no frame of
    /// its own where it is that track's.
    fn reframe_keys(&mut self, picked: &[KeyAt], space: Space) {
        let tracks: std::collections::BTreeSet<usize> = picked.iter().map(|key| key.track).collect();
        self.carrying(|clip, how| {
            for track in tracks.iter().copied() {
                let Some(spec) = clip.tracks.get(track) else { continue };
                if !matches!(spec.channel, Channel::Effector { .. } | Channel::Weapon { .. } | Channel::LookAt { .. }) {
                    continue;
                }
                let to = (spec.space != space).then_some(space);
                let keys: Vec<(Lane, usize)> =
                    picked.iter().filter(|key| key.track == track).map(|key| (key.lane, key.key)).collect();
                match how {
                    Some(how) => {
                        if !crate::common::skeleton::play::reframe_keys(clip, track, &keys, to, how) {
                            info!("Keys on track {track} were left in their frame: the frame is not there at every key's time");
                        }
                    }
                    None => {
                        for (lane, index) in keys {
                            if let Some(key) = clip.tracks[track].channel.lane_mut(lane).and_then(|keys| keys.get_mut(index)) {
                                key.space = to;
                            }
                        }
                    }
                }
            }
        });
    }

    /// Carries the track's keys with it where the figure gives a reading of its frames; without a
    /// figure the numbers stay as they are.
    fn reframe(&mut self, track: usize, space: Space) {
        self.carrying(|clip, how| match how {
            Some(how) => {
                if !crate::common::skeleton::play::reframe(clip, track, space, how) {
                    info!("Track {track} was left in its frame: the frame is not there at every key's time");
                }
            }
            None => {
                if let Some(spec) = clip.tracks.get_mut(track) {
                    spec.space = space;
                }
            }
        });
    }

    /// One undo step of `change`, handed what the figure says the clip is measured against, or
    /// `None` without a figure.
    fn carrying(&mut self, change: impl FnOnce(&mut Clip, Option<&crate::common::skeleton::play::Reframing>)) {
        let rig = self.rig();
        let reading = self.frames.cloned();
        self.one_step(|clip| match reading {
            Some(reading) => {
                let ground = move |_: Vec3| reading.ground;
                let frames = crate::common::skeleton::play::Frames {
                    body: reading.body,
                    carry: reading.carry,
                    weapon: reading.weapon,
                    eye: None,
                    ground: &ground,
                    footfalls: None,
                };
                let how = crate::common::skeleton::play::Reframing {
                    skeleton: &rig,
                    before: &reading.before,
                    frames: &frames,
                    weapon: reading.weapon,
                    grips: reading.grips,
                };
                change(clip, Some(&how));
            }
            None => change(clip, None),
        });
    }

    /// One undo step of its own, whatever gesture was open before.
    fn one_step(&mut self, change: impl FnOnce(&mut Clip)) {
        self.editor.end_gesture();
        self.body.end_gesture();
        self.edit(change);
        self.editor.end_gesture();
        self.body.end_gesture();
    }

    /// The lanes are Bevy UI, so the right click is read off egui's input. Returns text for the
    /// clipboard when Copy was chosen.
    fn lane_menu(
        &mut self,
        ctx: &egui::Context,
        view: &TimelineView,
        menu: &mut Option<LaneMenu>,
        clipboard: Option<&mut bevy_egui::EguiClipboard>,
    ) -> Option<String> {
        use crate::anim::key_menu::CopiedKeys;
        use crate::anim::timeline::{key_at, lane_at, over_ruler, snap_step};
        let zoom = ctx.zoom_factor();
        let mut open = None;
        let clicked = ctx.input(|input| input.pointer.secondary_clicked().then(|| input.pointer.interact_pos()).flatten());
        if let Some(pos) = clicked
            && ctx.layer_id_at(pos).is_none_or(|layer| layer.order == egui::Order::Background)
            && let Some(clip) = self.clip()
        {
            let at = Vec2::new(pos.x * zoom, pos.y * zoom);
            let row = lane_at(view, &clip, at.y);
            if let (true, Some((track, lane))) = (view.over_lanes(at) && !over_ruler(view, at), row) {
                let hit = key_at(view, &clip, at);
                let time = match hit {
                    Some(hit) => clip.tracks[track].channel.lane(lane)[hit.key].at,
                    None => {
                        let time = view.time_at(at.x);
                        let time = match self.anim.free_drag {
                            true => time,
                            false => {
                                let step = snap_step(view.pixels_per_second);
                                (time / step).round() * step
                            }
                        };
                        time.clamp(0.0, clip.length)
                    }
                };
                if let Some(hit) = hit
                    && !self.selection.0.contains(&hit)
                {
                    self.select_keys = Some([hit].into());
                }
                let pasted = clipboard.and_then(|clipboard| clipboard.get_text()).and_then(|text| CopiedKeys::from_text(&text));
                *menu = Some(LaneMenu { track, lane, time, key: hit, clipboard: pasted });
                open = Some(egui::SetOpenCommand::Bool(true));
            }
        }

        let target = menu.clone()?;
        let clip = self.clip()?;
        let spec = clip.tracks.get(target.track)?;
        let keys = spec.channel.lane(target.lane);
        // An undo or a drag since the click may have moved the key's index onto another key.
        if target.key.is_some_and(|key| keys.get(key.key).is_none_or(|had| had.at != target.time)) {
            *menu = None;
            return None;
        }
        let step = snap_step(view.pixels_per_second);
        let fits = target.clipboard.as_ref().is_some_and(|copied| copied.fits(spec, target.lane));
        let room = target.key.is_some_and(|key| {
            crate::anim::key_menu::free_slot(keys, target.time, step, clip.length).is_some() && key.key < keys.len()
        });

        let mut chosen = None;
        let shown = egui::Popup::new(
            Id::new("anim_lane_menu"),
            ctx.clone(),
            egui::PopupAnchor::PointerFixed,
            LayerId::background(),
        )
        .kind(egui::PopupKind::Menu)
        .layout(egui::Layout::top_down_justified(egui::Align::Min))
        .open_memory(open)
        .show(|ui| {
            let mut item = |ui: &mut Ui, enabled: bool, key: &str, action: LaneAction| {
                if ui.add_enabled(enabled, egui::Button::new(get!(key))).clicked() {
                    chosen = Some(action);
                    ui.close();
                }
            };
            match target.key {
                None => {
                    item(ui, true, "anim.key_menu.add", LaneAction::Add);
                    item(ui, fits, "anim.key_menu.paste", LaneAction::Paste);
                }
                Some(_) => {
                    item(ui, room, "anim.key_menu.duplicate", LaneAction::Duplicate);
                    item(ui, true, "anim.key_menu.copy", LaneAction::Copy);
                    item(ui, fits, "anim.key_menu.paste", LaneAction::Paste);
                    ui.separator();
                    item(ui, true, "anim.key_menu.delete", LaneAction::Delete);
                }
            }
        });
        if shown.is_none() {
            *menu = None;
        }
        let action = chosen?;
        *menu = None;
        self.lane_action(action, &target, step)
    }

    fn lane_action(&mut self, action: LaneAction, target: &LaneMenu, step: f32) -> Option<String> {
        use crate::anim::key_menu;
        let picked = |selection: &TimelineSelection, key: KeyAt| -> std::collections::BTreeSet<KeyAt> {
            match selection.0.contains(&key) {
                true => selection.0.clone(),
                false => [key].into(),
            }
        };
        match (action, target.key) {
            (LaneAction::Add, _) => {
                let mut landed = None;
                self.one_step(|clip| landed = key_menu::add(clip, target.track, target.lane, target.time));
                self.select_keys = Some(landed.into_iter().collect());
            }
            (LaneAction::Duplicate, Some(key)) => {
                let mut landed = None;
                self.one_step(|clip| landed = key_menu::duplicate(clip, key, step));
                if let Some(landed) = landed {
                    self.select_keys = Some([landed].into());
                }
            }
            (LaneAction::Copy, Some(key)) => {
                let keys: Vec<usize> = picked(self.selection, key)
                    .into_iter()
                    .filter(|picked| picked.track == key.track && picked.lane == key.lane)
                    .map(|picked| picked.key)
                    .collect();
                return key_menu::copy(&self.clip()?, key.track, key.lane, &keys)?.to_text();
            }
            (LaneAction::Paste, _) => {
                let copied = target.clipboard.clone()?;
                let mut landed = Default::default();
                self.one_step(|clip| landed = key_menu::paste(clip, target.track, target.lane, target.time, &copied));
                self.select_keys = Some(landed);
            }
            (LaneAction::Delete, Some(key)) => {
                let doomed = picked(self.selection, key);
                self.one_step(|clip| key_menu::delete(clip, &doomed));
                self.clear_keys = true;
            }
            (LaneAction::Duplicate | LaneAction::Copy | LaneAction::Delete, None) => {}
        }
        None
    }

    /// Tracks are picked, added, reordered and removed on the strip.
    fn track_section(&mut self, ui: &mut Ui, clip: &Clip) {
        let rig = self.rig();
        if clip.tracks.is_empty() {
            ui.label(get!("anim.no_tracks"));
            return;
        }
        let Some(index) = self.anim.track.filter(|index| *index < clip.tracks.len()) else {
            ui.label(get!("anim.no_track"));
            return;
        };
        let mut edited = clip.tracks[index].clone();
        let mut changed = false;

        // Space and unit are not offered for a rotation (stated in the bone's rest frame) or a root offset
        // (a displacement in hip-heights with no frame).
        let positional = matches!(
            edited.channel,
            Channel::Effector { .. } | Channel::Weapon { .. } | Channel::LookAt { .. }
        );
        // The frame is set from the track's menu on the strip, where it is carried with its keys.
        if positional {
            ui.horizontal(|ui| {
                ui.label(get!("anim.label.unit"));
                egui::ComboBox::from_id_salt("anim_unit")
                    .selected_text(get!(unit_key(edited.unit)))
                    .show_ui(ui, |ui| {
                        for unit in [
                            Unit::Meters,
                            Unit::LegLengths,
                            Unit::ArmLengths,
                            Unit::HipHeights,
                        ] {
                            if ui.selectable_label(edited.unit == unit, get!(unit_key(unit))).clicked() && edited.unit != unit {
                                // Rescaled with it, so a switch of unit does not move a key.
                                crate::common::skeleton::play::reunit(&mut edited, unit, &rig);
                                changed = true;
                            }
                        }
                    });
            });
        }

        if clip.clock == Clock::Stride {
            ui.horizontal(|ui| {
                ui.label(get!("anim.label.timing"));
                egui::ComboBox::from_id_salt("anim_timing")
                    .selected_text(edited.timing.label())
                    .show_ui(ui, |ui| {
                        for timing in Timing::offered(rig.anatomy().feet.len()) {
                            changed |= ui.selectable_value(&mut edited.timing, timing, timing.label()).changed();
                        }
                    });
            });
        }

        let has_turn = edited.channel.has_turn();
        let place_label = match has_turn {
            true => "anim.label.place_combine",
            false => "anim.label.combine",
        };
        changed |= combine_row(ui, "anim_combine", place_label, &mut edited.combine);
        if let Some(turn) = edited.channel.turn_mut() {
            changed |= combine_row(ui, "anim_turn_combine", "anim.label.turn_combine", &mut turn.combine);
        }

        match &mut edited.channel {
            Channel::Rotation { bone, .. } | Channel::LookAt { bone, .. } => {
                ui.horizontal(|ui| {
                    ui.label(get!("anim.label.bone"));
                    egui::ComboBox::from_id_salt("anim_bone")
                        .selected_text(bone.clone())
                        .show_ui(ui, |ui| {
                            for name in rig.bones().iter().map(|b| b.name) {
                                if ui.selectable_label(bone == name, name).clicked()
                                    && bone != name
                                {
                                    *bone = name.to_string();
                                    changed = true;
                                }
                            }
                        });
                });
            }
            Channel::PropBone { bone, .. } | Channel::PropBoneOffset { bone, .. } => {
                let names: Vec<String> = self.editor.doc().bones.iter().map(|b| b.name.clone()).collect();
                ui.horizontal(|ui| {
                    ui.label(get!("anim.label.bone"));
                    egui::ComboBox::from_id_salt("anim_prop_bone").selected_text(bone.clone()).show_ui(ui, |ui| {
                        for name in names {
                            if ui.selectable_label(*bone == name, &name).clicked() && *bone != name {
                                *bone = name;
                                changed = true;
                            }
                        }
                    });
                });
            }
            Channel::Weight { controller, .. } => {
                ui.horizontal(|ui| {
                    ui.label(get!("anim.label.controller"));
                    egui::ComboBox::from_id_salt("anim_controller")
                        .selected_text(get!(controller.name_key()))
                        .show_ui(ui, |ui| {
                            for option in Controller::ALL {
                                changed |= ui.selectable_value(controller, option, get!(option.name_key())).changed();
                            }
                        });
                });
            }
            // The limb is chosen with the track and not changed afterward.
            Channel::Effector { chain, pole, .. } => {
                // Absent is the chain's own default, almost always right.
                ui.horizontal(|ui| {
                    let mut set = pole.is_some();
                    if ui.checkbox(&mut set, get!("anim.label.pole")).changed() {
                        // Seeded with the default, so switching the override on changes nothing until edited.
                        let seed = rig.anatomy().limb(chain.key()).map_or(Vec3::NEG_Z, |limb| limb.pole);
                        *pole = set.then_some(crate::common::skeleton::clip::Pole::toward(seed));
                        changed = true;
                    }
                });
                if let Some(pole) = pole {
                    egui::Grid::new("anim_pole_table").num_columns(2).show(ui, |ui| {
                        for (label, angle) in [("anim.axis.yaw", &mut pole.yaw), ("anim.axis.pitch", &mut pole.pitch)] {
                            ui.label(get!(label));
                            let mut degrees = angle.to_degrees();
                            if field(ui, egui::DragValue::new(&mut degrees).speed(0.5).fixed_decimals(2).suffix("°")).changed() {
                                *angle = degrees.to_radians();
                                changed = true;
                            }
                            ui.end_row();
                        }
                    });
                }
            }
            _ => {}
        }

        if changed {
            self.edit(|clip| {
                if let Some(track) = clip.tracks.get_mut(index) {
                    *track = edited;
                }
            });
        }
    }

    /// The per-axis control: what to move, where, in which space and unit, per axis.
    fn key(&mut self, ui: &mut Ui) {
        let picked: Vec<KeyAt> = self.selection.0.iter().copied().collect();
        if picked.is_empty() {
            ui.label(get!("anim.no_key"));
            return;
        }
        if picked.len() > 1 {
            ui.label(get!("anim.many_keys", "count", picked.len().to_string()));
            ui.separator();
        }

        // The first of the selection is shown; a write goes to every picked key of the same kind, and only
        // the changed fields are written.
        let first = picked[0];
        let Some(clip) = self.clip() else { return };
        let Some(track) = clip.tracks.get(first.track) else { return };

        let angles = track.channel.lane_is_rotation(first.lane);
        let Some(mut key) = track.channel.lane(first.lane).get(first.key).copied() else {
            return;
        };
        let original = key;
        let key = &mut key;

        let others = picked
            .iter()
            .filter(|at| {
                clip.tracks
                    .get(at.track)
                    .is_some_and(|track| track.channel.lane_is_rotation(at.lane) != angles)
            })
            .count();
        if others > 0 {
            ui.label(get!("anim.mixed_keys", "count", others.to_string()));
        }

        let mut changed = false;
        // Several keys keep their spacing and are moved on the strip.
        if picked.len() != 1 {
            ui.label(get!("anim.at", "time", format!("{:.3}", key.at)));
        }

        let weight = matches!(track.channel, Channel::Weight { .. });
        let labels = match (weight, angles) {
            (true, _) => &["anim.channel.weight"][..],
            (false, true) => &["anim.axis.pitch", "anim.axis.yaw", "anim.axis.roll"][..],
            (false, false) => &["anim.axis.x", "anim.axis.y", "anim.axis.z"][..],
        };
        let combine = match first.lane {
            Lane::Place => track.combine,
            Lane::Turn => track.channel.turn().map_or(track.combine, |turn| turn.combine),
        };
        let beneath = free_values(combine, self.handles.iter().find(|handle| {
            handle.track == first.track && handle.lane == first.lane && (handle.time - key.at).abs() < KEY_ON_THE_PLAYHEAD
        }));
        let mut reframed = None;
        // A table of a key toggle, a label, a field and whatever goes beside it, so the fields line up.
        egui::Grid::new("anim_key_table").num_columns(4).show(ui, |ui| {
            if picked.len() == 1 {
                ui.label("");
                ui.label(get!("anim.label.at"));
                let mut at = key.at;
                if field(ui, egui::DragValue::new(&mut at).speed(0.005).range(0.0..=clip.length).max_decimals(3)).changed()
                    // A time another key holds is passed over, since the field moves the key a step at a
                    // time and replacing would delete every key it crossed.
                    && clip.tracks.get(first.track).is_some_and(|track| {
                        track.channel.lane(first.lane).iter().enumerate().all(|(index, other)| {
                            index == first.key || (other.at - at).abs() >= crate::common::skeleton::clip::SAME_TIME
                        })
                    })
                {
                    let mut landed = None;
                    let by = at - key.at;
                    self.edit(|clip| {
                        let length = clip.length;
                        if let Some(track) = clip.tracks.get_mut(first.track) {
                            landed = track.channel.nudge(first.lane, &[first.key], by, length).first().copied();
                        }
                    });
                    // Through `nudge`, so the track re-sorts and the pick follows the key.
                    if let Some(key) = landed {
                        self.reselect = Some(KeyAt { track: first.track, lane: first.lane, key });
                    }
                }
                ui.end_row();
            }

            for (index, label) in labels.iter().enumerate() {
                let axis = &mut key.to[index];
                let keyed = !matches!(axis, Axis::Free);
                if key_toggle(ui, keyed).clicked() {
                    *axis = match keyed {
                        true => Axis::Free,
                        false => Axis::Value(beneath[index].unwrap_or(0.0)),
                    };
                    changed = true;
                }
                let color = match weight {
                    true => ui.visuals().text_color(),
                    false => axis_color(index),
                };
                ui.label(egui::RichText::new(get!(*label)).color(color));

                // A free axis shows what the layer beneath puts there; dragging it keys it.
                let stored = match *axis {
                    Axis::Value(value) => Some(value),
                    Axis::Ground { clearance } => Some(clearance),
                    Axis::Free => beneath[index],
                };
                match stored {
                    Some(stored) => {
                        // Degrees in the UI, radians stored.
                        let mut shown = match angles {
                            true => stored.to_degrees(),
                            false => stored,
                        };
                        let drag = match angles {
                            true => egui::DragValue::new(&mut shown).speed(0.25).fixed_decimals(2).suffix("°"),
                            false => egui::DragValue::new(&mut shown).speed(0.005).fixed_decimals(2),
                        };
                        let dragged = ui
                            .scope(|ui| {
                                if !keyed {
                                    ui.visuals_mut().override_text_color = Some(ui.visuals().weak_text_color());
                                }
                                field(ui, drag).changed()
                            })
                            .inner;
                        if dragged {
                            let number = match angles {
                                true => shown.to_radians(),
                                false => shown,
                            };
                            *axis = match axis {
                                Axis::Ground { .. } => Axis::Ground { clearance: number },
                                _ => Axis::Value(number),
                            };
                            changed = true;
                        }
                    }
                    None => {
                        ui.weak(get!("anim.axis.free"));
                    }
                }

                // Only a vertical place has a floor under it.
                if index == 1 && !angles && !weight {
                    let mut grounded = axis.is_ground();
                    if ui.checkbox(&mut grounded, get!("anim.axis.ground")).changed() {
                        // Keeps the typed number across the switch.
                        let carried = axis.offset().unwrap_or(0.0);
                        *axis = match grounded {
                            true => Axis::Ground { clearance: carried },
                            false => Axis::Value(carried),
                        };
                        changed = true;
                    }
                }
                ui.end_row();
            }

            // A point may be measured from another space than its track's, and blends there in the world.
            if matches!(track.channel, Channel::Effector { .. } | Channel::Weapon { .. } | Channel::LookAt { .. }) {
                ui.label("");
                ui.label(get!("anim.label.key_space"));
                // The frame in use, starred where it is the track's, which the key follows.
                let default = track.space;
                let named = |space: Space, label: String| match space == default {
                    true => format!("{label}*"),
                    false => label,
                };
                let in_use = key.space.unwrap_or(default);
                let mut choose = |ui: &mut Ui, space: Space, label: String| {
                    if ui.selectable_label(in_use == space, named(space, label)).clicked() && in_use != space {
                        reframed = Some(space);
                    }
                };
                let rig = self.rig();
                egui::ComboBox::from_id_salt("anim_key_space").selected_text(named(in_use, space_label(in_use))).show_ui(ui, |ui| {
                    // A grip track's keys are all read as offsets from the grip, whatever their own frame.
                    if default == Space::Grip {
                        choose(ui, Space::Grip, space_label(Space::Grip));
                        return;
                    }
                    for space in [Space::Body, Space::Carry, Space::Shoulders, Space::Weapon, Space::Eye] {
                        choose(ui, space, space_label(space));
                    }
                    ui.menu_button(get!("anim.space.bone"), |ui| {
                        for bone in rig.bones() {
                            choose(ui, Space::Bone(crate::common::skeleton::clip::BoneRef(bone.name)), bone.name.to_string());
                        }
                    });
                });
                ui.end_row();
            }
        });

        ui.separator();
        ui.horizontal(|ui| {
            ui.label(get!("anim.leaving"));
            egui::ComboBox::from_id_salt("anim_ease")
                .selected_text(get!(key.ease.name_key()))
                .show_ui(ui, |ui| {
                    for ease in Interpolation::ALL {
                        if ui
                            .selectable_label(key.ease == *ease, get!(ease.name_key()))
                            .clicked()
                            && key.ease != *ease
                        {
                            key.ease = *ease;
                            changed = true;
                        }
                    }
                });
        });

        // Carried rather than written, so the keys do not move; one undo step.
        if let Some(space) = reframed {
            self.reframe_keys(&picked, space);
            return;
        }
        if !changed {
            return;
        }

        // Through the gesture, so a drag on a number is one undo step.
        let written = KeyEdit::between(&original, key);
        self.edit(|clip| written.write_across(clip, &picked, angles));
    }

    /// On the menu bar so checking a leg-length clip on another build is one click.
    fn preview_picker(&mut self, ui: &mut Ui) {
        ui.label(get!("prop.scene.figure"));
        egui::ComboBox::from_id_salt("anim_figure")
            .selected_text(match self.figure.0 {
                Some(class) => class.name(),
                None => get!("prop.scene.no_figure"),
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.figure.0, None, get!("prop.scene.no_figure"));
                for class in Class::known().into_iter() {
                    ui.selectable_value(&mut self.figure.0, Some(class), class.name());
                }
            });

        if self.figure.0.is_none() {
            return;
        }
        let (layer, _) = self.played_as();
        if layer == Layer::Taunt {
            ui.checkbox(&mut self.anim.moving, get!("anim.label.moving"));
        }
        if layer != Layer::Locomotion {
            ui.label(get!("anim.label.underlay"));
            egui::ComboBox::from_id_salt("anim_underlay")
                .selected_text(match self.anim.underlay {
                    Some(state) => get!(&format!("animation.states.{}", state.clip_name())),
                    None => get!("anim.underlay.rest"),
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.anim.underlay, None, get!("anim.underlay.rest"));
                    for state in <AnimationState as strum::IntoEnumIterator>::iter() {
                        let name = get!(&format!("animation.states.{}", state.clip_name()));
                        ui.selectable_value(&mut self.anim.underlay, Some(state), name);
                    }
                });
        }
        ui.checkbox(&mut self.stage.holding, get!("anim.label.holding"));
        let before = self.stage.anchor;
        ui.label(get!("anim.label.anchor"));
        egui::ComboBox::from_id_salt("anim_anchor")
            .selected_text(get!(self.stage.anchor.name_key()))
            .show_ui(ui, |ui| {
                for anchor in Anchor::ALL {
                    ui.selectable_value(&mut self.stage.anchor, anchor, get!(anchor.name_key()));
                }
            });
        if self.stage.anchor != before {
            // The figure changed height; frame again once it is posed.
            self.anim.pending_frame = true;
        }
    }

    fn played_as(&self) -> (Layer, crate::common::skeleton::play::Regions) {
        let rig = self.rig();
        crate::anim::played_as(self.anim, self.body, self.layer_claims, rig.anatomy())
    }

    /// The clip's own problems, and any track outside its layer's claim.
    fn problems_of(&self, clip: &Clip, rig: &crate::common::skeleton::Skeleton) -> Vec<ClipProblem> {
        let mut problems = clip.problems(|bone| rig.index_of(bone).is_some());
        for track in self.played_as().1.uncovered_tracks(clip, rig) {
            problems.push(ClipProblem { track: Some(track), message: get!("anim.problem.unclaimed") });
        }
        for (index, track) in clip.tracks.iter().enumerate() {
            if track.timing.foot().is_some_and(|foot| foot >= rig.anatomy().feet.len()) {
                problems.push(ClipProblem { track: Some(index), message: get!("anim.problem.no_foot") });
            }
            if let Space::Bone(bone) = track.space
                && rig.index_of(bone.0).is_none()
            {
                problems.push(ClipProblem { track: Some(index), message: get!("anim.problem.unknown_bone", "bone", bone.0) });
            }
            if let Channel::Effector { chain, .. } = &track.channel
                && rig.anatomy().limb(chain.key()).is_none()
            {
                let message = get!("anim.problem.unknown_limb", "limb", chain.label());
                problems.push(ClipProblem { track: Some(index), message });
            }
            // Against the prop open beside it, which is the one a weapon clip plays on.
            if let Channel::PropBone { bone, .. } | Channel::PropBoneOffset { bone, .. } = &track.channel
                && !self.editor.doc().bones.iter().any(|known| &known.name == bone)
            {
                let message = get!("anim.problem.unknown_prop_bone", "bone", bone);
                problems.push(ClipProblem { track: Some(index), message });
            }
        }
        problems
    }

    fn problems(&mut self, ui: &mut Ui) {
        let Some(clip) = self.clip() else { return };
        // The rig on screen, so a bone missing on one build is reported against it.
        let rig = self.rig();
        for problem in self.problems_of(&clip, &rig) {
            // Named as the strip names the row.
            let text = match problem.track.and_then(|index| clip.tracks.get(index)) {
                Some(track) => format!(
                    "{}: {}",
                    crate::anim::timeline::track_name(track),
                    problem.message,
                ),
                None => problem.message,
            };
            ui.colored_label(PROBLEM_COLOR, text);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn panels(
    mut contexts: EguiContexts,
    mut layout: ResMut<AnimPanels>,
    mut editor: ResMut<PropEditor>,
    mut body: ResMut<BodyClips>,
    mut anim: ResMut<AnimEditor>,
    mut figure: ResMut<ScaleFigure>,
    mut stage: ResMut<FigureStage>,
    mut cursor: ResMut<TimelineCursor>,
    mut selection: ResMut<TimelineSelection>,
    mut view: ResMut<TimelineView>,
    grab: Res<crate::anim::timeline::TimelineGrab>,
    mut multicam: ResMut<MulticamState>,
    mut next_mode: ResMut<NextState<AppMode>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    role: Option<Res<NetRole>>,
    mut files: AnimFiles,
) {
    let Ok(ctx) = contexts.ctx_mut() else { return };
    let ctx = ctx.clone();

    let mut viewport_ui = Ui::new(
        ctx.clone(),
        Id::new("grackle_anim_viewport"),
        UiBuilder::new()
            .layer_id(LayerId::background())
            .max_rect(ctx.viewport_rect()),
    );

    let mut requested: Option<AppMode> = None;
    let mut choose_a_prop = false;
    let recent = files.recent.of(DocumentKind::Animation).to_vec();
    let mut tabs = AnimTabs {
        editor: &mut editor,
        body: &mut body,
        anim: &mut anim,
        figure: &mut figure,
        builds: &files.builds,
        builds_changed: files.builds.last_changed(),
        rigs: &files.rigs,
        layer_claims: &files.layer_claims,
        layer_blends: &files.layer_blends,
        stage: &mut stage,
        cursor: &mut cursor,
        selection: &selection,
        handles: &files.readings.handles,
        frames: files.readings.frames.as_ref(),
        mode: &mut requested,
        clear_keys: false,
        select_keys: None,
        reselect: None,
        file: None,
        edit: None,
        deleting: layout.deleting.take(),
    };

    layout.menu_bar_height = egui::Panel::top("anim_menu_bar")
        .resizable(false)
        .show(&mut viewport_ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                // `mode_menu` names `AppMode::Animation` outright: this system is gated on it.
                file_menu(ui, DocumentKind::Animation, &recent, &mut tabs.file);
                let available = edit_availability(tabs.anim.source, tabs.editor, tabs.body);
                edit_menu(ui, available, &mut tabs.edit);
                mode_menu(ui, AppMode::Animation, role.as_deref(), tabs.mode);
                ui.separator();
                // What Save will write: the clip and its document.
                let (document, dirty) = match tabs.anim.source {
                    ClipSource::Prop => (prop_file_name(tabs.editor), tabs.editor.dirty),
                    ClipSource::Body => (get!("anim.library.body_pack"), tabs.body.dirty),
                };
                let clip = tabs
                    .anim
                    .selected
                    .clone()
                    .unwrap_or_else(|| get!("anim.no_clips"));
                let document = format!("{document}{}", if dirty { "*" } else { "" });
                ui.label(format!("{clip} —"));
                match tabs.anim.source {
                    ClipSource::Prop => {
                        if ui.button(document).clicked() {
                            choose_a_prop = true;
                        }
                    }
                    ClipSource::Body => {
                        ui.label(document);
                    }
                }

                ui.separator();
                tabs.preview_picker(ui);
            });
        })
        .response
        .rect
        .height();

    let dock_frame = crate::common::dock::dock_panel_frame(viewport_ui.style());
    layout.left_width = egui::Panel::left("anim_left")
        .resizable(true)
        .frame(dock_frame)
        .show(&mut viewport_ui, |ui| {
            DockArea::new(&mut layout.left)
                .id(Id::new("egui_dock::DockArea::anim_left"))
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

    layout.right_width = egui::Panel::right("anim_right")
        .resizable(true)
        .frame(dock_frame)
        .show(&mut viewport_ui, |ui| {
            DockArea::new(&mut layout.right)
                .id(Id::new("egui_dock::DockArea::anim_right"))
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

    // Reserved, not drawn: egui owns the layout (the viewports shrink, the splitter is egui's), Bevy UI
    // owns the pixels. `Frame::NONE` stops egui painting over the nodes, and the hover sense makes
    // `is_pointer_over_egui` true across the strip so an orbit cannot start on it. The transport is the
    // one thing egui paints, in its own frame at the top.
    let panel = egui::Panel::bottom("anim_timeline")
        .resizable(true)
        .frame(egui::Frame::NONE)
        .default_size(DEFAULT_STRIP)
        .min_size(DEFAULT_STRIP * 0.5)
        .show(&mut viewport_ui, |ui| {
            egui::Frame::new()
                .fill(ui.visuals().panel_fill)
                .inner_margin(egui::Margin::symmetric(6, 3))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| tabs.transport(ui));
                });
            let rest = ui.available_rect_before_wrap();
            ui.allocate_rect(rest, egui::Sense::hover());
            rest
        });
    layout.timeline_height = panel.response.rect.height();
    let strip = panel.inner;

    // egui points differ from Bevy logical pixels when the context is zoomed; converted here so the
    // timeline uses one coordinate system.
    view.rect = strip_rect(
        Rect::from_corners(
            Vec2::new(strip.min.x, strip.min.y),
            Vec2::new(strip.max.x, strip.max.y),
        ),
        ctx.zoom_factor(),
    );
    tabs.track_headers(&mut viewport_ui, view.rect, ctx.zoom_factor());
    let copied = tabs.lane_menu(&ctx, &view, &mut layout.lane_menu, files.clipboard.as_deref_mut());
    if let (Some(text), Some(clipboard)) = (copied, files.clipboard.as_deref_mut()) {
        clipboard.set_text(&text);
    }

    let clear_keys = tabs.clear_keys;
    let select_keys = tabs.select_keys.take();
    let reselect = tabs.reselect;
    let asked = tabs.file.take().or_else(|| files.library.take(DocumentKind::Prop));
    let edit = tabs.edit;
    layout.deleting = tabs.deleting.take();
    drop(tabs);
    if let Some(doomed) = layout.deleting.clone() {
        let to_trash = matches!(doomed, Doomed::BodyClip(_));
        let more = |ui: &mut Ui| {
            if to_trash {
                ui.weak(get!("library.delete.to_trash_on_save"));
            }
        };
        match confirm_delete(&ctx, Id::new("anim_confirm_delete"), doomed.name(), more) {
            Some(true) => {
                layout.deleting = None;
                delete(doomed, &mut anim, &mut editor, &mut body);
            }
            Some(false) => layout.deleting = None,
            None => {}
        }
    }
    if choose_a_prop {
        files.library.choose(DocumentKind::Prop, None);
    }
    if clear_keys {
        selection.0.clear();
    }
    if let Some(key) = reselect {
        selection.0 = [key].into();
    }
    if let Some(keys) = select_keys {
        selection.0 = keys;
    }
    // What Recent and the demos open is a prop, so it is the prop's edits they would throw away.
    let mut asked = layout.discard.guard(asked, editor.dirty);
    if let Some(discarded) = layout.discard.show(&ctx) {
        asked = Some(discarded);
    }
    handle_files(asked, &mut anim, &mut editor, &mut body, &mut files);
    handle_edit(edit, anim.source, &mut editor, &mut body, &files.assets);

    // Using the pointer, or with something floating under it (a menu, a combo list). Background panels
    // tile the window; anything above them was opened.
    let floating = ctx.pointer_hover_pos().is_some_and(|at| {
        ctx.layer_id_at(at)
            .is_some_and(|layer| layer.order != egui::Order::Background)
    });
    layout.egui_wants_pointer = ctx.egui_is_using_pointer() || floating;

    // Both documents, since a gesture left open on the hidden one would absorb the next edit. The grab
    // clause is needed because egui is not "using the pointer" during a timeline drag, which would
    // otherwise close the gesture every frame.
    if !ctx.egui_is_using_pointer() && !ctx.egui_wants_keyboard_input() && grab.0.is_none() && !files.handle_grab.dragging() {
        editor.end_gesture();
        body.end_gesture();
    }

    if let Some(mode) = requested {
        next_mode.set(mode);
    }

    if let Ok(window) = windows.single() {
        multicam.reserve(
            Insets {
                left: layout.left_width,
                right: layout.right_width,
                top: layout.menu_bar_height,
                // The strip alone; a bottom dock added later would add its height here.
                bottom: layout.timeline_height,
            },
            window,
        );
    }
}

/// One undo step in the document it is in.
fn delete(doomed: Doomed, anim: &mut AnimEditor, editor: &mut PropEditor, body: &mut BodyClips) {
    let source = match &doomed {
        Doomed::PropClip(name) => {
            editor.begin_gesture();
            editor.doc_mut().animations.clips.remove(name);
            ClipSource::Prop
        }
        Doomed::BodyClip(name) => {
            body.edit(|clips| clips.remove(name));
            ClipSource::Body
        }
        Doomed::Taunt(key) => {
            body.edit_taunts(|taunts| taunts.retain(|(named, _)| named != key));
            if anim.taunt.as_deref() == Some(key.as_str()) {
                anim.taunt = None;
            }
            return;
        }
    };
    if anim.source == source && anim.selected.as_deref() == Some(doomed.name()) {
        anim.selected = None;
        anim.track = None;
    }
}

/// Answer the File menu for whichever document the source edits. A prop's clips live in its `.gpp`,
/// so every action is `prop::ui::handle_files`. The body clips are a pack: Open re-reads the packs,
/// Save As asks which pack, and New is an empty set (every state on its built-in pose, one undo
/// step). A recent file or a demo is a prop, so it switches the source to it.
fn handle_files(
    action: Option<FileAction>,
    anim: &mut AnimEditor,
    editor: &mut PropEditor,
    body: &mut BodyClips,
    files: &mut AnimFiles,
) {
    if action.as_ref().and_then(FileAction::opens).is_some() && anim.source != ClipSource::Prop {
        anim.source = ClipSource::Prop;
        anim.selected = None;
        anim.track = None;
    }
    let source = anim.source;
    // Answered first so it reads the same from any source.
    if action == Some(FileAction::Quit) {
        info!("Quitting from the File menu");
        files.exit.write(AppExit::Success);
        return;
    }

    match source {
        ClipSource::Prop => {
            crate::prop::ui::handle_files(action, editor, &files.prop, &mut files.recent, &mut files.problems, DocumentKind::Animation)
        }
        ClipSource::Body => {
            // Polled every frame: the chooser answers on its own thread, seconds later.
            if let Some(pack) = files.body.take() {
                save_the_body_clips(body, &pack);
            }
            match action {
                Some(FileAction::New) => {
                    body.clear();
                    info!("Every state is back on its built-in pose");
                }
                Some(FileAction::Open) => {
                    let count = body.reload(&files.assets);
                    info!("Re-read {count} body animation(s) from the packs");
                }
                Some(FileAction::Save) => save_the_body_clips(body, &BodyClips::default_pack()),
                Some(FileAction::SaveAs) => files.body.ask_where_to_save(),
                Some(
                    FileAction::OpenPath(_)
                    | FileAction::Demo(_)
                    | FileAction::Quit
                    | FileAction::Library
                    | FileAction::Create(_),
                )
                | None => {}
            }
        }
    }
}

/// The body clips are a pack with no single file, so "something to go back to" is having changed
/// them.
fn edit_availability(source: ClipSource, editor: &PropEditor, body: &BodyClips) -> EditAvailability {
    match source {
        ClipSource::Prop => crate::prop::ui::edit_availability(editor),
        ClipSource::Body => EditAvailability {
            undo: body.can_undo(),
            redo: body.can_redo(),
            revert: body.dirty,
        },
    }
}

/// The body clips revert through `BodyClips::reload`, one undo step.
fn handle_edit(
    action: Option<EditAction>,
    source: ClipSource,
    editor: &mut PropEditor,
    body: &mut BodyClips,
    assets: &Assets,
) {
    match source {
        ClipSource::Prop => crate::prop::ui::handle_edit(action, editor),
        ClipSource::Body => match action {
            Some(EditAction::Undo) => body.undo(),
            Some(EditAction::Redo) => body.redo(),
            Some(EditAction::Revert) => {
                let count = body.reload(assets);
                info!("Reverted to the {count} body animation(s) in the packs");
            }
            None => {}
        },
    }
}

fn save_the_body_clips(body: &mut BodyClips, pack: &std::path::Path) {
    match body.save(pack) {
        Ok(count) => info!("Saved {count} body animation(s) to {}", pack.display()),
        Err(why) => error!("Could not save the body animations to {}: {why}", pack.display()),
    }
}

/// The animation editor's file and undo chords, reaching whichever document the source selector
/// names.
fn anim_shortcuts(
    actions: Res<crate::common::keybind::Actions>,
    mut anim: ResMut<AnimEditor>,
    mut editor: ResMut<PropEditor>,
    mut body: ResMut<BodyClips>,
    mut files: AnimFiles,
) {
    let chords = crate::common::shortcuts::chords(&actions);

    let edit = match (chords.redo, chords.undo) {
        (true, _) => Some(EditAction::Redo),
        (false, true) => Some(EditAction::Undo),
        _ => None,
    };
    handle_edit(edit, anim.source, &mut editor, &mut body, &files.assets);

    if let Some(action) = FileAction::from_chords(chords) {
        handle_files(Some(action), &mut anim, &mut editor, &mut body, &mut files);
    }
}

fn clock_key(clock: Clock) -> &'static str {
    match clock {
        Clock::Seconds => "anim.clock.seconds",
        Clock::Stride => "anim.clock.stride",
        Clock::Shared => "anim.clock.shared",
    }
}

/// Every rig's six regions by their translated names; a rig's own as its file names them.
fn region_label(name: &str) -> String {
    match crate::common::skeleton::play::Regions::named(name) {
        Some(_) => get!(&format!("anim.region.{}", name.replace('.', "_"))),
        None => name.to_string(),
    }
}

fn space_label(space: Space) -> String {
    match space {
        Space::Body => get!("anim.space.body"),
        Space::Carry => get!("anim.space.carry"),
        Space::Shoulders => get!("anim.space.shoulders"),
        Space::Weapon => get!("anim.space.weapon"),
        Space::Eye => get!("anim.space.eye"),
        Space::Grip => get!("anim.space.grip"),
        Space::Bone(bone) => get!("anim.space.on_bone", "bone", bone.0),
    }
}

fn unit_key(unit: Unit) -> &'static str {
    match unit {
        Unit::Meters => "anim.unit.meters",
        Unit::LegLengths => "anim.unit.leg_lengths",
        Unit::ArmLengths => "anim.unit.arm_lengths",
        Unit::HipHeights => "anim.unit.hip_heights",
    }
}

fn combine_key(combine: Combine) -> &'static str {
    match combine {
        Combine::Replace => "anim.combine.replace",
        Combine::Compose => "anim.combine.compose",
    }
}

/// What each free axis of a key takes from the layer beneath, in the key's own units (radians for
/// a turn). Composing, nothing; replacing, the figure's reading, which is only there for a key on the
/// playhead.
fn free_values(combine: Combine, handle: Option<&TrackHandle>) -> [Option<f32>; 3] {
    match (combine, handle.map(|handle| handle.kind)) {
        (Combine::Compose, _) => [Some(0.0); 3],
        (Combine::Replace, Some(HandleKind::Move { local, .. })) => local.to_array().map(Some),
        (Combine::Replace, Some(HandleKind::Turn { now, .. })) => {
            crate::common::rotation::euler_from_quat(now).to_array().map(Some)
        }
        (Combine::Replace, None) => [None; 3],
    }
}

fn combine_row(ui: &mut Ui, id: &str, label: &str, combine: &mut Combine) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(get!(label));
        egui::ComboBox::from_id_salt(id).selected_text(get!(combine_key(*combine))).show_ui(ui, |ui| {
            for option in [Combine::Replace, Combine::Compose] {
                changed |= ui.selectable_value(combine, option, get!(combine_key(option))).changed();
            }
        });
    });
    changed
}

/// A diamond, filled while the axis is keyed.
/// Points wide, so the Inspector's number fields line up in their tables.
const FIELD_WIDTH: f32 = 80.0;

fn field(ui: &mut Ui, drag: egui::DragValue) -> egui::Response {
    ui.add_sized([FIELD_WIDTH, ui.spacing().interact_size.y], drag)
}

fn key_toggle(ui: &mut Ui, keyed: bool) -> egui::Response {
    let size = ui.spacing().interact_size.y * 0.6;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click());
    let visuals = ui.style().interact(&response);
    let center = rect.center();
    let half = size * 0.45;
    let diamond = vec![
        center + egui::vec2(0.0, -half),
        center + egui::vec2(half, 0.0),
        center + egui::vec2(0.0, half),
        center + egui::vec2(-half, 0.0),
    ];
    let fill = match keyed {
        true => visuals.fg_stroke.color,
        false => egui::Color32::TRANSPARENT,
    };
    ui.painter().add(egui::Shape::convex_polygon(diamond, fill, visuals.fg_stroke));
    response.on_hover_text(get!(match keyed {
        true => "anim.axis.keyed",
        false => "anim.axis.free",
    }))
}

/// The viewport's arrow and ring color for an axis.
fn axis_color(index: usize) -> egui::Color32 {
    let [r, g, b, _] = crate::prop::gizmo::AXIS_COLORS[index].to_srgba().to_u8_array();
    egui::Color32::from_rgb(r, g, b)
}

/// A track that drives a bone or limb is chosen in a submenu, so it arrives pointing at the right
/// thing.
enum NewTrack {
    One(Channel),
    Choose(Vec<(String, Channel)>),
}

/// Each with its emptiest form. A new channel joins here beside its arm in `apply`.
fn new_tracks(
    rig: &crate::common::skeleton::Skeleton,
    prop_bones: &[crate::prop::rig::PropBone],
) -> [(&'static str, NewTrack); 8] {
    let bones = rig
        .bones()
        .iter()
        .map(|bone| {
            (
                bone.name.to_string(),
                Channel::Rotation {
                    bone: bone.name.to_string(),
                    keys: Vec::new(),
                },
            )
        })
        .collect();
    let limbs = rig
        .anatomy()
        .limbs
        .iter()
        .map(|limb| {
            let chain = ChainRef::named(limb.name);
            (chain.label(), Channel::Effector { chain, pole: None, keys: Vec::new(), turn: Default::default() })
        })
        .collect();
    let looks = rig
        .bones()
        .iter()
        .map(|bone| (bone.name.to_string(), Channel::LookAt { bone: bone.name.to_string(), keys: Vec::new() }))
        .collect();
    let turns = prop_bones
        .iter()
        .map(|bone| (bone.name.clone(), Channel::PropBone { bone: bone.name.clone(), keys: Vec::new() }))
        .collect();
    let slides = prop_bones
        .iter()
        .map(|bone| (bone.name.clone(), Channel::PropBoneOffset { bone: bone.name.clone(), keys: Vec::new() }))
        .collect();
    let weights = Controller::ALL
        .iter()
        .map(|controller| (get!(controller.name_key()), Channel::Weight { controller: *controller, keys: Vec::new() }))
        .collect();
    [
        ("anim.channel.rotation", NewTrack::Choose(bones)),
        ("anim.channel.look_at", NewTrack::Choose(looks)),
        ("anim.channel.weight", NewTrack::Choose(weights)),
        ("anim.channel.effector", NewTrack::Choose(limbs)),
        ("anim.channel.root", NewTrack::One(Channel::Root { keys: Vec::new() })),
        ("anim.channel.weapon", NewTrack::One(Channel::Weapon { keys: Vec::new(), turn: Default::default() })),
        ("anim.channel.prop_bone", NewTrack::Choose(turns)),
        ("anim.channel.prop_bone_offset", NewTrack::Choose(slides)),
    ]
}

/// Only the fields one Inspector edit changed, so writing across a selection does not collapse it
/// onto the first key or write an angle into a coordinate.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct KeyEdit {
    pub axes: [Option<Axis>; 3],
    pub ease: Option<Interpolation>,
    /// `Some(None)` puts a key back on its track's space.
    pub space: Option<Option<Space>>,
}

impl KeyEdit {
    pub fn between(before: &Key, after: &Key) -> KeyEdit {
        let mut edit = KeyEdit::default();
        for axis in 0..3 {
            if before.to[axis] != after.to[axis] {
                edit.axes[axis] = Some(after.to[axis]);
            }
        }
        if before.ease != after.ease {
            edit.ease = Some(after.ease);
        }
        if before.space != after.space {
            edit.space = Some(after.space);
        }
        edit
    }

    /// Onto keys of the same kind only. The time is never written.
    pub fn write_across(&self, clip: &mut Clip, picked: &[KeyAt], angles: bool) {
        for at in picked {
            let Some(track) = clip.tracks.get_mut(at.track) else { continue };
            if track.channel.lane_is_rotation(at.lane) != angles {
                continue;
            }
            let Some(key) = track.channel.lane_mut(at.lane).and_then(|keys| keys.get_mut(at.key)) else { continue };
            for (axis, written) in self.axes.iter().enumerate() {
                if let Some(written) = written {
                    key.to[axis] = *written;
                }
            }
            if let Some(ease) = self.ease {
                key.ease = ease;
            }
            if let Some(space) = self.space {
                key.space = space;
            }
        }
    }
}

/// The game's own constants, so a newly played clip is offered here.
const PLAYED_PROP_CLIPS: &[&str] = &[crate::game::held::DEPLOY];

fn prop_file_name(editor: &PropEditor) -> String {
    editor
        .path
        .as_ref()
        .and_then(|path| path.file_name())
        .map_or_else(|| get!("anim.library.unsaved"), |name| name.to_string_lossy().into_owned())
}

/// Counting rather than asking, so no dialog stands before the first keyframe; the name is editable.
fn unused_name(stem: &str, taken: &[String]) -> String {
    (1..)
        .map(|n| format!("{stem}{n}"))
        .find(|name| !taken.contains(name))
        .unwrap_or_else(|| stem.to_string())
}

/// Out of the closure so it is testable without an egui context.
pub fn strip_rect(reserved: Rect, zoom: f32) -> Rect {
    Rect::from_corners(
        Vec2::new(reserved.min.x * zoom, reserved.min.y * zoom + SPLITTER_BAND),
        Vec2::new(reserved.max.x * zoom, reserved.max.y * zoom),
    )
}

#[cfg(test)]
mod tests {
    use crate::common::skeleton::default_humanoid;
    use super::*;

    /// `clip1` taken and `clip2` free must give `clip2`; a repeated name would silently replace a clip
    /// through the `BTreeMap` insert.
    #[test]
    fn a_new_name_is_one_nothing_else_has() {
        let taken = vec!["clip1".to_string(), "clip3".to_string()];
        assert_eq!(unused_name("clip", &[]), "clip1");
        assert_eq!(unused_name("clip", &taken), "clip2");
        assert_eq!(
            unused_name("clip", &["clip1".into(), "clip2".into()]),
            "clip3",
        );
    }

    fn two_tracks() -> Clip {
        let key = |at: f32, to: [f32; 3]| Key::all(at, to, Interpolation::Linear);
        Clip {
            length: 1.0,
            tracks: vec![
                Track {
                    combine: Combine::Replace,
                    space: Space::Body,
                    unit: Unit::Meters,
                    enabled: true,
                    timing: Default::default(),
                    channel: Channel::Weapon {
                        keys: vec![key(0.0, [0.1, 0.2, 0.3]), key(0.5, [0.4, 0.5, 0.6])],
                        turn: Default::default(),
                    },
                },
                Track {
                    channel: Channel::Rotation {
                        bone: "chest".into(),
                        keys: vec![key(0.0, [1.0, 1.0, 1.0])],
                    },
                    ..Track::rotation("chest")
                },
            ],
            ..Clip::default()
        }
    }

    /// Touching one field on several keys must not collapse them onto the first key's target.
    /// Fails if a free axis reads anything but the figure's number on a replacing track, or no
    /// change on a composing one.
    #[test]
    fn a_free_axis_reads_what_is_beneath_it() {
        let handle = TrackHandle {
            track: 0,
            lane: Lane::Place,
            time: 0.0,
            at: Vec3::ZERO,
            kind: HandleKind::Move { frame: Quat::IDENTITY, scale: 1.0, local: Vec3::new(0.1, 0.2, 0.3) },
            short_of: None,
            pole: None,
        };
        assert_eq!(free_values(Combine::Replace, Some(&handle)), [Some(0.1), Some(0.2), Some(0.3)]);
        assert_eq!(free_values(Combine::Compose, Some(&handle)), [Some(0.0); 3]);
        assert_eq!(free_values(Combine::Replace, None), [None; 3], "a key off the playhead has no reading");
    }

    #[test]
    fn a_multi_key_edit_writes_only_what_changed() {
        let mut clip = two_tracks();
        let picked = [KeyAt { track: 0, lane: Lane::Place, key: 0 }, KeyAt { track: 0, lane: Lane::Place, key: 1 }];
        let before = clip.tracks[0].channel.keys()[0];
        let mut after = before;
        after.to[1] = Axis::ON_THE_GROUND;
        after.ease = Interpolation::CubicOut;

        KeyEdit::between(&before, &after).write_across(&mut clip, &picked, false);

        let keys = clip.tracks[0].channel.keys();
        assert_eq!(keys[1].to[0], Axis::Value(0.4), "an untouched axis was overwritten");
        assert_eq!(keys[1].to[2], Axis::Value(0.6), "an untouched axis was overwritten");
        assert_eq!(keys[1].to[1], Axis::ON_THE_GROUND);
        assert_eq!(keys[1].ease, Interpolation::CubicOut);
        assert_eq!(keys[1].at, 0.5, "the time was written across");
    }

    #[test]
    fn a_multi_key_edit_skips_keys_of_another_kind() {
        let mut clip = two_tracks();
        let picked = [KeyAt { track: 0, lane: Lane::Place, key: 0 }, KeyAt { track: 1, lane: Lane::Place, key: 0 }];
        let before = clip.tracks[0].channel.keys()[0];
        let mut after = before;
        after.to[0] = Axis::Value(9.0);

        KeyEdit::between(&before, &after).write_across(&mut clip, &picked, false);

        assert_eq!(clip.tracks[0].channel.keys()[0].to[0], Axis::Value(9.0));
        assert_eq!(
            clip.tracks[1].channel.keys()[0].to[0],
            Axis::Value(1.0),
            "meters were written into an angle",
        );
    }

    /// The list is hand-written beside `apply`'s arms, so a forgotten channel could not be authored.
    #[test]
    fn every_kind_of_track_can_be_added() {
        let mut kinds = std::collections::BTreeSet::new();
        let bones = [crate::prop::rig::PropBone::new("lid", Vec3::ZERO)];
        for (_, entry) in new_tracks(default_humanoid(), &bones) {
            let channels: Vec<Channel> = match entry {
                NewTrack::One(channel) => vec![channel],
                NewTrack::Choose(options) => {
                    assert!(!options.is_empty(), "a submenu with nothing in it");
                    options.into_iter().map(|(_, channel)| channel).collect()
                }
            };
            for channel in channels {
                assert_eq!(channel.key_count(), 0, "a new track arrived with keys on it");
                kinds.insert(channel.kind_key());
            }
        }
        assert_eq!(kinds.len(), 8, "a kind of track cannot be made: {kinds:?}");
    }

    #[test]
    fn the_bone_submenu_offers_every_bone() {
        let rig = default_humanoid();
        let (_, NewTrack::Choose(options)) = &new_tracks(rig, &[])[0] else {
            panic!("bones are chosen from a submenu");
        };
        assert_eq!(options.len(), rig.bones().len());
        for ((label, channel), bone) in options.iter().zip(rig.bones()) {
            assert_eq!(label, bone.name);
            assert!(matches!(channel, Channel::Rotation { bone: named, .. } if named == bone.name));
        }
    }

    /// Too little and the bottom keys draw under the viewports; too much and there is a dead band.
    #[test]
    fn the_reserved_strip_does_not_overlap_a_viewport() {
        let window = Vec2::new(1600.0, 900.0);
        let reserved = Rect::from_corners(Vec2::new(0.0, 720.0), Vec2::new(1600.0, 900.0));

        let strip = strip_rect(reserved, 1.0);
        let viewport_bottom = window.y - reserved.height();

        assert!(
            strip.min.y >= viewport_bottom,
            "the strip starts above the viewports: {} vs {viewport_bottom}",
            strip.min.y,
        );
        assert!(strip.max.y <= window.y, "the strip runs off the window");
        assert!(
            strip.min.y - viewport_bottom <= SPLITTER_BAND + 1e-3,
            "more was reserved than the strip uses",
        );
    }

    /// Ignoring the context's zoom misplaces the strip on a scaled display.
    #[test]
    fn a_zoomed_context_still_lands_on_the_right_pixels() {
        let reserved = Rect::from_corners(Vec2::new(0.0, 360.0), Vec2::new(800.0, 450.0));
        let strip = strip_rect(reserved, 2.0);
        assert!((strip.max.x - 1600.0).abs() < 1e-3);
        assert!((strip.max.y - 900.0).abs() < 1e-3);
    }

    /// Otherwise the lanes start off the right edge and nothing draws.
    #[test]
    fn the_names_column_fits_the_narrowest_strip() {
        use crate::anim::timeline::NAMES_WIDTH;
        let view = TimelineView {
            rect: Rect::from_corners(Vec2::new(0.0, 0.0), Vec2::new(NAMES_WIDTH * 2.0, 40.0)),
            ..TimelineView::default()
        };
        assert!(view.lanes_left() < view.rect.max.x);
    }
}
