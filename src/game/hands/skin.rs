use super::*;

// Perimeter of an eight by two palm section. Start on the thumb edge,
// then follow the positive normal around to the little finger.
#[derive(Default)]
struct Cage {
    p: Vec<Vec3>,
    warmth: Vec<f32>,
    nail_uv: Vec<[f32; 2]>,
    left: bool,
    triangles: Vec<u32>,
}

impl Cage {
    fn vertex(&mut self, p: Vec3, warmth: f32) -> u32 {
        self.p.push(p);
        self.nail_uv.push([0.; 2]);
        self.warmth.push(warmth);
        self.p.len() as u32 - 1
    }

    fn bridge<const N: usize>(&mut self, a: [u32; N], b: [u32; N], thumb_open: bool) {
        for i in 0..N {
            let j = (i + 1) % N;
            if thumb_open && (i == 0 || j == 0) {
                continue;
            }
            self.triangles.extend([a[i], a[j], b[i], b[i], a[j], b[j]]);
        }
    }

    fn cap<const N: usize>(&mut self, ring: [u32; N], center: Vec3, tip: bool) {
        let c = self.vertex(center, if tip { 0.75 } else { 0. });
        for i in 0..N {
            let (a, b) = (ring[i], ring[(i + 1) % N]);
            self.triangles
                .extend(if tip { [a, b, c] } else { [b, a, c] });
        }
    }

    // Transport the cross section along the joint chain. Extra sections
    // flank each hinge so the outside rounds over while the pad compresses.
    fn digit(&mut self, mut ring: [u32; 8], joints: [Vec3; 4], radius: f32, thumb: bool) {
        let [a, b, c, d] = joints;
        let mut u = (self.p[ring[0] as usize] - self.p[ring[4] as usize]).normalize_or(Vec3::X);
        let axis = (b - a).normalize_or(Vec3::Y);
        let mid = (c - b).normalize_or(axis);
        let end = (d - c).normalize_or(mid);
        let sections = [
            (a.lerp(b, 0.39), axis, 1.01, 0.14),
            (a.lerp(b, 0.76), axis, 0.94, 0.22),
            (b, (axis + mid).normalize_or(mid), 1.04, 0.95),
            (b.lerp(c, 0.31), mid, 0.92, 0.30),
            (b.lerp(c, 0.72), mid, 0.86, 0.12),
            (c, (mid + end).normalize_or(end), 0.91, 0.76),
            (c.lerp(d, 0.36), end, 0.83, 0.30),
            (c.lerp(d, 0.67), end, 0.79, 0.46),
            (c.lerp(d, 0.84), end, 0.64, 0.68),
            (c.lerp(d, 0.96), end, 0.35, 0.67),
        ];
        // The palm already encloses the first metacarpal. Run its wide
        // opening directly to the thumb knuckle, avoiding a tube inside it.
        // The thumb turns across the palm. Mirror the nail around the
        // digit's local frame so it follows the last bone through a curl.
        let dorsal: usize = match (thumb, self.left) {
            (false, false) => 2,
            (false, true) => 6,
            (true, false) => 5,
            (true, true) => 3,
        };
        for (section, (center, tangent, r, warmth)) in sections
            .into_iter()
            .enumerate()
            .skip(if thumb { 2 } else { 0 })
        {
            let v = tangent
                .cross(u)
                .normalize_or(tangent.any_orthonormal_vector());
            u = v.cross(tangent);
            let next = std::array::from_fn(|i| {
                let (x, y) = [
                    (1., 0.),
                    (0.76, 0.74),
                    (0., 1.),
                    (-0.76, 0.74),
                    (-1., 0.),
                    (-0.76, -0.74),
                    (0., -1.),
                    (0.76, -0.74),
                ][i];
                self.vertex(center + (u * x + v * y * 0.96) * radius * r, warmth)
            });
            // Use negative V only on the distal segment. U measures the
            // shortest distance around the ring from the back of the nail.
            if section >= 6 {
                let length = [0.36, 0.67, 0.84, 0.96][section - 6];
                for (i, &vertex) in next.iter().enumerate() {
                    let offset = i.abs_diff(dorsal);
                    self.nail_uv[vertex as usize] = [offset.min(8 - offset) as f32, -length];
                }
            }
            self.bridge(ring, next, false);
            ring = next;
        }
        self.cap(ring, d, true);
        *self.nail_uv.last_mut().unwrap() = [0., -1.];
    }

    fn finish(mut self, glove: bool) -> Mesh {
        // Relax the shared edges, especially the webs and thumb saddle.
        let mut sums = vec![Vec4::ZERO; self.p.len()];
        for face in self.triangles.chunks_exact(3) {
            for i in 0..3 {
                sums[face[i] as usize] += self.p[face[(i + 1) % 3] as usize].extend(1.);
            }
        }
        for (p, sum) in self.p.iter_mut().zip(sums) {
            *p = p.lerp(sum.truncate() / sum.w, 0.32);
        }
        // Linear pigment multipliers keep the character’s base complexion.
        let colors: Vec<[f32; 4]> = self
            .warmth
            .into_iter()
            .map(|w| [1. + 0.19 * w, 1. - 0.28 * w, 1. - 0.17 * w, 1.])
            .collect();
        let mut mesh = Skin {
            points: self.p.into_iter().map(|p| p.to_array()).collect(),
            indices: self.triangles,
        }
        .finish();
        if !glove {
            mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
            mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, self.nail_uv);
        }
        mesh
    }
}

pub(super) fn build(rig: &Rig) -> Mesh {
    let mut cage = Cage {
        left: rig.left,
        ..default()
    };
    let s = rig.size;
    let [w, h, m, k] = rig.palm;
    let u = rig.across;
    let v = (k - w).cross(u).normalize_or(u.any_orthonormal_vector());
    let fingers = rig.fingers.each_ref().map(Digit::joints);
    let thumb = rig.thumb.joints();
    let pad_side = if (thumb[1] - h).dot(v) > 0. { 1. } else { -1. };
    let mut rows = [[0; 20]; 5];
    for (i, (center, width, depth)) in [
        (w, 0.030, 0.021),
        (h * 0.28, 0.034, 0.023),
        (h.lerp(m, 0.15), 0.039, 0.024),
        (m, 0.042, 0.018),
        (k, 0.042, 0.014),
    ]
    .into_iter()
    .enumerate()
    {
        for j in 0usize..20 {
            if i == 2 && j == 0 {
                continue;
            }
            let col = if j <= 10 {
                j.saturating_sub(1).min(8)
            } else {
                (19 - j).min(8)
            };
            let x = 1. - col as f32 * 0.25;
            let y = if j % 10 == 0 {
                0.
            } else if j < 10 {
                1.
            } else {
                -1.
            };
            let pad = if y == pad_side && (1..=3).contains(&i) {
                0.007 * x.abs()
            } else {
                0.
            };
            let mut p = center + s * (u * x * width + v * y * (depth * (1. - 0.52 * x * x) + pad));
            // Spread the thenar pad across the palm. The web at the index
            // end stays thin, while the heel slopes out from the wrist.
            if (1..=3).contains(&i) && x > 0. {
                let weight = [0., 0.54, 1., 0.45][i];
                let fullness = weight * x;
                p += v * pad_side * fullness * 0.011 * s;
                if y == pad_side {
                    p -= u * fullness * 0.009 * s;
                }
                if j == 0 && i == 3 {
                    p += (h - m) * 0.24;
                }
            }
            let mut heat = pad * 55.;
            if i == 4 {
                let a = col.saturating_sub(1) / 2;
                let b = (col / 2).min(3);
                let base = (fingers[a][0] + fingers[b][0]) * 0.5;
                let edge = if col == 0 {
                    1.
                } else if col == 8 {
                    -1.
                } else {
                    0.
                };
                let prominence = if col % 2 == 1 { 1. } else { 0. };
                p = base + s * (u * edge * 0.0105 + v * y * (0.008 + 0.005 * prominence));
                heat = 0.28 + 0.65 * prominence;
            }
            rows[i][j] = cage.vertex(p, heat);
        }
        if i > 0 {
            cage.bridge(rows[i - 1], rows[i], i == 2 || i == 3);
        }
    }
    cage.cap(rows[0], w, false);
    let [_, a, b, c, top] = rows;
    let socket = [c[0], c[19], b[19], a[19], a[0], a[1], b[1], c[1]];
    cage.digit(socket, thumb, 0.014 * s, true);
    let mut web = top[0];
    for (i, joints) in fingers.into_iter().enumerate() {
        let q = i * 2;
        let next = if i == 3 {
            top[10]
        } else {
            let pos = (joints[0] + fingers[i + 1][0]) * 0.5;
            cage.vertex(pos.lerp((joints[1] + fingers[i + 1][1]) * 0.5, 0.23), 0.28)
        };
        let socket = [
            web,
            top[q + 1],
            top[q + 2],
            top[q + 3],
            next,
            top[17 - q],
            top[18 - q],
            top[19 - q],
        ];
        cage.digit(
            socket,
            joints,
            s * [0.0107, 0.011, 0.0102, 0.0091][i],
            false,
        );
        web = next;
    }
    cage.finish(rig.glove)
}

#[test]
fn palm_and_digits_share_one_closed_shell() {
    use std::collections::HashSet;
    for slot in [0, 1, 3] {
        for side in 0..2 {
            let mesh = build(&Rig::pose(slot, side, None));
            assert_eq!(mesh.contains_attribute(Mesh::ATTRIBUTE_COLOR), slot != 1);
            let mut edges = HashSet::new();
            let indices: Vec<_> = mesh.indices().unwrap().iter().collect();
            for f in indices.chunks_exact(3) {
                for i in 0..3 {
                    assert!(edges.insert((f[i], f[(i + 1) % 3])));
                }
            }
            assert!(edges.iter().all(|&(a, b)| edges.contains(&(b, a))));
            assert_eq!(
                mesh.count_vertices() + indices.len() / 3,
                edges.len() / 2 + 2
            );
        }
    }
}
