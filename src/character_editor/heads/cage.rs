//! A closed quad cage in portrait coordinates. The face, ears and back of the
//! head share vertices. Extra rows at the lip seam and nose keep the breaks
//! narrow after subdivision.
use super::{
    Study,
    contours::{COWBOY, LADY, PERFORMER},
};
use bevy::prelude::{Vec3, Vec4};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Cage {
    points: Vec<Vec3>,
    weights: Vec<f32>,
    quads: Vec<[usize; 4]>,
}

const HALF: usize = 15;
const N: usize = 2 * HALF;
const X: [f32; 9] = [0., 0.115, 0.215, 0.302, 0.46, 0.64, 0.8, 0.943, 1.];

fn control(slot: usize, s: Study, row: usize, column: usize) -> Vec3 {
    let rows = match slot {
        0 => &COWBOY,
        1 => &LADY,
        3 => &PERFORMER,
        _ => unreachable!(),
    };
    let (h, w, back, depth) = rows[row];
    let rest = super::STUDIES[slot];
    let y = h as f32 * 0.001;
    let side = if column <= HALF { 1. } else { -1. };
    let j = column.min(N - column);
    let jaw = ((0.44 - y) / 0.24).clamp(0., 1.);
    let width = w as f32
        * 0.001
        * (1. + jaw * (s.jaw - rest.jaw) * 2.25 + (1. - jaw) * (s.temple - rest.temple) * 2.6);
    let chin = (s.chin - rest.chin) * ((0.34 - y) / 0.29).clamp(0., 1.) * 0.68;
    let mut p = if j <= 8 {
        let u = X[j];
        let mut z = depth[j] as f32 * 0.001 + chin;
        let mut x = u * width;
        let mut height = y;
        // Raise the mouth corners while easing the crease into the cheek.
        if row == 7 {
            let crease = if slot == 3 {
                (1. - 1.65 * u).max(0.)
            } else {
                1. - u
            };
            z -= 0.013 * crease;
        }
        if (9..=15).contains(&row) {
            height += [0.003, 0.009, 0.012, 0.01, 0.006, 0.003, 0.][row - 9]
                * [0., 0., 0.6, 1., 0.6, 0.3, 0., 0., 0.][j];
        }
        if (5..=10).contains(&row) {
            let influence = [0.78, 0.96, 1., 0.99, 0.91, 0.51][row - 5];
            let smile = match slot {
                1 => 0.101 + 0.012 * side,
                3 => 0.032 - 0.018 * side,
                _ => 0.068 + 0.062 * side,
            };
            height += influence * smile * u * u * (1. - u.powi(4));
        }
        if (11..=17).contains(&row) {
            z += (s.nose - rest.nose)
                * [0.08, 0.58, 1., 1., 0.66, 0.35, 0.12][row - 11]
                * [1., 0.92, 0.33, 0.08, 0., 0., 0., 0., 0.][j];
        }
        if (15..=21).contains(&row) {
            let band = [0.16, 0.76, 1., 1., 0.95, 0.75, 0.35][row - 15];
            let across = [0., 0., 0.19, 0.55, 1., 0.69, 0.32, 0., 0.][j];
            x += band * across * width * (s.spacing - rest.spacing);
            if side > 0. && slot != 3 {
                height += band * across * if row >= 19 { 0.04 } else { 0.012 };
            }
            if (18..=21).contains(&row) {
                z += (s.brow - rest.brow) * across * [0.35, 0.85, 1., 0.33][row - 18];
            }
        }
        z -= (s.corner - rest.corner) * jaw * u.powi(3) * 0.64;
        Vec3::new(x, height, -z)
    } else {
        let angle = (j - 8) as f32 / 7. * std::f32::consts::FRAC_PI_2;
        let start = -(depth[8] as f32 * 0.001 + chin - (s.corner - rest.corner) * jaw * 0.64);
        Vec3::new(
            if j == HALF { 0. } else { width * angle.cos() },
            y,
            start + (back as f32 * 0.001 - start) * angle.sin(),
        )
    };
    p.x *= side;
    p
}

impl Cage {
    fn new(slot: usize, study: Study, detached: bool) -> Self {
        let mut cage = Self::default();
        for row in 0..COWBOY.len() {
            for col in 0..N {
                cage.points.push(control(slot, study, row, col));
                if row > 0 && !((14..=19).contains(&row) && matches!(col, 8 | 9 | 20 | 21)) {
                    let a = (row - 1) * N + col;
                    let b = (row - 1) * N + (col + 1) % N;
                    cage.quads.push([a, a + N, b + N, b]);
                }
            }
        }
        cage.soften_cheeks();
        for side in [-1., 1.] {
            cage.ear(side, study.ear);
        }
        for start in [0, (COWBOY.len() - 1) * N] {
            let center = cage.points[start..start + N].iter().copied().sum::<Vec3>() / N as f32;
            let k = cage.points.len();
            cage.points.push(center);
            for i in (0..N).step_by(2) {
                let mut q = [k, start + i, start + i + 1, start + (i + 2) % N];
                if start != 0 {
                    q.reverse();
                }
                cage.quads.push(q);
            }
        }
        // The base cage is already closed under the jaw.
        if detached {
            cage.weights.resize(cage.points.len(), 0.);
        } else {
            cage.neck(slot);
        }
        cage
    }

    // Space the cheek controls along the slope between the smile and
    // cheekbone. The nose has much closer support rows than the cheek.
    fn soften_cheeks(&mut self) {
        for col in 0..N {
            let j = col.min(N - col);
            if j > 8 {
                continue;
            }
            let at = |row: usize| row * N + col;
            let start = self.points[at(9)];
            let end = self.points[at(15)];
            let amount = [0., 0., 0.16, 0.38, 0.78, 0.87, 0.86, 0.76, 0.54][j];
            for row in 10..15 {
                let p = &mut self.points[at(row)];
                let t = (p.y - start.y) / (end.y - start.y);
                *p = p.lerp(start.lerp(end, t), amount);
            }
            // Round the nostril and underside without pulling in the tip.
            if j <= 3 {
                let old = [9, 10, 11, 12, 13, 14, 15].map(|r| self.points[at(r)]);
                for r in 1..6 {
                    let strength = if j < 2 && r >= 4 { 0.08 } else { 0.46 };
                    self.points[at(r + 9)] = old[r].lerp((old[r - 1] + old[r + 1]) * 0.5, strength);
                }
            }
        }
    }

    // Open the underside behind the chin, between the ears. Walk from the
    // throat around the nape in the same winding as the removed faces.
    fn neck(&mut self, slot: usize) {
        const LOW: usize = 2;
        const HIGH: usize = 14;
        const LEFT: usize = 10;
        const RIGHT: usize = N - LEFT;
        let at = |row: usize, col: usize| row * N + col;
        self.quads.retain(|q| {
            let i = q[0];
            !(q[1] == i + N
                && q[3] == i + 1
                && (LOW..HIGH).contains(&(i / N))
                && (LEFT..RIGHT).contains(&(i % N)))
        });
        let mut rim: Vec<_> = (LEFT + 1..=HALF)
            .rev()
            .map(|c| at(LOW, c))
            .chain((LOW..HIGH).map(|r| at(r, LEFT)))
            .chain((LEFT..RIGHT).map(|c| at(HIGH, c)))
            .chain((LOW + 1..=HIGH).rev().map(|r| at(r, RIGHT)))
            .chain((HALF + 1..=RIGHT).rev().map(|c| at(LOW, c)))
            .collect();
        let count = rim.len();
        let (rx, rz) = match slot {
            0 => (0.229, 0.19),
            1 => (0.213, 0.182),
            _ => (0.323, 0.254),
        };
        // The throat starts under the chin. The back climbs to the skull.
        // Let the first ring inherit the jaw asymmetry and slope.
        for (i, &v) in rim.iter().enumerate() {
            let (x, z) = (std::f32::consts::TAU * i as f32 / count as f32).sin_cos();
            let p = &mut self.points[v];
            p.z = p.z * 0.33 + (-z * rz * 1.25 + 0.025) * 0.67;
            p.x = p.x * 0.7 + x * rx * 1.25 * 0.3;
        }
        self.weights.resize(self.points.len(), 0.);
        for (y, radius, follow, weight) in [
            (-0.012, 0.82, 0.61, 0.06),
            (-0.11, 0.84, 0.18, 0.34),
            (-0.29, 0.94, 0., 0.78),
            (-0.48, 1.04, 0., 1.),
            (-0.57, 1.04, 0., 1.),
        ] {
            let start = self.points.len();
            for (i, &v) in rim.iter().enumerate() {
                let (x, z) = (std::f32::consts::TAU * i as f32 / count as f32).sin_cos();
                let p = Vec3::new(x * rx * radius, y, -z * rz * radius);
                self.points.push(p.lerp(self.points[v], follow));
                self.weights.push(weight);
                let j = (i + 1) % count;
                self.quads.push([v, rim[j], start + j, start + i]);
            }
            rim = (start..start + count).collect();
        }
        let center = self.points.len();
        self.points.push(Vec3::new(0., -0.57, 0.));
        self.weights.push(1.);
        for i in (0..count).step_by(2) {
            self.quads
                .push([center, rim[i], rim[i + 1], rim[(i + 2) % count]]);
        }
        // Remove unused interior vertices before averaging their neighbours.
        let mut remap = vec![usize::MAX; self.points.len()];
        let mut points = Vec::new();
        let mut weights = Vec::new();
        for v in self.quads.iter_mut().flatten() {
            if remap[*v] == usize::MAX {
                remap[*v] = points.len();
                points.push(self.points[*v]);
                weights.push(self.weights[*v]);
            }
            *v = remap[*v];
        }
        self.points = points;
        self.weights = weights;
    }

    // Extrude the temple opening into a rolled helix, then return into the
    // concha. Reuse the interior vertices to close the inset.
    fn ear(&mut self, side: f32, size: f32) {
        let start = if side > 0. { 8 } else { N - 10 };
        let idx = |row: usize, col: usize| (13 + row) * N + start + col;
        let mut border: Vec<_> = (0..7)
            .map(|i| idx(i, 0))
            .chain([idx(6, 1)])
            .chain((0..7).rev().map(|i| idx(i, 2)))
            .chain([idx(0, 1)])
            .collect();
        let root = self.points[idx(3, 1)];
        for (offset, scale) in [
            (0.53, 0.92),
            (1.2, 1.12),
            (1.57, 1.),
            (1.46, 0.68),
            (1.02, 0.46),
        ] {
            let base = self.points.len();
            for i in 0..16 {
                let theta = (i as f32 - 3.) * std::f32::consts::TAU / 16.;
                let y = theta.sin();
                let z = -theta.cos() * side;
                self.points.push(
                    root + Vec3::new(
                        side * size * (offset * 0.62 + z * 0.65 + 0.31 * y),
                        0.015 + y * size * 1.63 * scale,
                        size * (z * scale * 0.78 - 0.54 * offset + 0.22 * y),
                    ),
                );
                let j = (i + 1) % 16;
                self.quads.push([border[i], border[j], base + j, base + i]);
            }
            for i in 0..16 {
                border[i] = base + i;
            }
        }
        for i in 1..6 {
            self.points[idx(i, 1)] = (self.points[border[i]] + self.points[border[14 - i]]) * 0.5;
        }
        for i in 0..6 {
            let mid = |i| match i {
                0 => border[15],
                6 => border[7],
                _ => idx(i, 1),
            };
            self.quads
                .push([border[i], border[i + 1], mid(i + 1), mid(i)]);
            self.quads
                .push([mid(i), mid(i + 1), border[13 - i], border[14 - i]]);
        }
    }

    // Catmull-Clark for a closed all-quad mesh. Number edge points in face
    // traversal order so parameter edits leave vertex correspondence intact.
    fn subdivide(&self) -> Self {
        // Subdivide the neck influence with exactly the position weights.
        let point = |i: usize| self.points[i].extend(self.weights[i]);
        let mut quads = Vec::new();
        let mut points = Vec::new();
        let count = self.points.len();
        points.resize(count, Vec4::ZERO);
        let mut degree = vec![0usize; count];
        let mut edges = HashMap::new();
        for &q in &self.quads {
            let f = q.map(point).into_iter().sum::<Vec4>() * 0.25;
            let face = points.len();
            points.push(f);
            let mut mids = [0; 4];
            for k in 0..4 {
                let (a, b) = (q[k], q[(k + 1) % 4]);
                let mid = *edges.entry((a.min(b), a.max(b))).or_insert_with(|| {
                    let index = points.len();
                    points.push((point(a) + point(b)) * 0.25);
                    index
                });
                points[mid] += f * 0.25;
                mids[k] = mid;
                points[a] += f + point(a) + point(b);
                degree[a] += 1;
            }
            for k in 0..4 {
                quads.push([q[k], mids[k], face, mids[(k + 3) % 4]]);
            }
        }
        for (i, n) in degree.into_iter().enumerate() {
            let n = n as f32;
            points[i] = (points[i] / n + point(i) * (n - 3.)) / n;
        }
        let (points, weights) = points.into_iter().map(|p| (p.truncate(), p.w)).unzip();
        Self {
            points,
            weights,
            quads,
        }
    }

    pub(super) fn build(slot: usize, study: Study, levels: usize, detached: bool) -> Self {
        let mut cage = Self::new(slot, study, detached);
        for _ in 0..levels {
            cage = cage.subdivide();
        }
        cage
    }
    fn faces(&self) -> impl Iterator<Item = [usize; 3]> + '_ {
        self.quads
            .iter()
            .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
    }
}

// Group front triangles by height once per edit. Each brow has 75 samples,
// so walking every triangle for every sample makes slider drags expensive.
pub(super) struct Projection {
    bands: Vec<Vec<[Vec3; 3]>>,
}

impl Projection {
    fn band(y: f32) -> usize {
        ((y * 128.) as usize).min(127)
    }
    pub(super) fn new(cage: &Cage) -> Self {
        let mut bands = vec![Vec::new(); 128];
        for tri in cage.faces() {
            let [a, b, c] = tri.map(|i| cage.points[i]);
            if (b - a).cross(c - a).z >= -1e-9 {
                continue;
            }
            let low = Self::band(a.y.min(b.y).min(c.y));
            let high = Self::band(a.y.max(b.y).max(c.y));
            for band in &mut bands[low..=high] {
                band.push([a, b, c]);
            }
        }
        Self { bands }
    }
    pub(super) fn front(&self, p: Vec3) -> Option<f32> {
        let mut front: Option<f32> = None;
        for &[a, b, c] in &self.bands[Self::band(p.y)] {
            if p.x < a.x.min(b.x).min(c.x) || p.x > a.x.max(b.x).max(c.x) {
                continue;
            }
            let ab = b - a;
            let ac = c - a;
            let det = ab.cross(ac).z;

            let u = (p - a).cross(ac).z / det;
            let v = ab.cross(p - a).z / det;
            if u >= 0. && v >= 0. && u + v <= 1. {
                let z = a.z + ab.z * u + ac.z * v;
                front = Some(front.map_or(z, |old| old.min(z)));
            }
        }
        front
    }
}

impl Cage {
    pub(super) fn mesh(
        &self,
        size: Vec3,
        faceted: bool,
    ) -> (bevy::prelude::Mesh, super::Neck, f32) {
        use bevy::{
            asset::RenderAssetUsages,
            mesh::{Indices, PrimitiveTopology},
            prelude::Mesh,
        };
        let position = |i: usize| (self.points[i] * size * Vec3::new(-1., 1., -1.)).to_array();
        let mut vertices = Vec::new();
        let mut chin = f32::INFINITY;
        let mut index = 0;
        let mut vertex = |i: usize| {
            let p = position(i);
            if self.weights[i] > 0. {
                vertices.push((index, Vec3::from(p), self.weights[i]));
            } else {
                chin = chin.min(p[1]);
            }
            index += 1;
            p
        };
        let (points, indices): (Vec<_>, Vec<_>) = if faceted {
            // Split only between quads, keeping the triangulation diagonal smooth.
            let points = self.quads.iter().flat_map(|q| q.map(&mut vertex)).collect();
            let indices = (0..self.quads.len() as u32)
                .flat_map(|i| [0, 1, 2, 0, 2, 3].map(|v| 4 * i + v))
                .collect();
            (points, indices)
        } else {
            (
                (0..self.points.len()).map(vertex).collect(),
                self.faces().flatten().map(|i| i as u32).collect(),
            )
        };
        let patch = super::NormalPatch::new(points.len(), &indices, &vertices);
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0., 0.]; points.len()])
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points)
        .with_inserted_indices(Indices::U32(indices));
        mesh.compute_area_weighted_normals();
        (
            mesh,
            super::Neck {
                sums: patch.scratch(),
                patch: std::sync::Arc::new(patch),
                vertices,
                height: size.y,
                last: None,
            },
            chin,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::STUDIES;
    use super::*;
    use crate::character_editor::studies::Parameters;
    #[test]
    fn partial_neck_normals_match_full_mesh() {
        use bevy::prelude::{Assets, Mesh, Quat};
        for slot in [0, 1, 3] {
            for level in [1, 2] {
                let cage = Cage::build(slot, STUDIES[slot], level, false);
                let (mesh, mut neck, _) = cage.mesh(Vec3::ONE, false);
                let mut meshes = Assets::default();
                let handle = meshes.add(mesh);
                for angle in [0.4, -0.2, 0.] {
                    neck.pose(&mut meshes, &handle, Quat::from_rotation_x(angle), 1., 0.42);
                    let actual = meshes.get(&handle).unwrap();
                    let mut expected = actual.clone();
                    expected.compute_area_weighted_normals();
                    assert_eq!(
                        actual
                            .attribute(Mesh::ATTRIBUTE_NORMAL)
                            .unwrap()
                            .as_float3(),
                        expected
                            .attribute(Mesh::ATTRIBUTE_NORMAL)
                            .unwrap()
                            .as_float3()
                    );
                }
            }
        }
    }

    #[test]
    fn closed_oriented_cage_survives_both_levels() {
        for slot in [0, 1, 3] {
            for detached in [false, true] {
                let mut cage = Cage::new(slot, STUDIES[slot], detached);
                for level in 0..=2 {
                    let mut edges = HashMap::new();
                    for q in &cage.quads {
                        for k in 0..4 {
                            assert!(edges.insert((q[k], q[(k + 1) % 4]), ()).is_none());
                        }
                    }
                    assert!(edges.keys().all(|&(a, b)| edges.contains_key(&(b, a))));
                    assert_eq!(cage.points.len() + cage.quads.len(), edges.len() / 2 + 2);
                    let mut volume = 0.;
                    for f in cage.faces() {
                        let [a, b, c] = f.map(|i| cage.points[i]);
                        assert!(
                            (b - a).cross(c - a).length_squared() > 1e-17,
                            "level {level} {f:?}"
                        );
                        volume += a.dot(b.cross(c));
                    }
                    assert!(volume > 0.);
                    assert!(
                        Projection::new(&cage)
                            .front(Vec3::new(0., 0.37, 0.))
                            .unwrap()
                            < if slot == 0 { -0.58 } else { -0.48 }
                    );
                    if level < 2 {
                        cage = cage.subdivide();
                    }
                }
            }
        }
    }
    #[test]
    fn every_slider_moves_vertices_without_changing_topology() {
        for slot in [0, 1, 3] {
            let reference = Cage::build(slot, STUDIES[slot], 1, false);
            for i in 0..8 {
                for high in [false, true] {
                    let mut study = STUDIES[slot];
                    let (_, v, range) = &mut study.fields()[i];
                    **v = if high { *range.end() } else { *range.start() };
                    let changed = Cage::build(slot, study, 1, false);
                    assert_eq!(changed.quads, reference.quads);
                    assert_ne!(changed.points, reference.points);
                    assert!(changed.points.iter().all(|v| v.is_finite()));
                }
            }
        }
    }
}
