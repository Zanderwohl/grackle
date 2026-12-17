//! Lineup eyes in the portrait's forward (-Z) frame. Two curved shells pivot
//! about the same horizontal axis as the globe. Only transforms change per tick.
use super::heads::{Study, dimensions};
use crate::common::skeleton::rig::Bone;
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Piece {
    White,
    Iris,
    Pupil,
    Glint,
    Upper,
    Lower,
    Edge,
}

pub(super) const PIECES: [Piece; 7] = [
    Piece::White,
    Piece::Iris,
    Piece::Pupil,
    Piece::Glint,
    Piece::Upper,
    Piece::Lower,
    Piece::Edge,
];

#[derive(Clone, Copy)]
pub(super) struct Look {
    pub blink: bool,
    pub closure: f32,
    pub horizontal: f32,
    pub vertical: f32,
}
impl Default for Look {
    fn default() -> Self {
        Self {
            blink: true,
            closure: 0.,
            horizontal: 0.,
            vertical: 0.,
        }
    }
}

fn blink(seconds: f32, slot: usize) -> f32 {
    let t = seconds - [1.2, 2.6, 0.55, 3.35][slot];
    let open = if t < 0. {
        -t / 0.085
    } else {
        (t - 0.032) / 0.15
    };
    let u = open.clamp(0., 1.);
    1. - u * u * (3. - 2. * u)
}

fn angles(slot: usize, side: f32, pitch: f32, closed: f32) -> (f32, f32) {
    let (upper, lower) = [(0.22, 0.29), (0.42, 0.33), (0.28, 0.33), (0.34, 0.38)][slot];
    let raised = if side > 0. && slot < 2 { 0.07 } else { 0. };
    let seam = -0.15 + pitch * 0.25;
    let top = upper + raised + pitch * 0.6;
    let bottom = -lower + pitch * 0.32;
    (
        top + (seam - top) * closed,
        bottom + (seam - bottom) * closed,
    )
}

impl Piece {
    pub fn paint(self, slot: usize) -> usize {
        match self {
            Self::White => 10,
            Self::Iris => 11 + slot % 2,
            Self::Pupil | Self::Edge => 13,
            Self::Glint => 14,
            Self::Upper | Self::Lower => super::lineup::skin(slot),
        }
    }

    pub fn mesh(self) -> Mesh {
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        let (columns, rows) = match self {
            Self::Edge => (32, 2),
            Self::Glint => (16, 3),
            _ => (40, 20),
        };
        for row in 0..=rows {
            for column in 0..=columns {
                vertices.push(
                    self.point(column as f32 / columns as f32, row as f32 / rows as f32)
                        .to_array(),
                );
                if row > 0 && column > 0 {
                    let i = vertices.len() as u32 - 1;
                    let j = i - columns - 1;
                    indices.extend([j - 1, i - 1, i, j - 1, i, j]);
                }
            }
        }
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0., 0.]; vertices.len()])
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_NORMAL,
            vertices
                .iter()
                .map(|p| Vec3::from(*p).normalize().to_array())
                .collect::<Vec<_>>(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vertices)
        .with_inserted_indices(Indices::U32(indices))
    }

    fn point(self, u: f32, v: f32) -> Vec3 {
        match self {
            Self::Upper | Self::Lower | Self::Edge => {
                let lon = PI * (u - 0.5);
                let (lat, r) = match self {
                    Self::Upper => (v * 2.2, 1.06),
                    Self::Lower => ((v - 1.) * 2.2, 1.055),
                    _ => ((v - 0.5) * 0.072, 1.074),
                };
                Vec3::new(lon.sin(), lon.cos() * lat.sin(), -lon.cos() * lat.cos()) * r
            }
            _ => {
                let (angle, r) = match self {
                    Self::White => (PI, 1.),
                    Self::Iris => (0.435, 1.009),
                    Self::Pupil => (0.25, 1.017),
                    _ => (0.079, 1.025),
                };
                let (s, c) = (angle * v).sin_cos();
                let (y, x) = (-TAU * u).sin_cos();
                Vec3::new(x * s, y * s, -c) * r
            }
        }
    }

    pub fn local(
        self,
        slot: usize,
        side: f32,
        study: Study,
        bone: &Bone,
        look: Look,
        seconds: f32,
    ) -> Transform {
        let size = dimensions(slot, bone);
        let (center, width) = study.eye(slot, side);
        let pitch = look.vertical + [0.01, 0.115, 0., 0.][slot];
        let yaw = look.horizontal + [-0.13, 0.12, 0., 0.][slot] - side * 0.04;
        let closure = if look.blink {
            blink(seconds, slot)
        } else {
            look.closure
        };
        let (top, bottom) = angles(slot, side, pitch, closure);
        let turn = match self {
            Self::Upper | Self::Edge => Quat::from_rotation_x(top),
            Self::Lower => Quat::from_rotation_x(bottom),
            Self::White => Quat::IDENTITY,
            _ => {
                let gaze = Quat::from_rotation_y(-yaw) * Quat::from_rotation_x(pitch);
                if self == Self::Glint {
                    gaze * Quat::from_rotation_y(0.115) * Quat::from_rotation_x(0.105)
                } else {
                    gaze
                }
            }
        };
        let frame = Quat::from_rotation_y(PI);
        // Uniform scale keeps the iris concentric with the globe as gaze turns.
        let radius = (size.z * 0.093).min(size.x * width);
        Transform {
            translation: frame * (center * size),
            rotation: frame * turn,
            scale: Vec3::splat(radius),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lids_meet_without_crossing_at_every_pitch() {
        for slot in 0..4 {
            for side in [-1., 1.] {
                for pitch in [-0.26, 0., 0.375] {
                    for i in 0..=20 {
                        let (a, b) = angles(slot, side, pitch, i as f32 / 20.);
                        assert!(a + 1e-6 >= b);
                        if i == 20 {
                            assert!((a - b).abs() < 1e-6);
                        }
                    }
                }
            }
            assert_eq!(blink(0., slot), 0.);
            assert_eq!(blink(4., slot), 0.);
            assert_eq!(
                (0..400)
                    .filter(|i| blink(*i as f32 / 100., slot) == 1.)
                    .count(),
                4
            );
        }
    }
    #[test]
    fn eye_mesh_faces_are_outward() {
        for piece in PIECES {
            let mesh = piece.mesh();
            let Some(bevy::mesh::VertexAttributeValues::Float32x3(points)) =
                mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!()
            };
            let Indices::U32(indices) = mesh.indices().unwrap() else {
                panic!()
            };
            for face in indices.chunks_exact(3) {
                let [a, b, c] = [0, 1, 2].map(|i| Vec3::from(points[face[i] as usize]));
                assert!((b - a).cross(c - a).dot(a) >= -1e-6, "{piece:?}");
            }
        }
    }
}
