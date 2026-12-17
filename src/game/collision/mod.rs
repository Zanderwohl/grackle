//! The solid world, and the questions movement, weapons and corpses ask it.
//! See `documentation/collision.md`.

mod contact;
pub mod hull;
mod shape;

use std::ops::ControlFlow;

use bevy::prelude::*;

use crate::common::stairs::StairsShape;
use crate::common::world_surface::{self, Face, Fill, Volume};
use crate::tool::room::Room;
use crate::common::grid::Grid;
pub use contact::{Touched, MOST_TOUCHED};
pub use hull::{onto_plane, Hit, Hull};
pub use shape::{Capsule, PropShape};

/// How far each wall stands out behind its face, in meters. Only the face
/// matters to a sweep; the depth gives depenetration somewhere to measure from.
const WALL_THICKNESS: f32 = 0.5;

/// Clearance left when a body is pushed off a wall, so the next overlap test
/// does not find it touching again.
const SKIN: f32 = 0.001;

/// Meters each hull's bounds are widened by in the grid.
const FILING_SLACK: f32 = 1.0e-3;

/// Built from the rooms' surface directly rather than from the baked meshes,
/// so an edit lands without waiting for a re-bake. Same faces either way.
#[derive(Resource, Default)]
pub struct CollisionWorld {
    hulls: Vec<Hull>,
    grid: Grid,
    /// The map's rooms and blocks, in order. [`CollisionWorld::depenetrate`]
    /// needs them to tell which way out of a wall is into the level.
    volumes: Vec<Volume>,
    /// Filed `FILING_SLACK` wide: `Room::contains` takes points just outside an edge.
    volume_grid: Grid,
    /// Placed props that block movement. Kept apart from `hulls` because they
    /// are rebuilt on a different trigger: rooms change with the map, props
    /// with what the authority has standing.
    props: Vec<PropShape>,
    prop_grid: Grid,
    /// Placed props that stop shots, blasts and sight: every ray test meets them as it meets a wall.
    shots: Vec<PropShape>,
    shot_grid: Grid,
}

/// A point on a ragdoll usually stays close to where the tick's first sweep left it.
/// Cache a few nearby shapes for the repeated overlap tests. A crowded box or a
/// point that leaves the box takes the full query.
#[derive(Clone, Copy)]
pub(super) struct Nearby<'a> {
    min: Vec3,
    max: Vec3,
    shapes: [Option<Solid<'a>>; 4],
}

#[derive(Clone, Copy)]
enum Solid<'a> {
    Wall(&'a Hull),
    Prop(&'a PropShape),
}

impl Nearby<'_> {
    fn contains(&self, center: Vec3, half: Vec3) -> bool {
        (center - half).cmpge(self.min).all() && (center + half).cmple(self.max).all()
    }

    /// For a lone floor or wall, the shortest escape wins if it stays
    /// inside the map and clears the cached area. Otherwise let the full
    /// query choose between solids, alternate exits and repeated pushes.
    pub fn resolve(&self, world: &CollisionWorld, center: Vec3, half: Vec3) -> Option<Vec3> {
        if self.clear(center, half) {
            return Some(center);
        }
        let [Some(Solid::Wall(wall)), None, ..] = self.shapes else { return None };
        if !self.contains(center, half) {
            return None;
        }
        let (_, out) = wall.escapes(center, half, SKIN)
            .map(|p| ((p - center).length(), p))
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        (self.clear(out, half) && world.inside_map(out)).then_some(out)
    }

    pub fn clear(&self, center: Vec3, half: Vec3) -> bool {
        if !self.contains(center, half) {
            return false;
        }
        for shape in self.shapes {
            let Some(shape) = shape else { break };
            let overlaps = match shape {
                Solid::Wall(wall) => wall.overlaps(center, half),
                Solid::Prop(prop) => prop.overlaps(center, half),
            };
            if overlaps {
                return false;
            }
        }
        true
    }
}

/// Whether a prop's bounds touch `min..=max`. A sweep's hit lies inside the prop grown by the box,
/// so a prop whose bounds miss the swept box by more than rounding cannot be hit.
fn boxes_touch(prop: &PropShape, min: Vec3, max: Vec3) -> bool {
    let (low, high) = prop.bounds();
    (low - FILING_SLACK).cmple(max).all() && (high + FILING_SLACK).cmpge(min).all()
}

fn face_bounds(face: &Face) -> (Vec3, Vec3) {
    let min = face.vertices.iter().copied().fold(Vec3::INFINITY, Vec3::min);
    let max = face.vertices.iter().copied().fold(Vec3::NEG_INFINITY, Vec3::max);
    (min, max)
}

/// The prism a face sweeps back, without its back plane: (outward normal,
/// reach), the face's own plane first.
fn prism(face: &Face) -> Vec<(Vec3, f32)> {
    let n = face.plane.normal;
    let count = face.vertices.len();
    let mut planes = vec![(n, n.dot(face.vertices[0]))];
    planes.extend((0..count).filter_map(|i| {
        let (a, b) = (face.vertices[i], face.vertices[(i + 1) % count]);
        let out = (b - a).cross(n).try_normalize()?;
        Some((out, out.dot(a)))
    }));
    planes
}

/// How far behind the face the nearest part of `other` inside its `prism`
/// lies, at most `depth`: every face bounds air, so the solid ends there.
/// Strictly inside, by `INSIDE`, or a neighbor sharing an edge or a plane
/// would thin a slab to nothing.
fn depth_behind(prism: &[(Vec3, f32)], other: &Face, depth: f32) -> f32 {
    const INSIDE: f32 = 1.0e-4;
    let (n, front) = prism[0];
    let mut kept = other.vertices.clone();
    for (normal, reach) in prism.iter().copied().chain([(-n, depth - front)]) {
        kept = clip(&kept, normal, reach - INSIDE);
        if kept.is_empty() {
            return depth;
        }
    }
    kept.iter().map(|v| front - n.dot(*v)).fold(depth, f32::min)
}

/// The part of a convex polygon where `normal · x <= reach`.
fn clip(polygon: &[Vec3], normal: Vec3, reach: f32) -> Vec<Vec3> {
    let mut kept = Vec::with_capacity(polygon.len() + 1);
    for (i, &a) in polygon.iter().enumerate() {
        let b = polygon[(i + 1) % polygon.len()];
        let (da, db) = (normal.dot(a) - reach, normal.dot(b) - reach);
        if da <= 0.0 {
            kept.push(a);
        }
        if (da < 0.0) != (db < 0.0) && da != db {
            kept.push(a + (b - a) * (da / (da - db)));
        }
    }
    kept
}

impl CollisionWorld {
    /// The walls are the same surface that is drawn, which is returned for whatever else is
    /// built from it.
    pub fn rebuild_volumes(&mut self, volumes: &[Volume]) -> Vec<Face> {
        self.set_volumes_only(volumes);
        let faces = world_surface::of_volumes(volumes);
        self.set_surface(&faces);
        faces
    }

    /// The map: its surface, then each flight of stairs, which stands in the air without cutting
    /// it. Returns the surface's faces with the flights' tops, for what samples floor from faces.
    pub fn rebuild_map(&mut self, volumes: &[Volume], stairs: &[StairsShape]) -> Vec<Face> {
        let mut faces = self.rebuild_volumes(volumes);
        let hulls: Vec<Hull> = stairs.iter().flat_map(StairsShape::hulls).collect();
        faces.extend(stairs.iter().flat_map(StairsShape::collider_faces));
        if !hulls.is_empty() {
            self.add_hulls(hulls);
        }
        faces
    }

    fn set_volumes_only(&mut self, volumes: &[Volume]) {
        self.volumes = volumes.to_vec();
        self.volume_grid = Grid::build(volumes.iter().map(|volume| {
            let (min, max) = volume.shape.bounds();
            (min - FILING_SLACK, max + FILING_SLACK)
        }));
    }

    pub fn rebuild(&mut self, rooms: &[Room]) {
        self.rebuild_volumes(&world_surface::in_box_order(rooms).0);
    }

    /// Each face of the surface stood out into the solid behind it as a hull,
    /// never further than that solid goes: a slab through a thin block or a
    /// thin floor would stand out into the air on its far side.
    pub fn set_surface(&mut self, faces: &[Face]) {
        let grid = Grid::build(faces.iter().map(face_bounds));
        let hulls = faces
            .iter()
            .enumerate()
            .map(|(index, face)| {
                let (min, max) = face_bounds(face);
                let behind = -face.plane.normal * WALL_THICKNESS;
                let others = grid.near(min.min(min + behind), max.max(max + behind)).into_iter().filter(|other| *other as usize != index);
                let prism = prism(face);
                let depth = others.fold(WALL_THICKNESS, |depth, other| depth.min(depth_behind(&prism, &faces[other as usize], depth)));
                Hull::slab(&face.vertices, face.plane.normal, depth)
            })
            .collect();
        self.set_hulls(hulls);
    }

    pub fn volumes(&self) -> &[Volume] {
        &self.volumes
    }

    /// Replace the static world, leaving the room interiors as they were.
    pub fn set_hulls(&mut self, hulls: Vec<Hull>) {
        // Filed a little wide, so a hit point that rounding puts just outside a hull's bounds is
        // still in a cell the hull is filed in. Only adds candidates; every test on them is exact.
        self.grid = Grid::build(hulls.iter().map(|hull| {
            let (min, max) = hull.bounds();
            (min - FILING_SLACK, max + FILING_SLACK)
        }));
        self.hulls = hulls;
    }

    /// Replace the shapes and their indices together. The order breaks ties at seams.
    pub fn set_props(&mut self, props: Vec<PropShape>, shots: Vec<PropShape>) {
        let index = |shapes: &[PropShape]| Grid::build(shapes.iter().map(|shape| {
            let (min, max) = shape.bounds();
            (min - FILING_SLACK, max + FILING_SLACK)
        }));
        self.prop_grid = index(&props);
        self.shot_grid = index(&shots);
        self.props = props;
        self.shots = shots;
    }

    pub fn props(&self) -> &[PropShape] {
        &self.props
    }

    pub fn shots(&self) -> &[PropShape] {
        &self.shots
    }

    /// Add to the static world without rebuilding what is there.
    pub fn add_hulls(&mut self, more: impl IntoIterator<Item = Hull>) {
        let mut hulls = std::mem::take(&mut self.hulls);
        hulls.extend(more);
        self.set_hulls(hulls);
    }

    /// The first thing a box moving by `delta` touches: a wall or a solid prop. Of walls touched
    /// at once, the lowest index; any wall before a prop.
    pub fn sweep(&self, center: Vec3, half: Vec3, delta: Vec3) -> Option<Hit> {
        let (min, max) = ((center - half).min(center + delta - half), (center + half).max(center + delta + half));
        let mut best: Option<(Hit, u32)> = None;
        self.grid.for_each_near(min, max, |index| {
            let Some(hit) = self.hulls[index as usize].sweep(center, half, delta) else { return };
            if best.is_none_or(|(best, at)| hit.t < best.t || (hit.t == best.t && index < at)) {
                best = Some((hit, index));
            }
        });
        // None sorts before every prop index, so a wall wins an exact tie.
        let mut best = best.map(|(hit, _)| (hit, None));
        if !self.props.is_empty() {
            self.prop_grid.for_each_near(min, max, |index| {
                let prop = &self.props[index as usize];
                if !boxes_touch(prop, min, max) {
                    return;
                }
                let Some(hit) = prop.sweep(center, half, delta) else { return };
                if best.is_none_or(|(best, at)| hit.t < best.t || (hit.t == best.t && Some(index) < at)) {
                    best = Some((hit, Some(index)));
                }
            });
        }
        best.map(|(hit, _)| hit)
    }

    /// Move a box by `delta`, sliding along whatever it meets: sweep, stop
    /// `SKIN` short, take the part of the rest that goes into what was hit out,
    /// and go again. Returns where it ended and what it touched.
    ///
    /// Swept, so a body moving further than a wall is thick cannot tunnel
    /// through. A motion turned back against where it started is dropped
    /// rather than followed, which is what stops a box rattling in a corner.
    pub fn slide(&self, center: Vec3, half: Vec3, delta: Vec3) -> (Vec3, Touched) {
        let mut at = center;
        let mut remaining = delta;
        let mut touched = Touched::default();

        for _ in 0..MOST_TOUCHED {
            if remaining == Vec3::ZERO {
                break;
            }
            let Some(hit) = self.sweep(at, half, remaining) else {
                at += remaining;
                break;
            };
            at = onto_plane(at + remaining * hit.t, hit.normal, hit.plane + SKIN);
            touched.add(hit.normal);
            remaining = touched.clip(remaining * (1.0 - hit.t));
            if remaining.dot(delta) <= 0.0 {
                break;
            }
        }

        (at, touched)
    }

    /// How far a box gets along `delta` before it touches anything, `SKIN`
    /// short of it. No sliding: for something that should stay on its line,
    /// like a camera.
    pub fn travel(&self, center: Vec3, half: Vec3, delta: Vec3) -> Vec3 {
        match self.sweep(center, half, delta) {
            Some(hit) => onto_plane(center + delta * hit.t, hit.normal, hit.plane + SKIN),
            None => center + delta,
        }
    }

    /// [`CollisionWorld::slide`] taken over a ledge up to `height` high: lift,
    /// slide the level part of `delta`, and come back down onto a walkable
    /// floor. `None` if there is no room to lift or nowhere to land, which the
    /// caller reads as "walk normally".
    pub fn step_up(&self, center: Vec3, half: Vec3, delta: Vec3, height: f32, walkable: f32) -> Option<(Vec3, Touched)> {
        let raised = self.travel(center, half, Vec3::Y * height);
        let lift = raised.y - center.y;
        if lift <= SKIN {
            return None;
        }
        let (across, touched) = self.slide(raised, half, Vec3::new(delta.x, 0.0, delta.z));
        let (landed, _) = self.ground(across, half, lift + SKIN, walkable)?;
        Some((landed, touched))
    }

    /// The walkable surface right under a box, if there is one within
    /// `reach` — a normal no further from up than `walkable`, a cosine — as
    /// where the box rests on it and its normal.
    pub fn ground(&self, center: Vec3, half: Vec3, reach: f32, walkable: f32) -> Option<(Vec3, Vec3)> {
        let delta = Vec3::NEG_Y * reach;
        let hit = self.sweep(center, half, delta).filter(|hit| hit.normal.y >= walkable)?;
        let touching = center + delta * hit.t;
        // Backed off straight up, not along the normal: along it, a body
        // settled each tick on a slope creeps down it.
        let resting = if hit.normal.y == 1.0 {
            onto_plane(touching, hit.normal, hit.plane + SKIN)
        } else {
            touching + Vec3::Y * ((hit.plane + SKIN - hit.normal.dot(touching)) / hit.normal.y)
        };
        Some((resting, hit.normal))
    }

    /// Answers as [`world_surface::is_air`] does.
    pub fn inside_map(&self, point: Vec3) -> bool {
        let Some((everywhere, here)) = self.volume_grid.at(point) else {
            return world_surface::is_air(&self.volumes, point);
        };
        // Both lists ascend, so walked down together the last volume in the map's order comes first.
        let (mut big, mut near) = (everywhere.iter().rev().peekable(), here.iter().rev().peekable());
        loop {
            let next = match (big.peek(), near.peek()) {
                (Some(a), Some(b)) if a > b => big.next(),
                (_, Some(_)) => near.next(),
                _ => big.next(),
            };
            let Some(&index) = next else { return false };
            let volume = &self.volumes[index as usize];
            if volume.shape.contains(point) {
                return volume.fill == Fill::Air;
            }
        }
    }

    /// Whether a body stands clear: in the map and touching no wall. A low
    /// ceiling is a slab the body overlaps, so this covers headroom too.
    pub fn fits(&self, center: Vec3, half: Vec3) -> bool {
        let clear = |overlap| if overlap { ControlFlow::Break(()) } else { ControlFlow::Continue(()) };
        let (min, max) = (center - half, center + half);
        self.inside_map(center)
            && self.grid.try_for_each_near(min, max, |i| clear(self.hulls[i as usize].overlaps(center, half))).is_continue()
            && (self.props.is_empty()
                || self.prop_grid.try_for_each_near(min, max, |i| clear(self.props[i as usize].overlaps(center, half))).is_continue())
    }

    /// How far along the ray the first wall is, or `None` if nothing solid is
    /// in the way within `range`.
    pub fn ray_distance(&self, ray: &Ray3d, range: f32) -> Option<f32> {
        self.ray_hit(ray, range).map(|(distance, _)| distance)
    }

    /// Whether no wall crosses the segment, as [`CollisionWorld::ray_distance`] would answer it;
    /// stops at the first wall met rather than finding the nearest.
    pub fn segment_clear(&self, from: Vec3, to: Vec3) -> bool {
        let Ok((direction, length)) = Dir3::new_and_length(to - from) else { return true };
        let ray = Ray3d::new(from, direction);
        !self.grid.any_along(from, to, |index| self.hulls[index as usize].ray(&ray, length).is_some())
            && self.props_clear(&ray, length, to)
    }

    /// Whether no wall is within `range` along the ray, as [`CollisionWorld::ray_distance`] would
    /// answer it; stops at the first wall met rather than finding the nearest.
    pub fn ray_clear(&self, ray: &Ray3d, range: f32) -> bool {
        let end = ray.origin + *ray.direction * (range + FILING_SLACK);
        !self.grid.any_along(ray.origin, end, |index| self.hulls[index as usize].ray(ray, range).is_some())
            && self.props_clear(ray, range, end)
    }

    fn props_clear(&self, ray: &Ray3d, range: f32, end: Vec3) -> bool {
        self.shots.is_empty() || !self.shot_grid.any_along(ray.origin, end, |index| {
            self.shots[index as usize].ray(ray, range).is_some()
        })
    }

    /// The first wall or shot-stopping prop along the ray, as a distance and the normal of the
    /// face crossed. The crossed face, not the nearest: a bounce off the wrong
    /// normal goes through the floor.
    pub fn ray_hit(&self, ray: &Ray3d, range: f32) -> Option<(f32, Vec3)> {
        // Walked a little past the range and the best hit, for the same rounding as `FILING_SLACK`.
        let walked = range + FILING_SLACK;
        let end = ray.origin + *ray.direction * walked;
        let mut best: Option<(f32, Vec3, u32)> = None;
        self.grid.along(ray.origin, end, |entered, shapes| {
            if best.is_some_and(|(distance, _, _)| entered * walked > distance + FILING_SLACK) {
                return true;
            }
            for index in shapes {
                let Some((distance, normal)) = self.hulls[index as usize].ray(ray, range) else { continue };
                if best.is_none_or(|(best, _, at)| distance.total_cmp(&best).then(index.cmp(&at)).is_lt()) {
                    best = Some((distance, normal, index));
                }
            }
            false
        });
        let mut best = best.map(|(distance, normal, _)| (distance, normal, None));
        if !self.shots.is_empty() {
            self.shot_grid.along(ray.origin, end, |entered, shapes| {
                if best.is_some_and(|(distance, _, _)| entered * walked > distance + FILING_SLACK) {
                    return true;
                }
                for index in shapes {
                    let Some((distance, normal)) = self.shots[index as usize].ray(ray, range) else { continue };
                    if best.is_none_or(|(best, _, at)| distance < best || (distance == best && Some(index) < at)) {
                        best = Some((distance, normal, Some(index)));
                    }
                }
                false
            });
        }
        best.map(|(distance, normal, _)| (distance, normal))
    }

    pub(super) fn nearby(&self, center: Vec3, half: Vec3) -> Option<Nearby<'_>> {
        let min = center - half - 0.1;
        let max = center + half + 0.1;
        let mut nearby = Nearby { min, max, shapes: [None; 4] };
        let mut slots = nearby.shapes.iter_mut();
        let mut add = |shape, (low, high): (Vec3, Vec3)| {
            if (low - FILING_SLACK).cmple(max).all() && (high + FILING_SLACK).cmpge(min).all() {
                let Some(slot) = slots.next() else { return ControlFlow::Break(()) };
                *slot = Some(shape);
            }
            ControlFlow::Continue(())
        };
        let walls = self.grid.try_for_each_near(min, max, |index| {
            let wall = &self.hulls[index as usize];
            add(Solid::Wall(wall), wall.bounds())
        });
        if walls.is_break() {
            return None;
        }
        if !self.props.is_empty() {
            let props = self.prop_grid.try_for_each_near(min, max, |index| {
                let prop = &self.props[index as usize];
                add(Solid::Prop(prop), prop.bounds())
            });
            if props.is_break() {
                return None;
            }
        }
        Some(nearby)
    }

    /// Shove a body that is already inside a wall or a solid prop back out of
    /// it, for when the world moves instead (a floor raised mid-match, a crate
    /// dragged or stood back up onto somebody).
    ///
    /// Escapes that land inside a room beat shorter ones that do not; least
    /// depth alone pushes a body under a raised floor down through the map.
    pub fn depenetrate(&self, center: Vec3, half: Vec3) -> Vec3 {
        /// Large enough that any escape staying in the map wins.
        const OUTSIDE_MAP_PENALTY: f32 = 1.0e6;

        let mut center = center;

        // Clearing one wall can bury the body in another. Bounded, for a body
        // wedged with nowhere to go.
        for _ in 0..4 {
            let Some(escapes) = self.escapes(center, half) else { break };

            // Any escape into the map beats every one out of it, so the shortest in the map wins. The
            // sort is stable, so of two as short the first offered wins.
            let mut by_length: Vec<(f32, Vec3)> = escapes.iter().map(|moved| ((*moved - center).length(), *moved)).collect();
            by_length.sort_by(|(a, _), (b, _)| a.total_cmp(b));
            if let Some((_, moved)) = by_length.into_iter().find(|(_, moved)| self.inside_map(*moved)) {
                center = moved;
                continue;
            }

            // The penalty rounds away a length's last bits, so close lengths tie and the first offered
            // wins.
            let mut best: Option<(f32, Vec3)> = None;
            for moved in escapes {
                let score = (moved - center).length() + OUTSIDE_MAP_PENALTY;
                if best.is_none_or(|(best_score, _)| score < best_score) {
                    best = Some((score, moved));
                }
            }
            match best {
                Some((_, moved)) => center = moved,
                None => break,
            }
        }

        center
    }

    /// The ways out of the first wall or solid prop the box is inside.
    fn escapes(&self, center: Vec3, half: Vec3) -> Option<Vec<Vec3>> {
        let mut first: Option<u32> = None;
        self.grid.for_each_near(center - half, center + half, |index| {
            if first.is_none_or(|first| index < first) && self.hulls[index as usize].overlaps(center, half) {
                first = Some(index);
            }
        });
        if let Some(index) = first {
            return Some(self.hulls[index as usize].escapes(center, half, SKIN).collect());
        }
        if self.props.is_empty() {
            return None;
        }
        self.prop_grid.for_each_near(center - half, center + half, |index| {
            if first.is_none_or(|at| index < at) && self.props[index as usize].overlaps(center, half) {
                first = Some(index);
            }
        });
        Some(self.props[first? as usize].escapes(center, half, SKIN))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 10×4×10 room with its floor at y = 0.
    fn one_room() -> CollisionWorld {
        let mut world = CollisionWorld::default();
        world.rebuild(&[Room::new(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, 4.0, 5.0))]);
        world
    }

    const HALF: Vec3 = Vec3::new(0.35, 0.9, 0.35);

    #[test]
    fn nearby_floor_contacts_match_full_resolution() {
        let world = one_room();
        let half = Vec3::splat(0.08);
        let at = Vec3::Y * half.y;
        let area = world.nearby(at, half).unwrap();
        for dy in [-0.06, -0.001, 0., 0.025] {
            let p = at + Vec3::Y * dy;
            assert_eq!(area.resolve(&world, p, half), Some(world.depenetrate(p, half)));
        }
        assert_eq!(area.resolve(&world, at + Vec3::X, half), None);
        let corner = Vec3::new(4.95, 0.05, 0.);
        assert_eq!(world.nearby(corner, half).unwrap().resolve(&world, corner, half), None);
    }

    #[test]
    fn nearby_rechecks_contacts_and_falls_back_outside_the_query_or_at_capacity() {
        let mut world = one_room();
        let at = Vec3::new(0.0, HALF.y + 0.05, 0.0);
        let shape = PropShape::sphere(at + Vec3::X * (HALF.x + 0.55), 0.5);
        world.set_props(vec![shape.clone()], vec![]);
        let nearby = world.nearby(at, HALF).unwrap();
        assert!(nearby.clear(at, HALF));
        assert!(!nearby.clear(at - Vec3::Y * 0.08, HALF));
        assert!(!nearby.clear(at + Vec3::X * 0.08, HALF));
        assert!(!nearby.clear(at + Vec3::Z, HALF));
        world.set_props(vec![shape; 5], vec![]);
        assert!(world.nearby(at, HALF).is_none());
        world.set_props(vec![], vec![]);
        assert!(world.fits(at + Vec3::X * 0.08, HALF));
    }

    /// Breaks if the walk along the grid misses a wall the ray test finds, or finds one it does not.
    #[test]
    fn a_clear_segment_is_one_the_ray_test_finds_clear() {
        let mut world = CollisionWorld::default();
        world.rebuild(&[
            Room::new(Vec3::new(-12.0, 0.0, -12.0), Vec3::new(0.0, 4.0, 12.0)),
            Room::new(Vec3::new(0.0, 1.0, -3.0), Vec3::new(9.0, 3.0, 3.0)),
            Room::new(Vec3::new(9.0, -2.0, -12.0), Vec3::new(21.0, 6.0, 12.0)),
        ]);
        let points: Vec<Vec3> = (0..6)
            .flat_map(|x| (0..3).flat_map(move |y| (0..5).map(move |z| Vec3::new(-11.0 + x as f32 * 6.3, 0.3 + y as f32 * 1.7, -11.0 + z as f32 * 5.4))))
            .collect();
        let mut clear = 0;
        for &from in &points {
            for &to in &points {
                let Ok((direction, length)) = Dir3::new_and_length(to - from) else { continue };
                let expected = world.ray_distance(&Ray3d::new(from, direction), length).is_none();
                assert_eq!(world.segment_clear(from, to), expected, "{from} to {to}");
                clear += usize::from(expected);
            }
        }
        assert!(clear > 100, "too few clear segments to have tested anything: {clear}");
    }

    fn scatter(seed: &mut u32) -> f32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed as f32 / u32::MAX as f32
    }

    /// A map of rooms, blocks and a ramp spread over many cells, with walls on cell boundaries.
    fn a_sprawl() -> CollisionWorld {
        let mut world = CollisionWorld::default();
        world.rebuild_volumes(&[
            Volume::air(Room::new(Vec3::new(-40.0, 0.0, -40.0), Vec3::new(0.0, 8.0, 40.0))),
            Volume::air(Room::new(Vec3::new(0.0, 1.0, -3.0), Vec3::new(12.0, 4.0, 3.0))),
            Volume::air(Room::new(Vec3::new(12.0, -4.0, -40.0), Vec3::new(44.0, 12.0, 40.0))),
            Volume::solid(Room::new(Vec3::new(-20.0, 0.0, -6.5), Vec3::new(-16.0, 3.3, 7.1))),
            Volume::solid(Room::new(Vec3::new(20.0, -4.0, 4.0), Vec3::new(24.0, 6.0, 8.0))),
            Volume::air(Room::prism(vec![Vec2::new(-30.0, -30.0), Vec2::new(-10.0, -30.0), Vec2::new(-30.0, -10.0)], 8.0, 11.0)),
        ]);
        let mut hulls = world.hulls.clone();
        hulls.push(Hull::triangle(Vec3::new(14.0, -4.0, -20.0), Vec3::new(14.0, -4.0, -10.0), Vec3::new(30.0, 2.0, -10.0)));
        world.set_hulls(hulls);
        world
    }

    /// Breaks if walking the ray along the grid finds a different wall, distance or normal from
    /// testing every wall, with ties going to the lowest index.
    #[test]
    fn a_ray_walked_along_the_grid_meets_what_testing_every_wall_meets() {
        let mut world = a_sprawl();
        world.set_props(vec![], vec![
            PropShape::turned_box(Vec3::new(-8.0, 1.0, 2.0), Vec3::splat(2.7), Quat::from_rotation_y(0.4)),
            PropShape::sphere(Vec3::new(4.0, 2.0, -3.0), 2.0),
        ]);
        let brute = |ray: &Ray3d, range: f32| {
            world.hulls.iter().filter_map(|hull| hull.ray(ray, range))
                .chain(world.shots.iter().filter_map(|shape| shape.ray(ray, range)))
                .min_by(|a, b| a.0.total_cmp(&b.0))
        };
        let mut seed = 0x2545_f491;
        let mut checked = 0;
        for i in 0..4000 {
            let mut random = || scatter(&mut seed);
            let origin = Vec3::new(random() * 96.0 - 44.0, random() * 18.0 - 5.0, random() * 88.0 - 44.0);
            let origin = if i % 4 == 0 { (origin / 4.0).round() * 4.0 } else { origin };
            let direction = match i % 3 {
                0 => Vec3::new(random() - 0.5, random() - 0.5, random() - 0.5),
                1 => [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z][(random() * 5.99) as usize],
                _ => Vec3::new(random() - 0.5, 0.0, random() - 0.5),
            };
            let Ok(direction) = Dir3::new(direction) else { continue };
            let range = if i % 5 == 0 { random() * 4.0 } else { random() * 150.0 };
            let ray = Ray3d::new(origin, direction);
            let expected = brute(&ray, range);
            assert_eq!(world.ray_hit(&ray, range), expected, "from {origin} along {direction:?} for {range}");
            assert_eq!(world.ray_clear(&ray, range), expected.is_none(), "from {origin} along {direction:?} for {range}");
            checked += usize::from(expected.is_some());
        }
        assert!(checked > 1000, "too few hits to have tested anything: {checked}");
    }

    /// Breaks if a sweep or an overlap test stops finding the wall testing every wall finds.
    #[test]
    fn a_box_meets_what_testing_every_wall_meets() {
        let mut world = a_sprawl();
        world.set_props(vec![
            PropShape::turned_box(Vec3::new(-8.0, 1.0, 2.0), Vec3::splat(0.7), Quat::from_rotation_y(0.4)),
            PropShape::Capsule(Capsule { a: Vec3::new(4.0, 0.5, -3.0), b: Vec3::new(6.0, 2.0, -1.0), radius: 0.4 }),
        ], vec![]);
        let mut seed = 0x1357_9bdf;
        for i in 0..3000 {
            let mut random = || scatter(&mut seed);
            let center = Vec3::new(random() * 96.0 - 44.0, random() * 18.0 - 5.0, random() * 88.0 - 44.0);
            let delta = Vec3::new(random() - 0.5, random() - 0.5, random() - 0.5) * if i % 2 == 0 { 3.0 } else { 40.0 };
            let walls = world.hulls.iter().filter_map(|hull| hull.sweep(center, HALF, delta));
            let props = world.props.iter().filter_map(|prop| prop.sweep(center, HALF, delta));
            let expected = walls.chain(props).fold(None, |best: Option<Hit>, hit| match best {
                Some(best) if best.t <= hit.t => Some(best),
                _ => Some(hit),
            });
            assert_eq!(world.sweep(center, HALF, delta), expected, "from {center} by {delta}");
            let overlapping = world.hulls.iter().any(|hull| hull.overlaps(center, HALF)) || world.props.iter().any(|prop| prop.overlaps(center, HALF));
            assert_eq!(world.fits(center, HALF), world.inside_map(center) && !overlapping);
            let first = world.hulls.iter().find(|hull| hull.overlaps(center, HALF)).map(|hull| hull.escapes(center, HALF, SKIN).collect::<Vec<_>>());
            if first.is_some() {
                assert_eq!(world.escapes(center, HALF), first);
            }
        }
    }

    /// Whether something facing along `axis`, either way, was touched.
    fn touched_on(touched: &Touched, axis: Vec3) -> bool {
        touched.iter().any(|n| n.dot(axis).abs() > 0.99)
    }

    #[test]
    fn a_ray_stops_at_the_wall_it_crosses() {
        let world = one_room();
        let ray = Ray3d::new(Vec3::new(0.0, 1.5, 0.0), Dir3::X);

        let distance = world.ray_distance(&ray, 100.0).expect("the ray left the room unstopped");
        assert!((distance - 5.0).abs() < 1e-3, "stopped at {distance} m");
    }

    #[test]
    fn a_wall_beyond_the_range_is_not_reported() {
        let world = one_room();
        let ray = Ray3d::new(Vec3::new(0.0, 1.5, 0.0), Dir3::X);
        assert_eq!(world.ray_distance(&ray, 2.0), None);
    }


    #[test]
    fn a_crate_stops_a_body_walking_into_it() {
        let mut world = one_room();
        world.set_props(vec![PropShape::turned_box(Vec3::new(2.0, 0.5, 0.0), Vec3::splat(0.5), Quat::IDENTITY)], vec![]);

        let start = Vec3::new(0.0, HALF.y + 0.01, 0.0);
        let (end, touched) = world.slide(start, HALF, Vec3::new(3.0, 0.0, 0.0));
        assert!(touched_on(&touched, Vec3::X), "walked straight through the crate");
        assert!((end.x - (1.5 - HALF.x)).abs() < 0.01, "stopped at {}", end.x);
        assert!(!world.fits(Vec3::new(2.0, HALF.y, 0.0), HALF));
    }

    /// Fails if a crate that lands on a body leaves it inside, where a sweep
    /// lets it walk out through the far side.
    #[test]
    fn a_body_inside_a_crate_is_pushed_out_of_it() {
        let mut world = one_room();
        world.set_props(vec![PropShape::turned_box(Vec3::new(0.2, 0.5, 0.0), Vec3::splat(0.5), Quat::IDENTITY)], vec![]);

        let inside = Vec3::new(0.0, HALF.y + 0.01, 0.0);
        let out = world.depenetrate(inside, HALF);
        assert!(world.fits(out, HALF), "still inside the crate at {out}");
    }

    #[test]
    fn a_prop_stops_shots_or_bodies_as_it_is_filed() {
        let mut world = one_room();
        world.set_props(
            vec![PropShape::sphere(Vec3::new(0.0, 1.5, 2.0), 0.5)],
            vec![PropShape::turned_box(Vec3::new(2.0, 1.5, 0.0), Vec3::splat(0.5), Quat::from_rotation_y(0.3))],
        );

        let at_the_shield = Ray3d::new(Vec3::new(0.0, 1.5, 0.0), Dir3::X);
        let distance = world.ray_distance(&at_the_shield, 100.0).unwrap();
        assert!(distance < 1.6, "the shot went through the shield to {distance}");
        assert!(!world.segment_clear(at_the_shield.origin, Vec3::new(4.0, 1.5, 0.0)));

        let at_the_ball = Ray3d::new(Vec3::new(0.0, 1.5, 0.0), Dir3::Z);
        assert!((world.ray_distance(&at_the_ball, 100.0).unwrap() - 5.0).abs() < 1e-3, "the ball stopped a shot");

        let walked = world.slide(Vec3::new(0.0, HALF.y + 0.01, 0.0), HALF, Vec3::X * 3.0).0;
        assert!((walked.x - 3.0).abs() < 1e-3, "the shield stopped a body at {walked}");
    }

    /// Head on, a pillar stops a body; off-center, its round side turns the
    /// body aside and lets it past, which a square one would not.
    #[test]
    fn a_round_pillar_is_round() {
        let mut world = one_room();
        world.set_props(vec![PropShape::Capsule(Capsule { a: Vec3::new(2.0, 0.0, 0.0), b: Vec3::new(2.0, 4.0, 0.0), radius: 0.5 })], vec![]);

        let head_on = world.slide(Vec3::new(0.0, HALF.y + 0.01, 0.0), HALF, Vec3::X * 3.0).0;
        assert!((head_on.x - (1.5 - HALF.x)).abs() < 0.01, "head on stopped at {}", head_on.x);

        let glancing = world.slide(Vec3::new(0.0, HALF.y + 0.01, 0.8), HALF, Vec3::X * 3.0).0;
        assert!(glancing.z > 0.8 + 0.01, "the round side did not turn the body aside: {glancing}");
        assert!(glancing.x > head_on.x + 0.1, "head on {} glancing {}", head_on.x, glancing.x);
        assert!(world.fits(glancing, HALF), "glancing ended inside the pillar at {glancing}");
    }

    #[test]
    fn a_lone_room_is_walled_on_all_six_sides() {
        assert_eq!(one_room().hulls.len(), 6);
    }

    #[test]
    fn walking_into_a_wall_stops_at_it() {
        let world = one_room();
        let start = Vec3::new(0.0, 0.9, 0.0);
        let (end, touched) = world.slide(start, HALF, Vec3::new(100.0, 0.0, 0.0));

        assert!(touched_on(&touched, Vec3::X));
        assert!((end.x - (5.0 - HALF.x)).abs() < 0.01, "stopped at {}", end.x);
    }

    #[test]
    fn running_diagonally_into_a_wall_slides_along_it() {
        let world = one_room();
        let start = Vec3::new(0.0, 0.9, 0.0);
        let (end, touched) = world.slide(start, HALF, Vec3::new(100.0, 0.0, 2.0));

        assert!(touched_on(&touched, Vec3::X));
        assert!(!touched_on(&touched, Vec3::Z));
        assert!((end.z - 2.0).abs() < 0.01, "lost the free axis: z = {}", end.z);
    }

    #[test]
    fn falling_lands_on_the_floor() {
        let world = one_room();
        let (end, touched) = world.slide(Vec3::new(0.0, 3.0, 0.0), HALF, Vec3::new(0.0, -10.0, 0.0));

        assert!(touched_on(&touched, Vec3::Y));
        assert!((end.y - HALF.y).abs() < 0.01, "landed at {}", end.y);
    }

    /// Breaks if a slab stands out further than the solid behind it: the
    /// near face's slab would reach 0.3 m past the far face of the block.
    #[test]
    fn a_thin_blocks_walls_stand_no_further_than_the_block() {
        let mut world = CollisionWorld::default();
        world.rebuild_volumes(&[
            Volume::air(Room::new(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, 4.0, 5.0))),
            Volume::solid(Room::new(Vec3::new(0.0, 0.0, -5.0), Vec3::new(0.2, 4.0, 5.0))),
        ]);
        let ray = Ray3d::new(Vec3::new(-2.0, 1.0, 0.0), Dir3::X);
        assert!((world.ray_distance(&ray, 10.0).unwrap() - 2.0).abs() < 1e-3, "the block is not there");
        assert!(world.fits(Vec3::new(0.2 + HALF.x + 0.01, HALF.y + 0.01, 0.0), HALF), "beyond the block is walled");
        assert!(world.fits(Vec3::new(-HALF.x - 0.01, HALF.y + 0.01, 0.0), HALF), "before the block is walled");
    }

    /// The same for rooms: a floor 0.2 m thick between two stacked rooms.
    #[test]
    fn a_thin_floor_does_not_stand_up_into_the_room_above() {
        let mut world = CollisionWorld::default();
        world.rebuild(&[
            Room::new(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, 3.0, 5.0)),
            Room::new(Vec3::new(-5.0, 3.2, -5.0), Vec3::new(5.0, 6.2, 5.0)),
        ]);
        assert!(world.fits(Vec3::new(0.0, 3.2 + HALF.y + 0.01, 0.0), HALF));
        assert!(world.fits(Vec3::new(0.0, 3.0 - HALF.y - 0.01, 0.0), HALF));
    }

    /// Breaks if the test stops being swept: the body lands past the slab,
    /// overlapping nothing.
    #[test]
    fn a_fast_mover_does_not_pass_through_a_wall() {
        let world = one_room();
        let start = Vec3::new(0.0, 0.9, 0.0);
        let (end, _) = world.slide(start, HALF, Vec3::new(1000.0, 0.0, 0.0));

        assert!(end.x < 5.0, "tunneled through to {}", end.x);
    }

    /// Breaks if collision stops using the mesh's face subtraction.
    #[test]
    fn a_shared_wall_between_two_rooms_is_open() {
        let mut world = CollisionWorld::default();
        world.rebuild(&[
            Room::new(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(0.0, 4.0, 5.0)),
            Room::new(Vec3::new(0.0, 0.0, -5.0), Vec3::new(5.0, 4.0, 5.0)),
        ]);

        let start = Vec3::new(-2.0, 0.9, 0.0);
        let (end, touched) = world.slide(start, HALF, Vec3::new(4.0, 0.0, 0.0));

        assert!(!touched_on(&touched, Vec3::X), "the shared wall was solid");
        assert!((end.x - 2.0).abs() < 0.01, "stopped at {}", end.x);
    }

    #[test]
    fn a_body_does_not_fit_under_a_low_ceiling() {
        let mut world = CollisionWorld::default();
        // 1.5m of headroom for a 2m body.
        world.rebuild(&[Room::new(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, 1.5, 5.0))]);

        assert!(!world.fits(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.35, 1.0, 0.35)));
    }

    #[test]
    fn a_body_fits_in_a_room_tall_enough_for_it() {
        let world = one_room();
        assert!(world.fits(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.35, 1.0, 0.35)));
    }

    #[test]
    fn a_body_outside_the_map_does_not_fit() {
        let world = one_room();
        assert!(!world.fits(Vec3::new(50.0, 1.0, 0.0), Vec3::new(0.35, 1.0, 0.35)));
    }

    /// Breaks if depenetration prefers the shortest escape, which is down.
    #[test]
    fn a_body_swallowed_by_a_raised_floor_is_pushed_up() {
        let mut world = CollisionWorld::default();
        world.rebuild(&[Room::new(Vec3::new(-5.0, 2.0, -5.0), Vec3::new(5.0, 6.0, 5.0))]);

        // Inside the new floor slab.
        let freed = world.depenetrate(Vec3::new(0.0, 0.9, 0.0), HALF);

        assert!(freed.y > 2.0, "pushed to y = {}, which is under the floor", freed.y);
        assert!(world.inside_map(freed), "pushed out of the map entirely");
    }

    #[test]
    fn a_body_standing_clear_of_the_walls_is_left_alone() {
        let world = one_room();
        let resting = Vec3::new(0.0, HALF.y + SKIN, 0.0);
        assert_eq!(world.depenetrate(resting, HALF), resting);
    }

    #[test]
    fn two_joined_rooms_are_still_closed_at_the_ends() {
        let mut world = CollisionWorld::default();
        world.rebuild(&[
            Room::new(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(0.0, 4.0, 5.0)),
            Room::new(Vec3::new(0.0, 0.0, -5.0), Vec3::new(5.0, 4.0, 5.0)),
        ]);

        let (end, touched) = world.slide(Vec3::new(-2.0, 0.9, 0.0), HALF, Vec3::new(100.0, 0.0, 0.0));
        assert!(touched_on(&touched, Vec3::X));
        assert!((end.x - (5.0 - HALF.x)).abs() < 0.01, "stopped at {}", end.x);
    }

    /// Breaks if walls stop coming from the surface: a box-only bake has no
    /// diagonal to slide along.
    #[test]
    fn walking_into_a_rooms_diagonal_wall_slides_along_it() {
        let mut world = CollisionWorld::default();
        world.rebuild(&[Room::prism(vec![Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), Vec2::new(0.0, 10.0)], 0.0, 4.0)]);
        let start = Vec3::new(2.0, HALF.y + 0.01, 4.0);
        let (end, touched) = world.slide(start, HALF, Vec3::X * 6.0);
        assert!(touched.iter().any(|n| n.x < -0.5 && n.z < -0.5), "touched {touched:?}");
        assert!(end.z < start.z - 0.5, "did not slide along the wall: {end}");
        // The box's far corner is on the wall, x + z = 10.
        assert!((end.x + HALF.x + end.z + HALF.z - 10.0).abs() < 0.01, "{end}");
        assert!(!world.inside_map(Vec3::new(8.0, 1.0, 8.0)), "the far side of the diagonal is map");
    }

    /// A floor that is not a box: two triangles, tilted up toward `+X`.
    fn a_ramp() -> CollisionWorld {
        let mut world = one_room();
        let (a, b) = (Vec3::new(-4.0, 0.0, -4.0), Vec3::new(-4.0, 0.0, 4.0));
        let (c, d) = (Vec3::new(4.0, 2.0, 4.0), Vec3::new(4.0, 2.0, -4.0));
        let mut hulls = world.hulls.clone();
        hulls.extend([Hull::triangle(a, b, c), Hull::triangle(a, c, d)]);
        world.set_hulls(hulls);
        world
    }

    #[test]
    fn a_body_falling_onto_a_ramp_lands_on_it_and_not_on_the_floor_under_it() {
        let world = a_ramp();
        // The uphill edge, at x + 0.35, meets the slope first.
        let (end, touched) = world.slide(Vec3::new(0.0, 3.5, 0.0), HALF, Vec3::NEG_Y * 5.0);
        assert!(touched.iter().any(|n| n.y > 0.9), "touched {touched:?}");
        let surface_under_the_corner = (end.x + HALF.x + 4.0) / 4.0;
        assert!((end.y - HALF.y - surface_under_the_corner).abs() < 0.01, "landed at {end}");
    }

    #[test]
    fn a_shot_down_at_a_ramp_bounces_off_its_slope() {
        let world = a_ramp();
        let (distance, normal) = world.ray_hit(&Ray3d::new(Vec3::new(0.0, 3.0, 0.0), Dir3::NEG_Y), 10.0).unwrap();
        assert!((distance - 2.0).abs() < 1e-4, "{distance}");
        assert!(normal.abs_diff_eq(Vec3::new(-1.0, 4.0, 0.0).normalize(), 1e-5), "{normal}");
    }

    #[test]
    fn a_body_buried_in_a_ramp_is_lifted_out_of_it() {
        let world = a_ramp();
        let buried = Vec3::new(0.0, 1.2, 0.0);
        assert!(!world.fits(buried, HALF));
        let freed = world.depenetrate(buried, HALF);
        assert!(world.fits(freed, HALF), "still inside at {freed}");
        assert!(freed.y > buried.y, "pushed down through the ramp to {freed}");
    }

    /// Breaks if the grid answers differently from walking every volume, on the shipped maps or on
    /// rooms and blocks nested in each other.
    #[test]
    fn the_filed_volumes_answer_as_every_volume_does() {
        use crate::constants::MAP_BLUEPRINT_EXTENSION;

        let mut worlds = vec![("sprawl".to_owned(), a_sprawl())];
        let mut nested = CollisionWorld::default();
        nested.rebuild_volumes(&[
            Volume::air(Room::new(Vec3::new(-10.0, 0.0, -10.0), Vec3::new(10.0, 6.0, 10.0))),
            Volume::solid(Room::new(Vec3::new(-4.0, 0.0, -4.0), Vec3::new(4.0, 6.0, 4.0))),
            Volume::air(Room::new(Vec3::new(-6.0, 1.0, -1.0), Vec3::new(6.0, 3.0, 1.0))),
            Volume::solid(Room::prism(vec![Vec2::new(-1.0, -1.0), Vec2::new(1.0, -1.0), Vec2::new(0.0, 1.0)], 1.0, 2.0)),
            // Too big to file, so in every query.
            Volume::solid(Room::new(Vec3::new(-500.0, 5.0, -500.0), Vec3::new(500.0, 5.5, 500.0))),
            Volume::air(Room::new(Vec3::new(2.0, 4.5, 2.0), Vec3::new(3.0, 6.0, 3.0))),
        ]);
        worlds.push(("nested".to_owned(), nested));
        for name in ["arena", "cloister", "waterworks"] {
            let path = std::path::PathBuf::from(format!("assets/default/blueprints/{name}.{MAP_BLUEPRINT_EXTENSION}"));
            let mut timeline = crate::editor::save::load(&path).unwrap().timeline;
            timeline.resolve_all();
            let volumes: Vec<_> = timeline.active_features().flat_map(|(_, feature)| feature.object().volumes()).collect();
            let mut world = CollisionWorld::default();
            world.set_volumes_only(&volumes);
            worlds.push((name.to_owned(), world));
        }

        let mut seed = 0x6a09_e667;
        for (name, world) in &worlds {
            // Leaving out the slab, which would spread the points thin.
            let (low, high) = world
                .volumes
                .iter()
                .map(|volume| volume.shape.bounds())
                .filter(|(min, max)| (*max - *min).max_element() < 200.0)
                .fold((Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)), |(lo, hi), (min, max)| (lo.min(min), hi.max(max)));
            let (low, high) = (low - 2.0, high + 2.0);
            let mut points: Vec<Vec3> = (0..20_000)
                .map(|_| low + Vec3::new(scatter(&mut seed), scatter(&mut seed), scatter(&mut seed)) * (high - low))
                .collect();
            for volume in &world.volumes {
                let (min, max) = volume.shape.bounds();
                let corners = volume.shape.footprint().iter().chain(volume.shape.holes().iter().flatten()).flat_map(|corner| [Vec3::new(corner.x, min.y, corner.y), Vec3::new(corner.x, max.y, corner.y)]);
                for corner in corners.chain([min, max, (min + max) / 2.0]) {
                    for nudge in [0.0, 1.0e-6, 9.0e-6, 2.0e-5, 1.0e-3] {
                        points.extend([corner + Vec3::splat(nudge), corner - Vec3::splat(nudge), corner + Vec3::new(nudge, -nudge, nudge)]);
                    }
                }
            }
            let mut air = 0;
            for point in &points {
                let expected = world_surface::is_air(&world.volumes, *point);
                assert_eq!(world.inside_map(*point), expected, "{name} at {point}");
                air += usize::from(expected);
            }
            assert!(air > 1000 && points.len() - air > 1000, "{name}: too few of one kind to have tested anything: {air} of {}", points.len());
        }
    }
}
