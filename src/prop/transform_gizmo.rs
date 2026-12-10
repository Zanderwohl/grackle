//! Arrows and rings on a selected Transform feature: an arrow moves the pivot
//! along a world axis, a ring turns about one. Both work from the feature as it
//! was grabbed, as the stand-in's handles do, so a drag never compounds.

use bevy::prelude::*;

use crate::common::rotation::euler_from_quat;
use crate::editor::input::CurrentMouseInput;
use crate::prop::document::PropEditor;
use crate::prop::feature::{FeatureOp, PropFeatureId};
use crate::prop::gizmo::{HoldHandles, AXIS_COLORS, HIGHLIGHT};
use crate::prop::profile::Placement;
use crate::prop::tool::ActiveTool;
use crate::prop::view::PropBuild;
use crate::tool::tool_helpers::{closest_param_on_axis, ray_point_distance};

/// Arrow length against the targets' largest extent.
const REACH: f32 = 0.6;
/// Meters. A floor so a tiny body keeps something to grab.
const LEAST_REACH: f32 = 0.03;
/// Ring radius against the arrow length.
const RING: f32 = 0.8;
/// Pick distance against the arrow length.
const PICK: f32 = 0.15;
/// The sine of the shallowest angle a ring is read at; shallower, the crossing
/// with its plane runs off to the horizon.
const STEEPEST_GRAZE: f32 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handle {
    Move(usize),
    Turn(usize),
}

#[derive(Clone, Debug)]
struct Held {
    handle: Handle,
    feature: PropFeatureId,
    from: Placement,
    /// Along the axis for a move, radians about it for a turn.
    grabbed_at: f32,
}

#[derive(Resource, Default)]
pub struct TransformGrab {
    held: Option<Held>,
    hovered: bool,
}

impl TransformGrab {
    /// The feature handles and viewport picking stand back while this is true.
    pub fn busy(&self) -> bool {
        self.held.is_some() || self.hovered
    }
}

/// Two directions across `axis`, in the order a positive turn about it carries
/// the first onto the second.
fn across(axis: usize) -> (Vec3, Vec3) {
    let a = Vec3::AXES[(axis + 1) % 3];
    let b = Vec3::AXES[(axis + 2) % 3];
    (a, b)
}

/// The angle about `axis` through `center` where the ray crosses the ring's
/// plane, and how far that crossing is from the ring.
fn on_the_ring(ray: Ray3d, center: Vec3, axis: usize, radius: f32) -> Option<(f32, f32)> {
    let normal = Vec3::AXES[axis];
    if ray.direction.dot(normal).abs() < STEEPEST_GRAZE {
        return None;
    }
    let along = ray.intersect_plane(center, InfinitePlane3d::new(normal))?;
    let offset = ray.get_point(along) - center;
    let (a, b) = across(axis);
    Some((offset.dot(b).atan2(offset.dot(a)), (offset.length() - radius).abs()))
}

fn nearest(ray: Ray3d, anchor: Vec3, reach: f32) -> Option<Handle> {
    let arrows = (0..3).map(|axis| (Handle::Move(axis), ray_point_distance(&ray, anchor + Vec3::AXES[axis] * reach)));
    let rings = (0..3).filter_map(|axis| on_the_ring(ray, anchor, axis, reach * RING).map(|(_, off)| (Handle::Turn(axis), off)));
    arrows
        .chain(rings)
        .filter(|(_, distance)| *distance < reach * PICK)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(handle, _)| handle)
}

/// `from` moved or turned by the pointer, as the handle reads it.
fn dragged(held: &Held, ray: Ray3d, pivot: Vec3, reach: f32) -> Option<Placement> {
    let start = pivot + held.from.origin();
    let mut moved = held.from.clone();
    match held.handle {
        Handle::Move(axis) => {
            let along = closest_param_on_axis(ray, start, Vec3::AXES[axis])?;
            moved.set_origin(held.from.origin() + Vec3::AXES[axis] * (along - held.grabbed_at));
        }
        Handle::Turn(axis) => {
            let (angle, _) = on_the_ring(ray, start, axis, reach * RING)?;
            let turn = Quat::from_axis_angle(Vec3::AXES[axis], angle - held.grabbed_at) * held.from.rotation();
            moved.set_euler(euler_from_quat(turn));
        }
    }
    Some(moved)
}

/// Before the feature handles and picking, which stand back while
/// [`TransformGrab::busy`].
pub fn drag_the_transform(
    mut editor: ResMut<PropEditor>,
    mouse: Res<CurrentMouseInput>,
    build: Res<PropBuild>,
    hold_handles: Res<HoldHandles>,
    tool: Res<ActiveTool>,
    stand_in: Res<crate::prop::stand_in::StandInGrab>,
    mut grab: ResMut<TransformGrab>,
    mut gizmos: Gizmos,
) {
    let selected = editor
        .primary_feature(&build.evaluated)
        .filter(|_| !hold_handles.0 && tool.task.is_none())
        .and_then(|id| match editor.doc().feature(id).map(|feature| &feature.op) {
            // A drag writes a number, so a transform by an expression has no handles.
            Some(FeatureOp::Transform { by, .. }) if !by.reads_expressions() => Some((id, by.clone())),
            _ => None,
        })
        .and_then(|(id, by)| {
            let pivot = build.evaluated.pivots.iter().find(|(made, _)| *made == id)?.1;
            Some((id, by, pivot))
        });
    let Some((id, by, pivot)) = selected else {
        if grab.held.take().is_some() {
            editor.end_gesture();
        }
        grab.hovered = false;
        return;
    };
    let bodies: Vec<_> = build.evaluated.bodies.iter().map(|(body, _)| *body).filter(|body| body.feature == id).collect();
    let reach = build
        .evaluated
        .bounds_of_bodies(&bodies)
        .map_or(LEAST_REACH, |(min, max)| ((max - min).max_element() * REACH).max(LEAST_REACH));

    let let_go = mouse.world_pos.is_none()
        || mouse.released == Some(MouseButton::Left)
        || mouse.pressed != Some(MouseButton::Left)
        || grab.held.as_ref().is_some_and(|held| held.feature != id);
    if let_go && grab.held.take().is_some() {
        editor.end_gesture();
    }

    let anchor = pivot + by.origin();
    let under = match &grab.held {
        // The stand-in's handles go first, as they do for the feature handles.
        Some(_) => None,
        None if stand_in.busy() => None,
        None => mouse.world_pos.and_then(|ray| nearest(ray, anchor, reach)),
    };
    if grab.hovered != under.is_some() {
        grab.hovered = under.is_some();
    }

    if let (Some(ray), Some(handle)) = (mouse.world_pos, under)
        && mouse.just_pressed
        && mouse.pressed == Some(MouseButton::Left)
    {
        let grabbed_at = match handle {
            Handle::Move(axis) => closest_param_on_axis(ray, anchor, Vec3::AXES[axis]),
            Handle::Turn(axis) => on_the_ring(ray, anchor, axis, reach * RING).map(|(angle, _)| angle),
        };
        if let Some(grabbed_at) = grabbed_at {
            grab.held = Some(Held { handle, feature: id, from: by.clone(), grabbed_at });
            editor.begin_gesture();
        }
    }

    if let (Some(ray), Some(held)) = (mouse.world_pos, grab.held.as_ref())
        && let Some(moved) = dragged(held, ray, pivot, reach)
        // A button kept down with the pointer still is not an edit.
        && moved != by
        && let Some(FeatureOp::Transform { by, .. }) = editor.doc_mut().feature_mut(id).map(|feature| &mut feature.op)
    {
        *by = moved;
    }

    let lit = grab.held.as_ref().map(|held| held.handle).or(under);
    let color = |handle: Handle, axis: usize| match lit == Some(handle) {
        true => HIGHLIGHT,
        false => AXIS_COLORS[axis],
    };
    let anchor = match editor.doc().feature(id).map(|feature| &feature.op) {
        Some(FeatureOp::Transform { by, .. }) => pivot + by.origin(),
        _ => anchor,
    };
    for axis in 0..3 {
        gizmos.arrow(anchor, anchor + Vec3::AXES[axis] * reach, color(Handle::Move(axis), axis));
        gizmos.circle(
            Isometry3d::new(anchor, Quat::from_rotation_arc(Vec3::Z, Vec3::AXES[axis])),
            reach * RING,
            color(Handle::Turn(axis), axis),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_read_off_a_ring_is_a_turn_about_its_axis() {
        // Positive about each axis carries the first direction across it onto the second.
        for axis in 0..3 {
            let (a, b) = across(axis);
            let turned = Quat::from_axis_angle(Vec3::AXES[axis], std::f32::consts::FRAC_PI_2) * a;
            assert!(turned.distance(b) < 1e-5, "axis {axis}: {a} turned to {turned}, not {b}");
        }
    }

    #[test]
    fn dragging_an_arrow_moves_the_pivot_by_as_much_as_the_pointer() {
        let held = Held { handle: Handle::Move(0), feature: PropFeatureId(0), from: Placement::default(), grabbed_at: 0.2 };
        // Straight down onto x = 0.5.
        let ray = Ray3d::new(Vec3::new(0.5, 3.0, 0.0), Dir3::NEG_Y);
        let moved = dragged(&held, ray, Vec3::ZERO, 0.1).unwrap();
        assert!((moved.origin().x - 0.3).abs() < 1e-5, "{:?}", moved.origin());
    }
}
