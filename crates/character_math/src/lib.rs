//! CPU deformation kernels shared by the character editor and live players.
use glam::{Quat, Vec3};
use std::f32::consts::TAU;

// Only triangles touching a moving vertex can change. Include all incident
// faces of their corners so normals along the stationary jaw stay smooth.
pub struct NormalPatch {
    indices: Vec<usize>,
    faces: Vec<([usize; 3], [usize; 3])>,
}

impl NormalPatch {
    pub fn new(count: usize, indices: &[u32], vertices: &[(usize, Vec3, f32)]) -> Self {
        let mut moving = vec![false; count];
        for &(i, _, _) in vertices {
            moving[i] = true;
        }
        let triangles = indices
            .chunks_exact(3)
            .map(|f| [f[0] as usize, f[1] as usize, f[2] as usize]);
        let mut local = vec![0; count];
        let mut indices = Vec::new();
        for face in triangles.clone().filter(|f| f.iter().any(|&i| moving[i])) {
            for i in face {
                if local[i] == 0 {
                    indices.push(i);
                    local[i] = indices.len();
                }
            }
        }
        // Slot zero receives contributions for corners outside the patch.
        let faces = triangles
            .filter_map(|face| {
                let slots = face.map(|i| local[i]);
                (slots != [0; 3]).then_some((face, slots))
            })
            .collect();
        Self { indices, faces }
    }
}

impl NormalPatch {
    pub fn scratch(&self) -> Vec<Vec3> {
        vec![Vec3::ZERO; self.indices.len() + 1]
    }
    pub fn deform(
        &self,
        vertices: &[(usize, Vec3, f32)],
        relative: Quat,
        stretch: Vec3,
        points: &mut [[f32; 3]],
        sums: &mut [Vec3],
    ) {
        for &(i, rest, weight) in vertices {
            points[i] = rest.lerp(relative * (rest * stretch), weight).to_array();
        }
        sums.fill(Vec3::ZERO);
        for &(face, slots) in &self.faces {
            let [a, b, c] = face.map(|i| Vec3::from(points[i]));
            let n = (b - a).cross(c - a);
            for slot in slots {
                sums[slot] += n;
            }
        }
    }
    pub fn write_normals(&self, sums: &[Vec3], normals: &mut [[f32; 3]]) {
        for (&i, sum) in self.indices.iter().zip(&sums[1..]) {
            normals[i] = sum.normalize_or_zero().to_array();
        }
    }
}
pub const STEPS: usize = 36;
pub const N: usize = 72;
#[derive(Clone, Copy, Default)]
struct Ring {
    y: f32,
    width: f32,
    front: f32,
    back: f32,
    bunch: f32,
}

/// A single fit shared by the skirt, lining, trim and plaid panels.
pub struct Skirt {
    grid: [[Vec3; N]; STEPS + 1],
    radial: [Vec3; N],
    trim: [Vec3; N],
    origin: Vec3,
    tilt: Quat,
    seat: f32,
}
impl Skirt {
    /// Clearance samples contain weighted squared lateral distance, height and relative depth.
    pub fn fit(
        origin: Vec3,
        tilt: Quat,
        r: [[f32; 4]; 6],
        ankle: [Vec3; 2],
        clearance: &[[f32; 3]],
        airborne: bool,
    ) -> Self {
        let stride = (ankle[0].z - ankle[1].z).abs();
        let bottom = (ankle[0].y.min(ankle[1].y) - 0.048).max(0.045) + 0.045 * stride;
        let height = (origin.y - bottom).max(0.25);
        let sway = ((ankle[0].y - ankle[1].y) * 3.5).clamp(-1., 1.);
        let mut rings = [Ring::default(); STEPS + 1];
        for j in 0..=STEPS {
            let t = j as f32 / STEPS as f32;
            let bunch = if airborne {
                ((t - 0.46) / 0.54).clamp(0., 1.)
            } else {
                0.
            };
            let y = origin.y - t * height + bunch * height * 0.215;

            let hip_mix = (t * 5.).min(1.);
            let flare = ((t - 0.2) / 0.8).max(0.);
            let w0 = r[4][1] * 0.5 + 0.02;
            let d0 = r[4][2] * 0.5 + 0.021;
            let w = w0 + (r[2][1] * 0.5 + 0.069 - w0) * hip_mix + 0.32 * flare - 0.19 * bunch;
            let d = d0 + (r[2][2] * 0.5 + 0.072 - d0) * hip_mix + 0.31 * flare - 0.14 * bunch;
            let mut front = d - 0.035 * hip_mix;
            let mut back = d + 0.061 * hip_mix;
            // Spread each leg's displacement over neighboring rows. Leave
            // the upper edge fitted, and let the lower fabric hang past a knee.
            let ease = 0.048 + t * 0.076 + bunch * 0.052;
            for &[lateral, py, z] in clearance {
                let gap = py - y;
                if gap.abs() <= 0.35 {
                    let allowance = ease + lateral / w - gap * gap * 3.8;
                    front = front.max(allowance - z);
                    back = back.max(allowance + z);
                }
            }
            let fit = (t * 10.).min(1.);
            rings[j] = Ring {
                y,
                width: w,
                bunch,
                front: d0 + (front - d0) * fit,
                back: d0 + (back - d0) * fit,
            };
            if j >= 2 {
                rings[j].front = rings[j].front.max(rings[j - 1].front - 0.007);
                rings[j].back = rings[j].back.max(rings[j - 1].back - 0.007);
            }
        }
        // Round out the cloth between the knees and the free hem.
        for _ in 0..9 {
            let previous = rings;
            for j in 1..STEPS {
                let [a, b, c] = [previous[j - 1], previous[j], previous[j + 1]];
                rings[j].front = (a.front + 2. * b.front + c.front) * 0.25;
                rings[j].back = (a.back + 2. * b.back + c.back) * 0.25;
            }
        }
        // Evaluate the shared folds once per angular sample. The lining,
        // petticoat and plaid all follow this same grid.
        let mut grid = [[Vec3::ZERO; N]; STEPS + 1];
        let mut radial = [Vec3::ZERO; N];
        let mut trim = [Vec3::ZERO; N];
        for i in 0..N {
            let angle = TAU * i as f32 / N as f32;
            let (s, c) = angle.sin_cos();
            radial[i] = Vec3::new(s, 0., c);
            let (sy, cr) = (18. * angle).sin_cos();
            trim[i] = radial[i] * (0.014 * cr) + Vec3::Y * (0.009 * sy);
            let gathers = 0.032 * (12. * angle).cos();
            let wave = (3. * angle + sway).sin();
            let ripple = (7. * angle).cos();
            let lift = 0.034 * wave + 0.021 * ripple + 0.036 * s * sway;
            for (j, r) in rings.iter().enumerate() {
                let t = j as f32 / STEPS as f32;
                let mut radius = gathers * t;
                if r.bunch > 0. {
                    let phase = TAU * 6.5 * t + 1.2 * wave + 0.6 * ripple;
                    radius += r.bunch * (0.035 * phase.sin() + 0.012 * (9. * angle + phase).cos());
                }
                grid[j][i] = Vec3::new(
                    s * (r.width + radius),
                    r.y + r.bunch * lift,
                    (r.back - r.front) * 0.5 + c * ((r.back + r.front) * 0.5 + radius),
                );
            }
        }

        Self {
            grid,
            radial,
            trim,
            origin,
            tilt,
            seat: r[4][3],
        }
    }
    pub fn write(
        &self,
        out: &mut [[f32; 3]],
        shell: Option<(usize, usize)>,
        inner: bool,
        coords: &[[f32; 3]],
    ) {
        let (grid, radial, trim, origin, tilt) =
            (&self.grid, &self.radial, &self.trim, self.origin, self.tilt);
        let anchor = |v: Vec3, t: f32| {
            if t >= 0.25 {
                return Vec3::new(origin.x + v.x, v.y, origin.z + v.z);
            }
            let local = v - Vec3::Y * origin.y;
            let anchored = tilt * (local - Vec3::Z * self.seat);
            origin + anchored.lerp(local, t * 4.)
        };
        if let Some((start, end)) = shell {
            // Each shell visits each ring twice, first outside then inside.
            let rows = (start..=end)
                .map(|j| (j, 0.))
                .chain((start..=end).rev().map(|j| (j, -0.004)));
            for (row, (j, offset)) in out.chunks_exact_mut(N).zip(rows) {
                let t = j as f32 / STEPS as f32;
                let inset = if inner { 0.016 + 0.023 * t } else { 0. };
                let ruffle = if inner {
                    ((t - 0.77) * 9.).clamp(0., 1.)
                } else {
                    0.
                };
                for i in 0..N {
                    let v = grid[j][i] + radial[i] * (offset - inset) + trim[i] * ruffle;
                    row[i] = anchor(v, t).to_array();
                }
            }
        } else {
            for (dst, &[a, t, lift]) in out.iter_mut().zip(coords) {
                let f = t * STEPS as f32;
                let k = (f as usize).min(STEPS - 1);
                let u = a * N as f32 / TAU;
                let i = u.floor() as usize % N;
                let next = (i + 1) % N;
                let sample = |j: usize| {
                    (grid[j][i] + radial[i] * lift)
                        .lerp(grid[j][next] + radial[next] * lift, u.fract())
                };
                *dst = anchor(sample(k).lerp(sample(k + 1), f - k as f32), t).to_array();
            }
        }
    }
}
