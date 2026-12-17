//! Temporary lineup studies. Dimensions are fractions of the head bone's
//! width, length and depth. Studies face body -Z with the neck at Y=0.
//! The humanoid head bone faces local +Z, so turn the mesh into bone space.
use crate::common::skeleton::{
    rig::Bone,
    volume::{self, capsule, join, rounded_box},
};
use bevy::prelude::*;
use std::f32::consts::PI;

use super::studies::Parameters;
mod cage;
mod contours;
use cage::Cage;
use character_math::NormalPatch;

#[derive(Clone, Copy, PartialEq, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Study {
    pub(super) temple: f32,
    jaw: f32,
    corner: f32,
    chin: f32,
    nose: f32,
    brow: f32,
    spacing: f32,
    ear: f32,
}

pub(super) const STUDIES: [Study; 4] = [
    // Cowboy, society lady, businessman, performer.
    Study {
        temple: 0.345,
        jaw: 0.296,
        corner: 0.09,
        chin: 0.137,
        nose: 0.202,
        brow: 0.062,
        spacing: 0.46,
        ear: 0.068,
    },
    Study {
        temple: 0.382,
        jaw: 0.298,
        corner: 0.19,
        chin: 0.046,
        nose: 0.129,
        brow: 0.039,
        spacing: 0.46,
        ear: 0.068,
    },
    Study {
        temple: 0.36,
        jaw: 0.25,
        corner: 0.08,
        chin: 0.09,
        nose: 0.22,
        brow: 0.065,
        spacing: 0.46,
        ear: 0.068,
    },
    Study {
        temple: 0.47,
        jaw: 0.51,
        corner: 0.11,
        chin: 0.12,
        nose: 0.11,
        brow: 0.085,
        spacing: 0.46,
        ear: 0.068,
    },
];

impl Study {
    fn socket(self, side: f32) -> Vec3 {
        let lift = if side > 0. { 0.038 } else { 0. };
        Vec3::new(self.temple * self.spacing, 0.513 + lift * 0.27, -0.409)
    }

    pub(super) fn eye(self, slot: usize, side: f32) -> (Vec3, f32) {
        let (y, width) = if slot < 2 {
            (self.socket(side).y, self.temple * 0.31)
        } else {
            (0.485, 0.121)
        };
        let x = self.temple * self.spacing;
        (Vec3::new(side * x, y, -0.332), width.min(x * 0.9))
    }

    fn field(self, mut p: Vec3) -> f32 {
        p.x = p.x.abs();
        let skull = rounded_box(
            p - Vec3::new(0., 0.62, 0.03),
            Vec3::new(self.temple, 0.38, 0.43),
            0.21,
        );
        let jaw = rounded_box(
            p - Vec3::new(0., 0.27, -self.chin),
            Vec3::new(self.jaw, 0.265, 0.37),
            self.corner,
        );
        let mut d = join(skull, jaw, 0.13);
        let ear = capsule(
            p,
            Vec3::new(self.temple, 0.51, 0.),
            Vec3::new(self.temple, 0.37, 0.02),
            self.ear,
        );
        d = join(d, ear, 0.04);
        let brow = capsule(
            p,
            Vec3::new(0.065, 0.61, -0.396),
            Vec3::new(self.temple * 0.72, 0.65, -0.36),
            self.brow,
        );
        d = join(d, brow, 0.05);
        let socket = (p - Vec3::new(self.temple * self.spacing, 0.485, -0.462)).length() - 0.128;
        d = -join(-d, socket, 0.038);
        let nose = capsule(
            p,
            Vec3::new(0., 0.57, -0.4),
            Vec3::new(0., 0.365, -0.37 - self.nose),
            0.075,
        );
        join(d, nose, 0.055)
    }
}

// Negative inside. Scaling by the shortest radius keeps blends local.
fn oval(p: Vec3, center: Vec3, radii: Vec3) -> f32 {
    (((p - center) / radii).length() - 1.) * radii.min_element()
}

impl Study {
    // Work in the face's frame before rotating into the head bone. Preserve signed
    // X at the brow and mouth so the expression can favor one side.
    fn portrait(self, p: Vec3, lady: bool) -> f32 {
        let x = p.x;
        let v = Vec3::new(x.abs(), p.y, p.z);
        let w = self.temple;
        let mut d = oval(v, Vec3::new(0., 0.65, 0.033), Vec3::new(w, 0.36, 0.407));
        let mask = rounded_box(
            v - Vec3::new(0., 0.54, -0.139),
            Vec3::new(w * 0.94, 0.32, 0.263),
            if lady { 0.208 } else { 0.145 },
        );
        d = join(d, mask, 0.094);

        // A long, forward-swept mandibular plane under the cowboy's cheekbones.
        // The lady has a short chin and the widest part of her face is higher.
        let low = if lady { 0.072 } else { -0.072 };
        let t = ((v.y - low) / (0.42 - low)).clamp(0., 1.);
        let half = (0.46 - low) * 0.5;
        let f = self.chin * 0.65 + 0.38;
        let under = (-v.z - 0.27).min(0.);
        let jaw = rounded_box(
            v + Vec3::Y * under * if lady { 0.43 } else { 0.68 }
                - Vec3::new(0., low + half, -f + 0.285 + 0.055 * t),
            Vec3::new(self.jaw * (0.64 + 0.4 * t), half, 0.285),
            self.corner.min(self.jaw * 0.59).min(half),
        );
        d = join(d, jaw, 0.075);
        let chin = rounded_box(
            v - Vec3::new(0., low + 0.089, -f + 0.088),
            Vec3::new(self.jaw * 0.55, 0.096, 0.113),
            if lady { 0.093 } else { 0.056 },
        );
        d = join(d, chin, 0.063);
        let cheek = oval(
            v,
            Vec3::new(w * 0.56, if lady { 0.39 } else { 0.421 }, -0.279),
            if lady {
                Vec3::new(0.151, 0.129, 0.152)
            } else {
                Vec3::new(0.124, 0.093, 0.144)
            },
        );
        d = join(d, cheek, 0.055);

        let ear = oval(
            v,
            Vec3::new(w * 0.96, 0.458, 0.003),
            self.ear * Vec3::new(1.22, 1.74, 0.85),
        );
        d = join(d, ear, 0.042);
        let hollow = oval(
            v,
            Vec3::new(w * 0.96 + self.ear * 0.55, 0.47, -self.ear * 0.74),
            self.ear * Vec3::new(0.61, 1.02, 0.45),
        );
        d = -join(-d, hollow, 0.014);

        let lift = if x > 0. { 0.038 } else { 0. };
        let eye = w * self.spacing;
        let arch = if lady { 0.644 } else { 0.61 };
        let ridge = capsule(
            v,
            Vec3::new(0.052, 0.582, -0.39),
            Vec3::new(eye, arch + lift, -0.37),
            self.brow,
        );
        let tail = capsule(
            v,
            Vec3::new(eye, arch + lift, -0.37),
            Vec3::new(w * 0.81, 0.587 + lift, -0.305),
            self.brow * 0.84,
        );
        d = join(d, join(ridge, tail, 0.019), 0.035);
        let socket = oval(
            v,
            self.socket(x),
            Vec3::new(w * 0.295, if lady { 0.067 } else { 0.057 }, 0.086),
        );
        d = -join(-d, socket, 0.024);

        let tip = Vec3::new(0., if lady { 0.402 } else { 0.354 }, -0.355 - self.nose);
        let r = if lady { 0.048 } else { 0.057 };
        let bridge = capsule(v, Vec3::new(0., 0.575, -0.391), tip, r);
        d = join(d, bridge, 0.043);
        d = join(
            d,
            capsule(v, tip, Vec3::new(0.065, tip.y - 0.016, -0.423), r * 0.87),
            0.024,
        );

        // A closed smile with a raised corner. Carve across the front only.
        let width = if lady { 0.155 } else { 0.166 };
        let u = (x / width).clamp(-1., 1.);
        let y = if lady {
            0.265 + 0.028 * u * u
        } else {
            0.214 + 0.012 * u * u + 0.024 * u
        };
        let dy = v.y - y;
        let lip = oval(
            Vec3::new(x, dy, p.z),
            Vec3::new(0., 0., -f + 0.03),
            Vec3::new(width * 1.12, if lady { 0.063 } else { 0.052 }, 0.058),
        );
        d = join(d, lip, 0.044);
        let fade = (1. - (v.x / width).powi(6)).clamp(0., 1.) * ((-p.z - 0.22) * 8.).clamp(0., 1.);
        d + fade * 0.032 * (-(dy / 0.023).powi(2)).exp()
    }

    fn hair(self, p: Vec3, lady: bool) -> f32 {
        let w = self.temple;
        let v = Vec3::new(p.x.abs(), p.y, p.z);
        let mut d = oval(
            v,
            Vec3::new(0., 0.77, 0.105),
            Vec3::new(w + 0.029, 0.307, 0.405),
        );
        d = join(
            d,
            oval(
                v,
                Vec3::new(0., 0.59, 0.247),
                Vec3::new(w * 0.94, 0.32, 0.233),
            ),
            0.059,
        );
        if lady {
            let roll = oval(
                v,
                Vec3::new(w * 0.92, 0.72 + p.x * 0.096, 0.008),
                Vec3::new(0.183, 0.199, 0.327),
            );
            d = join(d, roll, 0.036);
            d = join(
                d,
                oval(
                    v,
                    Vec3::new(w * 0.94, 0.643 + p.x * 0.07, 0.11),
                    Vec3::new(0.173, 0.137, 0.206),
                ),
                0.023,
            );
            d = join(
                d,
                oval(
                    v,
                    Vec3::new(w * 0.8, 0.83 + p.x * 0.086, -0.173),
                    Vec3::new(0.197, 0.156, 0.211),
                ),
                0.022,
            );
            d = join(
                d,
                oval(
                    p,
                    Vec3::new(-0.144, 0.924, -0.15),
                    Vec3::new(0.331, 0.198, 0.26),
                ),
                0.051,
            );
            d = join(
                d,
                oval(
                    p,
                    Vec3::new(0.208, 0.9, -0.184),
                    Vec3::new(0.238, 0.154, 0.227),
                ),
                0.025,
            );
            join(
                d,
                oval(p, Vec3::new(0., 0.49, 0.496), Vec3::new(0.313, 0.263, 0.26)),
                0.061,
            )
        } else {
            d = join(
                d,
                capsule(
                    v,
                    Vec3::new(w * 0.89, 0.764, -0.095),
                    Vec3::new(w * 0.96, 0.539, -0.123),
                    0.052,
                ),
                0.05,
            );
            let wave = oval(
                p,
                Vec3::new(0.085, 0.956, -0.2),
                Vec3::new(0.302, 0.183, 0.245),
            );
            d = join(d, wave, 0.055);
            join(
                d,
                capsule(
                    p,
                    Vec3::new(-0.05, 0.941, -0.349),
                    Vec3::new(-0.184, 0.815, -0.368),
                    0.066,
                ),
                0.027,
            )
        }
    }
}

pub(super) fn dimensions(slot: usize, bone: &Bone) -> Vec3 {
    let size = Vec3::new(bone.thickness.x, bone.length, bone.thickness.y);
    match slot {
        0 => size * Vec3::new(0.93, 1., 0.89),
        1 => size * Vec3::new(0.9, 1., 0.88),
        _ => size,
    }
}

/// Fraction of the head bone at which the lineup applies the prop's fit.
pub(super) const COWBOY_SEAT: f32 = 0.872;

pub(super) fn hair(slot: usize, study: Study, bone: &Bone, tucked: bool) -> Mesh {
    let size = dimensions(slot, bone);
    let mut mesh = volume::mesh(
        32,
        size * Vec3::new(-0.8, 0.13, -0.6),
        size * Vec3::new(0.8, 1.24, 0.84),
        |p| study.hair(p / size, slot == 1),
    )
    .rotated_by(Quat::from_rotation_y(std::f32::consts::PI));
    if tucked {
        // Compress only the top of the hair into the brim. Preserve the
        // sideburns and the tip of the forelock below it.
        let start = (COWBOY_SEAT - 0.042) * size.y;
        let depth = 0.08 * size.y;
        if let Some(bevy::mesh::VertexAttributeValues::Float32x3(points)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        {
            for p in points {
                let h = p[1] - start;
                if h > 0. {
                    p[1] = start + h / (1. + h / depth);
                }
            }
            mesh.compute_normals();
        }
    }
    mesh
}

pub(super) fn generate(slot: usize, study: Study, bone: &Bone, cells: usize) -> Mesh {
    let size = dimensions(slot, bone);
    volume::mesh(
        cells,
        size * Vec3::new(-0.66, -0.12, -0.78),
        size * Vec3::new(0.66, 1.12, 0.58),
        |p| {
            if slot < 2 {
                study.portrait(p / size, slot == 1)
            } else {
                study.field(p / size)
            }
        },
    )
    .rotated_by(Quat::from_rotation_y(std::f32::consts::PI))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sockets_are_open_and_the_two_chins_have_different_profiles() {
        for (slot, study) in STUDIES[..2].iter().enumerate() {
            let lady = slot == 1;
            for side in [-1., 1.] {
                let eye = Vec3::new(side * study.temple * study.spacing, 0.515, -0.4);
                assert!(study.portrait(eye, lady) > 0.);
                assert!(study.portrait(eye + Vec3::Z * 0.13, lady) < 0.);
            }
            assert_eq!(study.portrait(Vec3::new(0., 0., -0.4), lady) < 0., !lady);
        }
    }
}

impl Parameters for Study {
    const PRESETS: [Self; 4] = STUDIES;
    const FOLDER: &'static str = "heads";
    fn fields(&mut self) -> [(&'static str, &mut f32, std::ops::RangeInclusive<f32>); 8] {
        [
            ("temple", &mut self.temple, 0.31..=0.51),
            ("jaw", &mut self.jaw, 0.22..=0.55),
            ("corner", &mut self.corner, 0.03..=0.21),
            ("chin", &mut self.chin, -0.04..=0.16),
            ("nose", &mut self.nose, 0.06..=0.26),
            ("brow", &mut self.brow, 0.025..=0.11),
            ("spacing", &mut self.spacing, 0.38..=0.56),
            ("ear", &mut self.ear, 0.04..=0.095),
        ]
    }
}
impl Study {
    // Follow the front of the sculpt rather than assuming a flat forehead.
    // Both brow ribbons are sampled again when the head parameters change.
    fn brow_strip(self, slot: usize, cage: Option<&Cage>) -> (Vec<[f32; 3]>, Vec<u32>) {
        let projection = cage.map(cage::Projection::new);
        let mut points = Vec::new();
        let mut indices = Vec::new();
        for side in [-1., 1.] {
            let (center, width) = self.eye(slot, side);
            for i in 0..=24 {
                let t = i as f32 / 24.;
                let x = center.x + side * width * (2.24 * t - 0.95);
                let curve = (PI * t).sin();
                let y = center.y
                    + match slot {
                        0 => 0.077 + 0.046 * t + 0.023 * curve,
                        1 => 0.103 + 0.016 * t + 0.046 * curve,
                        2 => 0.089 + 0.05 * t + 0.021 * curve,
                        _ => 0.123 + 0.029 * curve,
                    }
                    + if side > 0. { 0.032 * curve } else { 0. };
                let half = self.brow * 0.34 * (1. - t * 0.9) * (0.65 + 0.55 * curve);
                for offset in [-half, 0., half] {
                    let mut p = Vec3::new(x, y + offset, 0.);
                    if let Some(surface) = &projection {
                        p.z = surface.front(p).unwrap_or(-0.35);
                    } else {
                        let mut front = -0.65;
                        let mut back = -0.12;
                        for _ in 0..11 {
                            p.z = (front + back) * 0.5;
                            let d = if slot < 2 {
                                self.portrait(p, slot == 1)
                            } else {
                                self.field(p)
                            };
                            if d > 0. {
                                front = p.z;
                            } else {
                                back = p.z;
                            }
                        }
                    }
                    p.z -= if offset == 0. { 0.014 } else { 0.004 };
                    points.push(p.to_array());
                    if i > 0 && offset != -half {
                        let j = points.len() as u32 - 1;
                        let mut quad = [j - 4, j - 3, j, j - 4, j, j - 1];
                        if side < 0. {
                            quad.reverse();
                        }
                        indices.extend(quad);
                    }
                }
            }
        }
        (points, indices)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Geometry {
    Volume(usize),
    Subdivision(usize),
    Detached(usize),
}

/// Rest positions in the head's local frame, with the neck bone's share
/// of each vertex. Only the lower portion of the mesh needs to move.
#[derive(Clone)]
pub(super) struct Neck {
    vertices: Vec<(usize, Vec3, f32)>,
    patch: std::sync::Arc<NormalPatch>,
    sums: Vec<Vec3>,
    height: f32,
    last: Option<(Quat, f32)>,
}

impl Neck {
    pub(super) fn pose(
        &mut self,
        meshes: &mut Assets<Mesh>,
        handle: &Handle<Mesh>,
        relative: Quat,
        scale: f32,
        length: f32,
    ) {
        if self
            .last
            .is_some_and(|(r, s)| s == scale && r.abs_diff_eq(relative, 0.00001))
        {
            return;
        }
        self.last = Some((relative, scale));
        let mut mesh = meshes.get_mut(handle).unwrap();
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(points)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        else {
            unreachable!()
        };
        // The shoulder end stays a fixed distance below the joint, even
        // when the portrait slider changes the size of the head.
        let stretch = Vec3::new(1., length / (0.5 * self.height), 1.) / scale;
        self.patch
            .deform(&self.vertices, relative, stretch, points, &mut self.sums);
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(normals)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_NORMAL)
        else {
            unreachable!()
        };
        self.patch.write_normals(&self.sums, normals);
    }
}

pub(super) fn build(
    slot: usize,
    study: Study,
    bone: &Bone,
    geometry: Geometry,
) -> (Mesh, Mesh, Option<(Neck, f32)>) {
    match geometry {
        Geometry::Volume(cells) => (
            generate(slot, study, bone, cells),
            brows(slot, study, bone, None),
            None,
        ),
        Geometry::Subdivision(levels) | Geometry::Detached(levels) => {
            let cage = Cage::build(
                slot,
                study,
                levels,
                matches!(geometry, Geometry::Detached(_)),
            );
            let (face, neck, chin) = cage.mesh(dimensions(slot, bone), levels == 0);
            (
                face,
                brows(slot, study, bone, Some(&cage)),
                Some((neck, chin)),
            )
        }
    }
}

fn brows(slot: usize, study: Study, bone: &Bone, cage: Option<&Cage>) -> Mesh {
    use bevy::{
        asset::RenderAssetUsages,
        mesh::{Indices, PrimitiveTopology},
    };
    let size = dimensions(slot, bone);
    let (mut points, indices) = study.brow_strip(slot, cage);
    for p in &mut points {
        *p = (Vec3::from(*p) * size).to_array();
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0., 0.]; points.len()])
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points)
    .with_inserted_indices(Indices::U32(indices));
    mesh.compute_area_weighted_normals();
    mesh.rotated_by(Quat::from_rotation_y(PI))
}
