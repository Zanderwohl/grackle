//! Nested open skirts. The waistband follows the pelvis and horizontal
//! sections clear the posed drawers. No simulation history is needed to scrub.
use super::costumes::{CHESTNUT, IVORY, LINEN, panel};
use super::*;
use crate::common::skeleton::PosedBone;
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
};

use character_math::{N, STEPS, Skirt};
const PETTICOAT: usize = STEPS - 4;
const TRIM: usize = PETTICOAT - 4;

// Shoes are rigid and independent of the body sliders. Cache the actual
// leather and heel corners once, then rotate them with each foot.
#[derive(Default, Clone)]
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
    fn posed(&self, bones: &[PosedBone]) -> impl Iterator<Item = [f32; 3]> {
        self.0
            .iter()
            .map(|&(i, p)| (bones[i].head + bones[i].rotation * p).to_array())
    }
}

// The live cast has fixed proportions. Only these bones can move the
// drawers or shoes, so a change of aim alone needs no new skirt meshes.
#[derive(Default, Clone)]
pub(super) struct Drape {
    last: Option<([(Vec3, Quat); 7], bool)>,
}

impl Drape {
    pub fn changed(&mut self, rig: &Skeleton, bones: &[PosedBone], airborne: bool) -> bool {
        let joints = [
            "pelvis", "thigh.l", "thigh.r", "shin.l", "shin.r", "foot.l", "foot.r",
        ]
        .map(|name| {
            rig.index_of(name)
                .map_or((Vec3::ZERO, Quat::IDENTITY), |i| {
                    (bones[i].head, bones[i].rotation)
                })
        });
        let key = (joints, airborne);
        self.last.replace(key) != Some(key)
    }
}

#[derive(Clone)]
pub(super) struct Piece {
    pub inner: bool,
    pub color: usize,
    pub mesh: Handle<Mesh>,
    // Angle around the body, distance down the skirt, distance off the fabric.
    shell: Option<(usize, usize)>,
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
        shell: None,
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
    let mut pieces: Vec<_> = [
        (false, CHESTNUT, 0, STEPS),
        (true, IVORY, 0, TRIM),
        (true, LINEN, TRIM, PETTICOAT),
    ]
    .into_iter()
    .map(|(inner, color, start, end)| Piece {
        inner,
        color,
        shell: Some((start, end)),
        coords: Vec::new(),
        mesh: meshes.add(shell(start, end)),
    })
    .collect();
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
    // Reuse squared lateral distances across all 37 ring fits.
    let mut clearance = Vec::with_capacity(shoes.0.len() + points.len());
    clearance.extend(shoes.posed(bones));
    clearance.extend_from_slice(points);
    for p in &mut clearance {
        let x = p[0] - origin.x;
        p[0] = 0.64 * x * x;
        p[2] -= origin.z;
    }
    let ankle = ["shin.l", "shin.r"].map(|name| bones[rig.index_of(name).unwrap()].tail);
    let skirt = Skirt::fit(origin, tilt, r, ankle, &clearance, airborne);
    for p in pieces {
        let mut mesh = meshes.get_mut(&p.mesh).unwrap();
        let Some(VertexAttributeValues::Float32x3(out)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        else {
            unreachable!()
        };
        skirt.write(out, p.shell, p.inner, &p.coords);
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
                for [x, y, z] in
                    shoes
                        .posed(&bones)
                        .chain(drawers.leg_positions().iter().copied().filter(|p| {
                            p[1] > top - 0.20
                                && p[2] > bones[rig.index_of("pelvis").unwrap()].head.z
                        }))
                {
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

#[test]
#[ignore = "manual CPU timing for a full match"]
fn full_match_pose_cost() {
    use std::time::Instant;
    let builds = ClassBuilds::shipped();
    let mut meshes = Assets::<Mesh>::default();
    let mut actors = Vec::new();
    let mut vertices = 0;
    for slot in [0, 1, 3].into_iter().cycle().take(24) {
        let rig = lineup_rig(&builds, STAND_INS[slot]);
        let body = Body::PRESETS[slot];
        let skin = skinning::fit(slot, &rig, body, &mut meshes).unwrap();
        let (pieces, shoes) = if slot == 1 {
            (
                build(&mut meshes),
                Shoes::from_outfit(&rig, &costumes::Outfit::fit(slot, &rig, body)),
            )
        } else {
            (vec![], Shoes::default())
        };
        for h in skin
            .pieces
            .iter()
            .map(|(_, h)| h)
            .chain(pieces.iter().map(|p| &p.mesh))
        {
            vertices += meshes.get(h).unwrap().count_vertices();
        }
        actors.push((rig, skin, pieces, shoes));
    }
    let mut samples = vec![];
    for frame in 0..33 {
        let start = Instant::now();
        let mut costs = [0.; 3];
        for (i, (rig, skin, pieces, shoes)) in actors.iter_mut().enumerate() {
            let t = Instant::now();
            let stride = ((frame + i) % 32) as f32 / 32.;
            let inputs = PoseInputs {
                stride,
                seconds: stride * AIRBORNE_PERIOD,
                travel: Vec2::Y,
                speed: 6.,
                ..default()
            };
            let p = ducked_pose(
                rig,
                AnimationState::RunForward,
                &inputs,
                &Transform::IDENTITY,
                None,
                None,
            );
            let bones = rig.posed_bones(&p, &Transform::IDENTITY);
            costs[0] += t.elapsed().as_secs_f64();
            let t = Instant::now();
            assert!(skin.pose(&bones, &mut meshes));
            costs[1] += t.elapsed().as_secs_f64();
            if !pieces.is_empty() {
                let t = Instant::now();
                pose(
                    pieces,
                    rig,
                    Body::PRESETS[1],
                    &bones,
                    skin.leg_positions(),
                    shoes,
                    false,
                    &mut meshes,
                );
                costs[2] += t.elapsed().as_secs_f64();
            }
        }
        if frame > 0 {
            samples.push((start.elapsed(), costs));
        }
    }
    samples.sort_by_key(|v| v.0);
    let (total, parts) = samples[16];
    eprintln!(
        "24 runners {vertices} dynamic vertices median {total:?} pose/skin/skirt ms {:?}",
        parts.map(|s| s * 1000.)
    );
}

#[test]
fn the_skirt_ignores_arm_motion_but_tracks_feet_and_falling() {
    let rig = lineup_rig(&ClassBuilds::shipped(), STAND_INS[1]);
    let mut bones = rig.posed_bones(&Pose::rest(), &Transform::IDENTITY);
    let mut drape = Drape::default();
    assert!(drape.changed(&rig, &bones, false));
    bones[rig.index_of("forearm.l").unwrap()].rotation = Quat::from_rotation_x(0.7);
    assert!(!drape.changed(&rig, &bones, false));
    bones[rig.index_of("foot.l").unwrap()].rotation = Quat::from_rotation_x(0.7);
    assert!(drape.changed(&rig, &bones, false));
    assert!(drape.changed(&rig, &bones, true));
    assert!(!drape.changed(&rig, &bones, true));
}
