//! Temporary lineup studies. Dimensions are fractions of the head bone's
//! width, length and depth. Studies face body -Z with the neck at Y=0.
//! The humanoid head bone faces local +Z, so turn the mesh into bone space.
use crate::common::skeleton::{
    rig::Bone,
    volume::{self, capsule, join, rounded_box},
};
use bevy::prelude::*;

use super::studies::Parameters;

#[derive(Clone, Copy, PartialEq, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Study {
    temple: f32,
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
        temple: 0.39,
        jaw: 0.36,
        corner: 0.09,
        chin: 0.05,
        nose: 0.16,
        brow: 0.08,
        spacing: 0.46,
        ear: 0.068,
    },
    Study {
        temple: 0.43,
        jaw: 0.27,
        corner: 0.19,
        chin: 0.01,
        nose: 0.09,
        brow: 0.035,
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

pub(super) fn generate(study: Study, bone: &Bone, cells: usize) -> Mesh {
    let size = Vec3::new(bone.thickness.x, bone.length, bone.thickness.y);
    volume::mesh(
        cells,
        size * Vec3::new(-0.66, -0.12, -0.78),
        size * Vec3::new(0.66, 1.12, 0.58),
        |p| study.field(p / size),
    )
    .rotated_by(Quat::from_rotation_y(std::f32::consts::PI))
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
