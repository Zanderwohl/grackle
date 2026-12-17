//! A closed quad cage in portrait coordinates. The face, ears and back of the
//! head share vertices. Extra rows at the lip seam and nose keep the breaks
//! narrow after subdivision.
use super::Study;
use bevy::prelude::Vec3;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Cage {
    points: Vec<Vec3>,
    quads: Vec<[usize; 4]>,
}

// One half contour from the midline to the temple. All measurements are
// thousandths of the normalized head. Positive depth points toward the viewer.
// Height, half-width, back extent, then depths across the face.
const ROWS: &[(i16, i16, i16, [i16; 9])] = &[
    // Chin shelf and underside
    (
        -76,
        105,
        -287,
        [443, 443, 443, 441, 437, 430, 416, 388, 356],
    ),
    (
        -62,
        146,
        -210,
        [490, 490, 489, 488, 485, 479, 468, 440, 340],
    ),
    (
        -25,
        167,
        -136,
        [503, 503, 501, 500, 495, 488, 476, 436, 296],
    ),
    (76, 199, -52, [492, 492, 490, 487, 481, 469, 440, 367, 215]),
    (137, 221, 6, [455, 455, 453, 450, 444, 436, 410, 330, 159]),
    // Lower lip, smile crease and upper lip
    (178, 239, 51, [472, 472, 468, 465, 459, 447, 410, 313, 119]),
    (201, 246, 66, [483, 482, 479, 476, 467, 446, 407, 307, 104]),
    (212, 249, 74, [459, 458, 457, 455, 448, 433, 403, 304, 97]),
    (225, 252, 83, [485, 484, 483, 478, 469, 444, 403, 305, 90]),
    (246, 258, 96, [480, 482, 478, 471, 458, 438, 400, 307, 79]),
    (291, 271, 133, [461, 463, 457, 449, 437, 418, 389, 311, 57]),
    // Wing, underside, tip and bridge of nose
    (318, 280, 159, [476, 477, 482, 475, 434, 411, 386, 314, 46]),
    (336, 285, 178, [523, 500, 479, 492, 427, 412, 392, 318, 38]),
    (357, 293, 202, [597, 590, 503, 483, 414, 409, 401, 325, 29]),
    (379, 302, 227, [610, 599, 499, 443, 411, 415, 414, 336, 20]),
    (431, 326, 285, [552, 533, 453, 412, 416, 428, 416, 337, 5]),
    // Cheek ledge, recessed eyes, projecting brows
    (465, 338, 320, [515, 504, 433, 397, 388, 393, 388, 319, 0]),
    (515, 341, 365, [477, 469, 408, 354, 323, 350, 366, 303, 0]),
    (560, 337, 390, [455, 450, 421, 393, 374, 375, 380, 302, 0]),
    (590, 336, 401, [443, 444, 448, 449, 441, 430, 405, 311, 0]),
    (626, 336, 415, [429, 433, 441, 451, 458, 450, 413, 310, 0]),
    (658, 339, 424, [419, 421, 425, 425, 423, 419, 387, 289, 0]),
    // Forehead and crown
    (730, 345, 429, [409, 409, 408, 406, 402, 388, 349, 266, 0]),
    (837, 332, 394, [382, 382, 381, 378, 365, 336, 286, 205, 0]),
    (919, 264, 312, [310, 309, 306, 302, 287, 258, 207, 145, 0]),
    (982, 141, 175, [161, 160, 157, 154, 145, 131, 101, 69, 0]),
];

const HALF: usize = 15;
const N: usize = 2 * HALF;
const X: [f32; 9] = [0., 0.115, 0.215, 0.302, 0.46, 0.64, 0.8, 0.943, 1.];

fn control(s: Study, row: usize, column: usize) -> Vec3 {
    let (h, w, back, depth) = ROWS[row];
    let y = h as f32 * 0.001;
    let side = if column <= HALF { 1. } else { -1. };
    let j = column.min(N - column);
    let jaw = ((0.44 - y) / 0.24).clamp(0., 1.);
    let width = w as f32
        * 0.001
        * (1. + jaw * (s.jaw - 0.296) * 2.25 + (1. - jaw) * (s.temple - 0.345) * 2.6);
    let chin = (s.chin - 0.137) * ((0.34 - y) / 0.29).clamp(0., 1.) * 0.68;
    let mut p = if j <= 8 {
        let u = X[j];
        let mut z = depth[j] as f32 * 0.001 + chin;
        let mut x = u * width;
        let mut height = y;
        // Raise the mouth corners while easing the crease into the cheek.
        if row == 7 {
            z -= 0.013 * (1. - u).max(0.);
        }
        if (9..=15).contains(&row) {
            height += [0.003, 0.009, 0.012, 0.01, 0.006, 0.003, 0.][row - 9]
                * [0., 0., 0.6, 1., 0.6, 0.3, 0., 0., 0.][j];
        }
        if (11..=15).contains(&row) {
            z += [0., 0.24, 1., 0.6, 0.][row - 11]
                * [0., 0., 0., 0., 0., 0.008, 0.012, 0.008, 0.][j];
        }
        if (5..=10).contains(&row) {
            let influence = [0.78, 0.96, 1., 0.99, 0.91, 0.51][row - 5];
            height += influence * (0.068 + 0.062 * side) * u * u * (1. - u.powi(4));
        }
        if (11..=17).contains(&row) {
            z += (s.nose - 0.202)
                * [0.08, 0.58, 1., 1., 0.66, 0.35, 0.12][row - 11]
                * [1., 0.92, 0.33, 0.08, 0., 0., 0., 0., 0.][j];
        }
        if (15..=21).contains(&row) {
            let band = [0.16, 0.76, 1., 1., 0.95, 0.75, 0.35][row - 15];
            let across = [0., 0., 0.19, 0.55, 1., 0.69, 0.32, 0., 0.][j];
            x += band * across * width * (s.spacing - 0.46);
            if side > 0. {
                height += band * across * if row >= 19 { 0.04 } else { 0.012 };
            }
            if (18..=21).contains(&row) {
                z += (s.brow - 0.062) * across * [0.35, 0.85, 1., 0.33][row - 18];
            }
        }
        z -= (s.corner - 0.09) * jaw * u.powi(3) * 0.64;
        Vec3::new(x, height, -z)
    } else {
        let angle = (j - 8) as f32 / 7. * std::f32::consts::FRAC_PI_2;
        let start = -(depth[8] as f32 * 0.001 + chin - (s.corner - 0.09) * jaw * 0.64);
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
    fn new(study: Study) -> Self {
        let mut cage = Self::default();
        for row in 0..ROWS.len() {
            for col in 0..N {
                cage.points.push(control(study, row, col));
                if row > 0 && !((14..=19).contains(&row) && matches!(col, 8 | 9 | 20 | 21)) {
                    let a = (row - 1) * N + col;
                    let b = (row - 1) * N + (col + 1) % N;
                    cage.quads.push([a, a + N, b + N, b]);
                }
            }
        }
        for side in [-1., 1.] {
            cage.ear(side, study.ear);
        }
        for start in [0, (ROWS.len() - 1) * N] {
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
        cage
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
        let mut out = Self::default();
        let count = self.points.len();
        out.points.resize(count, Vec3::ZERO);
        let mut degree = vec![0usize; count];
        let mut edges = HashMap::new();
        for &q in &self.quads {
            let f = q.map(|i| self.points[i]).into_iter().sum::<Vec3>() * 0.25;
            let face = out.points.len();
            out.points.push(f);
            let mut mids = [0; 4];
            for k in 0..4 {
                let (a, b) = (q[k], q[(k + 1) % 4]);
                let mid = *edges.entry((a.min(b), a.max(b))).or_insert_with(|| {
                    let index = out.points.len();
                    out.points.push((self.points[a] + self.points[b]) * 0.25);
                    index
                });
                out.points[mid] += f * 0.25;
                mids[k] = mid;
                out.points[a] += f + self.points[a] + self.points[b];
                degree[a] += 1;
            }
            for k in 0..4 {
                out.quads.push([q[k], mids[k], face, mids[(k + 3) % 4]]);
            }
        }
        for (i, n) in degree.into_iter().enumerate() {
            let n = n as f32;
            out.points[i] = (out.points[i] / n + self.points[i] * (n - 3.)) / n;
        }
        out
    }

    pub(super) fn build(study: Study, levels: usize) -> Self {
        let mut cage = Self::new(study);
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
    pub(super) fn mesh(&self, size: Vec3, faceted: bool) -> bevy::prelude::Mesh {
        use bevy::{
            asset::RenderAssetUsages,
            mesh::{Indices, PrimitiveTopology},
            prelude::Mesh,
        };
        let position = |i: usize| (self.points[i] * size * Vec3::new(-1., 1., -1.)).to_array();
        let (points, indices): (Vec<_>, Vec<_>) = if faceted {
            // Split only between quads, keeping the triangulation diagonal smooth.
            let points = self.quads.iter().flat_map(|q| q.map(position)).collect();
            let indices = (0..self.quads.len() as u32)
                .flat_map(|i| [0, 1, 2, 0, 2, 3].map(|v| 4 * i + v))
                .collect();
            (points, indices)
        } else {
            (
                (0..self.points.len()).map(position).collect(),
                self.faces().flatten().map(|i| i as u32).collect(),
            )
        };
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0., 0.]; points.len()])
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points)
        .with_inserted_indices(Indices::U32(indices));
        mesh.compute_area_weighted_normals();
        mesh
    }
}

#[cfg(test)]
mod tests {
    use super::super::STUDIES;
    use super::*;
    use crate::character_editor::studies::Parameters;
    #[test]
    fn closed_oriented_cage_survives_both_levels() {
        let mut cage = Cage::new(STUDIES[0]);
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
                    < -0.58
            );
            if level < 2 {
                cage = cage.subdivide();
            }
        }
    }

    #[test]
    fn every_slider_moves_vertices_without_changing_topology() {
        let reference = Cage::build(STUDIES[0], 1);
        for i in 0..8 {
            for high in [false, true] {
                let mut study = STUDIES[0];
                let (_, v, range) = &mut study.fields()[i];
                **v = if high { *range.end() } else { *range.start() };
                let changed = Cage::build(study, 1);
                assert_eq!(changed.quads, reference.quads);
                assert_ne!(changed.points, reference.points);
                assert!(changed.points.iter().all(|v| v.is_finite()));
            }
        }
    }
}
