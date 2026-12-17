//! Per-bone silhouette studies. Sweep rounded cross sections in bone space so
//! changing a proportion never moves a joint or changes the character's height.
use super::studies::Parameters;
use crate::common::skeleton::rig::{Bone, Skeleton};
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};

#[derive(Clone, Copy, PartialEq, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Body {
    shoulders: f32,
    chest: f32,
    depth: f32,
    waist: f32,
    belly: f32,
    arms: f32,
    thighs: f32,
    calves: f32,
}

impl Parameters for Body {
    const FOLDER: &'static str = "bodies";
    const PRESETS: [Self; 4] = [
        Self {
            shoulders: 1.04,
            chest: 1.01,
            depth: 0.9,
            waist: 0.92,
            belly: 0.,
            arms: 0.89,
            thighs: 0.84,
            calves: 0.83,
        },
        Self {
            shoulders: 0.84,
            chest: 0.86,
            depth: 1.04,
            waist: 0.72,
            belly: 0.,
            arms: 0.8,
            thighs: 1.,
            calves: 0.9,
        },
        Self {
            shoulders: 0.91,
            chest: 0.93,
            depth: 1.08,
            waist: 1.24,
            belly: 0.34,
            arms: 0.91,
            thighs: 1.04,
            calves: 0.93,
        },
        Self {
            shoulders: 1.38,
            chest: 1.12,
            depth: 1.18,
            waist: 1.08,
            belly: 0.04,
            arms: 1.34,
            thighs: 1.18,
            calves: 1.07,
        },
    ];
    fn fields(&mut self) -> [super::studies::Field<'_>; 8] {
        [
            ("shoulders", &mut self.shoulders, 0.7..=1.6),
            ("chest", &mut self.chest, 0.75..=1.3),
            ("depth", &mut self.depth, 0.7..=1.5),
            ("waist", &mut self.waist, 0.65..=1.4),
            ("belly", &mut self.belly, 0.0..=0.55),
            ("arms", &mut self.arms, 0.7..=1.6),
            ("thighs", &mut self.thighs, 0.7..=1.5),
            ("calves", &mut self.calves, 0.7..=1.6),
        ]
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Shape {
    // Each row is (fraction along bone, full width, full depth, forward offset).
    pub(super) rings: [[f32; 4]; 6],
    power: f32,
    pelvis: bool,
}

impl Body {
    pub fn shape(self, slot: usize, rig: &Skeleton, b: &Bone) -> Option<Shape> {
        let w = b.thickness.x;
        let d = b.thickness.y;
        let kind = b.name.split('.').next()?;
        let torso = matches!(kind, "pelvis" | "chest");
        let mut rings = if torso {
            let hip = rig.bones()[rig.index_of("pelvis")?].thickness;
            let waist = hip.x * 0.89 * self.waist;
            let depth = hip.y * (0.9 * self.waist.sqrt() + self.belly);
            let front = hip.y * self.belly * 0.5;
            if kind == "pelvis" {
                [
                    [-0.1, w * 0.7, d * 0.65, 0.],
                    [0., w * 0.96, d * 0.96, 0.],
                    [0.3, w, d, 0.],
                    [0.66, (w + waist) * 0.5, (d + depth) * 0.53, front * 0.8],
                    [1., waist, depth, front],
                    [1.1, waist * 0.89, depth * 0.89, front],
                ]
            } else {
                let c = w * self.chest;
                let z = d * self.depth;
                [
                    [-0.1, waist * 0.89, depth * 0.89, front],
                    [0., waist, depth, front],
                    [
                        0.3,
                        waist * 0.55 + c * 0.45,
                        (depth + z) * 0.51,
                        front * 0.65,
                    ],
                    [0.64, c, z, z * 0.06],
                    [0.91, c * 0.98, z * 0.88, 0.],
                    [1.05, c * 0.52, z * 0.56, 0.],
                ]
            }
        } else {
            let (cap, peak, end, at) = match kind {
                "upper_arm" => (self.shoulders, self.arms, 0.8, 0.54),
                "forearm" => (0.94, self.arms, 0.69, 0.33),
                "thigh" => (1., self.thighs, 0.72, 0.36),
                "shin" => (0.88, self.calves, 0.6, 0.37),
                _ => return None,
            };
            [
                (-0.12, cap * 0.48),
                (0., cap),
                (at * 0.5, (cap + peak) * 0.53),
                (at, peak),
                (0.93, end),
                (1.08, end * 0.64),
            ]
            .map(|(y, m)| [y, w * m, d * m, 0.])
        };
        // Work from the painted figures, without using the lady's skirt or the
        // cowboy's jacket as anatomy. Keep both waist rings identical.
        if slot < 2 {
            let lady = slot == 1;
            match kind {
                "pelvis" => {
                    let span = if lady { 1.13 } else { 0.89 };
                    for ring in &mut rings[..3] {
                        ring[1] *= span;
                    }
                    rings[2][0] = if lady { 0.23 } else { 0.34 };
                    rings[2][3] = -d * 0.055;
                    rings[3][1] =
                        rings[4][1] + (rings[2][1] - rings[4][1]) * if lady { 0.31 } else { 0.54 };
                    rings[3][2] *= 0.93;
                }
                "chest" => {
                    rings[2][1] *= if lady { 0.93 } else { 1. };
                    rings[3][0] = if lady { 0.54 } else { 0.69 };
                    rings[3][3] = d * if lady { 0.135 } else { 0.055 };
                    rings[4][1] *= if lady { 0.94 } else { 1.04 };
                    rings[4][2] *= 0.91;
                    rings[5][1] *= 0.85;
                }
                "forearm" | "shin" | "thigh" | "upper_arm" => {
                    let shift = match kind {
                        "shin" => -0.095,
                        "thigh" => 0.062,
                        "upper_arm" => 0.05,
                        _ => 0.032,
                    };
                    rings[2][3] = shift * d * 0.55;
                    rings[3][3] = shift * d;
                    rings[3][2] *= 1.07;
                    rings[4][1] *= if lady { 0.83 } else { 0.91 };
                    rings[4][2] *= 0.93;
                }
                _ => {}
            }
        }
        if slot == 3 {
            // Carry the taper through the elbow and knee instead of swelling
            // independently on both sides of each hinge.
            let widths = match kind {
                "upper_arm" => Some([
                    0.62 * self.shoulders,
                    0.91 * self.shoulders,
                    self.shoulders,
                    self.arms,
                    0.88 * self.arms,
                    0.74 * self.arms,
                ]),
                "forearm" => Some([
                    0.88 * self.arms,
                    self.arms,
                    0.99 * self.arms,
                    0.94 * self.arms,
                    0.69 * self.arms,
                    0.62 * self.arms,
                ]),
                "thigh" => Some([
                    0.6,
                    0.98,
                    self.thighs,
                    self.thighs,
                    0.87 * self.thighs,
                    0.76 * self.thighs,
                ]),
                "shin" => Some([
                    0.98 * self.calves,
                    1.15 * self.calves,
                    1.15 * self.calves,
                    1.12 * self.calves,
                    0.94 * self.calves,
                    0.88 * self.calves,
                ]),
                _ => None,
            };
            if let Some(widths) = widths {
                for (ring, m) in rings.iter_mut().zip(widths) {
                    ring[1] = w * m;
                    ring[2] = d * m;
                }
            }
            if kind == "pelvis" {
                rings[0][1] = w * 0.97;
                rings[0][2] = d * 0.9;
                rings[2][1] = w * 0.98;
                rings[3][1] = 0.5 * (rings[2][1] + rings[4][1]);
                rings[5][1] = rings[4][1];
            } else if kind == "chest" {
                rings[0][1] = rings[1][1];
                rings[2][1] = rings[1][1] * 0.75 + rings[3][1] * 0.25;
            }
        }
        if kind == "pelvis" {
            // Match the outside of the thighs at the hip instead of tapering
            // to a narrow flat base above them.
            if slot == 0 {
                rings[2][1] *= 1.085;
            }
            let hip = rings[2][1];
            rings[0] = [-0.27, hip * 0.97, d * 0.79, -0.025 * d];
            rings[1] = [0., hip * 1.02, d, 0.];
        }
        if kind == "thigh" {
            // The round of the thigh meets the seat at the fold.
            let rear = if slot == 3 {
                [0., 0.06, 0.07, 0.045]
            } else {
                [0., 0.12, 0.15, 0.08]
            };
            for (row, extra) in rings.iter_mut().zip(rear) {
                row[2] += d * extra;
                row[3] -= 0.5 * d * extra;
            }
        }
        if kind == "upper_arm" && matches!(slot, 0 | 3) {
            let peak = rings[2];
            for (ring, (t, m)) in rings
                .iter_mut()
                .zip([(-0.26, 0.48), (-0.12, 0.89), (0.12, 1.)])
            {
                *ring = [t, peak[1] * m, peak[2] * m, 0.];
            }
        }
        Some(Shape {
            rings,
            pelvis: kind == "pelvis",
            power: if torso {
                match slot {
                    0 => 0.74,
                    1 => 0.94,
                    _ => 0.68,
                }
            } else {
                0.92
            },
        })
    }
}

// One broad arc across the back, with less projection on deeper builds.
// Ease the lower edge into the thigh and return to the belt at t=0.31.
pub(super) fn seat(t: f32, back: f32, depth: f32) -> f32 {
    let u = ((t + 0.035) / 0.345).clamp(-1., 1.);
    let arc = (1. - u * u).powi(2);
    let lower = (-t / 0.27).clamp(0., 1.);
    let radius = depth / (1. - 0.21 * lower);
    let lift = (radius * 0.088).min(0.021) * arc;
    let rounding = radius * 0.08 * lower * (1. - lower);
    back.max(0.) * (lift + rounding)
}

impl Shape {
    pub fn mesh(self, length: f32) -> Mesh {
        let n: u32 = if self.pelvis { 48 } else { 20 };
        let mut points = Vec::new();
        let mut indices = Vec::new();
        let mut rows = self.rings.to_vec();
        if self.pelvis {
            for j in [1, 0] {
                let (a, b) = (Vec4::from(rows[j]), Vec4::from(rows[j + 1]));
                rows.splice(
                    j + 1..j + 1,
                    (1..5).map(|k| a.lerp(b, k as f32 / 5.).to_array()),
                );
            }
        }
        for (row, [t, w, d, z]) in rows.iter().copied().enumerate() {
            for i in 0..n {
                let angle = std::f32::consts::TAU * i as f32 / n as f32;
                let curve = |x: f32| x.signum() * x.abs().powf(self.power);
                let rear = if self.pelvis {
                    seat(t, -angle.sin(), d)
                } else {
                    0.
                };
                points.push([
                    0.5 * w * curve(angle.cos()),
                    t * length,
                    z + 0.5 * d * curve(angle.sin()) - rear,
                ]);
                let a = row as u32 * n + i;
                let b = row as u32 * n + (i + 1) % n;
                if row > 0 {
                    indices.extend([a - n, a, b, b, b - n, a - n]);
                }
            }
        }
        let last = (rows.len() as u32 - 1) * n;
        for i in 1..n - 1 {
            indices.extend([0, i, i + 1, last, last + i + 1, last + i]);
        }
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
    use super::*;
    use crate::common::class::{Class, ClassBuilds};
    #[test]
    fn waist_matches_across_the_joint_and_sections_are_closed() {
        let rig = ClassBuilds::shipped().rig_for(Class::Heavy);
        for (slot, mut study) in Body::PRESETS.into_iter().enumerate() {
            assert_eq!(study.validate().unwrap(), study);
            assert_eq!(
                toml::from_str::<Body>(&toml::to_string(&study).unwrap()).unwrap(),
                study
            );
            for high in [true, false] {
                for (_, v, range) in study.fields() {
                    *v = if high { *range.end() } else { *range.start() };
                }
                let shape = |name| {
                    study
                        .shape(slot, &rig, &rig.bones()[rig.index_of(name).unwrap()])
                        .unwrap()
                };
                assert_eq!(shape("chest").rings[1][1..], shape("pelvis").rings[4][1..]);
                for bone in rig.bones() {
                    let Some(section) = study.shape(slot, &rig, bone) else {
                        continue;
                    };
                    let mesh = section.mesh(bone.length);
                    let Some(bevy::mesh::VertexAttributeValues::Float32x3(points)) =
                        mesh.attribute(Mesh::ATTRIBUTE_POSITION)
                    else {
                        panic!()
                    };
                    let mut edges = std::collections::HashMap::new();
                    let Indices::U32(indices) = mesh.indices().unwrap() else {
                        panic!()
                    };
                    for f in indices.chunks_exact(3) {
                        let [a, b, c] = [0, 1, 2].map(|i| Vec3::from(points[f[i] as usize]));
                        assert!((b - a).cross(c - a).length_squared() > 0.);
                        for i in 0..3 {
                            let (u, v) = (f[i], f[(i + 1) % 3]);
                            *edges.entry((u, v)).or_insert(0) += 1;
                        }
                    }
                    for (&(u, v), &n) in &edges {
                        assert_eq!(n, 1);
                        assert_eq!(edges.get(&(v, u)), Some(&1));
                    }
                }
            }
        }
    }
}
