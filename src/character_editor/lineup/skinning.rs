//! CPU skinning for the lineup. Positions are in rig space, before the
//! studio turntable transform. The ink pass shares the indexed draw mesh.
use super::costumes::{DENIM, IVORY, KHAKI, RED, SOLE};
use super::*;
use crate::common::skeleton::PosedBone;
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
};

#[derive(Clone)]
struct Vertex {
    point: Vec3,
    joints: [usize; 2],
    weight: f32,
}

#[derive(Default)]
struct Pattern {
    vertices: Vec<Vertex>,
    legs_start: usize,
    indices: Vec<u32>,
    colors: Vec<usize>,
}
impl Pattern {
    fn paint(&mut self, color: usize) {
        self.colors.resize(self.indices.len() / 3, color);
    }

    fn push(&mut self, point: Vec3, joints: [usize; 2], weight: f32) -> u32 {
        let index = self.vertices.len() as u32;
        self.vertices.push(Vertex {
            point,
            joints,
            weight,
        });
        index
    }
    fn join(&mut self, a: &[u32], b: &[u32], reverse: bool) {
        assert_eq!(a.len(), b.len());
        let (a, b) = if reverse { (b, a) } else { (a, b) };
        for i in 0..a.len() {
            let j = (i + 1) % a.len();
            self.indices.extend([a[i], b[i], b[j], a[i], b[j], a[j]]);
        }
    }
    fn cap(&mut self, ring: &[u32], reverse: bool) {
        for i in 1..ring.len() - 1 {
            let (a, b) = if reverse { (i + 1, i) } else { (i, i + 1) };
            self.indices.extend([ring[0], ring[a], ring[b]]);
        }
    }
    fn mesh(&self) -> Mesh {
        let points: Vec<_> = self.vertices.iter().map(|v| v.point.to_array()).collect();
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0., 0.]; points.len()])
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points)
        .with_inserted_indices(Indices::U32(self.indices.clone()));
        mesh.compute_area_weighted_normals();
        mesh
    }
}

const BONES: [&str; 10] = [
    "pelvis",
    "thigh.l",
    "shin.l",
    "thigh.r",
    "shin.r",
    "chest",
    "upper_arm.l",
    "forearm.l",
    "upper_arm.r",
    "forearm.r",
];
pub(super) fn supports(rig: &Skeleton) -> bool {
    BONES.iter().all(|name| rig.index_of(name).is_some())
}

type Joints = [usize; BONES.len()];
type Palette = [Mat4; BONES.len()];

#[derive(Clone)]
pub(super) struct Skin {
    pub pieces: Vec<(usize, Handle<Mesh>)>,
    // Runs of adjacent cloth vertices used by each material, in draw order.
    runs: Vec<Vec<std::ops::Range<usize>>>,
    caps: Option<Caps>,
    // Compute smooth normals once across all material boundaries.
    cloth: Mesh,
    vertices: Vec<Vertex>,
    legs_start: usize,
    slot: usize,
    joints: Joints,
    inverse_bind: Palette,
    last: Option<Palette>,
}

// The intact pattern is closed. Cancel opposing edges across all material
// groups before splitting draws, so stripes and seams never become wounds.
#[derive(Clone)]
struct Caps {
    rings: Vec<Vec<u32>>,
    mesh: Handle<Mesh>,
}

impl Caps {
    fn build(pattern: &Pattern, meshes: &mut Assets<Mesh>) -> Option<Self> {
        let mut edges = std::collections::BTreeSet::new();
        for tri in pattern.indices.chunks_exact(3) {
            for i in 0..3 {
                let (a, b) = (tri[i], tri[(i + 1) % 3]);
                if !edges.remove(&(a, b)) {
                    edges.insert((b, a));
                }
            }
        }
        if edges.is_empty() {
            return None;
        }
        let mut rings = Vec::new();
        // Split loops that touch at a vertex instead of spanning both with
        // one fan. Each remaining vertex has equal in- and out-degree.
        while let Some(&(start, _)) = edges.first() {
            let mut path = vec![start];
            while let Some(&v) = path.last() {
                let Some(&edge) = edges.range((v, 0)..=(v, u32::MAX)).next() else {
                    break;
                };
                edges.remove(&edge);
                if let Some(i) = path.iter().position(|&p| p == edge.1) {
                    rings.push(path[i..].to_vec());
                    path.truncate(i + 1);
                } else {
                    path.push(edge.1);
                }
            }
        }
        let mut uv = Vec::new();
        let mut indices = Vec::new();
        for ring in &rings {
            let center = uv.len() as u32;
            uv.push([0.5, 0.5]);
            for i in 0..ring.len() {
                let (y, x) = (TAU * i as f32 / ring.len() as f32).sin_cos();
                uv.push([0.5 + x, 0.5 + y]);
                indices.extend([
                    center,
                    center + 1 + i as u32,
                    center + 1 + ((i + 1) % ring.len()) as u32,
                ]);
            }
        }
        let mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0f32; 3]; uv.len()])
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uv)
        .with_inserted_indices(Indices::U32(indices));
        Some(Self {
            rings,
            mesh: meshes.add(mesh),
        })
    }

    fn pose(&self, positions: &[[f32; 3]], meshes: &mut Assets<Mesh>) {
        let mut mesh = meshes.get_mut(&self.mesh).unwrap();
        let Some(VertexAttributeValues::Float32x3(out)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        else {
            unreachable!()
        };
        let mut cursor = 0;
        for ring in &self.rings {
            let mut center = Vec3::ZERO;
            for (i, &v) in ring.iter().enumerate() {
                let p = positions[v as usize];
                out[cursor + 1 + i] = p;
                center += Vec3::from(p);
            }
            out[cursor] = (center / ring.len() as f32).to_array();
            cursor += ring.len() + 1;
        }
        mesh.compute_area_weighted_normals();
    }
}

fn matrix(b: &PosedBone) -> Mat4 {
    Mat4::from_rotation_translation(b.rotation, b.head)
}

pub(super) fn fit(
    slot: usize,
    rig: &Skeleton,
    body: Body,
    meshes: &mut Assets<Mesh>,
) -> Option<Skin> {
    fit_piece(slot, rig, body, meshes, None)
}

pub(super) fn fit_piece(
    slot: usize,
    rig: &Skeleton,
    body: Body,
    meshes: &mut Assets<Mesh>,
    corpse: Option<&crate::game::ragdoll::Ragdoll>,
) -> Option<Skin> {
    let mut joints = [0; BONES.len()];
    for (j, name) in joints.iter_mut().zip(BONES) {
        *j = rig.index_of(name)?;
    }
    if corpse.is_some_and(|r| r.hat_only || !joints.iter().any(|&i| r.keeps(i))) {
        return None;
    }
    let rest = rig.posed_bones(&Pose::rest(), &Transform::IDENTITY);
    let mut pattern = cut(slot, rig, body, joints);
    // Assign each triangle once, using the largest total influence at its corners.
    // Removing a joint must also remove its pull on surviving seam vertices.
    if let Some(r) = corpse.filter(|r| r.bones_kept() < rig.bones().len()) {
        let kept = joints.map(|i| r.keeps(i));
        let mut indices = Vec::new();
        let mut colors = Vec::new();
        for (&color, tri) in pattern.colors.iter().zip(pattern.indices.chunks_exact(3)) {
            let mut scores = [0f32; BONES.len()];
            for &i in tri {
                let v = &pattern.vertices[i as usize];
                scores[v.joints[0]] += 1. - v.weight;
                scores[v.joints[1]] += v.weight;
            }
            let owner = (0..scores.len())
                .max_by(|&a, &b| scores[a].total_cmp(&scores[b]))
                .unwrap();
            if kept[owner] {
                indices.extend_from_slice(tri);
                colors.push(color);
            }
        }
        let fallback = kept.iter().position(|&k| k).unwrap_or(0);
        for v in &mut pattern.vertices {
            let [a, b] = v.joints;
            if !kept[a] || !kept[b] {
                v.joints = [if kept[a] {
                    a
                } else if kept[b] {
                    b
                } else {
                    fallback
                }; 2];
            }
        }
        pattern.indices = indices;
        pattern.colors = colors;
    }
    let caps = if corpse.is_some_and(|r| r.bones_kept() < rig.bones().len()) {
        Caps::build(&pattern, meshes)
    } else {
        None
    };
    let cloth = pattern.mesh();
    let mut groups = std::collections::BTreeMap::<usize, Vec<u32>>::new();
    assert_eq!(pattern.colors.len() * 3, pattern.indices.len());
    for (color, tri) in pattern.colors.iter().zip(pattern.indices.chunks_exact(3)) {
        groups.entry(*color).or_default().extend_from_slice(tri);
    }
    // Retain the shared topology for normals, but only upload vertices
    // referenced by each material. Adjacent rows are cheap to copy together.
    let mut pieces = Vec::new();
    let mut runs = Vec::new();
    for (color, mut indices) in groups {
        let mut map = vec![u32::MAX; pattern.vertices.len()];
        for &i in &indices {
            map[i as usize] = 0;
        }
        let mut count = 0;
        let mut spans: Vec<std::ops::Range<usize>> = Vec::new();
        for (i, dst) in map.iter_mut().enumerate() {
            if *dst == u32::MAX {
                continue;
            }
            *dst = count;
            count += 1;
            if let Some(last) = spans.last_mut()
                && last.end == i
            {
                last.end += 1;
            } else {
                spans.push(i..i + 1);
            }
        }
        for i in &mut indices {
            *i = map[*i as usize];
        }
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.; 2]; count as usize])
        .with_inserted_indices(Indices::U32(indices));
        for attr in [Mesh::ATTRIBUTE_POSITION, Mesh::ATTRIBUTE_NORMAL] {
            let src = cloth.attribute(attr).unwrap().as_float3().unwrap();
            let mut values = Vec::with_capacity(count as usize);
            for span in &spans {
                values.extend_from_slice(&src[span.clone()]);
            }
            mesh.insert_attribute(attr, values);
        }
        pieces.push((color, meshes.add(mesh)));
        runs.push(spans);
    }
    Some(Skin {
        runs,
        caps,
        pieces,
        cloth,
        slot,
        vertices: pattern.vertices,
        legs_start: pattern.legs_start,
        joints,
        inverse_bind: joints.map(|i| matrix(&rest[i]).inverse()),
        last: None,
    })
}

impl Skin {
    pub(super) fn instantiate(&self, source: &Assets<Mesh>, meshes: &mut Assets<Mesh>) -> Self {
        let mut skin = self.clone();
        for (_, h) in &mut skin.pieces {
            *h = meshes.add(source.get(&*h).unwrap().clone());
        }
        if let Some(cap) = &mut skin.caps {
            cap.mesh = meshes.add(source.get(&cap.mesh).unwrap().clone());
        }
        skin
    }

    pub fn cap_mesh(&self) -> Option<&Handle<Mesh>> {
        self.caps.as_ref().map(|c| &c.mesh)
    }

    pub fn refit(&mut self, rig: &Skeleton, body: Body) {
        let pattern = cut(self.slot, rig, body, self.joints);
        assert_eq!(pattern.vertices.len(), self.vertices.len());
        self.vertices = pattern.vertices;
        self.last = None;
    }
    pub fn leg_positions(&self) -> &[[f32; 3]] {
        let Some(VertexAttributeValues::Float32x3(p)) =
            self.cloth.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            unreachable!()
        };
        &p[self.legs_start..]
    }
    pub fn pose(&mut self, bones: &[PosedBone], meshes: &mut Assets<Mesh>) -> bool {
        let transforms: Palette =
            std::array::from_fn(|i| matrix(&bones[self.joints[i]]) * self.inverse_bind[i]);
        if self.last == Some(transforms) {
            return false;
        }
        self.last = Some(transforms);
        let Some(VertexAttributeValues::Float32x3(positions)) =
            self.cloth.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        else {
            unreachable!()
        };
        for (p, v) in positions.iter_mut().zip(&self.vertices) {
            let [a, b] = v.joints;
            let point = if a == b || v.weight == 0. {
                transforms[a].transform_point3(v.point)
            } else if v.weight == 1. {
                transforms[b].transform_point3(v.point)
            } else {
                transforms[a]
                    .transform_point3(v.point)
                    .lerp(transforms[b].transform_point3(v.point), v.weight)
            };
            *p = point.to_array();
        }
        if let Some(caps) = &self.caps {
            caps.pose(positions, meshes);
        }
        self.cloth.compute_area_weighted_normals();
        for ((_, handle), spans) in self.pieces.iter().zip(&self.runs) {
            let mut mesh = meshes.get_mut(handle).unwrap();
            for attr in [Mesh::ATTRIBUTE_POSITION, Mesh::ATTRIBUTE_NORMAL] {
                let Some(VertexAttributeValues::Float32x3(src)) = self.cloth.attribute(attr) else {
                    unreachable!()
                };
                let Some(VertexAttributeValues::Float32x3(dst)) = mesh.attribute_mut(attr) else {
                    unreachable!()
                };
                let mut rest = dst.as_mut_slice();
                for span in spans {
                    let (chunk, tail) = rest.split_at_mut(span.len());
                    chunk.copy_from_slice(&src[span.clone()]);
                    rest = tail;
                }
            }
        }
        true
    }
}

fn section(shape: Shape, t: f32) -> Vec4 {
    let r = shape.rings;
    let j = r.partition_point(|v| v[0] < t).clamp(1, r.len() - 1);
    let (a, b) = (Vec4::from(r[j - 1]), Vec4::from(r[j]));
    a.lerp(b, ((t - a.x) / (b.x - a.x)).clamp(0., 1.))
}

fn cut(slot: usize, rig: &Skeleton, body: Body, joints: Joints) -> Pattern {
    const HALF: usize = 12;
    const BRIDGE: usize = 6;
    let rest = rig.posed_bones(&Pose::rest(), &Transform::IDENTITY);
    let bone = |i: usize| rest[joints[i]];
    let shape = |i: usize| body.shape(slot, rig, &rig.bones()[joints[i]]).unwrap();
    // In rig space +Z points toward the back. Shape offsets are positive forward.
    let mut pattern = Pattern::default();
    let hip = bone(0);
    let pelvis = shape(0);
    let strong = slot == 3;
    let drawers = slot == 1;
    let hem = upper(&mut pattern, slot, rig, body, joints, &rest);
    let mut waist = if strong {
        hem
    } else {
        pattern.cap(&hem, true);
        pattern.paint(if drawers { costumes::CHESTNUT } else { DENIM });
        Vec::new()
    };
    // The skirt takes clearance from the drawers alone, never the sleeves.
    pattern.legs_start = pattern.vertices.len();
    let levels: &[f32] = if drawers {
        &[0.90, 0.58, 0.32, 0.1, 0., -0.1]
    } else if strong {
        &[0.81, 0.55, 0.31, 0.16, 0., -0.10]
    } else {
        &[0.65, 0.42, 0.24, 0.1, 0., -0.10]
    };
    for (index, &t) in levels.iter().enumerate() {
        let v = section(pelvis, t);
        let row: Vec<_> = (0..2 * HALF)
            .map(|k| {
                let (sin, cos) = (PI * k as f32 / HALF as f32).sin_cos();
                // Tuck the drawers inside the elliptical waistband.
                let tuck = if drawers {
                    ((t - 0.26) / 0.5).clamp(0., 1.)
                } else {
                    0.
                };
                let curve = |f: f32| f.signum() * f.abs().powf(0.77 + 0.23 * tuck);
                let ease = 0.022 - 0.044 * tuck;
                let rear = super::super::bodies::seat(t, cos, v.z);
                let p = hip.head
                    + Vec3::new(
                        (v.y + ease) * 0.5 * curve(sin),
                        hip.length * t,
                        -v.w + (v.z + ease) * 0.5 * curve(cos) + rear,
                    );
                let weight = ((0.24 - t) * 0.88).max(0.) * sin.abs();
                if strong && t > 0.55 {
                    pattern.push(p, [0, 5], 0.16)
                } else {
                    pattern.push(p, [0, if sin < 0. { 1 } else { 3 }], weight)
                }
            })
            .collect();
        if waist.is_empty() {
            pattern.cap(&row, false)
        } else {
            pattern.join(&waist, &row, false)
        }
        pattern.paint(if drawers {
            IVORY
        } else if strong {
            match index {
                0 => RED,
                1 => IVORY,
                2 => SOLE,
                _ => RED,
            }
        } else {
            KHAKI
        });
        waist = row;
    }
    // The two leg openings share the same crotch edges in opposite order.
    let front = pattern.vertices[waist[HALF] as usize].point;
    let back = pattern.vertices[waist[0] as usize].point;
    let bridge: Vec<_> = (1..BRIDGE)
        .map(|k| {
            let t = k as f32 / BRIDGE as f32;
            pattern.push(
                front.lerp(back, t) - Vec3::Y * (PI * t).sin() * 0.054,
                [0, 0],
                0.,
            )
        })
        .collect();
    for thigh in [1, 3] {
        let shin = thigh + 1;
        let left = thigh == 1;
        let side = if left { -1. } else { 1. };
        let mut prev: Vec<_> = (0..=HALF)
            .map(|i| waist[if left { (2 * HALF - i) % (2 * HALF) } else { i }])
            .chain(bridge.iter().copied())
            .collect();
        // Each row progresses from the back, around the outside, then
        // back up the inner leg. Blend across the hip and again at the knee.
        // Full cotton drawers gather into a band below the knee. A short
        // flounce overlaps dark stockings, which continue into the shoes.
        let rows: &[(usize, f32, f32, f32)] = if drawers {
            &[
                (thigh, 0.15, 0.068, 0.58),
                (thigh, 0.28, 0.103, 0.86),
                (thigh, 0.5, 0.16, 1.),
                (thigh, 0.79, 0.17, 1.),
                (thigh, 0.92, 0.115, 0.22),
                (thigh, 1., 0.10, 0.5),
                (shin, 0.09, 0.086, 0.82),
                (shin, 0.135, 0.025, 0.96),
                (shin, 0.19, 0.023, 1.),
                (shin, 0.25, 0.074, 1.),
                (shin, 0.26, 0.0, 1.),
                (shin, 0.48, 0., 1.),
                (shin, 0.83, 0., 1.),
                (shin, 1.035, 0., 1.),
            ]
        } else {
            &[
                (thigh, 0.15, 0.012, 0.58),
                (thigh, 0.28, 0.013, 0.86),
                (thigh, 0.43, 0.014, 1.),
                (thigh, 0.76, 0.021, 1.),
                (thigh, 0.9, 0.029, 0.16),
                (thigh, 1., 0.032, 0.5),
                (shin, 0.1, 0.035, 0.84),
                (shin, 0.24, 0.022, 1.),
                (shin, 0.465, 0.016, 1.),
            ]
        };
        for &(joint, t, ease, weight) in rows {
            let ease = if strong {
                if joint == thigh && t < 0.3 { 0.014 } else { 0. }
            } else {
                ease
            };
            let b = bone(joint);
            let v = section(shape(joint), t);
            let center = b.head.lerp(b.tail, t);
            let pair = if joint == thigh && t < 0.9 {
                [0, thigh]
            } else {
                [thigh, shin]
            };
            let row: Vec<_> = (0..HALF + BRIDGE)
                .map(|k| {
                    let angle = if k <= HALF {
                        PI * k as f32 / HALF as f32
                    } else {
                        PI + PI * (k - HALF) as f32 / BRIDGE as f32
                    };
                    let (sin, cos) = angle.sin_cos();
                    let folds = if drawers {
                        1. + 0.13 * (angle * 6.).cos()
                    } else {
                        1.
                    };
                    // Keep fullness on the outside of each leg.
                    let width = if drawers && sin < 0. {
                        ease * 0.12
                    } else {
                        ease * folds
                    };
                    let p = center
                        + Vec3::new(
                            side * sin * (v.y + width) * 0.5,
                            0.,
                            (v.z + ease * folds) * 0.5 * cos - v.w,
                        );
                    pattern.push(p, pair, weight)
                })
                .collect();
            pattern.join(&prev, &row, left);
            pattern.paint(if drawers {
                if joint == shin && t > 0.25 {
                    SOLE
                } else if joint == shin && t == 0.19 {
                    costumes::LINEN
                } else {
                    IVORY
                }
            } else if !strong {
                KHAKI
            } else if joint == thigh && t < 0.3 {
                RED
            } else {
                skin(3)
            });
            prev = row;
        }
        pattern.cap(&prev, !left);
        pattern.paint(if drawers {
            SOLE
        } else if strong {
            skin(3)
        } else {
            KHAKI
        });
    }
    pattern
}

// Build the chest from the neck down. Leave a window on each side;
// its perimeter is also the first loop of the sleeve.
fn upper(
    pattern: &mut Pattern,
    slot: usize,
    rig: &Skeleton,
    body: Body,
    joints: Joints,
    rest: &[PosedBone],
) -> Vec<u32> {
    let strong = slot == 3;
    let lady = slot == 1;
    let fabric = match slot {
        1 => costumes::CHESTNUT,
        3 => skin(3),
        _ => DENIM,
    };
    let bone = |i: usize| rest[joints[i]];
    let shape = |i: usize| body.shape(slot, rig, &rig.bones()[joints[i]]).unwrap();
    let chest = bone(5);
    let column_angle = |i: usize| TAU * (i as f32 + 0.5) / 24.;
    let strap = |i: usize| column_angle(i).sin().abs() > 0.37;
    let mut rows: Vec<Vec<u32>> = Vec::new();
    let levels = if lady {
        [1.07, 0.91, 0.75, 0.54, 0.39, 0.3, 0.]
    } else if strong {
        [1.14, 1., 0.8, 0.58, 0.36, 0.14, 0.]
    } else {
        [1.14, 1., 0.84, 0.67, 0.46, 0.26, 0.]
    };
    for (j, t) in levels.into_iter().enumerate() {
        let mut row = vec![];
        for k in 0..24 {
            let side = k.min(24usize - k);
            if (1..3).contains(&j) && (4..9).contains(&side) {
                row.push(u32::MAX);
                continue;
            }
            let (sin, cos) = (TAU * k as f32 / 24.).sin_cos();
            let t = if strong && j == 3 && cos < 0. {
                0.41 + 0.17 * (sin.abs() / 0.5).min(1.).powi(2)
            } else {
                t
            };
            let v = section(shape(5), t.min(0.91));
            let ease = if strong { 0.018 } else { 0.036 };
            let power = if lady {
                1.
            } else if strong {
                0.91
            } else {
                0.62
            };
            let curve = |x: f32| x.signum() * x.abs().powf(power);
            let mut point = chest.head
                + Vec3::new(
                    curve(sin) * (v.y + ease) * 0.5,
                    t * chest.length,
                    -v.w + curve(cos) * (v.z + ease) * 0.5,
                );
            if j == 0 {
                point.y -= sin.abs().powi(2) * if strong { 0.043 } else { 0.032 };
                point.z = cos * if strong { 0.115 } else { 0.088 };
                point.x = sin * bone(8).head.x * 0.9;
            }
            row.push(pattern.push(
                point,
                [0, 5],
                if j == 6 {
                    0.5
                } else if j == 5 {
                    0.88
                } else {
                    1.
                },
            ));
        }
        if j == 0 {
            if strong {
                // Join matching front and back columns across each shoulder.
                // The ivory straps share their edges with the singlet below.
                for left in [false, true] {
                    let at = |i: usize| row[if left { (24 - i) % 24 } else { i }];
                    for k in 0..6 {
                        let [a, b, c, d] = [at(k), at(k + 1), at(11 - k), at(12 - k)];
                        let mut triangle = |a, b, c| {
                            pattern
                                .indices
                                .extend(if left { [a, c, b] } else { [a, b, c] })
                        };
                        triangle(a, b, d);
                        if b != c {
                            triangle(b, c, d);
                        }
                        pattern.paint(if k < 3 && strap(k) { IVORY } else { fabric });
                    }
                }
            } else {
                pattern.cap(&row, false);
                pattern.paint(fabric);
            }
        } else {
            let a = &rows[j - 1];
            for i in 0..24 {
                if j <= 3 && ((3..9).contains(&i) || (15..21).contains(&i)) {
                    continue;
                }
                let n = (i + 1) % 24;
                pattern
                    .indices
                    .extend([a[i], row[i], row[n], a[i], row[n], a[n]]);

                let color = if !strong {
                    fabric
                } else if j <= 3 && !strap(i) && (column_angle(i).cos() < 0. || j < 3) {
                    skin(3)
                } else if j % 2 == 1 {
                    IVORY
                } else {
                    RED
                };
                pattern.paint(color);
            }
        }
        rows.push(row);
    }
    for arm in [6, 8] {
        let left = arm == 6;
        let side = if left { -1. } else { 1. };
        let at = |j: usize, k: usize| rows[j][if left { 24 - k } else { k }];
        let mut prev: Vec<_> = (0..=3)
            .rev()
            .map(|j| at(j, 3))
            .chain((4..=9).map(|k| at(0, k)))
            .chain((1..=3).map(|j| at(j, 9)))
            .chain((4..9).rev().map(|k| at(3, k)))
            .collect();
        let axis = (bone(arm).tail - bone(arm).head).normalize();
        let out = Vec3::new(-axis.y * side, axis.x * side, 0.);
        let puff = 0.29 + shape(arm).rings[2][1] * 0.58;
        // Start the gathers at the armhole. Most of the puff follows
        // the upper arm alone so a bent elbow cannot flatten it.
        let rows: &[(usize, f32, f32)] = if lady {
            &[
                (arm, 0.01, 0.67),
                (arm, 0.18, 0.94),
                (arm, 0.38, 1.),
                (arm, 0.67, 1.),
                (arm, 0.81, 0.02),
                (arm, 0.92, 0.16),
                (arm, 1., 0.5),
                (arm + 1, 0.10, 0.9),
                (arm + 1, 0.25, 1.),
                (arm + 1, 0.52, 1.),
                (arm + 1, 0.9, 1.),
            ]
        } else {
            &[
                (arm, 0.12, 0.6),
                (arm, 0.32, 0.88),
                (arm, 0.57, 1.),
                (arm, 0.84, 0.09),
                (arm, 1., 0.5),
                (arm + 1, 0.16, 0.91),
                (arm + 1, 0.38, 1.),
                (arm + 1, 0.76, 1.),
                (arm + 1, if strong { 1.02 } else { 0.85 }, 1.),
            ]
        };
        for &(joint, t, w) in rows {
            let b = bone(joint);
            let v = section(shape(joint), t);
            let ease = if lady {
                0.021
            } else if strong {
                0.
            } else {
                0.034
            };
            let center = b.head.lerp(b.tail, t);
            let pair = if joint == arm && t < 0.8 {
                [5, arm]
            } else {
                [arm, arm + 1]
            };
            let row: Vec<_> = (0..18)
                .map(|k| {
                    let angle = TAU * (k as f32 - 1.5) / 18.;
                    let (sin, cos) = angle.sin_cos();
                    let (width, depth) = if lady && joint == arm {
                        let diameter = if t < 0.1 {
                            0.80 * puff
                        } else if t < 0.6 {
                            puff
                        } else if t < 0.7 {
                            0.96 * puff
                        } else if t < 0.9 {
                            0.83 * puff
                        } else {
                            0.155
                        };
                        let gather = if t < 0.9 {
                            0.065 * (6. * angle).cos()
                        } else {
                            0.
                        };
                        let d = diameter * (1. + gather);
                        // Reduce only the fabric facing into the armpit.
                        (d * (1. + 0.36 * sin.min(0.)), d)
                    } else {
                        (v.y + ease, v.z + ease)
                    };
                    let p =
                        center + out * (sin * width * 0.5) + Vec3::Z * (cos * depth * 0.5 - v.w);
                    pattern.push(p, pair, w)
                })
                .collect();
            // Round the sleeve cap into the shoulder before the arm
            // carries the entire section. Keep the elbow rings unchanged.
            if !lady && joint == arm && t < 0.2 {
                for (&i, &j) in prev.iter().zip(&row) {
                    let shoulder = pattern.vertices[i as usize].point;
                    let v = &mut pattern.vertices[j as usize];
                    v.point = v.point.lerp(shoulder, 0.26);
                }
            }
            pattern.join(&prev, &row, left);
            let band = lady && ((joint == arm && t == 1.) || (joint == arm + 1 && t == 0.10));
            pattern.paint(if band { costumes::VELVET } else { fabric });
            prev = row;
        }
        pattern.cap(&prev, !left);
        pattern.paint(fabric);
    }
    let mut hem = rows.pop().unwrap();
    if lady {
        // Tuck the lower edge into the existing velvet waistband.
        let v = section(shape(0), 0.87);
        let row: Vec<_> = (0..24)
            .map(|k| {
                let (s, c) = (TAU * k as f32 / 24.).sin_cos();
                let p = bone(0).head
                    + Vec3::new(
                        s * (v.y + 0.022) * 0.5,
                        bone(0).length * 0.87,
                        -v.w + c * (v.z + 0.022) * 0.5,
                    );
                pattern.push(p, [0, 5], 0.)
            })
            .collect();
        pattern.join(&hem, &row, false);
        pattern.paint(fabric);
        hem = row;
    } else if !strong {
        for t in [0.84, 0.65] {
            let v = section(shape(0), t);
            let row: Vec<_> = (0..24)
                .map(|k| {
                    let (sin, cos) = (TAU * k as f32 / 24.).sin_cos();
                    let curve = |x: f32| x.signum() * x.abs().powf(0.62);
                    let p = bone(0).head
                        + Vec3::new(
                            curve(sin) * (v.y + 0.036) * 0.5,
                            bone(0).length * t,
                            -v.w + curve(cos) * (v.z + 0.036) * 0.5,
                        );
                    pattern.push(p, [0, 5], if t > 0.8 { 0.12 } else { 0. })
                })
                .collect();
            pattern.join(&hem, &row, false);
            pattern.paint(DENIM);
            hem = row;
        }
    }
    hem
}

#[test]
fn skinned_garments_stay_closed_through_refits_and_motion() {
    for slot in [0, 1, 3] {
        let rig = lineup_rig(&ClassBuilds::shipped(), STAND_INS[slot]);
        let mut meshes = Assets::<Mesh>::default();
        let mut body = Body::PRESETS[slot];
        let mut skin = fit(slot, &rig, body, &mut meshes).unwrap();
        assert_eq!(skin.pieces.len(), [2, 5, 0, 4][slot]);
        for high in [true, false] {
            for (_, value, range) in body.fields() {
                *value = if high { *range.end() } else { *range.start() };
            }
            skin.refit(&rig, body);
            let mesh = &skin.cloth;
            let Some(Indices::U32(indices)) = mesh.indices() else {
                panic!()
            };
            let mut edges = std::collections::HashSet::new();
            for f in indices.chunks_exact(3) {
                for i in 0..3 {
                    assert!(edges.insert((f[i], f[(i + 1) % 3])));
                }
            }
            assert!(edges.iter().all(|&(a, b)| edges.contains(&(b, a))));
            // The strongman has one piece. The other outfits have two.
            assert_eq!(
                skin.vertices.len() + indices.len() / 3,
                edges.len() / 2 + if slot == 3 { 2 } else { 4 }
            );
            for motion in [
                AnimationState::Idle,
                AnimationState::RunForward,
                AnimationState::Airborne,
                AnimationState::Crouch,
            ] {
                for frame in 0..8 {
                    let stride = frame as f32 / 8.;
                    let inputs = PoseInputs {
                        seconds: stride * AIRBORNE_PERIOD,
                        stride,
                        travel: Vec2::Y,
                        speed: 6.,
                        ..default()
                    };
                    let pose = ducked_pose(&rig, motion, &inputs, &Transform::IDENTITY, None, None);
                    skin.pose(&rig.posed_bones(&pose, &Transform::IDENTITY), &mut meshes);
                    let mesh = &skin.cloth;
                    for attr in [Mesh::ATTRIBUTE_POSITION, Mesh::ATTRIBUTE_NORMAL] {
                        let Some(VertexAttributeValues::Float32x3(values)) = mesh.attribute(attr)
                        else {
                            panic!()
                        };
                        assert!(values.iter().flatten().all(|v| v.is_finite()));
                        for ((_, handle), spans) in skin.pieces.iter().zip(&skin.runs) {
                            let Some(VertexAttributeValues::Float32x3(rendered)) =
                                meshes.get(handle).unwrap().attribute(attr)
                            else {
                                panic!()
                            };
                            assert!(
                                rendered
                                    .iter()
                                    .eq(spans.iter().flat_map(|span| &values[span.clone()]))
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn puffed_sleeves_keep_their_span_when_the_elbows_bend() {
    let rig = lineup_rig(&ClassBuilds::shipped(), STAND_INS[1]);
    let mut meshes = Assets::<Mesh>::default();
    let mut skin = fit(1, &rig, Body::PRESETS[1], &mut meshes).unwrap();
    for motion in [
        AnimationState::Idle,
        AnimationState::RunForward,
        AnimationState::Airborne,
        AnimationState::Crouch,
    ] {
        for frame in 0..8 {
            let stride = frame as f32 / 8.;
            let inputs = PoseInputs {
                seconds: stride * AIRBORNE_PERIOD,
                stride,
                travel: Vec2::Y,
                speed: 6.,
                ..default()
            };
            let pose = ducked_pose(&rig, motion, &inputs, &Transform::IDENTITY, None, None);
            skin.pose(&rig.posed_bones(&pose, &Transform::IDENTITY), &mut meshes);
            let Some(VertexAttributeValues::Float32x3(points)) =
                skin.cloth.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!()
            };
            for arm in [6, 8] {
                // Diameters through the two fullest rings of the puff.
                let puff: Vec<_> = skin
                    .vertices
                    .iter()
                    .zip(points)
                    .filter(|(v, _)| v.joints == [5, arm] && v.weight == 1.)
                    .collect();
                assert!(!puff.is_empty());
                for ring in puff.chunks_exact(18) {
                    for k in 0..9 {
                        let (a, p) = ring[k];
                        let (b, q) = ring[k + 9];
                        let span = Vec3::from(*p).distance(Vec3::from(*q));
                        assert!(span > 0.25 && (span - a.point.distance(b.point)).abs() < 0.001);
                    }
                }
            }
        }
    }
}

#[test]
fn gib_caps_close_every_cut_and_follow_the_rim() {
    use crate::game::ragdoll::{BlownApart, Ragdoll};
    let builds = ClassBuilds::shipped();
    for (slot, class) in [
        (0, Class::Cowboy),
        (1, Class::SocietyLady),
        (3, Class::Strongman),
    ] {
        let rig = builds.rig_for(class);
        let mut meshes = Assets::default();
        let root = Transform::IDENTITY;
        let rest = Pose::rest();
        let bones = rig.posed_bones(&rest, &root);
        let mut sealed = 0;
        for how in [
            BlownApart::Torso,
            BlownApart::Nearest(bones[0].head),
            BlownApart::Head,
        ] {
            for piece in Ragdoll::torn(&rig, &rest, &root, Vec3::ZERO, how) {
                let Some(mut skin) =
                    fit_piece(slot, &rig, Body::PRESETS[slot], &mut meshes, Some(&piece))
                else {
                    continue;
                };
                if matches!(how, BlownApart::Head) {
                    assert!(skin.cap_mesh().is_none());
                }
                let Some(Indices::U32(indices)) = skin.cloth.indices() else {
                    panic!()
                };
                let mut open = std::collections::HashSet::new();
                for t in indices.chunks_exact(3) {
                    for i in 0..3 {
                        let (a, b) = (t[i], t[(i + 1) % 3]);
                        if !open.remove(&(b, a)) {
                            open.insert((a, b));
                        }
                    }
                }
                let Some(caps) = &skin.caps else {
                    assert!(open.is_empty());
                    continue;
                };
                for ring in &caps.rings {
                    assert!(ring.len() >= 3);
                    for i in 0..ring.len() {
                        assert!(open.remove(&(ring[(i + 1) % ring.len()], ring[i])));
                    }
                }
                assert!(open.is_empty());
                sealed += 1;
                for angle in [0., 1.3] {
                    let turned = Transform::from_rotation(Quat::from_rotation_z(angle));
                    skin.pose(&rig.posed_bones(&rest, &turned), &mut meshes);
                    let caps = skin.caps.as_ref().unwrap();
                    let mesh = meshes.get(&caps.mesh).unwrap();
                    let Some(VertexAttributeValues::Float32x3(points)) =
                        mesh.attribute(Mesh::ATTRIBUTE_POSITION)
                    else {
                        panic!()
                    };
                    let Some(VertexAttributeValues::Float32x3(source)) =
                        skin.cloth.attribute(Mesh::ATTRIBUTE_POSITION)
                    else {
                        panic!()
                    };
                    let mut cursor = 0;
                    for ring in &caps.rings {
                        cursor += 1;
                        for &i in ring {
                            assert_eq!(points[cursor], source[i as usize]);
                            cursor += 1;
                        }
                    }
                    assert_eq!(cursor, points.len());
                }
            }
        }
        assert!(sealed > 0, "{class:?} lacks caps");
    }
}
