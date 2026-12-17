//! Nested open skirts. The waistband follows the pelvis and horizontal
//! sections clear the posed drawers. No simulation history is needed to scrub.
use super::costumes::{CHESTNUT, IVORY, LINEN, panel};
use super::*;
use crate::common::skeleton::PosedBone;
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
};

const STEPS: usize = 36;
const PETTICOAT: usize = STEPS - 4;
const TRIM: usize = PETTICOAT - 4;
const N: usize = 72;

// Shoes are rigid and independent of the body sliders. Cache the actual
// leather and heel corners once, then rotate them with each foot.
#[derive(Default)]
pub(super) struct Shoes(Vec<(usize, Vec3)>);
impl Shoes {
    pub fn from_outfit(rig: &Skeleton, outfit: &costumes::Outfit) -> Self {
        let mut corners = Vec::new();
        for (i, _, mesh) in &outfit.pieces {
            if !rig.bones()[*i].name.starts_with("foot.") {
                continue;
            }
            if let Some(VertexAttributeValues::Float32x3(points)) =
                mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            {
                for point in points {
                    let corner = (*i, Vec3::from(*point));
                    if !corners.contains(&corner) {
                        corners.push(corner);
                    }
                }
            }
        }
        Self(corners)
    }
    fn posed(&self, bones: &[PosedBone]) -> Vec<[f32; 3]> {
        self.0
            .iter()
            .map(|&(i, p)| (bones[i].head + bones[i].rotation * p).to_array())
            .collect()
    }
}

pub(super) struct Piece {
    pub inner: bool,
    pub color: usize,
    pub mesh: Handle<Mesh>,
    // Angle around the body, distance down the skirt, distance off the fabric.
    coords: Vec<[f32; 3]>,
}

fn piece(inner: bool, color: usize, mesh: Mesh, meshes: &mut Assets<Mesh>) -> Piece {
    let Some(VertexAttributeValues::Float32x3(coords)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        unreachable!()
    };
    Piece {
        inner,
        color,
        coords: coords.clone(),
        mesh: meshes.add(mesh),
    }
}

// Go down the outside and return up the lining. Join the two surfaces
// only along the narrow turned hem, leaving the entire bottom open.
fn shell(start: usize, end: usize) -> Mesh {
    let mut points = Vec::new();
    let mut indices = Vec::new();
    for (row, (j, offset)) in (start..=end)
        .map(|j| (j, 0.))
        .chain((start..=end).rev().map(|j| (j, -0.004)))
        .enumerate()
    {
        for i in 0..N {
            points.push([TAU * i as f32 / N as f32, j as f32 / STEPS as f32, offset]);
            if row > 0 {
                let a = ((row - 1) * N + i) as u32;
                let b = ((row - 1) * N + (i + 1) % N) as u32;
                let n = N as u32;
                indices.extend([a, a + n, b, b, a + n, b + n]);
            }
        }
    }
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0., 0.]; points.len()])
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points)
    .with_inserted_indices(Indices::U32(indices))
}

pub(super) fn build(meshes: &mut Assets<Mesh>) -> Vec<Piece> {
    let mut pieces = vec![
        piece(false, CHESTNUT, shell(0, STEPS), meshes),
        piece(true, IVORY, shell(0, TRIM), meshes),
        piece(true, LINEN, shell(TRIM, PETTICOAT), meshes),
    ];
    // Reuse the bodice checks. Map their flat coordinates to angles on
    // the same folds as the dress, including when a knee pushes forward.
    let rows: Vec<_> = (0..=STEPS)
        .rev()
        .step_by(2)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            [1. - t, 0.205 - 0.04 * t, -0.13 + 0.29 * t, 0.006, 0.]
        })
        .collect();
    for (color, mesh) in panel(&rows, 1) {
        let mut p = piece(false, color, mesh, meshes);
        for [x, y, _] in &mut p.coords {
            *x += PI;
            *y = 1. - *y;
        }
        pieces.push(p);
    }
    pieces
}

#[derive(Clone, Copy, Default)]
struct Ring {
    y: f32,
    width: f32,
    front: f32,
    back: f32,
    bunch: f32,
    sway: f32,
}

impl Ring {
    fn point(self, angle: f32, t: f32, offset: f32, inner: bool) -> Vec3 {
        let (s, c) = angle.sin_cos();
        let gathers = 0.032 * (12. * angle).cos();
        let ruffle = if inner {
            ((t - 0.77) * 9.).clamp(0., 1.)
        } else {
            0.
        };
        let inset = if inner { 0.016 + 0.023 * t } else { 0. };
        // Wind compresses the lower rows into uneven horizontal folds.
        // The two layers share the folds so the lining stays inside.
        let phase = TAU * 6.5 * t + 1.2 * (3. * angle + self.sway).sin() + 0.6 * (7. * angle).cos();
        let rim = self.bunch * (0.035 * phase.sin() + 0.012 * (9. * angle + phase).cos());
        let lift = self.bunch
            * (0.034 * (3. * angle + self.sway).sin()
                + 0.021 * (7. * angle).cos()
                + 0.036 * s * self.sway);
        let radius = offset - inset + gathers * t + ruffle * 0.014 * (18. * angle).cos() + rim;
        Vec3::new(
            s * (self.width + radius),
            self.y + lift + ruffle * 0.009 * (angle * 18.).sin(),
            (self.back - self.front) * 0.5 + c * ((self.back + self.front) * 0.5 + radius),
        )
    }
}

pub(super) fn pose(
    pieces: &[Piece],
    rig: &Skeleton,
    body: Body,
    bones: &[PosedBone],
    points: &[[f32; 3]],
    shoes: &Shoes,
    airborne: bool,
    meshes: &mut Assets<Mesh>,
) {
    let i = rig.index_of("pelvis").unwrap();
    let hip = &bones[i];
    let r = body.shape(1, rig, &rig.bones()[i]).unwrap().rings;
    let origin = hip.head.lerp(hip.tail, 0.93);
    let tilt = hip.rotation * rig.bones()[i].rest.inverse();
    let shoes = shoes.posed(bones);
    let ankle = ["shin.l", "shin.r"].map(|name| bones[rig.index_of(name).unwrap()].tail);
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
        for &[x, py, z] in points.iter().chain(&shoes) {
            let gap = (py - y).abs();
            if gap > 0.35 {
                continue;
            }
            let allowance = 0.048 + t * 0.076 + bunch * 0.052 + 0.64 * (x - origin.x).powi(2) / w
                - gap * gap * 3.8;
            front = front.max(origin.z - z + allowance);
            back = back.max(z - origin.z + allowance);
        }
        let fit = (t * 10.).min(1.);
        rings[j] = Ring {
            y,
            width: w,
            bunch,
            sway,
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
    for p in pieces {
        let mut mesh = meshes.get_mut(&p.mesh).unwrap();
        let Some(VertexAttributeValues::Float32x3(out)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        else {
            unreachable!()
        };
        for (dst, &[a, t, lift]) in out.iter_mut().zip(&p.coords) {
            let f = t * STEPS as f32;
            let k = (f as usize).min(STEPS - 1);
            // The insert follows the same angular facets as the underlying
            // cloth, including where folds are narrower than a check.
            let sample = |j: usize| {
                let at = |angle| rings[j].point(angle, j as f32 / STEPS as f32, lift, p.inner);
                if lift <= 0. {
                    return at(a);
                }
                let u = a * N as f32 / TAU;
                let step = TAU / N as f32;
                at(u.floor() * step).lerp(at((u.floor() + 1.) * step), u.fract())
            };
            let v = sample(k).lerp(sample(k + 1), f - k as f32);
            let local = v - Vec3::Y * origin.y;
            let anchored = tilt * (local - Vec3::Z * r[4][3]);
            *dst = (origin + anchored.lerp(local, (t * 4.).min(1.))).to_array();
        }
        mesh.compute_area_weighted_normals();
    }
}

#[test]
fn hems_stay_open_and_nested_in_motion() {
    let rig = lineup_rig(&ClassBuilds::shipped(), STAND_INS[1]);
    let body = Body::PRESETS[1];
    let mut meshes = Assets::<Mesh>::default();
    let mut drawers = skinning::fit(1, &rig, body, &mut meshes).unwrap();
    let pieces = build(&mut meshes);
    let shoes = Shoes::from_outfit(&rig, &costumes::Outfit::fit(1, &rig, body));
    for motion in [
        AnimationState::Idle,
        AnimationState::RunForward,
        AnimationState::Airborne,
        AnimationState::Crouch,
    ] {
        let frames = if motion == AnimationState::RunForward {
            32
        } else {
            8
        };
        for frame in 0..frames {
            let stride = frame as f32 / frames as f32;
            let inputs = PoseInputs {
                stride,
                seconds: stride * AIRBORNE_PERIOD,
                travel: Vec2::Y,
                speed: 6.,
                ..default()
            };
            let p = ducked_pose(&rig, motion, &inputs, &Transform::IDENTITY, None, None);
            let bones = rig.posed_bones(&p, &Transform::IDENTITY);
            drawers.pose(&bones, &mut meshes);
            pose(
                &pieces,
                &rig,
                body,
                &bones,
                drawers.leg_positions(),
                &shoes,
                motion == AnimationState::Airborne,
                &mut meshes,
            );
            let positions = |i: usize| {
                let mesh = meshes.get(&pieces[i].mesh).unwrap();
                let Some(VertexAttributeValues::Float32x3(v)) =
                    mesh.attribute(Mesh::ATTRIBUTE_POSITION)
                else {
                    panic!()
                };
                v
            };
            let outer = positions(0);
            if motion == AnimationState::RunForward {
                // At the height of each shoe corner and near the rear waist,
                // intersect the posed skirt with a horizontal plane. Test
                // against the resulting cross section by counting crossings.
                let top = outer[0][1];
                let bottom = outer[STEPS * N][1];
                for [x, y, z] in shoes.posed(&bones).into_iter().chain(
                    drawers.leg_positions().iter().copied().filter(|p| {
                        p[1] > top - 0.20 && p[2] > bones[rig.index_of("pelvis").unwrap()].head.z
                    }),
                ) {
                    if y < bottom || y > top - 0.015 {
                        continue;
                    }
                    let f = (top - y) / (top - bottom) * STEPS as f32;
                    let row = (f as usize).min(STEPS - 1);
                    let point = |k: usize| {
                        let i = row * N + k % N;
                        Vec3::from(outer[i]).lerp(Vec3::from(outer[i + N]), f - row as f32)
                    };
                    let mut inside = false;
                    for k in 0..N {
                        let (a, b) = (point(k), point(k + 1));
                        if (a.x > x) != (b.x > x) && a.z + (b.z - a.z) * (x - a.x) / (b.x - a.x) > z
                        {
                            inside = !inside;
                        }
                    }
                    assert!(inside, "stride {stride} at {x} {y} {z}");
                }
            }
            for (i, start, end) in [(0, 0, STEPS), (1, 0, TRIM), (2, TRIM, PETTICOAT)] {
                let points = positions(i);
                assert!(points.iter().flatten().all(|x| x.is_finite()));
                let hem = &points[(end - start) * N..(end - start + 1) * N];
                assert!(hem[0][2] - hem[N / 2][2] > 0.4);
                assert!(hem.iter().all(|p| p[1] > 0.));
                if i > 0 {
                    for row in start..=end {
                        for k in 0..N {
                            let offset = Vec3::from(outer[row * N + k])
                                - Vec3::from(points[(row - start) * N + k]);
                            let (s, c) = (TAU * k as f32 / N as f32).sin_cos();
                            assert!(offset.dot(Vec3::new(s, 0., c)) > 0.008);
                        }
                    }
                }
                let mesh = meshes.get(&pieces[i].mesh).unwrap();
                let Some(Indices::U32(indices)) = mesh.indices() else {
                    panic!()
                };
                // No triangle spans the opening.
                for tri in indices.chunks_exact(3) {
                    let a = tri[0] as usize % N;
                    let b = tri[2] as usize % N;
                    assert!(a.abs_diff(b) <= 1 || a.abs_diff(b) == N - 1);
                }
            }
        }
    }
}
