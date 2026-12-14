//! Arrows and rings on the key under the playhead, for the picked track: an arrow moves a point
//! track's target along one axis of its space, a ring turns a rotation track's bone or weapon about
//! one of its own axes. A drag writes the key from the values it had when grabbed, so it never
//! compounds, and is one undo step.
//!
//! The [`TrackHandle`]s come from posing the figure (`prop::figure::FigureReadings`), so a handle
//! sits where the game puts the target.

use bevy::prelude::*;

use crate::anim::body::BodyClips;
use crate::anim::timeline::{ShownClip, TimelineCursor};
use crate::anim::{edit_selected, AnimEditor};
use crate::common::rotation::euler_from_quat;
use crate::common::skeleton::clip::{Axis, Combine, Key};
use crate::common::skeleton::play::{HandleKind, TrackHandle, KEY_ON_THE_PLAYHEAD};
use crate::editor::input::CurrentMouseInput;
use crate::prop::document::PropEditor;
use crate::prop::figure::{FigureReadings, ScaleFigureMarker};
use crate::prop::gizmo::{AXIS_COLORS, HIGHLIGHT};
use crate::tool::tool_helpers::{closest_param_on_axis, ray_point_distance};

/// Arrow length against the distance from the eye.
const REACH: f32 = 0.1;
/// Meters.
const LEAST_REACH: f32 = 0.04;
const MOST_REACH: f32 = 0.4;
/// Ring radius against the arrow length.
const RING: f32 = 0.8;
/// Pick distance against the arrow length.
const PICK: f32 = 0.15;
/// The sine of the shallowest angle a ring is read at; shallower, the crossing with its plane runs
/// off to the horizon.
const STEEPEST_GRAZE: f32 = 0.1;

/// Drawn over everything, so the body a handle moves never hides it.
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct KeyHandleGizmos;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grip {
    Move(usize),
    Turn(usize),
}

#[derive(Clone, Debug)]
struct Held {
    grip: Grip,
    track: usize,
    key: usize,
    from: Key,
    handle: TrackHandle,
    /// World, as grabbed.
    anchor: Vec3,
    axis: Vec3,
    /// The figure's turn, so a world axis can be read in the figure's frame.
    figure: Quat,
    combine: Combine,
    reach: f32,
    /// Along the axis for a move, radians about it for a turn.
    grabbed_at: f32,
}

#[derive(Resource)]
pub struct KeyHandleGrab {
    held: Option<Held>,
    hovered: bool,
    /// Kept from the last frame the pointer was over a viewport, so the handles keep their size
    /// while it is over a panel.
    reach: f32,
}

impl Default for KeyHandleGrab {
    fn default() -> Self {
        KeyHandleGrab { held: None, hovered: false, reach: MOST_REACH * 0.5 }
    }
}

impl KeyHandleGrab {
    /// A drag is under way, so the panels must not close its undo step.
    pub fn dragging(&self) -> bool {
        self.held.is_some()
    }
}

/// The world directions a handle's arrows or rings run along.
fn axes(handle: &TrackHandle, figure: Quat) -> [Vec3; 3] {
    let turn = match handle.kind {
        HandleKind::Move { frame, .. } => figure * frame,
        HandleKind::Turn { frame, now } => figure * frame * now,
    };
    [turn * Vec3::X, turn * Vec3::Y, turn * Vec3::Z]
}

/// The angle about `axis` through `center` where the ray crosses the ring's plane, and how far that
/// crossing is from the ring.
fn on_the_ring(ray: Ray3d, center: Vec3, axis: Vec3, radius: f32) -> Option<(f32, f32)> {
    if ray.direction.dot(axis).abs() < STEEPEST_GRAZE {
        return None;
    }
    let along = ray.intersect_plane(center, InfinitePlane3d::new(axis))?;
    let offset = ray.get_point(along) - center;
    let a = axis.any_orthonormal_vector();
    let b = axis.cross(a);
    Some((offset.dot(b).atan2(offset.dot(a)), (offset.length() - radius).abs()))
}

fn nearest(ray: Ray3d, anchor: Vec3, axes: [Vec3; 3], turning: bool, reach: f32) -> Option<Grip> {
    let candidates: Vec<(Grip, f32)> = match turning {
        false => (0..3).map(|axis| (Grip::Move(axis), ray_point_distance(&ray, anchor + axes[axis] * reach))).collect(),
        true => (0..3)
            .filter_map(|axis| on_the_ring(ray, anchor, axes[axis], reach * RING).map(|(_, off)| (Grip::Turn(axis), off)))
            .collect(),
    };
    candidates
        .into_iter()
        .filter(|(_, distance)| *distance < reach * PICK)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(grip, _)| grip)
}

/// One axis moved by `by` of the track's units. A free axis on a replacing track starts from where
/// the target already is; on a composing one, from no change.
fn moved_axis(from: Axis, already: f32, by: f32, combine: Combine) -> Axis {
    match from {
        Axis::Value(value) => Axis::Value(value + by),
        Axis::Ground { clearance } => Axis::Ground { clearance: clearance + by },
        Axis::Free => Axis::Value(match combine {
            Combine::Replace => already,
            Combine::Compose => 0.0,
        } + by),
    }
}

/// The grabbed key as the pointer now drags it.
fn dragged(held: &Held, ray: Ray3d) -> Option<Key> {
    let mut key = held.from;
    match (held.grip, held.handle.kind) {
        (Grip::Move(axis), HandleKind::Move { scale, local, .. }) => {
            let along = closest_param_on_axis(ray, held.anchor, held.axis)?;
            let by = (along - held.grabbed_at) / scale;
            key.to[axis] = moved_axis(held.from.to[axis], local[axis], by, held.combine);
        }
        (Grip::Turn(_), HandleKind::Turn { frame, now }) => {
            let (angle, _) = on_the_ring(ray, held.anchor, held.axis, held.reach * RING)?;
            let about = held.figure.inverse() * held.axis;
            let turn = Quat::from_axis_angle(about, angle - held.grabbed_at);
            let turned = frame.inverse() * turn * frame * now;
            key.to = euler_from_quat(turned).to_array().map(Axis::Value);
        }
        _ => return None,
    }
    Some(key)
}

fn under_the_playhead(
    anim: &AnimEditor,
    shown: &ShownClip,
    handles: &FigureReadings,
) -> Option<(usize, usize, TrackHandle, Combine)> {
    if anim.blend_preview.is_some() {
        return None;
    }
    let track = anim.track?;
    let spec = shown.0.as_ref()?.tracks.get(track)?;
    let handle = *handles.handles.iter().find(|handle| handle.track == track)?;
    let key = spec.channel.keys().iter().position(|key| (key.at - handle.time).abs() < KEY_ON_THE_PLAYHEAD)?;
    Some((track, key, handle, spec.combine))
}

#[allow(clippy::too_many_arguments)]
pub fn drag_the_key_handles(
    mouse: Res<CurrentMouseInput>,
    anim: Res<AnimEditor>,
    shown: Res<ShownClip>,
    handles: Res<FigureReadings>,
    figures: Query<&GlobalTransform, With<ScaleFigureMarker>>,
    mut cursor: ResMut<TimelineCursor>,
    mut editor: ResMut<PropEditor>,
    mut clips: ResMut<BodyClips>,
    mut grab: ResMut<KeyHandleGrab>,
    mut gizmos: Gizmos<KeyHandleGizmos>,
) {
    let found = under_the_playhead(&anim, &shown, &handles).zip(figures.iter().next().copied());
    let let_go = mouse.released == Some(MouseButton::Left) || mouse.pressed != Some(MouseButton::Left);
    let lost = match (&grab.held, &found) {
        (Some(held), Some(((track, key, ..), _))) => held.track != *track || held.key != *key,
        (Some(_), None) => true,
        (None, _) => false,
    };
    if (let_go || lost) && grab.bypass_change_detection().held.take().is_some() {
        editor.end_gesture();
        clips.end_gesture();
    }
    let Some(((track, key, handle, combine), figure)) = found else {
        if grab.hovered {
            grab.hovered = false;
        }
        return;
    };

    let (_, figure_turn, _) = figure.to_scale_rotation_translation();
    let anchor = figure.transform_point(handle.at);
    let turning = matches!(handle.kind, HandleKind::Turn { .. });
    if let Some(ray) = mouse.world_pos
        && grab.held.is_none()
    {
        let reach = ((anchor - ray.origin).length() * REACH).clamp(LEAST_REACH, MOST_REACH);
        if (grab.reach - reach).abs() > 1e-4 {
            grab.reach = reach;
        }
    }
    let reach = grab.held.as_ref().map_or(grab.reach, |held| held.reach);
    let axes = axes(&handle, figure_turn);

    let under = match &grab.held {
        Some(_) => None,
        None => mouse.world_pos.and_then(|ray| nearest(ray, anchor, axes, turning, reach)),
    };
    if grab.hovered != under.is_some() {
        grab.hovered = under.is_some();
    }

    if let (Some(ray), Some(grip)) = (mouse.world_pos, under)
        && mouse.just_pressed
        && mouse.pressed == Some(MouseButton::Left)
        && let Some(from) = shown.0.as_ref().and_then(|clip| clip.tracks.get(track)?.channel.keys().get(key).copied())
    {
        let axis = match grip {
            Grip::Move(index) | Grip::Turn(index) => axes[index],
        };
        let grabbed_at = match grip {
            Grip::Move(_) => closest_param_on_axis(ray, anchor, axis),
            Grip::Turn(_) => on_the_ring(ray, anchor, axis, reach * RING).map(|(angle, _)| angle),
        };
        if let Some(grabbed_at) = grabbed_at {
            // A drag fighting playback would land on a moving key.
            cursor.playing = false;
            grab.held = Some(Held { grip, track, key, from, handle, anchor, axis, figure: figure_turn, combine, reach, grabbed_at });
        }
    }

    if let (Some(ray), Some(held)) = (mouse.world_pos, grab.held.as_ref())
        && let Some(moved) = dragged(held, ray)
    {
        let now = shown.0.as_ref().and_then(|clip| clip.tracks.get(track)?.channel.keys().get(key).copied());
        // A button kept down with the pointer still is not an edit.
        if now != Some(moved) {
            edit_selected(&anim, &mut editor, &mut clips, |clip| {
                if let Some(slot) = clip.tracks.get_mut(track).and_then(|spec| spec.channel.keys_mut().get_mut(key)) {
                    *slot = moved;
                }
            });
        }
    }

    let lit = grab.held.as_ref().map(|held| held.grip).or(under);
    let color = |grip: Grip, axis: usize| match lit == Some(grip) {
        true => HIGHLIGHT,
        false => AXIS_COLORS[axis],
    };
    let axes = match &grab.held {
        Some(held) => axes_of_held(held),
        None => axes,
    };
    for (index, axis) in axes.iter().enumerate() {
        match turning {
            false => {
                gizmos.arrow(anchor, anchor + *axis * reach, color(Grip::Move(index), index));
            }
            true => {
                gizmos.circle(
                    Isometry3d::new(anchor, Quat::from_rotation_arc(Vec3::Z, *axis)),
                    reach * RING,
                    color(Grip::Turn(index), index),
                );
            }
        }
    }
}

/// While dragging, the handles stay as they were grabbed, so the axis under the pointer does not
/// swing away as the thing it turns turns.
fn axes_of_held(held: &Held) -> [Vec3; 3] {
    axes(&held.handle, held.figure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::rotation::quat_from_euler;
    use crate::common::skeleton::Interpolation;

    fn held(grip: Grip, kind: HandleKind, from: Key, combine: Combine, axis: Vec3) -> Held {
        Held {
            grip,
            track: 0,
            key: 0,
            from,
            handle: TrackHandle { track: 0, time: 0.0, at: Vec3::ZERO, kind, short_of: None },
            anchor: Vec3::ZERO,
            axis,
            figure: Quat::IDENTITY,
            combine,
            reach: 0.1,
            grabbed_at: 0.0,
        }
    }

    /// Fails if a meter of drag is not a meter of target on a track measured in another unit.
    #[test]
    fn an_arrow_moves_its_axis_by_the_drag_in_the_tracks_units() {
        let kind = HandleKind::Move { frame: Quat::IDENTITY, scale: 0.5, local: Vec3::new(0.0, 2.0, 0.0) };
        let from = Key { at: 0.0, to: [Axis::Value(1.0), Axis::Free, Axis::Free], ease: Interpolation::Linear, space: None };
        // Straight down onto x = 0.25.
        let ray = Ray3d::new(Vec3::new(0.25, 3.0, 0.0), Dir3::NEG_Y);
        let moved = dragged(&held(Grip::Move(0), kind, from, Combine::Replace, Vec3::X), ray).unwrap();
        assert_eq!(moved.to[0], Axis::Value(1.5), "a quarter meter is half a unit");
        assert_eq!(moved.to[1], Axis::Free, "an axis not dragged stays free");

        let ray = Ray3d::new(Vec3::new(3.0, 0.25, 0.0), Dir3::NEG_X);
        let replaced = dragged(&held(Grip::Move(1), kind, from, Combine::Replace, Vec3::Y), ray).unwrap();
        assert_eq!(replaced.to[1], Axis::Value(2.5), "a free axis on a replacing track starts where the target is");
        let composed = dragged(&held(Grip::Move(1), kind, from, Combine::Compose, Vec3::Y), ray).unwrap();
        assert_eq!(composed.to[1], Axis::Value(0.5), "a free axis on a composing track starts from no change");
    }

    /// Fails if a ring turns the key about anything but the axis it is drawn on.
    #[test]
    fn a_ring_turns_the_thing_about_its_axis() {
        let frame = Quat::from_rotation_y(0.7);
        let now = quat_from_euler(Vec3::new(0.2, 0.0, 0.1));
        let kind = HandleKind::Turn { frame, now };
        let from = Key::all(0.0, euler_from_quat(now).to_array(), Interpolation::Linear);
        let axis = frame * now * Vec3::X;
        let mut grab = held(Grip::Turn(0), kind, from, Combine::Replace, axis);
        let ray_at = |angle: f32| {
            let a = axis.any_orthonormal_vector();
            let b = axis.cross(a);
            let point = (a * angle.cos() + b * angle.sin()) * 0.08;
            Ray3d::new(point + axis * 2.0, Dir3::new(-axis).unwrap())
        };
        grab.grabbed_at = on_the_ring(ray_at(0.3), Vec3::ZERO, axis, 0.08).unwrap().0;
        let key = dragged(&grab, ray_at(0.8)).unwrap();
        let angles = Vec3::from_array(key.to.map(|axis| axis.value().unwrap()));
        let turned = frame * quat_from_euler(angles);
        let wanted = Quat::from_axis_angle(axis, 0.5) * frame * now;
        assert!(turned.angle_between(wanted) < 1e-4, "{turned} is not {wanted}");
    }
}
