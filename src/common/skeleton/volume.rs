//! Small implicit volumes for the character studies. Negative samples are inside.
use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

pub(crate) fn rounded_box(p: Vec3, half: Vec3, radius: f32) -> f32 {
    let q = p.abs() - half + Vec3::splat(radius);
    q.max(Vec3::ZERO).length() + q.max_element().min(0.) - radius
}

pub(crate) fn capsule(p: Vec3, a: Vec3, b: Vec3, radius: f32) -> f32 {
    let axis = b - a;
    let t = ((p - a).dot(axis) / axis.length_squared().max(f32::EPSILON)).clamp(0., 1.);
    p.distance(a + t * axis) - radius
}

/// Polynomial smooth minimum. A zero blend preserves the intersection crease.
/// Negate both the result and the first argument to carve the second shape out.
pub(crate) fn join(a: f32, b: f32, blend: f32) -> f32 {
    if blend <= 0. {
        return a.min(b);
    }
    let overlap = (blend - (a - b).abs()).max(0.);
    a.min(b) - 0.25 * overlap * overlap / blend
}

#[derive(Default)]
struct Net {
    points: Vec<[f32; 3]>,
    triangles: Vec<u32>,
}

/// One vertex per crossing cell at the mean of the interpolated edge crossings.
/// Each sign-changing grid edge joins four such cells. Sample with an empty
/// margin on every side so all four cells exist even at the shape's extremes.
fn extract(n: usize, min: Vec3, max: Vec3, field: impl Fn(Vec3) -> f32) -> Net {
    let side = n + 1;
    let strides = [1, side, side * side];
    let step = (max - min) / n as f32;
    let len = side * side * side;
    let mut samples = Vec::with_capacity(len);
    for z in 0..side {
        for y in 0..side {
            for x in 0..side {
                samples.push(field(min + step * Vec3::new(x as f32, y as f32, z as f32)));
            }
        }
    }
    let mut vertices = vec![u32::MAX; len];
    let mut net = Net::default();
    let offsets = [
        0,
        1,
        side,
        side + 1,
        side * side,
        side * side + 1,
        side * side + side,
        side * side + side + 1,
    ];
    for z in 0..n {
        for y in 0..n {
            for x in 0..n {
                let i = x + side * (y + side * z);
                let inside = samples[i] < 0.;
                if offsets.iter().all(|&j| (samples[i + j] < 0.) == inside) {
                    continue;
                }
                let mut sum = Vec3::ZERO;
                let mut count = 0.;
                for (corner, offset) in offsets.iter().enumerate() {
                    let a = samples[i + offset];
                    for axis in 0..3 {
                        if corner & (1 << axis) != 0 {
                            continue;
                        }
                        let b = samples[i + offset + strides[axis]];
                        if (a < 0.) == (b < 0.) {
                            continue;
                        }
                        let mut hit = Vec3::new(
                            (corner & 1) as f32,
                            ((corner >> 1) & 1) as f32,
                            (corner >> 2) as f32,
                        );
                        hit[axis] = a / (a - b);
                        sum += hit;
                        count += 1.;
                    }
                }
                let v = net.points.len() as u32;
                vertices[i] = v;
                net.points.push(
                    (min + step * (Vec3::new(x as f32, y as f32, z as f32) + sum / count))
                        .to_array(),
                );
                for axis in 0..3 {
                    if (samples[i + strides[axis]] < 0.) == inside {
                        continue;
                    }
                    let u = (axis + 1) % 3;
                    let w = (axis + 2) % 3;
                    if [x, y, z][u] == 0 || [x, y, z][w] == 0 {
                        continue;
                    }
                    let a = vertices[i - strides[u]];
                    let b = vertices[i - strides[u] - strides[w]];
                    let c = vertices[i - strides[w]];
                    // Cyclic axis order gives an outward normal when leaving the volume.
                    net.triangles.extend(if inside {
                        [v, a, b, v, b, c]
                    } else {
                        [v, c, b, v, b, a]
                    });
                }
            }
        }
    }
    net
}

pub(crate) fn mesh(n: usize, min: Vec3, max: Vec3, field: impl Fn(Vec3) -> f32) -> Mesh {
    let net = extract(n, min, max, field);
    let uvs = vec![[0., 0.]; net.points.len()];
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, net.points)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_indices(Indices::U32(net.triangles));
    mesh.compute_area_weighted_normals();
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sphere_has_closed_edges_and_outward_winding() {
        let net = extract(22, Vec3::NEG_ONE, Vec3::ONE, |p| p.length() - 0.72);
        assert!(!net.points.is_empty());
        let mut edges = std::collections::HashMap::new();
        for face in net.triangles.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|i| Vec3::from(net.points[face[i] as usize]));
            assert!((a.length() - 0.72).abs() < 0.015);
            assert!((b - a).cross(c - a).dot(a) > 0.);
            for i in 0..3 {
                let (u, v) = (face[i], face[(i + 1) % 3]);
                *edges.entry((u.min(v), u.max(v))).or_insert(0) += 1;
            }
        }
        assert!(edges.values().all(|&n| n == 2));
    }
    #[test]
    fn blend_stays_local_and_cavity_removes_interior() {
        assert_eq!(join(0., 0., 0.), 0.);
        assert!(join(0., 0., 0.1) < 0.);
        assert_eq!(join(-0.5, 0., 0.1), -0.5);
        let solid = rounded_box(Vec3::ZERO, Vec3::ONE, 0.2);
        let hole = capsule(Vec3::ZERO, Vec3::ZERO, Vec3::Y, 0.25);
        assert!(-join(-solid, hole, 0.03) > 0.);
    }
}
