use bevy::prelude::*;
use crate::common::keybind::{Action, Actions};
use crate::common::ray::ray_intersects_aabb;
use crate::common::world_surface;
use crate::editor::editable::{FeatureId, FeatureTimeline};
use crate::editor::input::CurrentMouseInput;
use crate::editor::multicam::{CameraAxis, Multicam};
use crate::common::world_surface::{Face, Volume};
use crate::editor::volume_order::place;
use crate::tool::room::{MapVolumes, VolumeOrder};
use crate::tool::show::GizmoVisibility;

pub const PICK_RADIUS: f32 = 0.1;

/// The camera is being turned or panned. Shift is its speed boost then, so a
/// Shift held through one is not a placement tool's Shift.
pub fn camera_dragging(mouse: &CurrentMouseInput) -> bool {
    matches!(mouse.pressed, Some(MouseButton::Right | MouseButton::Middle))
}

/// A click, or `Enter` while no text field has the keyboard.
pub fn commit_at_cursor(mouse: &CurrentMouseInput, actions: &Actions) -> bool {
    mouse.released == Some(MouseButton::Left) || actions.just_pressed(Action::Confirm)
}

/// The `s` for which `axis_origin + s * axis_dir` is the point on that line
/// closest to the ray. `None` when the ray is nearly parallel to the axis.
pub fn closest_param_on_axis(ray: Ray3d, axis_origin: Vec3, axis_dir: Vec3) -> Option<f32> {
    let d1 = *ray.direction;
    let d2 = axis_dir;
    let w = ray.origin - axis_origin;
    let a = d1.dot(d1);
    let b = d1.dot(d2);
    let c = d2.dot(d2);
    let d = d1.dot(w);
    let e = d2.dot(w);
    let denom = a * c - b * b;
    if denom.abs() < 1e-6 {
        return None;
    }
    Some((a * e - b * d) / denom)
}

/// The signed angle of `point` about `center` on the plane spanned by
/// `cos_dir` and `sin_dir` (unit, mutually perpendicular), right-handed about
/// the normal those two imply.
pub fn angle_on_plane(point: Vec3, center: Vec3, cos_dir: Vec3, sin_dir: Vec3) -> f32 {
    let v = point - center;
    v.dot(sin_dir).atan2(v.dot(cos_dir))
}

/// Snap each axis to the nearest multiple of `granularity` (ties round half away from zero).
pub fn snap_vec3(v: Vec3, granularity: f32) -> Vec3 {
    if granularity <= 0.0 {
        return v;
    }
    let inv = 1.0 / granularity;
    Vec3::new(
        (v.x * inv).round() * granularity,
        (v.y * inv).round() * granularity,
        (v.z * inv).round() * granularity,
    )
}

/// Sine of the angle between the perspective view's ray and a level plane below
/// which a crossing may run off toward the horizon with the slightest motion.
const SHALLOW_CROSSING: f32 = 0.087;

/// At a shallow angle, a crossing further than this many times the distance to
/// the last position, or than [`LEVEL_REACH`], is not used: the point on the
/// ray nearest the last position, at the plane's height, is used instead.
const FURTHEST_CROSSING: f32 = 4.0;

/// Meters from the camera past which a shallow crossing is never used.
const LEVEL_REACH: f32 = 500.0;

/// The cursor on the level plane at `height`: where the ray meets it in the
/// perspective view (or, seen nearly edge on, beside `last_position` along the
/// ray), over it in the top view, and wherever the mouse is in a side view,
/// which shows height itself. On the plane only `x` and `z` are snapped, so a
/// height carried from an unsnapped point is kept.
pub fn level_cursor(mouse_input: &CurrentMouseInput, cameras: &Query<(Entity, &Multicam)>, height: f32, last_position: Vec3, snap_granularity: f32) -> Option<Vec3> {
    let camera_entity = mouse_input.in_camera?;
    let ray = mouse_input.world_pos?;
    let (_, multicam) = cameras.get(camera_entity).ok()?;
    let on_plane = |at: Vec3| {
        let snapped = snap_vec3(at, snap_granularity);
        Vec3::new(snapped.x, height, snapped.z)
    };
    Some(match multicam.axis {
        CameraAxis::None => on_plane(level_crossing(ray, height, last_position)?),
        CameraAxis::Y => on_plane(ray.origin),
        CameraAxis::X => snap_vec3(Vec3::new(last_position.x, ray.origin.y, ray.origin.z), snap_granularity),
        CameraAxis::Z => snap_vec3(Vec3::new(ray.origin.x, ray.origin.y, last_position.z), snap_granularity),
    })
}

/// Where `ray` crosses the level plane at `height`, or, where it is nearly edge
/// on to it and the crossing is far off or behind, the point on the ray nearest
/// `near`. `None` when the plane is behind the ray, or `near` is.
pub fn level_crossing(ray: Ray3d, height: f32, near: Vec3) -> Option<Vec3> {
    let direction = Vec3::from(ray.direction);
    let t = (height - ray.origin.y) / direction.y;
    let reach = (FURTHEST_CROSSING * ray.origin.distance(near)).min(LEVEL_REACH);
    if direction.y.abs() >= SHALLOW_CROSSING || (t > 0.0 && t <= reach) {
        return (t > 0.0).then(|| ray.get_point(t));
    }
    let along = (near - ray.origin).dot(direction);
    (along > 0.0).then(|| ray.get_point(along))
}

/// Whether `view` shows a level plane face on or in perspective, where the
/// wheel raises and lowers a floating point. A side view shows height itself,
/// so it keeps the wheel for its camera.
pub fn lifts_with_the_wheel(view: Option<Entity>, cameras: &Query<(Entity, &Multicam)>) -> bool {
    view.and_then(|view| cameras.get(view).ok()).is_some_and(|(_, multicam)| matches!(multicam.axis, CameraAxis::None | CameraAxis::Y))
}

/// The first surface straight down from `at`, from the air: a floor, a block's
/// top or a flight of stairs.
pub fn surface_below(volumes: &[world_surface::Volume], stairs: &[world_surface::Face], at: Vec3) -> Option<Vec3> {
    let down = Ray3d::new(at, Dir3::NEG_Y);
    let stairs = world_surface::ray_from_inside(stairs, &down);
    let wall = nearest_wall(volumes, &down);
    [wall, stairs].into_iter().flatten().min_by(|(a, _), (b, _)| a.total_cmp(b)).map(|(_, hit)| hit)
}

/// A world-space cursor position from the current mouse input.
///
/// Orthographic views take the constrained component from `last_position`.
/// The perspective view uses where the ray first meets solid wall from inside
/// a room.
pub fn compute_cursor(
    mouse_input: &CurrentMouseInput,
    cameras: &Query<(Entity, &Multicam)>,
    last_position: Vec3,
    snap: bool,
    snap_granularity: f32,
    volumes: &MapVolumes,
) -> Option<Vec3> {
    let camera_entity = mouse_input.in_camera?;
    let world_pos = mouse_input.world_pos?;
    let (_, multicam) = cameras.get(camera_entity).ok()?;

    let cursor = match multicam.axis {
        CameraAxis::None => {
            // Stairs are no volume, so the walls alone would put the cursor through a flight.
            let stairs = world_surface::ray_from_inside(&volumes.stairs_faces(), &world_pos);
            let wall = nearest_wall(&volumes.volumes(), &world_pos);
            let nearest = [wall, stairs].into_iter().flatten().min_by(|(a, _), (b, _)| a.total_cmp(b));
            return nearest.map(|(_, pos)| if snap { snap_vec3(pos, snap_granularity) } else { pos });
        }
        CameraAxis::X => Vec3::new(last_position.x, world_pos.origin.y, world_pos.origin.z),
        CameraAxis::Y => Vec3::new(world_pos.origin.x, last_position.y, world_pos.origin.z),
        CameraAxis::Z => Vec3::new(world_pos.origin.x, world_pos.origin.y, last_position.z),
    };

    Some(if snap { snap_vec3(cursor, snap_granularity) } else { cursor })
}

/// The nearest solid wall `ray` meets from the air, so a cursor goes through
/// a doorway.
fn nearest_wall(volumes: &[Volume], ray: &Ray3d) -> Option<(f32, Vec3)> {
    (0..volumes.len())
        .filter_map(|index| wall_hit(volumes, index, ray))
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
}

/// Where `ray` meets `volumes[index]`'s share of the surface from the air. A
/// share lies on its volume's box, so a box the ray misses is not cut at all.
fn wall_hit(volumes: &[Volume], index: usize, ray: &Ray3d) -> Option<(f32, Vec3)> {
    let (min, max) = volumes[index].shape.bounds();
    if !ray_intersects_aabb(ray, min, max) {
        return None;
    }
    world_surface::ray_from_inside(&world_surface::share(volumes, index), ray)
}

/// The volumes [`find_nearest_feature_hit`] picks rooms against, with each one's share of the
/// surface cut the first time a ray reaches its box. Valid for one state of the timeline: the
/// owner rebuilds it whenever [`PickCache::key`] would change.
pub struct PickCache {
    key: (bevy::ecs::change_detection::Tick, u64),
    volumes: Vec<Volume>,
    /// Each feature's volumes, by index into `volumes`, ascending.
    owned: std::collections::HashMap<FeatureId, Vec<usize>>,
    shares: Vec<Option<Vec<Face>>>,
}

impl PickCache {
    /// What the volumes depend on: the timeline's last change, and its entity generation, which
    /// counts the references resolved with change detection bypassed.
    pub fn key(last_changed: bevy::ecs::change_detection::Tick, features: &FeatureTimeline) -> (bevy::ecs::change_detection::Tick, u64) {
        (last_changed, features.entity_generation())
    }

    pub(crate) fn of(features: &FeatureTimeline, key: (bevy::ecs::change_detection::Tick, u64)) -> Self {
        // Hidden volumes too: they still cut their neighbors. A Mirror's copies
        // are unpickable, but they cut, at their source's place.
        let positions = crate::editor::volume_order::positions(features);
        let mut placed: Vec<(VolumeOrder, Volume, Option<FeatureId>)> = Vec::new();
        for (id, feature) in features.active_features() {
            let at = |source: FeatureId| positions.get(&source).copied().unwrap_or(0);
            let own = place(at(id), &[]);
            placed.extend(feature.object().volumes().into_iter().map(|volume| (own.clone(), volume, Some(id))));
            for copy in feature.object().standing_copies() {
                let order = place(at(copy.source), &copy.images);
                placed.extend(copy.object.volumes().into_iter().map(|volume| (order.clone(), volume, None)));
            }
        }
        world_surface::sort_by_place(&mut placed);
        let (volumes, owners): (Vec<Volume>, Vec<Option<FeatureId>>) = placed.into_iter().map(|(_, volume, owner)| (volume, owner)).unzip();
        let mut owned: std::collections::HashMap<FeatureId, Vec<usize>> = std::collections::HashMap::new();
        for (index, owner) in owners.into_iter().enumerate() {
            if let Some(owner) = owner {
                owned.entry(owner).or_default().push(index);
            }
        }
        let shares = vec![None; volumes.len()];
        PickCache { key, volumes, owned, shares }
    }

    /// The volumes `feature` owns, by index, ascending.
    pub(crate) fn owned(&self, feature: FeatureId) -> Vec<usize> {
        self.owned.get(&feature).cloned().unwrap_or_default()
    }

    pub(crate) fn key_of(&self) -> (bevy::ecs::change_detection::Tick, u64) {
        self.key
    }

    /// [`wall_hit`], cutting the share only once.
    pub(crate) fn wall_hit(&mut self, index: usize, ray: &Ray3d) -> Option<(f32, Vec3)> {
        let (min, max) = self.volumes[index].shape.bounds();
        if !ray_intersects_aabb(ray, min, max) {
            return None;
        }
        let volumes = &self.volumes;
        let share = self.shares[index].get_or_insert_with(|| world_surface::share(volumes, index));
        world_surface::ray_from_inside(&*share, ray)
    }
}

/// Find the closest reference point to the mouse ray within `pick_radius`.
pub fn find_hovered_point(
    ray: &Ray3d,
    features: &FeatureTimeline,
    pick_radius: f32,
) -> Option<(FeatureId, String, Vec3)> {
    let mut best_dist = pick_radius;
    let mut best: Option<(FeatureId, String, Vec3)> = None;

    for (feature_id, feature) in features.active_features() {
        let points = feature.object().reference_points_for_ray(ray);
        for (key, pos) in points {
            let dist = ray_point_distance(ray, pos);
            if dist < best_dist {
                best_dist = dist;
                best = Some((feature_id, key, pos));
            }
        }
    }

    best
}

pub fn draw_picking_gizmos(
    gizmos: &mut Gizmos,
    ray: &Ray3d,
    features: &FeatureTimeline,
    hovered: &Option<(FeatureId, String, Vec3)>,
) {
    let dim_color = Color::srgb_u8(200, 200, 200);
    let highlight_color = Color::srgb_u8(0, 230, 0);

    for (feature_id, feature) in features.active_features() {
        let points = feature.object().reference_points_for_ray(ray);
        for (key, pos) in &points {
            let is_hovered = hovered.as_ref()
                .is_some_and(|(hid, hkey, _)| *hid == feature_id && hkey == key);
            let color = if is_hovered { highlight_color } else { dim_color };
            gizmos.sphere(Isometry3d::from_translation(*pos), 0.1, color);
        }
    }
}

/// Like `find_hovered_point` but only considers features whose IDs are in `allowed`.
pub fn find_hovered_point_filtered(
    ray: &Ray3d,
    features: &FeatureTimeline,
    pick_radius: f32,
    allowed: &[FeatureId],
) -> Option<(FeatureId, String, Vec3)> {
    let mut best_dist = pick_radius;
    let mut best: Option<(FeatureId, String, Vec3)> = None;
    let allowed: std::collections::HashSet<FeatureId> = allowed.iter().copied().collect();

    for (feature_id, feature) in features.active_features() {
        if !allowed.contains(&feature_id) { continue; }
        let points = feature.object().reference_points_for_ray(ray);
        for (key, pos) in points {
            let dist = ray_point_distance(ray, pos);
            if dist < best_dist {
                best_dist = dist;
                best = Some((feature_id, key, pos));
            }
        }
    }

    best
}

/// Like `draw_picking_gizmos` but only draws for features whose IDs are in `allowed`.
pub fn draw_picking_gizmos_filtered(
    gizmos: &mut Gizmos,
    ray: &Ray3d,
    features: &FeatureTimeline,
    hovered: &Option<(FeatureId, String, Vec3)>,
    allowed: &[FeatureId],
) {
    let dim_color = Color::srgb_u8(200, 200, 200);
    let highlight_color = Color::srgb_u8(0, 230, 0);
    let allowed: std::collections::HashSet<FeatureId> = allowed.iter().copied().collect();

    for (feature_id, feature) in features.active_features() {
        if !allowed.contains(&feature_id) { continue; }
        let points = feature.object().reference_points_for_ray(ray);
        for (key, pos) in &points {
            let is_hovered = hovered.as_ref()
                .is_some_and(|(hid, hkey, _)| *hid == feature_id && hkey == key);
            let color = if is_hovered { highlight_color } else { dim_color };
            gizmos.sphere(Isometry3d::from_translation(*pos), 0.1, color);
        }
    }
}

/// Draw a dashed taxicab path (X -> Z -> Y) from `base` to `target`.
pub fn draw_taxicab_path(gizmos: &mut Gizmos, base: Vec3, target: Vec3) {
    const DASH: f32 = 0.15;
    const GAP: f32 = 0.1;

    let d = target - base;
    let segments: [(f32, Vec3, Color); 3] = [
        (d.x, Vec3::X, Color::srgb_u8(255, 80, 80)),
        (d.z, Vec3::Z, Color::srgb_u8(80, 80, 255)),
        (d.y, Vec3::Y, Color::srgb_u8(80, 255, 80)),
    ];

    let mut pos = base;
    for (offset, unit, seg_color) in segments {
        if offset.abs() < f32::EPSILON { continue; }
        let next = pos + unit * offset;
        dashed_line(gizmos, pos, next, seg_color, DASH, GAP);
        pos = next;
    }
}

pub fn ray_point_distance(ray: &Ray3d, point: Vec3) -> f32 {
    let to_point = point - ray.origin;
    let dir = Vec3::from(ray.direction);
    let cross = to_point.cross(dir);
    cross.length() / dir.length()
}

pub fn dashed_line<C: GizmoConfigGroup>(gizmos: &mut Gizmos<C>, start: Vec3, end: Vec3, color: Color, dash: f32, gap: f32) {
    let dir = end - start;
    let len = dir.length();
    if len < 0.001 { return; }
    let norm = dir / len;
    let mut t = 0.0;
    while t < len {
        let dash_end = (t + dash).min(len);
        gizmos.line(start + norm * t, start + norm * dash_end, color);
        t = dash_end + gap;
    }
}

pub fn bounds_gizmo(gizmos: &mut Gizmos, min: Vec3, max: Vec3, color: Color) {
    gizmos.line(Vec3::new(min.x, min.y, min.z), Vec3::new(max.x, min.y, min.z), color);
    gizmos.line(Vec3::new(max.x, min.y, min.z), Vec3::new(max.x, max.y, min.z), color);
    gizmos.line(Vec3::new(max.x, max.y, min.z), Vec3::new(min.x, max.y, min.z), color);
    gizmos.line(Vec3::new(min.x, max.y, min.z), Vec3::new(min.x, min.y, min.z), color);

    gizmos.line(Vec3::new(min.x, min.y, max.z), Vec3::new(max.x, min.y, max.z), color);
    gizmos.line(Vec3::new(max.x, min.y, max.z), Vec3::new(max.x, max.y, max.z), color);
    gizmos.line(Vec3::new(max.x, max.y, max.z), Vec3::new(min.x, max.y, max.z), color);
    gizmos.line(Vec3::new(min.x, max.y, max.z), Vec3::new(min.x, min.y, max.z), color);

    gizmos.line(Vec3::new(min.x, min.y, min.z), Vec3::new(min.x, min.y, max.z), color);
    gizmos.line(Vec3::new(max.x, min.y, min.z), Vec3::new(max.x, min.y, max.z), color);
    gizmos.line(Vec3::new(max.x, max.y, min.z), Vec3::new(max.x, max.y, max.z), color);
    gizmos.line(Vec3::new(min.x, max.y, min.z), Vec3::new(min.x, max.y, max.z), color);
}

/// The nearest visible feature hit by a ray, as its id and the hit position;
/// see [`crate::tool::map_products::MapProducts::hit`].
pub fn find_nearest_feature_hit(
    ray: &Ray3d,
    features: &FeatureTimeline,
    visibility: &GizmoVisibility,
) -> Option<(FeatureId, Vec3)> {
    crate::tool::map_products::MapProducts::of(features).hit(ray, visibility)
}

#[cfg(test)]
mod level_tests {
    use super::*;

    #[test]
    fn a_level_plane_is_crossed_where_the_ray_meets_it_and_beside_the_last_point_edge_on() {
        let down = Ray3d::new(Vec3::new(0.0, 5.0, 0.0), Dir3::new(Vec3::new(0.0, -1.0, -1.0)).unwrap());
        assert!(level_crossing(down, 2.0, Vec3::ZERO).unwrap().distance(Vec3::new(0.0, 2.0, -3.0)) < 1e-4);
        assert!(level_crossing(down, 8.0, Vec3::ZERO).is_none(), "the plane is behind the ray");
        // Looking out level with the plane: the crossing would be at the horizon.
        let level = Ray3d::new(Vec3::new(0.0, 2.01, 0.0), Dir3::NEG_Z);
        let at = level_crossing(level, 2.0, Vec3::new(3.0, 2.0, -10.0)).unwrap();
        assert!(at.distance(Vec3::new(0.0, 2.01, -10.0)) < 1e-4, "{at}");
        assert!(level_crossing(level, 2.0, Vec3::new(0.0, 2.0, 10.0)).is_none(), "the last point is behind the camera");
        // Just above the plane, looking 3° down: the near crossing is used, not the last point's depth.
        let shallow = Ray3d::new(Vec3::new(0.0, 2.5, 0.0), Dir3::new(Vec3::new(0.0, -3f32.to_radians().tan(), -1.0)).unwrap());
        let at = level_crossing(shallow, 2.0, Vec3::new(0.0, 2.0, -20.0)).unwrap();
        assert!((at.y - 2.0).abs() < 1e-4 && (at.z + 9.54).abs() < 0.05, "{at}");
    }
}
