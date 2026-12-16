//! Temporary lineup studies. Dimensions are fractions of the head bone's
//! width, length and depth. Studies face body -Z with the neck at Y=0.
//! The humanoid head bone faces local +Z, so turn the mesh into bone space.
use crate::common::skeleton::{
    rig::Bone,
    volume::{self, capsule, join, rounded_box},
};
use bevy::prelude::*;

#[derive(Clone, Copy)]
struct Study {
    temple: f32,
    jaw: f32,
    corner: f32,
    chin: f32,
    nose: f32,
    brow: f32,
}

const STUDIES: [Study; 4] = [
    // Cowboy, society lady, businessman, performer.
    Study {
        temple: 0.39,
        jaw: 0.36,
        corner: 0.09,
        chin: 0.05,
        nose: 0.16,
        brow: 0.08,
    },
    Study {
        temple: 0.43,
        jaw: 0.27,
        corner: 0.19,
        chin: 0.01,
        nose: 0.09,
        brow: 0.035,
    },
    Study {
        temple: 0.36,
        jaw: 0.25,
        corner: 0.08,
        chin: 0.09,
        nose: 0.22,
        brow: 0.065,
    },
    Study {
        temple: 0.47,
        jaw: 0.51,
        corner: 0.11,
        chin: 0.12,
        nose: 0.11,
        brow: 0.085,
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
            0.068,
        );
        d = join(d, ear, 0.04);
        let brow = capsule(
            p,
            Vec3::new(0.065, 0.61, -0.396),
            Vec3::new(self.temple * 0.72, 0.65, -0.36),
            self.brow,
        );
        d = join(d, brow, 0.05);
        let socket = (p - Vec3::new(self.temple * 0.46, 0.485, -0.462)).length() - 0.128;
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

pub(super) fn generate(slot: usize, bone: &Bone) -> Mesh {
    let study = STUDIES[slot];
    let size = Vec3::new(bone.thickness.x, bone.length, bone.thickness.y);
    volume::mesh(
        36,
        size * Vec3::new(-0.66, -0.12, -0.78),
        size * Vec3::new(0.66, 1.12, 0.58),
        |p| study.field(p / size),
    )
    .rotated_by(Quat::from_rotation_y(std::f32::consts::PI))
}
