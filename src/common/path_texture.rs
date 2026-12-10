//! A path texture's geometry: the map's faces near a path's draped line, cut into cells, each
//! vertex given an opacity by its distance to the line. Takes faces, never a room's box. See
//! `documentation/path-textures.md`.

use std::collections::HashMap;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::decal::{clip, Piece};
use crate::common::lightmap::Atlas;
use crate::common::world_surface::{self, Face};
use crate::editor::path::REACH_UP;
use crate::tool::room::{RoomSlot, MATERIAL_TILE_METERS};

/// Meters a piece stands off its face: under a decal's lift, so a decal on a stamp is in front of it.
pub const LIFT: f32 = 0.0005;
/// Meters above or below the line's height at its nearest point that a vertex may be and still
/// be measured from it, so a band on a bridge leaves the floor under it alone.
pub const REACH: f32 = REACH_UP;
/// Cells are a third of the feather across, so a fade spans three of them, within these meters.
const SMALLEST_CELL: f32 = 0.05;
const LARGEST_CELL: f32 = 0.25;
/// Meters across one wobble of the edge's breakup noise.
const BREAKUP_WAVELENGTH: f32 = 1.5;
/// A feather narrower than this is a hard edge, so `smoothstep` never divides by nothing.
const HARD_EDGE: f32 = 1.0e-4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Grain {
    /// Tiled across each face as the room's own material is, so the two line up.
    #[default]
    World,
    /// `u` along the line by arc length, `v` across it by signed distance, both in material tiles.
    AlongPath,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    /// Meters from the line to where the fade starts.
    pub radius: f32,
    /// Meters over which opacity falls from `strength` to nothing.
    pub feather: f32,
    /// Opacity inside `radius`, 0 to 1.
    pub strength: f32,
    /// Meters the edge wanders in or out, by world-space noise.
    pub breakup: f32,
    /// By [`RoomSlot::index`].
    pub slots: [bool; 3],
    pub grain: Grain,
}

impl Default for Band {
    fn default() -> Self {
        Self { radius: 1.0, feather: 0.5, strength: 1.0, breakup: 0.0, slots: [true, false, false], grain: Grain::World }
    }
}

impl Band {
    /// Meters across, in plan, from the line to the farthest point that can take any opacity.
    pub fn reach(&self) -> f32 {
        self.radius.max(0.0) + self.feather.max(0.0) + self.breakup.abs()
    }

    /// Meters across a cell.
    pub fn cell(&self) -> f32 {
        (self.feather / 3.0).clamp(SMALLEST_CELL, LARGEST_CELL)
    }

    /// At `distance` meters in plan from the line, at world point `at`.
    pub fn opacity(&self, distance: f32, at: Vec3) -> f32 {
        let radius = self.radius.max(0.0);
        let d = distance + self.breakup * breakup_noise(at);
        let fade = if self.feather <= HARD_EDGE {
            if d <= radius { 1.0 } else { 0.0 }
        } else {
            1.0 - smoothstep(radius, radius + self.feather, d)
        };
        self.strength.clamp(0.0, 1.0) * fade
    }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// -1 to 1, two octaves of value noise over world `x` and `z`. The same on every machine.
fn breakup_noise(at: Vec3) -> f32 {
    let p = Vec2::new(at.x, at.z) / BREAKUP_WAVELENGTH;
    0.65 * value_noise(p) + 0.35 * value_noise(p * 2.3 + Vec2::new(17.1, -9.3))
}

fn value_noise(p: Vec2) -> f32 {
    let cell = p.floor();
    let f = p - cell;
    let (x, z) = (cell.x as i32, cell.y as i32);
    let ease = f * f * (Vec2::splat(3.0) - 2.0 * f);
    let top = lattice(x, z) + (lattice(x + 1, z) - lattice(x, z)) * ease.x;
    let bottom = lattice(x, z + 1) + (lattice(x + 1, z + 1) - lattice(x, z + 1)) * ease.x;
    top + (bottom - top) * ease.y
}

/// -1 to 1 at an integer lattice point.
fn lattice(x: i32, z: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (z as u32).wrapping_mul(0xd816_3841);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    h as f32 / u32::MAX as f32 * 2.0 - 1.0
}

struct Segment {
    a: Vec3,
    b: Vec3,
    /// Meters along the whole line to `a`.
    along: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Nearest {
    /// Meters, in plan.
    pub distance: f32,
    /// Meters along the line to the nearest point.
    pub along: f32,
    /// `distance`, negative on the line's left seen from above walking along it.
    pub across: f32,
}

/// A path's draped line, its segments filed in a plan grid so each point asks only those near it.
pub struct Line {
    segments: Vec<Segment>,
    buckets: HashMap<(i32, i32), Vec<u32>>,
    bucket: f32,
    /// The box around every point of the line; `None` for a line with no segment.
    bounds: Option<(Vec3, Vec3)>,
}

impl Line {
    /// From `PathLine`'s runs, for a band reaching `reach` meters in plan.
    pub fn new(runs: &[Vec<Vec3>], reach: f32) -> Self {
        let bucket = reach.max(0.5);
        let mut line = Line { segments: Vec::new(), buckets: HashMap::new(), bucket, bounds: None };
        let mut along = 0.0;
        for run in runs {
            for pair in run.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                let index = line.segments.len() as u32;
                line.segments.push(Segment { a, b, along });
                along += a.distance(b);
                let (low, high) = (a.min(b), a.max(b));
                line.bounds = Some(match line.bounds {
                    Some((min, max)) => (min.min(low), max.max(high)),
                    None => (low, high),
                });
                let (x0, z0) = line.key(low.x - reach, low.z - reach);
                let (x1, z1) = line.key(high.x + reach, high.z + reach);
                for x in x0..=x1 {
                    for z in z0..=z1 {
                        line.buckets.entry((x, z)).or_default().push(index);
                    }
                }
            }
        }
        line
    }

    fn key(&self, x: f32, z: f32) -> (i32, i32) {
        ((x / self.bucket).floor() as i32, (z / self.bucket).floor() as i32)
    }

    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        self.bounds
    }

    /// Meters in plan to the nearest segment filed near `p`, whatever its height; infinite where
    /// none is, which is farther than any band's reach.
    pub fn plan_distance(&self, p: Vec3) -> f32 {
        let Some(candidates) = self.buckets.get(&self.key(p.x, p.z)) else { return f32::INFINITY };
        let flat = Vec2::new(p.x, p.z);
        candidates
            .iter()
            .map(|&index| {
                let segment = &self.segments[index as usize];
                let (a, b) = (Vec2::new(segment.a.x, segment.a.z), Vec2::new(segment.b.x, segment.b.z));
                let run = b - a;
                let length_squared = run.length_squared();
                let t = if length_squared > 1.0e-12 { ((flat - a).dot(run) / length_squared).clamp(0.0, 1.0) } else { 0.0 };
                flat.distance(a + run * t)
            })
            .fold(f32::INFINITY, f32::min)
    }

    /// The nearest segment in plan whose height there is within [`REACH`] of `p`'s, among those
    /// filed near `p`.
    pub fn nearest(&self, p: Vec3) -> Option<Nearest> {
        let candidates = self.buckets.get(&self.key(p.x, p.z))?;
        let flat = Vec2::new(p.x, p.z);
        let mut best: Option<Nearest> = None;
        for &index in candidates {
            let segment = &self.segments[index as usize];
            let (a, b) = (Vec2::new(segment.a.x, segment.a.z), Vec2::new(segment.b.x, segment.b.z));
            let run = b - a;
            let length_squared = run.length_squared();
            let t = if length_squared > 1.0e-12 { ((flat - a).dot(run) / length_squared).clamp(0.0, 1.0) } else { 0.0 };
            let height = segment.a.y + (segment.b.y - segment.a.y) * t;
            if (p.y - height).abs() > REACH {
                continue;
            }
            let offset = flat - (a + run * t);
            let distance = offset.length();
            if best.is_some_and(|best| best.distance <= distance) {
                continue;
            }
            let side = if run.perp_dot(offset) > 0.0 { 1.0 } else { -1.0 };
            best = Some(Nearest {
                distance,
                along: segment.along + segment.a.distance(segment.b) * t,
                across: side * distance,
            });
        }
        best
    }
}

/// Cut on a grid of world axes so neighboring faces' cells meet. A square is split only while the
/// band's edge may cross it, so a hard edge on a wide band costs cells along the edge, not across
/// the area. `atlas` must be `Atlas::of(faces)`.
pub fn cut(band: &Band, line: &Line, faces: &[Face], atlas: &Atlas) -> Piece {
    let mut piece = Piece::default();
    let Some((line_min, line_max)) = line.bounds() else {
        return piece;
    };
    let spread = Vec3::new(band.reach(), REACH, band.reach());
    let (reach_min, reach_max) = (line_min - spread, line_max + spread);
    let cell = band.cell();
    let root = ((ROOT_METERS / cell).ceil() as u32).max(1).next_power_of_two() as i32;

    for (index, face) in faces.iter().enumerate() {
        let normal = face.plane.normal;
        if !band.slots[RoomSlot::of(normal).index()] {
            continue;
        }
        let (face_min, face_max) = face
            .vertices
            .iter()
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(min, max), v| (min.min(*v), max.max(*v)));
        let (low, high) = (face_min.max(reach_min), face_max.min(reach_max));
        if low.cmpgt(high).any() {
            continue;
        }
        let grid = Grid { cell, axes: grid_axes(normal) };
        let first = |at: f32| (at / (cell * root as f32)).floor() as i32 * root;
        let last = |at: f32| (at / cell).ceil() as i32;
        let (across, down) = grid.axes;
        let mut column = first(low.dot(across));
        while column < last(high.dot(across)) {
            let mut row = first(low.dot(down));
            while row < last(high.dot(down)) {
                let square = grid.clip(&face.vertices, column, row, root);
                split(band, line, &grid, &square, column, row, root, &mut |polygon| {
                    emit(&mut piece, band, line, atlas, index, normal, &grid.densify(polygon));
                });
                row += root;
            }
            column += root;
        }
    }
    piece
}

/// Meters across the largest square a face is first cut into.
const ROOT_METERS: f32 = 2.0;

/// The squares a face is cut on: `cell` meters across, along two world axes.
struct Grid {
    cell: f32,
    axes: (Vec3, Vec3),
}

impl Grid {
    /// `polygon` cut to the square of `span` cells whose first is (`column`, `row`).
    fn clip(&self, polygon: &[Vec3], column: i32, row: i32, span: i32) -> Vec<Vec3> {
        let (across, down) = self.axes;
        let (left, right) = (column as f32 * self.cell, (column + span) as f32 * self.cell);
        let (top, bottom) = (row as f32 * self.cell, (row + span) as f32 * self.cell);
        let mut kept = clip(polygon, |p| p.dot(across) - left);
        kept = clip(&kept, |p| right - p.dot(across));
        kept = clip(&kept, |p| p.dot(down) - top);
        clip(&kept, |p| bottom - p.dot(down))
    }

    /// `polygon` with a vertex wherever an edge crosses a grid line, so a large square meets the
    /// small ones beside it vertex to vertex and leaves no crack along their shared edge.
    fn densify(&self, polygon: &[Vec3]) -> Vec<Vec3> {
        const ON_A_LINE: f32 = 1.0e-4;
        let (across, down) = self.axes;
        let mut dense = Vec::with_capacity(polygon.len());
        for (i, &a) in polygon.iter().enumerate() {
            let b = polygon[(i + 1) % polygon.len()];
            dense.push(a);
            let mut crossings: Vec<f32> = Vec::new();
            for axis in [across, down] {
                let (from, to) = (a.dot(axis) / self.cell, b.dot(axis) / self.cell);
                if (to - from).abs() < ON_A_LINE {
                    continue;
                }
                let (lo, hi) = (from.min(to), from.max(to));
                let mut line = (lo + ON_A_LINE).ceil();
                while line < hi - ON_A_LINE {
                    crossings.push((line - from) / (to - from));
                    line += 1.0;
                }
            }
            crossings.sort_by(f32::total_cmp);
            dense.extend(crossings.into_iter().map(|t| a.lerp(b, t)));
        }
        dense
    }
}

/// Hands `emit` the parts of `square` (the square of `span` cells at `column`, `row`, cut to its
/// face) that may take opacity, split in four while the band's edge may pass through.
#[allow(clippy::too_many_arguments)]
fn split(band: &Band, line: &Line, grid: &Grid, square: &[Vec3], column: i32, row: i32, span: i32, emit: &mut impl FnMut(&[Vec3])) {
    if square.len() < 3 {
        return;
    }
    let center = square.iter().copied().sum::<Vec3>() / square.len() as f32;
    // Every point of a convex polygon lies within this of its vertices' mean.
    let spread = square.iter().map(|p| p.distance(center)).fold(0.0, f32::max);
    if line.plan_distance(center) - spread >= band.reach() {
        return;
    }
    let inner = band.radius.max(0.0) - band.breakup.abs();
    let inside = line.nearest(center).is_some_and(|n| n.distance + spread <= inner)
        && square.iter().all(|p| line.nearest(*p).is_some());
    if inside || span == 1 {
        emit(square);
        return;
    }
    let half = span / 2;
    for (dc, dr) in [(0, 0), (half, 0), (0, half), (half, half)] {
        let child = grid.clip(square, column + dc, row + dr, half);
        split(band, line, grid, &child, column + dc, row + dr, half, emit);
    }
}

fn emit(piece: &mut Piece, band: &Band, line: &Line, atlas: &Atlas, index: usize, normal: Vec3, polygon: &[Vec3]) {
    if polygon.len() < 3 {
        return;
    }
    let measured: Vec<(Vec3, Option<Nearest>, f32)> = polygon
        .iter()
        .map(|&p| {
            let nearest = line.nearest(p);
            (p, nearest, nearest.map_or(0.0, |n| band.opacity(n.distance, p)))
        })
        .collect();
    if measured.iter().all(|(_, _, alpha)| *alpha <= 0.0) {
        return;
    }
    let base = piece.positions.len() as u32;
    for (p, nearest, alpha) in measured {
        piece.positions.push((p + normal * LIFT).to_array());
        piece.normals.push(normal.to_array());
        piece.uvs.push(match band.grain {
            Grain::World => world_surface::world_uv(normal, p),
            Grain::AlongPath => {
                nearest.map_or([0.0, 0.0], |n| [n.along / MATERIAL_TILE_METERS, n.across / MATERIAL_TILE_METERS])
            }
        });
        piece.lightmap_uvs.push(atlas.uv(index, p).to_array());
        piece.colors.push([1.0, 1.0, 1.0, alpha]);
    }
    for i in 1..polygon.len() as u32 - 1 {
        piece.indices.extend_from_slice(&[base, base + i, base + i + 1]);
    }
}

/// Two world axes a face facing `normal` is gridded on: the two [`world_surface::world_uv`]
/// tiles across, unsigned, so every face facing roughly one way shares one grid.
fn grid_axes(normal: Vec3) -> (Vec3, Vec3) {
    let flat = normal.abs();
    if flat.x >= flat.y && flat.x >= flat.z {
        (Vec3::Z, Vec3::Y)
    } else if flat.y >= flat.z {
        (Vec3::X, Vec3::Z)
    } else {
        (Vec3::X, Vec3::Y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::room::Room;

    fn floor(y: f32, size: f32) -> Face {
        Face::new(
            vec![Vec3::new(0.0, y, 0.0), Vec3::new(0.0, y, size), Vec3::new(size, y, size), Vec3::new(size, y, 0.0)],
            (),
        )
        .unwrap()
    }

    fn straight(from: Vec3, to: Vec3) -> Vec<Vec<Vec3>> {
        let steps = (from.distance(to) / 0.25).ceil() as usize;
        vec![(0..=steps).map(|i| from.lerp(to, i as f32 / steps as f32)).collect()]
    }

    fn triangles(piece: &Piece) -> impl Iterator<Item = ([Vec3; 3], [f32; 3])> + '_ {
        piece.indices.chunks(3).map(|t| {
            let i = [t[0], t[1], t[2]].map(|i| i as usize);
            (i.map(|i| Vec3::from(piece.positions[i])), i.map(|i| piece.colors[i][3]))
        })
    }

    /// Opacity integrated over the piece's area: each triangle's area times its corners' mean.
    fn covered(piece: &Piece) -> f32 {
        triangles(piece).map(|([a, b, c], alpha)| (b - a).cross(c - a).length() * 0.5 * alpha.iter().sum::<f32>() / 3.0).sum()
    }

    fn cut_with(band: &Band, runs: &[Vec<Vec3>], faces: &[Face]) -> Piece {
        cut(band, &Line::new(runs, band.reach()), faces, &Atlas::of(faces))
    }

    #[test]
    fn opacity_is_full_inside_the_radius_and_gone_past_the_feather() {
        let band = Band { radius: 1.0, feather: 0.6, strength: 0.8, ..Band::default() };
        assert_eq!(band.opacity(0.5, Vec3::ZERO), 0.8);
        assert_eq!(band.opacity(1.0, Vec3::ZERO), 0.8);
        assert!((band.opacity(1.3, Vec3::ZERO) - 0.4).abs() < 1e-5);
        assert_eq!(band.opacity(1.6, Vec3::ZERO), 0.0);
        let hard = Band { feather: 0.0, ..band };
        assert_eq!(hard.opacity(1.0, Vec3::ZERO), 0.8);
        assert_eq!(hard.opacity(1.01, Vec3::ZERO), 0.0);
    }

    #[test]
    fn breakup_moves_the_edge_but_never_past_the_reach() {
        let band = Band { radius: 1.0, feather: 0.5, breakup: 0.4, ..Band::default() };
        let mut moved = false;
        for i in 0..400 {
            let at = Vec3::new(i as f32 * 0.37, 0.0, i as f32 * 0.11);
            assert_eq!(band.opacity(band.reach(), at), 0.0);
            moved |= (band.opacity(1.25, at) - Band { breakup: 0.0, ..band }.opacity(1.25, at)).abs() > 0.05;
            let noise = breakup_noise(at);
            assert!((-1.0..=1.0).contains(&noise), "{noise}");
        }
        assert!(moved);
    }

    #[test]
    fn a_straight_band_covers_its_area_and_only_the_floor() {
        let faces = Room::new(Vec3::ZERO, Vec3::new(10.0, 3.0, 10.0));
        let faces = world_surface::of_rooms(&[faces]);
        let band = Band { radius: 1.0, feather: 0.6, ..Band::default() };
        let runs = straight(Vec3::new(2.0, 0.02, 5.0), Vec3::new(8.0, 0.02, 5.0));
        let piece = cut_with(&band, &runs, &faces);
        assert!(!piece.is_empty());
        assert!(piece.normals.iter().all(|n| *n == [0.0, 1.0, 0.0]));
        // Half the feather counts toward the width; the caps are a disk of the same radius.
        let width = band.radius + band.feather / 2.0;
        let expected = 6.0 * 2.0 * width + std::f32::consts::PI * width * width;
        let got = covered(&piece);
        assert!((got - expected).abs() / expected < 0.05, "{got} against {expected}");
        for (corners, alpha) in triangles(&piece) {
            for (p, a) in corners.iter().zip(alpha) {
                let d = Line::new(&runs, band.reach()).nearest(*p).unwrap().distance;
                if d <= band.radius - 1e-3 {
                    assert!((a - 1.0).abs() < 1e-5, "{p} at {d} has {a}");
                }
                if d >= band.reach() + 1e-3 {
                    assert_eq!(a, 0.0, "{p} at {d}");
                }
            }
        }
    }

    /// Fails if a hard edge on a wide band is cut into small cells across its whole area, or the
    /// large squares inside it change what it covers.
    #[test]
    fn a_wide_hard_band_is_cut_finely_only_along_its_edge() {
        let faces = vec![floor(0.0, 40.0)];
        let band = Band { radius: 8.0, feather: 0.0, ..Band::default() };
        let runs = straight(Vec3::new(10.0, 0.02, 20.0), Vec3::new(30.0, 0.02, 20.0));
        let piece = cut_with(&band, &runs, &faces);
        let everywhere = (20.0 + 2.0 * band.radius) * (2.0 * band.radius) / (band.cell() * band.cell());
        assert!((piece.positions.len() as f32) < everywhere / 4.0, "{} vertices", piece.positions.len());
        let expected = 20.0 * 2.0 * band.radius + std::f32::consts::PI * band.radius * band.radius;
        let got = covered(&piece);
        assert!((got - expected).abs() / expected < 0.02, "{got} against {expected}");
    }

    /// Fails if a large square and the small ones beside it do not meet vertex to vertex.
    #[test]
    fn densify_puts_a_vertex_on_every_grid_line_an_edge_crosses() {
        let grid = Grid { cell: 0.25, axes: (Vec3::X, Vec3::Z) };
        let square = [Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), Vec3::new(1.0, 0.0, 1.0), Vec3::new(1.0, 0.0, 0.0)];
        let dense = grid.densify(&square);
        assert_eq!(dense.len(), 16);
        for p in dense {
            for c in [p.x, p.z] {
                assert!((c * 4.0 - (c * 4.0).round()).abs() < 1e-5, "{p}");
            }
        }
    }

    #[test]
    fn walls_take_the_band_when_asked_and_only_near_the_line() {
        let faces = world_surface::of_rooms(&[Room::new(Vec3::ZERO, Vec3::new(10.0, 3.0, 10.0))]);
        let runs = straight(Vec3::new(2.0, 0.02, 0.5), Vec3::new(8.0, 0.02, 0.5));
        let floor_only = cut_with(&Band::default(), &runs, &faces);
        assert!(floor_only.normals.iter().all(|n| *n == [0.0, 1.0, 0.0]));
        let walls = Band { slots: [false, true, false], ..Band::default() };
        let piece = cut_with(&walls, &runs, &faces);
        assert!(!piece.is_empty());
        assert!(piece.normals.iter().all(|n| *n == [0.0, 0.0, 1.0]), "{:?}", piece.normals);
        for (p, color) in piece.positions.iter().zip(&piece.colors) {
            assert!(p[1] <= 0.02 + REACH + walls.cell() + 1e-4, "{p:?}");
            if p[1] > 0.02 + REACH + 1e-4 {
                assert_eq!(color[3], 0.0, "{p:?}");
            }
        }
    }

    #[test]
    fn a_band_on_a_bridge_leaves_the_floor_under_it_alone() {
        let faces = vec![floor(0.0, 10.0), floor(3.0, 10.0)];
        let runs = straight(Vec3::new(1.0, 3.02, 5.0), Vec3::new(9.0, 3.02, 5.0));
        let piece = cut_with(&Band::default(), &runs, &faces);
        assert!(!piece.is_empty());
        assert!(piece.positions.iter().all(|p| (p[1] - 3.0).abs() < 0.01), "a vertex left the deck");
        let under = straight(Vec3::new(1.0, 0.02, 5.0), Vec3::new(9.0, 0.02, 5.0));
        let piece = cut_with(&Band::default(), &under, &faces);
        assert!(!piece.is_empty());
        assert!(piece.positions.iter().all(|p| p[1].abs() < 0.01), "a vertex reached the deck");
    }

    #[test]
    fn a_band_far_from_every_face_or_with_no_line_is_empty() {
        let faces = vec![floor(0.0, 10.0)];
        assert!(cut_with(&Band::default(), &straight(Vec3::new(30.0, 0.0, 30.0), Vec3::new(40.0, 0.0, 30.0)), &faces).is_empty());
        assert!(cut_with(&Band::default(), &[], &faces).is_empty());
        assert!(cut_with(&Band::default(), &[vec![Vec3::new(5.0, 0.0, 5.0)]], &faces).is_empty());
    }

    #[test]
    fn along_path_runs_u_down_the_line_and_v_across_it() {
        let faces = vec![floor(0.0, 10.0)];
        let runs = straight(Vec3::new(1.0, 0.02, 5.0), Vec3::new(9.0, 0.02, 5.0));
        let band = Band { grain: Grain::AlongPath, ..Band::default() };
        let piece = cut_with(&band, &runs, &faces);
        for (p, uv) in piece.positions.iter().zip(&piece.uvs) {
            let p = Vec3::from(*p);
            if (1.0..=9.0).contains(&p.x) {
                assert!((uv[0] * MATERIAL_TILE_METERS - (p.x - 1.0)).abs() < 1e-3, "{p} {uv:?}");
                // Walking along +X, seen from above, +Z is to the right.
                assert!((uv[1] * MATERIAL_TILE_METERS - (p.z - 5.0)).abs() < 1e-3, "{p} {uv:?}");
            }
        }
    }

    #[test]
    fn world_grain_matches_the_rooms_own_tiling_and_cells_sit_on_one_grid() {
        let faces = vec![floor(0.0, 10.0)];
        let band = Band::default();
        let piece = cut_with(&band, &straight(Vec3::new(1.0, 0.02, 5.0), Vec3::new(9.0, 0.02, 5.0)), &faces);
        let cell = band.cell();
        for (p, uv) in piece.positions.iter().zip(&piece.uvs) {
            let p = Vec3::from(*p);
            assert_eq!(*uv, world_surface::world_uv(Vec3::Y, p - Vec3::Y * LIFT));
            for c in [p.x, p.z] {
                let off = (c / cell).round() * cell - c;
                assert!(off.abs() < 1e-4, "{p} is off the {cell} m grid");
            }
        }
    }
}
