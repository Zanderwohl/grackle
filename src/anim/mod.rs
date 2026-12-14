//! The animation editor: a timeline over a prop's clips and the pack's body clips.
//!
//! Its own [`AppMode`] sharing the prop editor's scene (stage, lights, cameras, world hiding) by
//! widening `prop::view`'s run conditions, and editing the same [`PropEditor`] document, so there is
//! one open file, one undo stack and one save.
//!
//! The strip is Bevy UI under an egui bottom panel that is reserved but not drawn (`Frame::NONE`
//! with a hover sense). The viewports shrink for it, and `EditorInputPlugin` and `prop::camera`
//! already bail on `is_pointer_over_egui`, so an orbit cannot start on the timeline. egui does paint
//! the transport and the track headers there; the strip's input never reads those places.

pub mod body;
pub mod handles;
pub mod key_menu;
pub mod timeline;
pub mod ui;

use crate::common::keybind::{Action, Actions};
use crate::editor::scroll::Scroll;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::common::app_mode::AppMode;
use crate::common::skeleton::clip::{Clip, Lane};
use crate::common::skeleton::play::{key_the_lane, Layer, LayerClaims, Playing, Regions};
use crate::common::skeleton::state::AnimationState;
use crate::common::taunt::{TauntSpec, TauntTurning};
use crate::prop::document::PropEditor;
use crate::prop::figure::FigurePerformance;
use crate::prop::view::PropSceneSystems;

use timeline::{
    grab_radius, key_at, snap_step, keys_within, lay_out_the_timeline, over_ruler,
    spawn_the_strip, take_the_strip_down, DraggedTrack, Grab, KeyAt,
    ShownClip, TimelineCursor, TimelineGrab, TimelinePools, TimelineSelection, TimelineView,
};

/// A weapon's motion rides in its `.gpp` beside its hold; a body's belongs to the pack, named by its
/// state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipSource {
    #[default]
    Prop,
    /// One per `AnimationState`.
    Body,
}

#[derive(Resource, Debug, Default)]
pub struct AnimEditor {
    pub source: ClipSource,
    /// A name rather than an index into the sorted `BTreeMap`, which would shift as clips are added.
    pub selected: Option<String>,
    /// Separate from the key selection, so a track with no keys can still be picked.
    pub track: Option<usize>,
    /// Which of the picked track's lanes Set Key keys when nothing is selected.
    pub lane: Lane,
    /// The exception, so `Default` snaps. Alt during a drag does the same for one drag.
    pub free_drag: bool,
    /// Preview a blended state's whole blend at this heading. Radians; `None` is the edited variant
    /// alone.
    pub blend_preview: Option<f32>,
    /// What the figure does beneath a weapon clip: a body state on the
    /// locomotion layer, so a deploy or a kick can be watched over a run the
    /// way a match layers it. `None` stands at rest.
    pub underlay: Option<crate::common::skeleton::state::AnimationState>,
    /// The taunt the Inspector shows, by key. Separate from `selected` so a taunt whose clip does
    /// not exist yet can still be edited.
    pub taunt: Option<String>,
    /// Preview a taunt running at its speed and turning, within its limit, after a swept aim.
    pub moving: bool,
    /// Framing cannot happen on entry: egui has not measured the strip yet, and the figure is spawned
    /// through `Commands`. Waits for both rather than for a frame count.
    pending_frame: bool,
}

/// A resource rather than an initial state, so entering goes through `OnEnter(AppMode::Animation)`,
/// as with [`StartInPropEditor`](crate::prop::StartInPropEditor).
#[derive(Resource, Debug, Clone, Copy, Default)]
pub struct StartInAnimEditor(pub bool);

fn start_in_the_anim_editor(
    start: Res<StartInAnimEditor>,
    mut next: ResMut<NextState<AppMode>>,
    mut done: Local<bool>,
) {
    if !start.0 || *done {
        return;
    }
    info!("Opening the animation editor, as the command line asked");
    next.set(AppMode::Animation);
    *done = true;
}

pub struct AnimPlugin;

impl Plugin for AnimPlugin {
    fn build(&self, app: &mut App) {
        crate::common::keybind::ensure(app);
        app.init_resource::<AnimEditor>()
            .init_resource::<TimelineView>()
            .init_resource::<TimelineCursor>()
            .init_resource::<TimelineGrab>()
            .init_resource::<TimelineSelection>()
            .init_resource::<TimelinePools>()
            .init_resource::<ShownClip>()
            .init_resource::<FigurePerformance>()
            .init_resource::<crate::prop::figure::FigureCorrections>()
            .init_resource::<crate::prop::figure::FigureWeapon>()
            .init_resource::<crate::prop::figure::FigureBeneath>()
            .init_resource::<crate::prop::figure::FigureRig>()
            .init_resource::<crate::prop::figure::FigureTargets>()
            .init_resource::<crate::prop::figure::FigureReadings>()
            .init_resource::<handles::KeyHandleGrab>()
            .insert_gizmo_config(handles::KeyHandleGizmos, GizmoConfig { depth_bias: -1.0, ..default() })
            .init_resource::<crate::common::clip_file::NamedClips>()
            .init_resource::<crate::common::skeleton::play::LayerClaims>()
            .init_resource::<crate::common::taunt::Taunts>()
            .init_resource::<StartInAnimEditor>()
            .init_resource::<body::BodyClips>()
            .init_resource::<crate::common::skeleton::state::ClipLibrary>()
            .add_plugins(crate::common::skeleton::ClipAssetsPlugin)
            .init_resource::<PreviewClips>()
            // Ungated: it has to run in whatever mode the process started in.
            .add_systems(Update, start_in_the_anim_editor)
            .add_plugins(ui::AnimUiPlugin)
            .add_systems(OnEnter(AppMode::Animation), (spawn_the_strip, frame_on_entering).chain())
            .add_systems(OnExit(AppMode::Animation), (take_the_strip_down, stop_performing))
            .add_systems(
                Update,
                (
                    load_the_body_clips,
                    // After loading, so it sees the real list.
                    keep_a_clip_selected,
                    body::publish_the_body_clips,
                    stand_the_rig_up,
                    frame_when_there_is_something_to_frame,
                    follow_the_document,
                    timeline_input,
                    edit_keys,
                    follow_the_key_selection,
                    play_or_pause,
                    play_the_cursor,
                    handles::drag_the_key_handles,
                                    lay_out_the_timeline,
                    // Before the scene poses the figure, so a scrub shows on the same frame.
                    drive_the_preview.before(PropSceneSystems::Build),
                    draw_the_swept_aim,
                    draw_the_targets,
                )
                    .chain()
                    .run_if(in_state(AppMode::Animation)),
            );
    }
}

/// Cloned rather than borrowed, so a borrow of one document does not tie up the other for a whole
/// panel. A clip is a couple of kilobytes.
pub fn selected_clip(
    anim: &AnimEditor,
    prop: &PropEditor,
    body: &body::BodyClips,
) -> Option<Clip> {
    let name = anim.selected.as_deref()?;
    match anim.source {
        ClipSource::Prop => prop.doc().animations.get(name).cloned(),
        ClipSource::Body => body.get(name).cloned(),
    }
}

pub fn clip_names(anim: &AnimEditor, prop: &PropEditor, body: &body::BodyClips) -> Vec<String> {
    match anim.source {
        ClipSource::Prop => prop.doc().animations.clips.keys().cloned().collect(),
        ClipSource::Body => body.names(),
    }
}

/// Both documents share the `begin_gesture` / `doc_mut` / `end_gesture` shape, so callers need not
/// know which owns the clip.
pub fn edit_selected(
    anim: &AnimEditor,
    prop: &mut PropEditor,
    body: &mut body::BodyClips,
    change: impl FnOnce(&mut Clip),
) {
    let Some(name) = anim.selected.as_deref() else { return };
    match anim.source {
        ClipSource::Prop => {
            prop.begin_gesture();
            // Asked first, so a name that finds nothing writes nothing — the
            // same rule `BodyClips::clip_mut` keeps.
            if prop.doc().animations.clips.contains_key(name)
                && let Some(clip) = prop.doc_mut().animations.clips.get_mut(name)
            {
                change(clip);
            }
        }
        ClipSource::Body => {
            body.begin_gesture();
            if let Some(clip) = body.clip_mut(name) {
                change(clip);
            }
        }
    }
}

/// Both counters, since the source not shown can still change underneath.
pub fn documents_at(prop: &PropEditor, body: &body::BodyClips) -> (u64, u64) {
    (prop.generation(), body.generation())
}

/// Here rather than at startup, so a process that never opens this mode does not pay.
fn load_the_body_clips(assets: Res<crate::common::assets::Assets>, mut clips: ResMut<body::BodyClips>) {
    clips.ensure_loaded(&assets);
}

fn frame_on_entering(
    mut anim: ResMut<AnimEditor>,
    view: Res<TimelineView>,
    mut cursor: ResMut<TimelineCursor>,
    mut figure: ResMut<crate::prop::figure::ScaleFigure>,
) {
    // A body by default here, unlike the modeling surface, unless somebody already chose (including
    // "none").
    if figure.is_added() || figure.0.is_none() {
        figure.0 = Some(crate::common::class::Class::Mercenary);
    }
    cursor.time = 0.0;
    anim.pending_frame = true;
    let _ = view;
}

/// Self-correcting: body clips arrive after `OnEnter`, switching source invalidates the pick, and a
/// deleted clip leaves the name dangling. One rule about absence covers all three.
fn keep_a_clip_selected(
    editor: Res<PropEditor>,
    body: Res<body::BodyClips>,
    mut anim: ResMut<AnimEditor>,
) {
    let still_there = anim.selected.as_deref().is_some_and(|name| match anim.source {
        ClipSource::Prop => editor.doc().animations.clips.contains_key(name),
        ClipSource::Body => body.has_name(name),
    });
    if still_there {
        return;
    }

    let wanted = clip_names(&anim, &editor, &body).into_iter().next();
    // Written only when it differs: `AnimEditor` is watched, and writing every frame would re-frame the
    // strip continuously.
    if anim.selected != wanted {
        anim.selected = wanted;
        anim.track = None;
    }
}

/// The figure is spawned through `Commands`, so at `OnEnter` framing would see only the prop. Keyed
/// on the figure being present rather than a frame count.
fn frame_when_there_is_something_to_frame(
    figures: Query<(), With<crate::prop::figure::ScaleFigureMarker>>,
    editor: Res<PropEditor>,
    clips: Res<body::BodyClips>,
    mut anim: ResMut<AnimEditor>,
    mut view: ResMut<TimelineView>,
    mut frame: MessageWriter<crate::prop::camera::FrameTheProp>,
) {
    if !anim.pending_frame || figures.is_empty() || !view.has_room() {
        return;
    }

    let length = selected_clip(&anim, &editor, &clips).map_or(1.0, |clip| clip.length);
    view.frame(length);

    frame.write(crate::prop::camera::FrameTheProp::default());
    anim.pending_frame = false;
}

/// The resource outlives the mode, and a posed figure would show in the modeling surface.
fn stop_performing(
    mut performance: ResMut<FigurePerformance>,
    mut corrections: ResMut<crate::prop::figure::FigureCorrections>,
    mut beneath: ResMut<crate::prop::figure::FigureBeneath>,
    mut held: ResMut<crate::prop::figure::FigureWeapon>,
) {
    performance.0 .0.clear();
    corrections.0 = None;
    *beneath = default();
    // Or the modeling surface would open with the geometry wherever a clip left it.
    held.0 = Transform::IDENTITY;
}

/// On the `generation` counter rather than `Res::is_changed`, which selection and hovers also trip.
fn follow_the_document(
    editor: Res<PropEditor>,
    clips: Res<body::BodyClips>,
    anim: Res<AnimEditor>,
    mut shown: ResMut<ShownClip>,
    mut view: ResMut<TimelineView>,
    mut seen: Local<(u64, u64)>,
    mut showing: Local<Option<(ClipSource, String)>>,
) {
    let generation = documents_at(&editor, &clips);
    let picked = anim
        .selected
        .as_ref()
        .map(|name| (anim.source, name.clone()));
    let repicked = picked != *showing;
    if generation == *seen && !repicked {
        return;
    }
    *seen = generation;
    *showing = picked;

    let wanted = selected_clip(&anim, &editor, &clips);

    // A newly picked clip is fitted across the strip; an edited one is left where it was being looked
    // at. Keyed on which clip is picked, not on `AnimEditor` changing, which happens every frame the
    // panels borrow it.
    if repicked {
        if let Some(clip) = &wanted {
            view.frame(clip.length);
        }
    }
    shown.0 = wanted;
}

/// Does not ask `is_pointer_over_egui`: the strip is an egui panel's rect, so that is true across
/// all of it. Asks whether egui is using the pointer instead (an open menu, a widget mid-drag).
///
/// The ruler scrubs and the lanes select, told apart by where the press landed, so a press on an
/// empty lane starts a band.
#[allow(clippy::too_many_arguments)]
fn timeline_input(
    buttons: Res<ButtonInput<MouseButton>>,
    actions: Res<Actions>,
    mut scroll: Scroll,
    windows: Query<&Window, With<PrimaryWindow>>,
    panels: Res<ui::AnimPanels>,
    anim: Res<AnimEditor>,
    mut editor: ResMut<PropEditor>,
    mut clips: ResMut<body::BodyClips>,
    mut view: ResMut<TimelineView>,
    mut cursor: ResMut<TimelineCursor>,
    mut grab: ResMut<TimelineGrab>,
    mut selection: ResMut<TimelineSelection>,
    shown: Res<ShownClip>,
) {
    // Read every frame: a `MessageReader` keeps its own cursor, so unread scrolls would all arrive when
    // the pointer came back.
    let notches = scroll.notches(false);

    let Ok(window) = windows.single() else { return };
    let Some(at) = window.cursor_position() else {
        // The pointer left the window mid-drag; a surviving grab would resume from wherever it came back.
        grab.0 = None;
        return;
    };

    if panels.egui_wants_pointer {
        grab.0 = None;
        return;
    }

    let length = shown.0.as_ref().map_or(1.0, |clip| clip.length);
    let over = view.rect.contains(at);
    let adding = actions.pressed(Action::Modify);
    let free = actions.pressed(Action::Alternate);

    if over && notches.abs() > 0.0 {
        view.zoom_about(at.x, notches);
    }

    // Finish first, so a release is never also a press. A band acts on release.
    if !buttons.pressed(MouseButton::Left) && !buttons.pressed(MouseButton::Middle) {
        if let Some(Grab::Band { from, to }) = grab.0 {
            if let Some(clip) = shown.0.as_ref() {
                if !adding {
                    selection.0.clear();
                }
                selection
                    .0
                    .extend(keys_within(&view, clip, Rect::from_corners(from, to)));
            }
        }
        grab.0 = None;
    }

    if over && buttons.just_pressed(MouseButton::Middle) {
        grab.0 = Some(Grab::Pan {
            from_x: at.x,
            from_start: view.start,
        });
    } else if buttons.just_pressed(MouseButton::Left) && over {
        match pressed_on(&view, shown.0.as_ref(), cursor.time, at) {
            Some(Pressed::Ruler(time)) => {
                cursor.time = time.clamp(0.0, length);
                grab.0 = Some(Grab::Scrub { from_x: at.x, from_time: cursor.time });
            }
            Some(Pressed::Playhead) => {
                grab.0 = Some(Grab::Scrub { from_x: at.x, from_time: cursor.time });
            }
            Some(Pressed::Key(hit)) => {
                if adding {
                    if !selection.0.remove(&hit) {
                        selection.0.insert(hit);
                    }
                } else if !selection.0.contains(&hit) {
                    // Pressing a selected key keeps the rest, so a multiple selection drags as a whole.
                    selection.0.clear();
                    selection.0.insert(hit);
                }
                if let Some(clip) = shown.0.as_ref() {
                    let from_time = clip
                        .tracks
                        .get(hit.track)
                        .and_then(|track| track.channel.lane(hit.lane).get(hit.key))
                        .map_or(0.0, |key| key.at);
                    grab.0 = Some(Grab::Keys {
                        from_x: at.x,
                        from_time,
                        tracks: dragged_tracks(clip, &selection),
                        last_by: None,
                    });
                }
            }
            Some(Pressed::Lane) => {
                if !adding {
                    selection.0.clear();
                }
                grab.0 = Some(Grab::Band { from: at, to: at });
            }
            None => {}
        }
    }

    // Read through a shared borrow, so a frame with nothing held does not
    // mark the grab changed; only the arms that write to it take it mutably.
    match &grab.0 {
        Some(Grab::Scrub { from_x, from_time }) => {
            // A scrub fighting playback would not stay put.
            cursor.playing = false;
            let moved = (at.x - *from_x) / view.pixels_per_second;
            cursor.time = (*from_time + moved).clamp(0.0, length);
        }
        Some(Grab::Pan { from_x, from_start }) => {
            view.start = *from_start - (at.x - *from_x) / view.pixels_per_second;
        }
        Some(Grab::Keys { from_x, from_time, .. }) => {
            let mut by = (at.x - *from_x) / view.pixels_per_second;
            // The pressed key lands on a gridline and the rest move by as much, so keys dragged
            // together keep their spacing. Alt disables snapping.
            if !free && !anim.free_drag {
                let step = snap_step(view.pixels_per_second);
                by = ((*from_time + by) / step).round() * step - *from_time;
            }
            let Some(Grab::Keys { tracks, last_by, .. }) = &mut grab.0 else {
                unreachable!("matched as a key drag just above");
            };
            // Handed over with change detection bypassed and marked only if
            // the nudge wrote, so a pointer held still does not mark them.
            let wrote = nudge_the_selection(
                editor.bypass_change_detection(),
                clips.bypass_change_detection(),
                &anim,
                tracks,
                by,
                length,
                selection.bypass_change_detection(),
                last_by,
            );
            if wrote {
                editor.set_changed();
                clips.set_changed();
                selection.set_changed();
            }
        }
        Some(Grab::Band { .. }) => {
            if let Some(Grab::Band { to, .. }) = &mut grab.0 {
                *to = at;
            }
        }
        None => {}
    }
}

/// `None` for an empty selection means "no opinion", so a track picked by its header stays picked.
pub fn track_of_the_selection(selection: &TimelineSelection) -> Option<(usize, Lane)> {
    selection.0.iter().next().map(|picked| (picked.track, picked.lane))
}

/// What a left press on the strip takes hold of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pressed {
    /// The time under the pointer, which the playhead jumps to.
    Ruler(f32),
    Key(KeyAt),
    Playhead,
    Lane,
}

/// A key wins over the playhead's grab zone, which is wider than its line and would otherwise
/// cover the key it stands on.
pub fn pressed_on(view: &TimelineView, clip: Option<&Clip>, playhead: f32, at: Vec2) -> Option<Pressed> {
    if over_ruler(view, at) {
        return Some(Pressed::Ruler(view.time_at(at.x)));
    }
    if !view.over_lanes(at) {
        return None;
    }
    if let Some(hit) = clip.and_then(|clip| key_at(view, clip, at)) {
        return Some(Pressed::Key(hit));
    }
    match (view.x_of(playhead) - at.x).abs() <= grab_radius() {
        true => Some(Pressed::Playhead),
        false => Some(Pressed::Lane),
    }
}

/// Picking a key picks its track, and picking one key takes the playhead to it, where its handles
/// are. Runs after everything that writes the key selection.
fn follow_the_key_selection(
    selection: Res<TimelineSelection>,
    editor: Res<PropEditor>,
    clips: Res<body::BodyClips>,
    mut anim: ResMut<AnimEditor>,
    mut cursor: ResMut<TimelineCursor>,
) {
    if !selection.is_changed() {
        return;
    }
    if let Some((track, lane)) = track_of_the_selection(&selection) {
        if anim.track != Some(track) || anim.lane != lane {
            anim.track = Some(track);
            anim.lane = lane;
        }
    }
    // Read from the document, not `ShownClip`, which a drag this frame has already left behind.
    if let Some(time) = time_of_the_one_key(&selection, selected_clip(&anim, &editor, &clips).as_ref()) {
        if cursor.time != time {
            cursor.time = time;
            cursor.playing = false;
        }
    }
}

/// The clip time of the one picked key, or `None` with several or a foot-timed track, whose keys
/// are on another clock.
pub fn time_of_the_one_key(selection: &TimelineSelection, clip: Option<&Clip>) -> Option<f32> {
    let [picked] = selection.0.iter().collect::<Vec<_>>()[..] else { return None };
    let track = clip?.tracks.get(picked.track)?;
    if track.timing.foot().is_some() {
        return None;
    }
    track.channel.lane(picked.lane).get(picked.key).map(|key| key.at)
}

/// Not while egui wants the keyboard, which `Actions` already knows: a space typed into the note is
/// a space.
fn play_or_pause(
    actions: Res<Actions>,
    shown: Res<ShownClip>,
    mut cursor: ResMut<TimelineCursor>,
) {
    if !actions.just_pressed(Action::PlayClip) {
        return;
    }
    let Some(clip) = shown.0.as_ref() else { return };
    toggle_playback(&mut cursor, clip);
}

/// Play on a finished one-shot restarts it.
pub fn toggle_playback(cursor: &mut TimelineCursor, clip: &Clip) {
    if cursor.playing {
        cursor.playing = false;
        return;
    }
    if !clip.looping && cursor.time >= clip.length {
        cursor.time = 0.0;
    }
    cursor.playing = true;
}

/// Playback only moves the playhead, so playing and scrubbing share one path into `apply`. A stride
/// clip plays at one stride a second, a viewing rate.
fn play_the_cursor(time: Res<Time>, shown: Res<ShownClip>, mut cursor: ResMut<TimelineCursor>) {
    if !cursor.playing {
        return;
    }
    let Some(clip) = shown.0.as_ref() else {
        cursor.playing = false;
        return;
    };
    advance(&mut cursor, clip, time.delta_secs());
}

pub fn advance(cursor: &mut TimelineCursor, clip: &Clip, by: f32) {
    let length = clip.length.max(1e-3);
    let next = cursor.time + by;
    if clip.looping {
        cursor.time = next.rem_euclid(length);
    } else if next >= length {
        // Held on the last frame, as a one-shot does in a match.
        cursor.time = length;
        cursor.playing = false;
    } else {
        cursor.time = next;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackOp {
    Toggle,
    Duplicate,
    MoveUp,
    MoveDown,
    Remove,
}

impl TrackOp {
    /// The action, never the state.
    pub fn name_key(self, enabled: bool) -> &'static str {
        match self {
            TrackOp::Toggle if enabled => "anim.track_menu.switch_off",
            TrackOp::Toggle => "anim.track_menu.switch_on",
            TrackOp::Duplicate => "anim.track_menu.duplicate",
            TrackOp::MoveUp => "anim.track_menu.move_up",
            TrackOp::MoveDown => "anim.track_menu.move_down",
            TrackOp::Remove => "anim.track_menu.remove",
        }
    }
}

/// Returns which track to pick afterward. Order matters: tracks apply bottom layer first, so a
/// `Compose` above a `Replace` composes onto it and below is discarded.
pub fn apply_track_op(clip: &mut Clip, track: usize, op: TrackOp) -> Option<usize> {
    if track >= clip.tracks.len() {
        return None;
    }
    match op {
        TrackOp::Toggle => {
            clip.tracks[track].enabled = !clip.tracks[track].enabled;
            Some(track)
        }
        TrackOp::Duplicate => {
            let copy = clip.tracks[track].clone();
            clip.tracks.insert(track + 1, copy);
            Some(track + 1)
        }
        TrackOp::MoveUp if track > 0 => {
            clip.tracks.swap(track, track - 1);
            Some(track - 1)
        }
        TrackOp::MoveDown if track + 1 < clip.tracks.len() => {
            clip.tracks.swap(track, track + 1);
            Some(track + 1)
        }
        TrackOp::MoveUp | TrackOp::MoveDown => Some(track),
        TrackOp::Remove => {
            clip.tracks.remove(track);
            None
        }
    }
}

fn dragged_tracks(clip: &Clip, selection: &TimelineSelection) -> Vec<DraggedTrack> {
    let mut tracks: Vec<DraggedTrack> = Vec::new();
    for picked in &selection.0 {
        let Some(track) = clip.tracks.get(picked.track) else {
            continue;
        };
        match tracks.iter_mut().find(|held| held.track == picked.track && held.lane == picked.lane) {
            Some(held) => held.held.push(picked.key),
            None => tracks.push(DraggedTrack {
                track: picked.track,
                lane: picked.lane,
                original: track.channel.clone(),
                held: vec![picked.key],
            }),
        }
    }
    tracks
}

/// One `begin_gesture` per drag and one `doc_mut` per frame, so a drag is one undo step. The panels
/// close the gesture; see `AnimPanels`. An offset equal to `last_by` writes nothing, and the return
/// says whether it wrote, for a caller holding the resources with change detection bypassed.
#[allow(clippy::too_many_arguments)]
fn nudge_the_selection(
    editor: &mut PropEditor,
    clips: &mut body::BodyClips,
    anim: &AnimEditor,
    tracks: &[DraggedTrack],
    by: f32,
    length: f32,
    selection: &mut TimelineSelection,
    last_by: &mut Option<f32>,
) -> bool {
    if *last_by == Some(by) {
        return false;
    }
    *last_by = Some(by);

    let mut landed = std::collections::BTreeSet::new();

    edit_selected(anim, editor, clips, |clip| {
        for dragged in tracks {
            let Some(track) = clip.tracks.get_mut(dragged.track) else {
                continue;
            };
            // From the original every frame: an accumulated drag drifts on every clamp and cannot come back to
            // where it started. Only the dragged lane is put back, since both lanes of a track may be
            // dragged together.
            let Some(keys) = track.channel.lane_mut(dragged.lane) else { continue };
            *keys = dragged.original.lane(dragged.lane).to_vec();
            for key in track.channel.nudge(dragged.lane, &dragged.held, by, length) {
                landed.insert(KeyAt { track: dragged.track, lane: dragged.lane, key });
            }
        }
    });

    selection.0 = landed;
    true
}

/// Not while egui wants the keyboard, which `Actions` already knows: `Delete` in a text field
/// deletes a character.
fn edit_keys(
    actions: Res<Actions>,
    anim: Res<AnimEditor>,
    cursor: Res<TimelineCursor>,
    mut editor: ResMut<PropEditor>,
    mut body: ResMut<body::BodyClips>,
    mut selection: ResMut<TimelineSelection>,
) {
    let removing = actions.just_pressed(Action::Delete);
    let keying = actions.just_pressed(Action::SetKey);
    if !removing && !keying {
        return;
    }

    let time = cursor.time;
    let picked_track = anim.track;
    let picked_lane = anim.lane;
    let mut picked = std::mem::take(&mut selection.0);

    // One step per press, opened and closed here, since a keypress is not an ongoing gesture.
    edit_selected(&anim, &mut editor, &mut body, |clip| {
    let (length, looping) = (clip.length, clip.looping);
    let selection = &mut picked;

    if removing {
        key_menu::delete(clip, selection);
        selection.clear();
    } else {
        // On every lane the selection touches, else the picked track's picked lane, else every
        // track's place.
        let lanes: Vec<(usize, Lane)> = match (selection.is_empty(), picked_track) {
            (true, Some(track)) if track < clip.tracks.len() => {
                // A lane picked on another track may be one this track lacks.
                let lane = match clip.tracks[track].channel.lanes().contains(&picked_lane) {
                    true => picked_lane,
                    false => Lane::Place,
                };
                vec![(track, lane)]
            }
            (true, _) => (0..clip.tracks.len()).map(|track| (track, Lane::Place)).collect(),
            (false, _) => {
                let mut lanes: Vec<(usize, Lane)> = selection.iter().map(|picked| (picked.track, picked.lane)).collect();
                lanes.dedup();
                lanes
            }
        };
        let mut landed = std::collections::BTreeSet::new();
        for (track, lane) in lanes {
            let Some(spec) = clip.tracks.get_mut(track) else { continue };
            if let Some(key) = key_the_lane(&mut spec.channel, lane, time, length, looping) {
                landed.insert(KeyAt { track, lane, key });
            }
        }
        *selection = landed;
    }
    });

    selection.0 = picked;
    editor.end_gesture();
    body.end_gesture();
}

/// The playhead is on the clip's own clock, so a stride clip's time is strides. `heading` is
/// relative to the gait's facing, so the feet plant for that direction.
pub fn preview_inputs(
    clip: &Clip,
    time: f32,
    state: crate::common::skeleton::state::AnimationState,
    heading: f32,
) -> crate::common::skeleton::state::PoseInputs {
    use crate::common::skeleton::clip::{strides_spanned, Clock};
    let stride = match clip.clock {
        Clock::Stride => (time / strides_spanned(clip.length)).rem_euclid(1.0),
        Clock::Seconds | Clock::Shared => 0.0,
    };
    let travel = match state.uses_gait() {
        true => {
            let facing = crate::common::skeleton::gait::direction_of(state);
            let (sin, cos) = heading.sin_cos();
            Vec2::new(facing.x * cos - facing.y * sin, facing.x * sin + facing.y * cos)
        }
        false => Vec2::ZERO,
    };
    crate::common::skeleton::state::PoseInputs {
        seconds: time,
        stride,
        travel,
        ..Default::default()
    }
}

/// The clips the figure previews, as handles kept and refilled rather than
/// replaced: slot 0 for the strip's clip or a blend's first variant, slot 1
/// for its second. A slot is refilled only when its [`PreviewSource`] moved.
#[derive(Resource, Default)]
pub struct PreviewClips([Option<(Handle<Clip>, PreviewSource)>; 2]);

/// What a previewed clip is read from: the strip's clip, the body clips a
/// blend comes out of, and the heading it is blended at.
#[derive(Clone, Copy, PartialEq)]
struct PreviewSource {
    shown: bevy::ecs::change_detection::Tick,
    body: bevy::ecs::change_detection::Tick,
    heading: Option<u32>,
}

impl PreviewClips {
    fn show(
        &mut self,
        slot: usize,
        clip: &Clip,
        from: PreviewSource,
        assets: &mut ResMut<Assets<Clip>>,
    ) -> Handle<Clip> {
        match &mut self.0[slot] {
            Some((handle, filled_from)) => {
                if *filled_from != from {
                    *filled_from = from;
                    crate::common::skeleton::play::refill(assets, handle, clip);
                }
                handle.clone()
            }
            None => {
                let handle = assets.add(clip.clone());
                self.0[slot] = Some((handle.clone(), from));
                handle
            }
        }
    }
}

/// The rig a clip is previewed on: another rig's when its state clip is picked, at the height its
/// file is drawn at, else the figure's class's.
pub fn preview_rig(
    anim: &AnimEditor,
    body: &body::BodyClips,
    builds: &crate::common::class::ClassBuilds,
    class: crate::common::class::Class,
) -> crate::common::skeleton::Skeleton {
    other_rig(anim, body).unwrap_or_else(|| builds.rig_for(class))
}

/// The rig file [`other_rig`] builds from, if any.
fn other_rig_name<'a>(anim: &'a AnimEditor, body: &body::BodyClips) -> Option<&'a str> {
    use crate::common::skeleton::rig::HUMANOID;
    if anim.source != ClipSource::Body {
        return None;
    }
    // Any clip filed under a rig's name: its states and its taunts alike.
    let (rig, _) = body::address(anim.selected.as_deref()?).0.split_once('/')?;
    body.rigs().get(rig).filter(|_| rig != HUMANOID)?;
    Some(rig)
}

fn other_rig(anim: &AnimEditor, body: &body::BodyClips) -> Option<crate::common::skeleton::Skeleton> {
    use crate::common::skeleton::rig::Build;
    let rig = other_rig_name(anim, body)?;
    let file = body.rigs().get(rig)?;
    let build = Build { rig: rig.to_string(), ..default() };
    crate::common::skeleton::rig_file::build_rig(file, &build).ok()
}

pub type SharedRig = std::sync::Arc<crate::common::skeleton::Skeleton>;

/// [`preview_rig`] and [`other_rig`], built again only when what they read changes: building a
/// rig is too much work to repeat at every call site every frame.
#[derive(Default)]
pub struct PreviewRigCache {
    /// Keyed on the rig file's name and [`body::BodyClips::rigs_read`].
    other: std::sync::Mutex<Option<((Option<String>, u64), Option<SharedRig>)>>,
    /// Keyed on the class and when the builds last changed.
    classed: std::sync::Mutex<Option<((crate::common::class::Class, bevy::ecs::change_detection::Tick), SharedRig)>>,
}

impl PreviewRigCache {
    pub fn other(&self, anim: &AnimEditor, body: &body::BodyClips) -> Option<SharedRig> {
        let key = (other_rig_name(anim, body).map(str::to_owned), body.rigs_read());
        let mut other = self.other.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match &*other {
            Some((known, rig)) if *known == key => rig.clone(),
            _ => {
                let rig = other_rig(anim, body).map(std::sync::Arc::new);
                *other = Some((key, rig.clone()));
                rig
            }
        }
    }

    /// `builds_changed` is the builds' `last_changed`.
    pub fn preview(
        &self,
        anim: &AnimEditor,
        body: &body::BodyClips,
        builds: &crate::common::class::ClassBuilds,
        builds_changed: bevy::ecs::change_detection::Tick,
        class: crate::common::class::Class,
    ) -> SharedRig {
        if let Some(rig) = self.other(anim, body) {
            return rig;
        }
        let key = (class, builds_changed);
        let mut classed = self.classed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match &*classed {
            Some((known, rig)) if *known == key => rig.clone(),
            _ => {
                let rig = std::sync::Arc::new(builds.rig_for(class));
                *classed = Some((key, rig.clone()));
                rig
            }
        }
    }
}

/// Written only when the rig changes: re-inserting a rig rebuilds the figure's meshes.
fn stand_the_rig_up(
    anim: Res<AnimEditor>,
    body: Res<body::BodyClips>,
    mut figure: ResMut<crate::prop::figure::FigureRig>,
    rigs: Local<PreviewRigCache>,
) {
    let wanted = rigs.other(&anim, &body);
    let build = |rig: Option<&crate::common::skeleton::Skeleton>| rig.map(|rig| rig.build().clone());
    if build(figure.0.as_ref()) != build(wanted.as_deref()) {
        figure.0 = wanted.map(|rig| (*rig).clone());
    }
}

/// The layer the selected clip is played on in a match, and what it claims there. A clip nothing
/// plays is previewed as a body clip.
/// `rig` is the figure's: a taunt's claims are names, resolved against it.
pub fn played_as(
    anim: &AnimEditor,
    body: &body::BodyClips,
    claims: &LayerClaims,
    rig: &crate::common::skeleton::anatomy::Anatomy,
) -> (Layer, Regions) {
    use crate::game::{condition::HUMILIATED_CLIP, flinch::is_a_flinch_clip, held};
    let name = anim.selected.as_deref().unwrap_or_default();
    match anim.source {
        ClipSource::Prop => (Layer::Weapon, claims.of(Layer::Weapon)),
        ClipSource::Body if body::BodyClips::state_of(body::address(name).0).is_some() => {
            (Layer::Locomotion, Regions::ALL)
        }
        ClipSource::Body => {
            if let Some((_, spec)) = taunt_of_clip(anim, body, name) {
                (Layer::Taunt, rig.claims(spec.claims.iter().map(String::as_str)))
            } else if name == HUMILIATED_CLIP {
                (Layer::Humiliation, claims.of(Layer::Humiliation))
            } else if is_a_flinch_clip(name) {
                (Layer::Flinch, Regions::NONE)
            } else if name == held::RECOIL_CLIP || name == held::RELOAD_CLIP {
                (Layer::Weapon, claims.of(Layer::Weapon))
            } else {
                (Layer::Locomotion, Regions::ALL)
            }
        }
    }
}

/// The inspected taunt if it plays `clip`, else the first that does.
pub fn taunt_of_clip<'a>(
    anim: &AnimEditor,
    body: &'a body::BodyClips,
    clip: &str,
) -> Option<(&'a str, &'a TauntSpec)> {
    let plays = |(_, spec): &&(String, TauntSpec)| spec.clip == clip || spec.rigs.values().any(|rig_clip| rig_clip == clip);
    let inspected = anim.taunt.as_deref();
    body.taunts()
        .iter()
        .filter(plays)
        .find(|(key, _)| Some(key.as_str()) == inspected)
        .or_else(|| body.taunts().iter().find(plays))
        .map(|(key, spec)| (key.as_str(), spec))
}

/// Radians from straight ahead, `t` seconds in.
const SWEEP_DEGREES: f32 = 90.0;
const SWEEP_SECONDS: f32 = 2.0;

pub fn swept_aim(t: f32) -> f32 {
    SWEEP_DEGREES.to_radians() * (std::f32::consts::TAU * t / SWEEP_SECONDS).sin()
}

/// The body's yaw after `until` seconds following [`swept_aim`]. Stepped at the tick rate, as
/// `step_player` is, so a scrub lands where playing would.
pub fn turned(turning: TauntTurning, until: f32) -> f32 {
    // The body starts on the aim, so a limit above the sweep's top speed never holds it back.
    let fastest_sweep = SWEEP_DEGREES * std::f32::consts::TAU / SWEEP_SECONDS;
    match turning {
        TauntTurning::Free => return swept_aim(until),
        TauntTurning::Locked => return 0.0,
        TauntTurning::AtMost(degrees) if degrees >= fastest_sweep => return swept_aim(until),
        TauntTurning::AtMost(_) => {}
    }
    let dt = (1.0 / crate::constants::TICK_HZ) as f32;
    let mut body = (0.0, 0.0);
    let mut t = 0.0;
    while t < until {
        let step = dt.min(until - t);
        t += step;
        body = turning.follow(body, (swept_aim(t), 0.0), step);
    }
    body.0
}

/// At one stride a second.
fn underlay_inputs(
    body: &body::BodyClips,
    state: AnimationState,
    time: f32,
) -> crate::common::skeleton::state::PoseInputs {
    let stride = Clip { clock: crate::common::skeleton::clip::Clock::Stride, length: 1.0, ..Clip::default() };
    let clip = body
        .animations()
        .get(state.clip_name())
        .and_then(|animation| animation.at_heading(0.0))
        .map_or(&stride, |(first, _)| first);
    preview_inputs(clip, time, state, 0.0)
}

/// Through the same `apply` a body in a match uses, so the editor shows what the game performs.
#[allow(clippy::too_many_arguments)]
fn drive_the_preview(
    shown: Res<ShownClip>,
    cursor: Res<TimelineCursor>,
    anim: Res<AnimEditor>,
    clips: Res<body::BodyClips>,
    layer_claims: Res<LayerClaims>,
    builds: Option<Res<crate::common::class::ClassBuilds>>,
    figure: Option<Res<crate::prop::figure::ScaleFigure>>,
    mut previews: ResMut<PreviewClips>,
    mut assets: ResMut<Assets<Clip>>,
    mut performance: ResMut<FigurePerformance>,
    mut corrections: ResMut<crate::prop::figure::FigureCorrections>,
    mut beneath: ResMut<crate::prop::figure::FigureBeneath>,
    rigs: Local<PreviewRigCache>,
) {
    performance.0 .0.clear();
    corrections.0 = None;
    let wanted_beneath = preview_beneath(&anim, &clips, &layer_claims, cursor.time);
    if *beneath != wanted_beneath {
        *beneath = wanted_beneath;
    }
    let Some(clip) = shown.0.as_ref() else { return };
    let from = PreviewSource {
        shown: shown.last_changed(),
        body: clips.last_changed(),
        heading: anim.blend_preview.map(f32::to_bits),
    };

    let class = figure.and_then(|figure| figure.0).unwrap_or(crate::common::class::Class::Mercenary);
    let rig = builds.map_or_else(|| std::sync::Arc::new(crate::common::skeleton::default_humanoid().clone()), |builds| {
        rigs.preview(&anim, &clips, &builds, builds.last_changed(), class)
    });
    let (layer, claims) = played_as(&anim, &clips, &layer_claims, rig.anatomy());
    if layer != Layer::Locomotion {
        let clip = previews.show(0, clip, from, &mut assets);
        performance.0 .0.push(Playing { claims, ..Playing::new(layer, clip, cursor.time) });
        return;
    }

    // A body clip is previewed through its state's corrections, as a match plays it, at the variant's
    // heading.
    if anim.source == ClipSource::Body {
        let (filed, variant) = anim.selected.as_deref().map_or(("", None), body::address);
        let animation = clips.animations().get(filed);
        if let Some(state) = body::BodyClips::state_of(filed) {
            let blend = match animation {
                Some(crate::common::skeleton::clip::StateAnimation::Blend(variants)) => Some(variants),
                _ => None,
            };
            let heading = match (anim.blend_preview, blend) {
                (Some(heading), Some(_)) => heading,
                (None, Some(variants)) => variant
                    .and_then(|index| variants.get(index))
                    .map_or(0.0, |variant| variant.heading),
                _ => 0.0,
            };
            corrections.0 = Some((state, preview_inputs(clip, cursor.time, state, heading)));

            // The whole blend: the two variants either side, the upper at the blend weight, the same lerp
            // `animation_pose` makes.
            if let (Some(heading), Some(animation)) = (anim.blend_preview, animation.filter(|_| blend.is_some())) {
                if let Some((first, second)) = animation.at_heading(heading) {
                    let first = previews.show(0, first, from, &mut assets);
                    performance.0 .0.push(Playing::new(Layer::Locomotion, first, cursor.time));
                    if let Some((other, t)) = second {
                        let other = previews.show(1, other, from, &mut assets);
                        performance.0 .0.push(Playing { weight: t, ..Playing::new(Layer::Locomotion, other, cursor.time) });
                    }
                    return;
                }
            }
        }
    }

    let clip = previews.show(0, clip, from, &mut assets);
    performance.0 .0.push(Playing::new(Layer::Locomotion, clip, cursor.time));
}

/// The body state beneath a clip above locomotion: the chosen one, or for a moving taunt a run at
/// its speed (idle if it stops you), turned as far as it allows.
fn preview_beneath(
    anim: &AnimEditor,
    clips: &body::BodyClips,
    claims: &LayerClaims,
    time: f32,
) -> crate::prop::figure::FigureBeneath {
    use crate::common::taunt::TauntWeapon;
    let (layer, _) = played_as(anim, clips, claims, crate::common::skeleton::default_humanoid().anatomy());
    if layer == Layer::Locomotion {
        return default();
    }
    let taunt = match layer {
        Layer::Taunt => anim.selected.as_deref().and_then(|name| taunt_of_clip(anim, clips, name)),
        _ => None,
    }
    .map(|(_, spec)| spec);
    let hides_weapon = match layer {
        Layer::Humiliation => true,
        Layer::Taunt => taunt.is_some_and(|spec| spec.weapon == TauntWeapon::Hidden),
        _ => false,
    };

    let (state, time, yaw) = match taunt.filter(|_| anim.moving) {
        Some(spec) => {
            let factor = spec.movement.speed_factor();
            let state = match factor > 0.0 {
                true => anim.underlay.filter(AnimationState::uses_gait).unwrap_or(AnimationState::RunForward),
                false => AnimationState::Idle,
            };
            (Some(state), time * factor, turned(spec.turning, time))
        }
        None => (anim.underlay, time, 0.0),
    };
    crate::prop::figure::FigureBeneath {
        state: state.map(|state| (state, underlay_inputs(clips, state, time))),
        yaw,
        hides_weapon,
    }
}

/// Each target the strip's clip aims a limb or bone at, the picked track's larger.
/// Drawn over the body, as the handles are. A target out of its limb's reach is orange, with a line
/// from where the limb's tip ends up.
fn draw_the_targets(
    anim: Res<AnimEditor>,
    targets: Res<crate::prop::figure::FigureTargets>,
    readings: Res<crate::prop::figure::FigureReadings>,
    figures: Query<&GlobalTransform, With<crate::prop::figure::ScaleFigureMarker>>,
    mut gizmos: Gizmos<handles::KeyHandleGizmos>,
) {
    let out_of_reach = Color::srgb_u8(220, 140, 60);
    for figure in &figures {
        for (track, at) in &targets.0 {
            let picked = anim.track == Some(*track);
            let short_of = readings.handles.iter().find(|handle| handle.track == *track).and_then(|handle| handle.short_of);
            let (radius, color) = match (picked, short_of.is_some()) {
                (true, false) => (0.04, Color::srgb(1.0, 0.85, 0.2)),
                (false, false) => (0.025, Color::srgb(0.7, 0.7, 0.75)),
                (true, true) => (0.04, out_of_reach),
                (false, true) => (0.025, out_of_reach),
            };
            let at = figure.transform_point(*at);
            gizmos.sphere(Isometry3d::from_translation(at), radius, color);
            if let Some(tip) = short_of {
                gizmos.line(figure.transform_point(tip), at, out_of_reach);
            }
        }
        // The picked limb's set pole, and the way its middle joint bends.
        let Some(pole) = readings
            .handles
            .iter()
            .find(|handle| Some(handle.track) == anim.track)
            .and_then(|handle| handle.pole)
        else {
            continue;
        };
        let (_, turn, _) = figure.to_scale_rotation_translation();
        let from = figure.transform_point(pole.from);
        gizmos.arrow(from, from + turn * pole.set * pole.length, POLE_SET);
        if let Some(bends) = pole.bends {
            gizmos.arrow(from, from + turn * bends * pole.length, POLE_BENDS);
        }
    }
}

const POLE_SET: Color = Color::srgb(0.95, 0.4, 0.85);
const POLE_BENDS: Color = Color::srgb(0.35, 0.85, 0.95);

fn draw_the_swept_aim(
    anim: Res<AnimEditor>,
    cursor: Res<TimelineCursor>,
    clips: Res<body::BodyClips>,
    layer_claims: Res<LayerClaims>,
    figures: Query<&GlobalTransform, With<crate::prop::figure::ScaleFigureMarker>>,
    beneath: Res<crate::prop::figure::FigureBeneath>,
    mut gizmos: Gizmos,
) {
    if !anim.moving || played_as(&anim, &clips, &layer_claims, crate::common::skeleton::default_humanoid().anatomy()).0 != Layer::Taunt {
        return;
    }
    let aim = Quat::from_rotation_y(swept_aim(cursor.time)) * Vec3::NEG_Z;
    let facing = Quat::from_rotation_y(beneath.yaw) * Vec3::NEG_Z;
    for figure in &figures {
        let feet = figure.translation();
        let eye = feet + Vec3::Y * crate::common::class::TALLEST_CLASS_EYE_HEIGHT;
        gizmos.arrow(eye, eye + aim * 1.5, Color::srgb(0.95, 0.75, 0.2));
        gizmos.arrow(feet, feet + facing * 1.0, Color::srgb(0.4, 0.8, 0.95));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails if the playhead's zone takes a press meant for the key under it, or if the ruler does
    /// not jump the playhead to the pointer.
    #[test]
    fn a_key_under_the_playhead_takes_the_press() {
        use crate::common::skeleton::clip::{Channel, Key, Track};
        use crate::common::skeleton::Interpolation;
        let view = TimelineView {
            start: 0.0,
            pixels_per_second: 200.0,
            rect: Rect::from_corners(Vec2::new(0.0, 400.0), Vec2::new(1000.0, 580.0)),
        };
        let clip = Clip {
            length: 2.0,
            tracks: vec![Track::of(Channel::Weapon { keys: vec![Key::all(0.5, [0.0; 3], Interpolation::Linear)], turn: Default::default() })],
            ..Clip::default()
        };
        let row = view.rect.min.y + timeline::row_top(0) + timeline::ROW_HEIGHT / 2.0;
        let key_x = view.x_of(0.5);
        assert_eq!(pressed_on(&view, Some(&clip), 0.5, Vec2::new(key_x, row)), Some(Pressed::Key(KeyAt { track: 0, lane: Lane::Place, key: 0 })));
        let beside = key_x + timeline::grab_radius() * 0.5 + 8.0;
        let playhead = view.time_at(beside);
        assert_eq!(pressed_on(&view, Some(&clip), playhead, Vec2::new(beside, row)), Some(Pressed::Playhead));
        assert_eq!(pressed_on(&view, Some(&clip), 0.0, Vec2::new(view.x_of(1.5), row)), Some(Pressed::Lane));
        let ruler = view.rect.min.y + timeline::RULER_HEIGHT / 2.0;
        assert_eq!(pressed_on(&view, Some(&clip), 0.0, Vec2::new(view.x_of(1.25), ruler)), Some(Pressed::Ruler(view.time_at(view.x_of(1.25)))));
    }

    /// Body clips arrive late, switching source invalidates the pick, and deletion leaves it dangling;
    /// the selection must settle on a clip that exists in each case.
    #[test]
    fn the_selection_settles_on_a_clip_that_exists() {
        let (editor, _) = editor_with_a_clip(&[0.0, 0.5]);
        let mut body = body::BodyClips::default();
        body.edit(|clips| {
            clips.insert("idle".into(), Clip { length: 1.0, ..Clip::default() }.into());
        });

        let mut anim = AnimEditor::default();
        assert_eq!(clip_names(&anim, &editor, &body), vec!["fire".to_string()]);
        assert!(selected_clip(&anim, &editor, &body).is_none());

        anim.selected = Some("fire".into());
        assert!(selected_clip(&anim, &editor, &body).is_some());

        anim.source = ClipSource::Body;
        assert!(selected_clip(&anim, &editor, &body).is_none());
        assert_eq!(clip_names(&anim, &editor, &body), vec!["idle".to_string()]);
    }

    /// A write landing in the wrong document would be an edit you cannot undo and a file dirtied by
    /// mistake.
    #[test]
    fn an_edit_goes_to_the_document_that_owns_the_clip() {
        let (mut editor, _) = editor_with_a_clip(&[0.0, 0.5]);
        let mut body = body::BodyClips::default();
        body.edit(|clips| {
            clips.insert("idle".into(), Clip { length: 1.0, ..Clip::default() }.into());
        });

        let prop_generation = editor.generation();
        let mut anim = AnimEditor {
            source: ClipSource::Body,
            selected: Some("idle".into()),
            ..AnimEditor::default()
        };

        edit_selected(&anim, &mut editor, &mut body, |clip| clip.length = 2.0);
        assert_eq!(body.get("idle").map(|clip| clip.length), Some(2.0));
        assert_eq!(
            editor.generation(),
            prop_generation,
            "editing a body clip touched the prop",
        );

        anim.source = ClipSource::Prop;
        anim.selected = Some("fire".into());
        edit_selected(&anim, &mut editor, &mut body, |clip| clip.length = 3.0);
        assert_eq!(
            editor.doc().animations.get("fire").map(|clip| clip.length),
            Some(3.0),
        );
        assert_eq!(
            body.get("idle").map(|clip| clip.length),
            Some(2.0),
            "editing a prop clip touched the body clips",
        );
    }

    use crate::common::skeleton::clip::{
        Axis, Channel, Clip, Combine, Key, Space, Track, Unit,
    };
    use crate::common::skeleton::Interpolation;
    use crate::prop::document::PropDoc;
    use timeline::KeyAt;

    fn editor_with_a_clip(at: &[f32]) -> (PropEditor, AnimEditor) {
        let mut doc = PropDoc::new("prop.test");
        doc.animations.clips.insert(
            "fire".into(),
            Clip {
                length: 1.0,
                tracks: vec![Track {
                    combine: Combine::Replace,
                    space: Space::Body,
                    unit: Unit::Meters,
                    enabled: true,
                    timing: Default::default(),
                    channel: Channel::Weapon {
                        keys: at
                            .iter()
                            .map(|at| Key {
                                at: *at,
                                to: [Axis::Value(*at), Axis::Free, Axis::Free],
                                ease: Interpolation::Linear,
                                space: None,
                            })
                            .collect(),
                            turn: Default::default(),
                    },
                }],
                ..Clip::default()
            },
        );

        let mut editor = PropEditor::default();
        editor.open(doc, None);
        let anim = AnimEditor {
            source: ClipSource::Prop,
            selected: Some("fire".into()),
            track: None,
            lane: Lane::Place,
            free_drag: false,
            blend_preview: None,
            underlay: None,
            taunt: None,
            moving: false,
            pending_frame: false,
        };
        (editor, anim)
    }

    fn times(editor: &PropEditor) -> Vec<f32> {
        editor.doc().animations.get("fire").unwrap().tracks[0]
            .channel
            .key_times()
    }

    fn holding(editor: &PropEditor, keys: &[usize]) -> Vec<DraggedTrack> {
        let clip = editor.doc().animations.get("fire").unwrap();
        vec![DraggedTrack {
            track: 0,
            lane: Lane::Place,
            original: clip.tracks[0].channel.clone(),
            held: keys.to_vec(),
        }]
    }

    fn preview_world(body: body::BodyClips, anim: AnimEditor, clip: Clip) -> World {
        let mut world = World::new();
        world.init_resource::<Assets<Clip>>();
        world.init_resource::<PreviewClips>();
        world.init_resource::<FigurePerformance>();
        world.init_resource::<crate::prop::figure::FigureCorrections>();
        world.init_resource::<crate::prop::figure::FigureBeneath>();
        world.insert_resource(LayerClaims::shipped());
        world.insert_resource(TimelineCursor::default());
        world.insert_resource(ShownClip(Some(clip)));
        world.insert_resource(body);
        world.insert_resource(anim);
        world
    }

    fn layers(world: &World) -> Vec<Layer> {
        world.resource::<FigurePerformance>().0 .0.iter().map(|playing| playing.layer).collect()
    }

    /// Fails if a weapon clip leaves the weapon layer or loses the state beneath it.
    #[test]
    fn a_weapon_clip_is_previewed_over_the_state_beneath_it() {
        use bevy::ecs::system::RunSystemOnce;

        let mut body = body::BodyClips::default();
        body.ensure_loaded(&crate::common::assets::Assets::default());
        let anim = AnimEditor {
            source: ClipSource::Prop,
            selected: Some("deploy".into()),
            underlay: Some(AnimationState::RunForward),
            ..default()
        };
        let mut world = preview_world(body, anim, Clip { length: 0.4, ..Clip::default() });

        world.run_system_once(drive_the_preview).unwrap();
        assert_eq!(layers(&world), [Layer::Weapon], "the weapon clip was not on the weapon layer");
        let beneath = *world.resource::<crate::prop::figure::FigureBeneath>();
        assert_eq!(beneath.state.map(|(state, _)| state), Some(AnimationState::RunForward));
        assert!(!beneath.hides_weapon);

        world.resource_mut::<AnimEditor>().underlay = None;
        world.run_system_once(drive_the_preview).unwrap();
        assert_eq!(layers(&world), [Layer::Weapon]);
        assert!(world.resource::<crate::prop::figure::FigureBeneath>().state.is_none(), "a weapon clip at rest stood on something");
    }

    /// Fails if a taunt previews without its claims, weapon, speed or turning limit.
    #[test]
    fn a_taunt_previews_under_its_own_rules() {
        use bevy::ecs::system::RunSystemOnce;
        use crate::common::taunt::{TauntMovement, TauntWeapon};

        let mut body = body::BodyClips::default();
        body.ensure_loaded(&crate::common::assets::Assets::default());
        let (key, spec) = body.taunts()[0].clone();
        let clip = body.get(&spec.clip).cloned().expect("the shipped taunt's clip was not loaded");
        let anim = AnimEditor {
            source: ClipSource::Body,
            selected: Some(spec.clip.clone()),
            taunt: Some(key.clone()),
            moving: true,
            ..default()
        };
        let mut world = preview_world(body, anim, clip);
        world.resource_mut::<TimelineCursor>().time = 0.5;

        world.run_system_once(drive_the_preview).unwrap();
        let performance = &world.resource::<FigurePerformance>().0 .0;
        assert_eq!(performance.len(), 1);
        assert_eq!(performance[0].layer, Layer::Taunt);
        let claims = crate::common::skeleton::default_humanoid().anatomy().claims(spec.claims.iter().map(String::as_str));
        assert_eq!(performance[0].claims, claims);
        let beneath = *world.resource::<crate::prop::figure::FigureBeneath>();
        assert_eq!(beneath.hides_weapon, spec.weapon == TauntWeapon::Hidden);
        // The shipped wave stops you and locks your turning.
        assert_eq!(beneath.state.map(|(state, _)| state), Some(AnimationState::Idle));
        assert_eq!(beneath.yaw, 0.0);

        world.resource_mut::<body::BodyClips>().edit_taunts(|taunts| {
            taunts[0].1.movement = TauntMovement::Slowed(0.5);
            taunts[0].1.turning = TauntTurning::AtMost(45.0);
        });
        world.run_system_once(drive_the_preview).unwrap();
        let beneath = *world.resource::<crate::prop::figure::FigureBeneath>();
        assert_eq!(beneath.state.map(|(state, _)| state), Some(AnimationState::RunForward));
        assert!(beneath.yaw > 0.0 && beneath.yaw <= 45f32.to_radians() * 0.5 + 1e-4, "{}", beneath.yaw);
    }

    /// Picking another rig's clip previews it on that rig, not on the figure's class.
    #[test]
    fn another_rigs_clip_is_previewed_on_that_rig() {
        let mut body = body::BodyClips::default();
        body.ensure_loaded(&crate::common::assets::Assets::default());
        body.edit(|clips| {
            clips.insert("raptor/idle".into(), Clip { length: 1.0, ..Clip::default() }.into());
        });
        let builds = crate::common::class::ClassBuilds::shipped();
        let class = crate::common::class::Class::Mercenary;
        let mut anim = AnimEditor { source: ClipSource::Body, selected: Some("raptor/idle".into()), ..default() };
        assert_eq!(preview_rig(&anim, &body, &builds, class).kind(), "raptor");

        anim.selected = Some("idle".into());
        assert_eq!(preview_rig(&anim, &body, &builds, class).kind(), crate::common::skeleton::rig::HUMANOID);
    }

    #[test]
    fn a_free_turn_keeps_up_with_the_aim_and_a_lock_never_moves() {
        assert!((turned(TauntTurning::Free, 0.3) - swept_aim(0.3)).abs() < 1e-5);
        assert_eq!(turned(TauntTurning::Locked, 0.3), 0.0);
        let limited = turned(TauntTurning::AtMost(30.0), 0.3);
        assert!(limited > 0.0 && limited < swept_aim(0.3), "{limited}");
    }

    /// A track picked by its header must not be unpicked by the empty key selection that comes with it.
    #[test]
    fn the_key_selection_names_its_track_or_says_nothing() {
        let mut selection = TimelineSelection::default();
        assert_eq!(track_of_the_selection(&selection), None);
        selection.0.insert(KeyAt { track: 2, lane: Lane::Place, key: 1 });
        selection.0.insert(KeyAt { track: 3, lane: Lane::Place, key: 0 });
        assert_eq!(track_of_the_selection(&selection), Some((2, Lane::Place)));
    }

    #[test]
    fn track_operations_keep_the_pick_on_the_track() {
        let (mut editor, _) = editor_with_a_clip(&[0.0]);
        let mut clip = editor.doc().animations.get("fire").unwrap().clone();
        clip.tracks.push(Track::rotation("chest"));

        assert_eq!(apply_track_op(&mut clip, 0, TrackOp::MoveDown), Some(1));
        assert!(clip.tracks[0].channel.is_rotation(), "the tracks did not swap");
        assert_eq!(apply_track_op(&mut clip, 1, TrackOp::MoveDown), Some(1));
        assert_eq!(apply_track_op(&mut clip, 0, TrackOp::MoveUp), Some(0));

        assert_eq!(apply_track_op(&mut clip, 0, TrackOp::Duplicate), Some(1));
        assert_eq!(clip.tracks.len(), 3);
        assert_eq!(apply_track_op(&mut clip, 1, TrackOp::Toggle), Some(1));
        assert!(!clip.tracks[1].enabled);
        assert_eq!(apply_track_op(&mut clip, 1, TrackOp::Remove), None);
        assert_eq!(clip.tracks.len(), 2);
        assert_eq!(apply_track_op(&mut clip, 9, TrackOp::Remove), None);
        let _ = &mut editor;
    }

    #[test]
    fn playback_holds_a_one_shot_and_wraps_a_loop() {
        let mut clip = Clip { length: 1.0, ..Clip::default() };
        let mut cursor = TimelineCursor { time: 0.9, playing: true };
        advance(&mut cursor, &clip, 0.25);
        assert_eq!(cursor.time, 1.0);
        assert!(!cursor.playing, "a finished one-shot kept playing");

        toggle_playback(&mut cursor, &clip);
        assert!(cursor.playing);
        assert_eq!(cursor.time, 0.0, "play on a finished clip did not restart it");

        clip.looping = true;
        cursor.time = 0.9;
        advance(&mut cursor, &clip, 0.25);
        assert!((cursor.time - 0.15).abs() < 1e-5, "a loop did not come round: {}", cursor.time);
        assert!(cursor.playing);
    }

    /// Without the gesture each frame of a drag would be its own undo step.
    #[test]
    fn one_drag_is_one_undo_step() {
        let (mut editor, anim) = editor_with_a_clip(&[0.0, 0.5]);
        let mut selection = TimelineSelection::default();
        selection.0.insert(KeyAt { track: 0, lane: Lane::Place, key: 0 });
        let tracks = holding(&editor, &[0]);

        let mut last = None;
        for frame in 1..=40 {
            nudge_the_selection(
                &mut editor,
                &mut body::BodyClips::default(),
                &anim,
                &tracks,
                frame as f32 * 0.005,
                1.0,
                &mut selection,
                &mut last,
            );
        }
        editor.end_gesture();

        assert!((times(&editor)[0] - 0.2).abs() < 1e-5, "the drag did not land");

        assert!(editor.can_undo(), "a drag left nothing to undo");
        editor.undo();
        assert_eq!(times(&editor), vec![0.0, 0.5], "one undo did not undo the drag");
        assert!(!editor.can_undo(), "the drag left more than one step behind");
    }

    /// Catches a drag accumulating from last frame's result instead of the original, which drifts on
    /// every clamp and re-sort.
    #[test]
    fn dragging_a_key_and_dragging_it_back_changes_nothing() {
        let (mut editor, anim) = editor_with_a_clip(&[0.1, 0.4, 0.9]);
        let before = times(&editor);

        let mut selection = TimelineSelection::default();
        selection.0.insert(KeyAt { track: 0, lane: Lane::Place, key: 1 });
        let tracks = holding(&editor, &[1]);

        let mut last = None;
        for by in [0.2_f32, 0.6, 2.0, -3.0, -0.4, 0.0] {
            nudge_the_selection(
                &mut editor,
                &mut body::BodyClips::default(),
                &anim,
                &tracks,
                by,
                1.0,
                &mut selection,
                &mut last,
            );
        }

        assert_eq!(times(&editor), before, "a drag out and back did not come home");
    }

    /// A selection not remapped through the re-sort would hold whichever key inherited the index, so
    /// keys swap under the pointer.
    #[test]
    fn the_selection_follows_a_key_across_its_neighbor() {
        let (mut editor, anim) = editor_with_a_clip(&[0.1, 0.4, 0.9]);
        let mut selection = TimelineSelection::default();
        selection.0.insert(KeyAt { track: 0, lane: Lane::Place, key: 0 });
        let tracks = holding(&editor, &[0]);

        nudge_the_selection(
            &mut editor,
            &mut body::BodyClips::default(),
            &anim,
            &tracks,
            0.5,
            1.0,
            &mut selection,
            &mut None,
        );

        assert_eq!(times(&editor), vec![0.4, 0.6, 0.9]);
        assert_eq!(
            selection.0.iter().copied().collect::<Vec<_>>(),
            vec![KeyAt { track: 0, lane: Lane::Place, key: 1 }],
            "the selection did not follow the key it was holding",
        );
    }

    /// **A key held still writes nothing.**
    ///
    /// A drag is absolute — every frame recomputes from where the keys
    /// started — so the same offset twice is the same keys twice. Writing them
    /// anyway bumped the generation every frame the button was down, which is
    /// everything keyed on it rebuilding for a pointer that had not moved.
    #[test]
    fn a_key_held_still_writes_nothing() {
        let (mut editor, anim) = editor_with_a_clip(&[0.0, 0.5]);
        let mut selection = TimelineSelection::default();
        selection.0.insert(KeyAt { track: 0, lane: Lane::Place, key: 0 });
        let tracks = holding(&editor, &[0]);
        let mut clips = body::BodyClips::default();
        let mut last = None;
        let mut nudge = |editor: &mut PropEditor, by: f32| {
            nudge_the_selection(
                editor,
                &mut clips,
                &anim,
                &tracks,
                by,
                1.0,
                &mut selection,
                &mut last,
            );
        };

        let before = editor.generation();
        nudge(&mut editor, 0.1);
        let moved = editor.generation();
        assert!(moved > before, "a moving drag did not write");

        for _ in 0..10 {
            nudge(&mut editor, 0.1);
        }
        assert_eq!(editor.generation(), moved, "a drag held still kept writing");

        nudge(&mut editor, 0.2);
        assert!(editor.generation() > moved, "moving again did not write");
        assert!((times(&editor)[0] - 0.2).abs() < 1e-5);

        editor.end_gesture();
        editor.undo();
        assert_eq!(times(&editor), vec![0.0, 0.5], "the drag was not one undo step");
        assert!(!editor.can_undo());
    }

    /// The preview keeps one handle per slot and refills it only when what is
    /// shown changes: scrubbing is a new time on the same clip, not a new clip
    /// every frame.
    #[test]
    fn the_preview_keeps_one_handle_and_refills_it() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = World::new();
        world.init_resource::<Assets<Clip>>();
        world.init_resource::<PreviewClips>();

        let source = |at: u32| PreviewSource {
            shown: bevy::ecs::change_detection::Tick::new(at),
            body: bevy::ecs::change_detection::Tick::new(0),
            heading: None,
        };
        let show = |world: &mut World, clip: Clip, from: PreviewSource| {
            world
                .run_system_once(move |mut previews: ResMut<PreviewClips>, mut assets: ResMut<Assets<Clip>>| {
                    previews.show(0, &clip, from, &mut assets)
                })
                .unwrap()
        };

        let first = show(&mut world, Clip { length: 1.0, ..Clip::default() }, source(1));
        let again = show(&mut world, Clip { length: 1.0, ..Clip::default() }, source(1));
        assert_eq!(first, again, "an unchanged clip minted a new handle");
        assert_eq!(world.resource::<Assets<Clip>>().len(), 1);

        // Nothing it is read from has moved, so it is not even looked at.
        show(&mut world, Clip { length: 9.0, ..Clip::default() }, source(1));
        assert_eq!(world.resource::<Assets<Clip>>().get(&first).unwrap().length, 1.0);

        let edited = show(&mut world, Clip { length: 2.0, ..Clip::default() }, source(2));
        assert_eq!(first, edited, "an edit minted a new handle rather than refilling the old one");
        assert_eq!(world.resource::<Assets<Clip>>().get(&first).unwrap().length, 2.0);
    }
}
