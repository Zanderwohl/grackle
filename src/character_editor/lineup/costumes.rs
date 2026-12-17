//! Fitted costumes. Cross sections are in bone space, +Y along
//! the bone, +Z toward the front of the torso or up on the foot.
use super::super::bodies::seat;
use super::*;
use crate::common::mesh::{MeshBuilder, rounded_ring};
use crate::common::skeleton::mesh::bone_mesh;

pub(super) const COLORS: [(u8, u8, u8); 13] = [
    (43, 71, 101),
    (76, 109, 139),
    (210, 177, 120),
    (101, 54, 33),
    (55, 32, 26),
    (188, 42, 32),
    (244, 219, 167),
    (225, 163, 67),
    (113, 47, 36),
    (75, 30, 28),
    (182, 96, 45),
    (255, 239, 206),
    (80, 133, 193),
];
const DENIM: usize = 17;
const TRIM: usize = 18;
const KHAKI: usize = 19;
const LEATHER: usize = 20;
const SOLE: usize = 21;
const RED: usize = 22;
const LINEN: usize = 23;
const BRASS: usize = 24;

// A row gives height, full width, depth and the center of the section.
fn loft(rows: &[[f32; 5]], bevel: f32) -> Mesh {
    let mut mesh = MeshBuilder::new();
    let rings: Vec<_> = rows
        .iter()
        .map(|&[y, w, d, x, z]| rounded_ring(y, Vec2::new(w, d) * 0.5, Vec2::new(x, z), bevel))
        .collect();
    mesh.hull(&rings);
    mesh.build()
}

pub(super) struct Outfit {
    pub covered: Vec<bool>,
    pub pieces: Vec<(usize, usize, Mesh)>,
}

// Carry the slope from the base of the neck into the arm cap.
fn shoulder(l: f32, w: f32) -> Mesh {
    gathered(
        &[
            (0., 1.26),
            (0.34, 1.26),
            (0.68, 1.17),
            (0.9, 1.04),
            (1.08, 0.7),
        ]
        .map(|(t, m)| [t * l, w * m, w * m * 1.38, 0., 0.]),
        0.,
    )
}

impl Outfit {
    pub fn fit(slot: usize, rig: &Skeleton, body: Body) -> Self {
        let mut outfit = Self {
            covered: vec![false; rig.bones().len()],
            pieces: Vec::new(),
        };
        if slot == 3 {
            outfit.strongman(rig, body);
            return outfit;
        }
        if slot == 2 {
            return outfit;
        }
        if slot == 1 {
            outfit.dress(rig, body);
            return outfit;
        }
        for (i, bone) in rig.bones().iter().enumerate() {
            let kind = bone.name.split('.').next().unwrap();
            let l = bone.length;
            let mut add = |color, mesh| outfit.pieces.push((i, color, mesh));
            let Some(shape) = body.shape(0, rig, bone) else {
                match kind {
                    "clavicle" => add(DENIM, shoulder(l, bone.thickness.x + 0.061)),
                    "foot" => {
                        let w = bone.thickness.x;
                        let floor = -rig
                            .posed_bone(&Pose::rest(), &Transform::IDENTITY, i)
                            .head
                            .y;
                        let row = |t: f32, width: f32, bottom: f32, top: f32| {
                            [t * l, w * width, top - bottom, 0., (bottom + top) * 0.5]
                        };
                        add(
                            LEATHER,
                            loft(
                                &[
                                    row(-0.32, 0.72, floor + 0.023, 0.042),
                                    row(0., 0.93, floor + 0.022, 0.09),
                                    row(0.37, 0.89, floor + 0.019, 0.034),
                                    row(0.78, 0.86, floor + 0.014, 0.003),
                                    row(1.04, 0.58, floor + 0.022, -0.008),
                                ],
                                0.28,
                            ),
                        );
                        add(
                            SOLE,
                            loft(
                                &[
                                    row(-0.34, 0.77, floor, floor + 0.032),
                                    row(0.09, 0.92, floor, floor + 0.032),
                                    row(0.16, 0.92, floor + 0.015, floor + 0.032),
                                    row(0.66, 0.96, floor, floor + 0.023),
                                    row(1.07, 0.62, floor + 0.012, floor + 0.027),
                                ],
                                0.12,
                            ),
                        );
                    }
                    _ => continue,
                }
                outfit.covered[i] = true;
                continue;
            };
            let rings = shape.rings;
            let section = |t: f32, ease: f32| {
                let j = rings
                    .partition_point(|r| r[0] < t)
                    .clamp(1, rings.len() - 1);
                let (a, b) = (Vec4::from(rings[j - 1]), Vec4::from(rings[j]));
                let v = a.lerp(b, ((t - a.x) / (b.x - a.x)).clamp(0., 1.));
                [t * l, v.y + ease, v.z + ease, 0., v.w]
            };
            let band = |a, b, e| loft(&[section(a, e), section(b, e)], 0.38);
            match kind {
                "pelvis" => {
                    let mut trousers = MeshBuilder::new();
                    let rows = [
                        -0.27, -0.23, -0.18, -0.12, -0.06, 0., 0.09, 0.18, 0.26, 0.34, 0.54, 0.68,
                    ]
                    .map(|t| {
                        let [y, w, d, _, z] = section(t, 0.022);
                        (0..48)
                            .map(|k| {
                                let (sin, cos) = (TAU * k as f32 / 48.).sin_cos();
                                Vec3::new(
                                    w * 0.5 * cos.signum() * cos.abs().powf(0.77),
                                    y,
                                    z + d * 0.5 * sin.signum() * sin.abs().powf(0.77)
                                        - seat(t, -sin, d),
                                )
                            })
                            .collect()
                    });
                    trousers.hull(&rows);
                    add(KHAKI, trousers.build());
                    add(LEATHER, band(0.42, 0.63, 0.037));
                    let buckle = |w, d, h, z| {
                        loft(
                            &[[0.525 * l - h, w, d, 0., z], [0.525 * l + h, w, d, 0., z]],
                            0.15,
                        )
                    };
                    let r = section(0.52, 0.037);
                    let z = r[4] + r[2] * 0.5;
                    add(BRASS, buckle(0.086, 0.018, 0.029, z));
                    add(LEATHER, buckle(0.065, 0.009, 0.019, z + 0.009));
                    add(
                        DENIM,
                        loft(
                            &[
                                section(0.65, 0.042),
                                section(0.76, 0.036),
                                section(1.09, 0.03),
                            ],
                            0.38,
                        ),
                    );
                    add(TRIM, band(0.63, 0.697, 0.047));
                    let shirt = |t, w| {
                        let r = section(t, 0.046);
                        [t * l, w, 0.019, 0., r[4] + r[2] * 0.5]
                    };
                    add(
                        LINEN,
                        loft(
                            &[shirt(0.63, 0.133), shirt(0.76, 0.124), shirt(1.03, 0.105)],
                            0.14,
                        ),
                    );
                }
                "chest" => {
                    let rows = [-0.09, 0., 0.3, 0.69, 0.91, 1.07].map(|t| section(t, 0.036));
                    add(DENIM, loft(&rows, 0.38));
                    // Drop the back yoke to a shallow point at the spine.
                    let mut yoke = MeshBuilder::new();
                    let back = |t: f32, x: f32| {
                        let r = section(t, 0.036);
                        Vec3::new(x * r[1], t * l, r[4] - 0.5 * r[2] - 0.002)
                    };
                    for (a, b) in [(-0.30_f32, 0_f32), (0., 0.30)] {
                        let hem = |x: f32| 0.695 + x.abs() * 0.37;
                        yoke.quad([
                            back(hem(a), a),
                            back(0.91, a),
                            back(0.91, b),
                            back(hem(b), b),
                        ]);
                        yoke.quad([back(0.91, a), back(1.04, a), back(1.04, b), back(0.91, b)]);
                    }
                    add(TRIM, yoke.build());
                    // Follow the jacket front, including the break at the yoke.
                    let front = |t: f32| {
                        let r = section(t, 0.036);
                        r[4] + 0.5 * r[2]
                    };
                    let panel = |t, w, x, z| [t * l, w, 0.032, x, front(t) + z - 0.010];
                    add(
                        LINEN,
                        loft(
                            &[
                                panel(-0.04, 0.111, 0., 0.004),
                                panel(0.3, 0.081, 0., 0.004),
                                panel(0.69, 0.059, 0., 0.004),
                                panel(0.91, 0.091, 0., 0.004),
                            ],
                            0.12,
                        ),
                    );
                    for side in [-1., 1.] {
                        add(
                            TRIM,
                            loft(
                                &[
                                    panel(0.57, 0.018, side * 0.104, 0.009),
                                    panel(0.65, 0.094, side * 0.104, 0.009),
                                    panel(0.71, 0.094, side * 0.104, 0.009),
                                ],
                                0.18,
                            ),
                        );
                        add(
                            TRIM,
                            loft(
                                &[
                                    panel(0.73, 0.01, side * 0.114, 0.013),
                                    panel(0.91, 0.083, side * 0.091, 0.013),
                                    panel(1.045, 0.04, side * 0.072, 0.013),
                                ],
                                0.24,
                            ),
                        );
                    }
                    let mut studs = MeshBuilder::new();
                    for (t, x) in [
                        (0.13, -0.065_f32),
                        (0.36, -0.055),
                        (0.59, -0.046),
                        (0.64, 0.104),
                        (0.64, -0.104),
                    ] {
                        studs.hull(&[-0.007, 0.007].map(|dy| {
                            rounded_ring(
                                t * l + dy,
                                Vec2::new(0.008, 0.012),
                                Vec2::new(x, front(t) + if x.abs() > 0.09 { 0.009 } else { 0.003 }),
                                0.56,
                            )
                        }));
                    }
                    add(BRASS, studs.build());
                    // Folded neckerchief with a high wrap and two uneven tails.
                    add(
                        RED,
                        loft(
                            &[
                                [l - 0.014, 0.239, 0.224, 0., 0.013],
                                [l + 0.037, 0.222, 0.202, 0., 0.009],
                                [l + 0.073, 0.177, 0.165, 0., 0.006],
                            ],
                            0.56,
                        ),
                    );
                    add(
                        RED,
                        loft(
                            &[
                                panel(0.37, 0.009, -0.016, 0.03),
                                panel(0.69, 0.083, 0.002, 0.029),
                                panel(0.91, 0.053, 0., 0.035),
                                [l + 0.023, 0.049, 0.028, 0., 0.121],
                            ],
                            0.4,
                        ),
                    );
                    add(
                        RED,
                        loft(
                            &[
                                panel(0.54, 0.009, 0.075, 0.024),
                                panel(0.76, 0.048, 0.043, 0.031),
                                [l + 0.025, 0.044, 0.027, 0.006, 0.122],
                            ],
                            0.42,
                        ),
                    );
                    add(
                        RED,
                        loft(
                            &[
                                [l - 0.017, 0.055, 0.046, 0., 0.143],
                                [l + 0.017, 0.079, 0.064, 0., 0.135],
                                [l + 0.043, 0.055, 0.044, 0., 0.119],
                            ],
                            0.5,
                        ),
                    );
                }
                "upper_arm" => add(
                    DENIM,
                    loft(
                        &[
                            section(-0.19, 0.017),
                            section(-0.115, 0.027),
                            section(0., 0.04),
                            section(0.36, 0.024),
                            section(0.89, 0.04),
                            section(1.09, 0.033),
                        ],
                        0.5,
                    ),
                ),
                "forearm" => {
                    add(
                        DENIM,
                        loft(
                            &[
                                section(-0.09, 0.036),
                                section(0.1, 0.041),
                                section(0.32, 0.026),
                                section(0.74, 0.041),
                                section(0.85, 0.023),
                            ],
                            0.45,
                        ),
                    );
                    add(TRIM, band(0.76, 0.9, 0.049));
                    add(LINEN, band(0.88, 1.035, 0.032));
                }
                "thigh" => add(
                    KHAKI,
                    loft(
                        &[
                            section(-0.12, 0.016),
                            section(0., 0.016),
                            section(0.17, 0.014),
                            section(0.36, 0.012),
                            section(0.87, 0.036),
                            section(1.06, 0.039),
                        ],
                        0.45,
                    ),
                ),
                "shin" => {
                    add(
                        KHAKI,
                        loft(
                            &[
                                section(-0.08, 0.04),
                                section(0.06, 0.034),
                                section(0.19, 0.014),
                                section(0.39, 0.033),
                                section(0.45, 0.008),
                            ],
                            0.48,
                        ),
                    );
                    add(
                        LEATHER,
                        loft(
                            &[
                                section(0.405, 0.024),
                                section(0.63, 0.011),
                                section(0.94, 0.028),
                                section(1.035, 0.047),
                            ],
                            0.5,
                        ),
                    );
                    add(SOLE, band(0.402, 0.477, 0.037));
                }
                _ => continue,
            }
            outfit.covered[i] = true;
        }
        outfit
    }
}

#[test]
fn body_edits_keep_costume_bindings_and_finite_meshes() {
    use bevy::mesh::VertexAttributeValues::Float32x3;
    for slot in [0, 1, 3] {
        let rig = ClassBuilds::shipped().rig_for(STAND_INS[slot]);
        let outfit = Outfit::fit(slot, &rig, Body::PRESETS[slot]);
        for high in [true, false] {
            let mut body = Body::PRESETS[slot];
            for (_, value, range) in body.fields() {
                *value = if high { *range.end() } else { *range.start() };
            }
            let adjusted = Outfit::fit(slot, &rig, body);
            assert_eq!(adjusted.covered, outfit.covered);
            assert_eq!(adjusted.pieces.len(), outfit.pieces.len());
            for ((i, color, mesh), (j, other, _)) in adjusted.pieces.iter().zip(&outfit.pieces) {
                assert_eq!((i, color), (j, other));
                assert!(adjusted.covered[*i]);
                for attr in [Mesh::ATTRIBUTE_POSITION, Mesh::ATTRIBUTE_NORMAL] {
                    let Some(Float32x3(values)) = mesh.attribute(attr) else {
                        panic!()
                    };
                    assert!(!values.is_empty() && values.iter().flatten().all(|v| v.is_finite()));
                }
            }
        }
    }
}

const CHESTNUT: usize = 25;
const VELVET: usize = 26;
const RUST: usize = 27;
const IVORY: usize = 28;
const BLUE: usize = 29;

// Elliptical sections with shallow gathers, strongest near the hem and shoulder.
fn gathered(rows: &[[f32; 5]], folds: f32) -> Mesh {
    let mut mesh = MeshBuilder::new();
    let rings: Vec<_> = rows
        .iter()
        .map(|&[y, w, d, z, amount]| {
            (0..48)
                .map(|i| {
                    let a = i as f32 * TAU / 48.;
                    let r = 0.5 * (1. + amount * (folds * a).cos());
                    Vec3::new(w * r * a.cos(), y, z + d * r * a.sin())
                })
                .collect()
        })
        .collect();
    mesh.hull(&rings);
    mesh.build()
}

// A shaped insert. Each row gives height, half-width, horizontal offset,
// center depth and the falloff in depth at the two edges.
fn panel(rows: &[[f32; 5]], checks: usize) -> Vec<(usize, Mesh)> {
    let mut cloth = MeshBuilder::new();
    let mut dark = MeshBuilder::new();
    let mut light = MeshBuilder::new();
    for pair in rows.windows(2) {
        let point = |j: usize, u: f32| {
            let [y, w, x, z, fall] = pair[j];
            Vec3::new(x + u * w, y, z - u * u * fall)
        };
        let strip = |mesh: &mut MeshBuilder, a: f32, b: f32, c: f32, d: f32, lift: f32| {
            let p = |x, t| point(0, x).lerp(point(1, x), t) + Vec3::Z * lift;
            mesh.quad([p(a, c), p(b, c), p(b, d), p(a, d)]);
        };
        for k in 0..12 {
            let a = k as f32 / 6. - 1.;
            let b = a + 1. / 6.;
            strip(&mut cloth, a, b, 0., 1., 0.);
            if checks > 0 {
                if k % 3 == 1 {
                    strip(&mut dark, a, a + 0.048, 0., 1., 0.002);
                    strip(&mut light, a + 0.07, a + 0.09, 0., 1., 0.003);
                }
                for j in 0..checks {
                    let t = j as f32 / checks as f32;
                    strip(&mut dark, a, b, t, t + 0.12 / checks as f32, 0.0025);
                    strip(
                        &mut light,
                        a,
                        b,
                        t + 0.19 / checks as f32,
                        t + 0.24 / checks as f32,
                        0.0035,
                    );
                }
            }
        }
    }
    if checks == 0 {
        vec![(IVORY, cloth.build())]
    } else {
        vec![
            (RUST, cloth.build()),
            (DENIM, dark.build()),
            (LINEN, light.build()),
        ]
    }
}

impl Outfit {
    fn dress(&mut self, rig: &Skeleton, body: Body) {
        let hip = rig.anatomy().hip;
        for (i, b) in rig.bones().iter().enumerate() {
            let mut add = |c, m| self.pieces.push((i, c, m));
            let l = b.length;
            let kind = b.name.split('.').next().unwrap();
            match kind {
                "hand" => add(IVORY, bone_mesh(b)),
                "clavicle" => add(CHESTNUT, bone_mesh(b)),
                "thigh" | "shin" | "foot" => {}
                "pelvis" | "chest" | "upper_arm" | "forearm" => {
                    let r = body.shape(1, rig, b).unwrap().rings;
                    match kind {
                        "pelvis" => {
                            let h = hip * 0.94;
                            let w = r[2][1] + 0.065;
                            let d = r[2][2] + 0.09;
                            let waist = r[4][1] + 0.034;
                            let depth = r[4][2] + 0.036;
                            add(
                                CHESTNUT,
                                gathered(
                                    &[
                                        [-h, 1.13, 1.05, -0.075, 0.045],
                                        [-h * 0.94, 1.07, 1., -0.07, 0.04],
                                        [-h * 0.48, 0.74, 0.73, -0.052, 0.03],
                                        [0., w + 0.08, d + 0.16, -0.07, 0.015],
                                        [0.38 * l, w, d + 0.05, -0.025, 0.01],
                                        [l, waist, depth, r[4][3], 0.],
                                        [1.06 * l, waist, depth, r[4][3], 0.],
                                    ],
                                    12.,
                                ),
                            );
                            for (c, m) in panel(
                                &[
                                    [-h + 0.025, 0.09, -0.09, 0.48, 0.018],
                                    [-h * 0.48, 0.075, -0.05, 0.342, 0.014],
                                    [0., 0.055, 0., d * 0.5 + 0.025, 0.01],
                                    [0.38 * l, 0.048, 0.02, d * 0.5 + 0.012, 0.008],
                                    [l, 0.04, 0.042, depth * 0.5 + r[4][3] + 0.01, 0.01],
                                ],
                                3,
                            ) {
                                add(c, m);
                            }
                            add(
                                VELVET,
                                gathered(
                                    &[
                                        [0.79 * l, waist + 0.044, depth + 0.045, r[4][3], 0.],
                                        [l, waist + 0.018, depth + 0.018, r[4][3], 0.],
                                    ],
                                    0.,
                                ),
                            );
                        }
                        "chest" => {
                            let rows = r.map(|[t, w, d, z]| [t * l, w + 0.04, d + 0.04, z, 0.]);
                            add(CHESTNUT, gathered(&rows, 0.));
                            let front = |j: usize| rows[j][2] * 0.5 + rows[j][3] + 0.009;
                            let w = rows[1][1];
                            for (c, m) in panel(
                                &[
                                    [-0.16 * l, 0.018, 0., front(1) + 0.032, 0.],
                                    [0., w * 0.45, 0., front(1) + 0.006, 0.029],
                                    [0.3 * l, rows[2][1] * 0.43, 0., front(2), 0.037],
                                    [0.64 * l, rows[3][1] * 0.38, 0., front(3), 0.035],
                                ],
                                1,
                            ) {
                                add(c, m);
                            }
                            for (c, m) in panel(
                                &[
                                    [0.53 * l, 0.035, 0., front(3) + 0.008, 0.],
                                    [0.75 * l, rows[3][1] * 0.46, 0., front(3), 0.044],
                                    [l, 0.078, 0., front(4), 0.015],
                                ],
                                0,
                            ) {
                                add(c, m);
                            }
                            let z = front(4) + 0.025;
                            for side in [-1., 1.] {
                                add(
                                    BLUE,
                                    loft(
                                        &[
                                            [l - 0.035, 0.024, 0.036, side * 0.058, z],
                                            [l, 0.078, 0.045, side * 0.044, z],
                                            [l + 0.035, 0.024, 0.036, side * 0.058, z],
                                        ],
                                        0.3,
                                    ),
                                );
                            }
                            add(
                                BLUE,
                                loft(
                                    &[
                                        [l - 0.023, 0.041, 0.052, 0., z + 0.012],
                                        [l + 0.023, 0.041, 0.052, 0., z + 0.012],
                                    ],
                                    0.45,
                                ),
                            );
                        }
                        "upper_arm" => {
                            let w = 0.29 + r[2][1] * 0.58;
                            add(
                                CHESTNUT,
                                gathered(
                                    &[
                                        [-0.24 * l, 0.13, 0.14, 0., 0.04],
                                        [-0.08 * l, w * 0.83, w * 0.82, 0., 0.08],
                                        [0.28 * l, w, w, 0., 0.065],
                                        [0.72 * l, w * 0.94, w * 0.93, 0., 0.055],
                                        [0.9 * l, w * 0.69, w * 0.73, 0., 0.08],
                                        [l, 0.136, 0.14, 0., 0.02],
                                    ],
                                    8.,
                                ),
                            );
                            add(
                                VELVET,
                                gathered(
                                    &[
                                        [0.91 * l, 0.164, 0.164, 0., 0.],
                                        [1.08 * l, 0.135, 0.135, 0., 0.],
                                    ],
                                    0.,
                                ),
                            );
                        }
                        _ => {
                            add(
                                CHESTNUT,
                                gathered(
                                    &r.map(|[t, w, d, z]| [t * l, w + 0.021, d + 0.021, z, 0.]),
                                    0.,
                                ),
                            );
                            add(
                                IVORY,
                                gathered(
                                    &[
                                        [0.85 * l, 0.114, 0.114, 0., 0.],
                                        [1.04 * l, 0.094, 0.094, 0., 0.],
                                    ],
                                    0.,
                                ),
                            );
                        }
                    }
                }
                _ => continue,
            }
            self.covered[i] = true;
        }
    }
}

// Sweep an oval along each half of the upper lip, thinning toward the curl.
pub(super) fn handlebar(size: Vec3) -> Mesh {
    let path = [
        (0., 0.236, 0.48, 0.041),
        (0.065, 0.227, 0.50, 0.068),
        (0.145, 0.216, 0.49, 0.078),
        (0.226, 0.204, 0.46, 0.066),
        (0.305, 0.201, 0.422, 0.044),
        (0.387, 0.218, 0.391, 0.028),
        (0.446, 0.261, 0.375, 0.018),
        (0.471, 0.314, 0.366, 0.011),
        (0.466, 0.361, 0.36, 0.002),
    ];
    let mut mesh = MeshBuilder::new();
    for side in [-1., 1.] {
        let mut rings = Vec::new();
        for (i, &(x, y, z, r)) in path.iter().enumerate() {
            let a = path[i.saturating_sub(1)];
            let b = path[(i + 1).min(path.len() - 1)];
            let up = Vec3::new(a.1 - b.1, side * (b.0 - a.0), 0.).normalize();
            rings.push(
                (0..16)
                    .map(|j| {
                        let angle = TAU * j as f32 / 16.;
                        size * (Vec3::new(side * x * 1.17, y, z)
                            + r * (up * angle.cos() - Vec3::Z * angle.sin()))
                    })
                    .collect(),
            );
        }
        mesh.hull(&rings);
    }
    mesh.build()
}

impl Outfit {
    fn strongman(&mut self, rig: &Skeleton, body: Body) {
        for (i, b) in rig.bones().iter().enumerate() {
            let mut add = |color, mesh| self.pieces.push((i, color, mesh));
            let kind = b.name.split('.').next().unwrap();
            let l = b.length;
            let Some(shape) = body.shape(3, rig, b) else {
                match kind {
                    "foot" => add(SOLE, bone_mesh(b)),
                    "clavicle" => add(skin(3), shoulder(l, b.thickness.x)),
                    _ => continue,
                }
                self.covered[i] = true;
                continue;
            };
            let section = |t: f32| {
                let rows = &shape.rings;
                let j = rows.partition_point(|r| r[0] < t).clamp(1, rows.len() - 1);
                let (a, b) = (Vec4::from(rows[j - 1]), Vec4::from(rows[j]));
                a.lerp(b, ((t - a.x) / (b.x - a.x)).clamp(0., 1.))
            };
            let band = |a: f32, b: f32, e: f32| {
                gathered(
                    &[a, b].map(|t| {
                        let v = section(t);
                        [t * l, v.y + e, v.z + e, v.w, 0.]
                    }),
                    0.,
                )
            };
            match kind {
                "pelvis" | "chest" => {
                    // Each pair of adjacent stripes shares its boundary ring.
                    let chest = kind == "chest";
                    let levels: &[f32] = if chest {
                        &[-0.075, 0.14, 0.36, 0.58, 0.8, 1.05]
                    } else {
                        &[-0.27, 0.31, 0.55, 0.81, 1.02]
                    };
                    let mut cloth = [MeshBuilder::new(), MeshBuilder::new(), MeshBuilder::new()];
                    let ring = |t: f32| {
                        (0..48)
                            .map(|k| {
                                let angle = TAU * k as f32 / 48.;
                                let (sin, cos) = angle.sin_cos();
                                // Dip the upper red stripe between the straps.
                                let t = if chest && t == 0.58 && sin > 0. {
                                    0.415 + 0.165 * (cos.abs() / 0.383).min(1.).powi(2)
                                } else {
                                    t
                                };
                                let v = section(t);
                                Vec3::new(
                                    (v.y + 0.018) * 0.5 * cos,
                                    t * l,
                                    v.w + (v.z + 0.018) * 0.5 * sin
                                        - if chest { 0. } else { seat(t, -sin, v.z) },
                                )
                            })
                            .collect::<Vec<_>>()
                    };
                    let mut lower = ring(levels[0]);
                    cloth[0].cap(&lower, false);
                    for (j, &t) in levels.iter().skip(1).enumerate() {
                        if !chest && j == 0 {
                            for y in [-0.23, -0.18, -0.12, -0.06, 0., 0.09, 0.18, 0.26] {
                                let next = ring(y);
                                cloth[0].tube(&lower, &next);
                                lower = next;
                            }
                        }
                        let upper = ring(t);
                        for k in 0..48 {
                            let next = (k + 1) % 48;
                            let a = TAU * (k as f32 + 0.5) / 48.;
                            let x = a.cos().abs();
                            let strap = (0.38..0.8).contains(&x);
                            let exposed =
                                chest && t > 0.58 && !strap && (a.sin() > 0. || t > 0.8 || x > 0.8);
                            let color = if exposed || (!chest && j == 1) {
                                2
                            } else {
                                j % 2
                            };
                            cloth[color].quad([lower[k], upper[k], upper[next], lower[next]]);
                        }
                        lower = upper;
                    }
                    cloth[if chest { 2 } else { 1 }].cap(&lower, true);
                    // The low belt shares both seams with the singlet.
                    for (color, mesh) in [RED, IVORY, if chest { skin(3) } else { SOLE }]
                        .into_iter()
                        .zip(cloth)
                    {
                        add(color, mesh.build());
                    }
                    if !chest {
                        let z = section(0.43);
                        add(
                            BRASS,
                            loft(
                                &[0.32, 0.54]
                                    .map(|t| [l * t, 0.122, 0.028, 0., z.w + z.z * 0.5 + 0.017]),
                                0.32,
                            ),
                        );
                    }
                }
                "upper_arm" | "forearm" | "thigh" | "shin" => {
                    if kind == "thigh" {
                        // Start the bare leg under the hem so it cannot cut through the trunks.
                        let mut leg = shape;
                        let v = section(0.24);
                        leg.rings[0] = [0.18, v.y * 0.85, v.z * 0.85, v.w];
                        leg.rings[1] = [0.22, v.y * 0.95, v.z * 0.95, v.w];
                        leg.rings[2] = [0.24, v.y, v.z, v.w];
                        add(skin(3), leg.mesh(l));
                    } else {
                        add(skin(3), shape.mesh(l));
                    }
                    match kind {
                        "forearm" => {
                            add(SOLE, band(0.67, 0.95, 0.026));
                            add(BRASS, band(0.7, 0.745, 0.031));
                        }
                        "thigh" => add(
                            RED,
                            gathered(
                                &[-0.06, 0., 0.15, 0.25].map(|t| {
                                    let v = section(t);
                                    [l * t, v.y + 0.013, v.z + 0.013, v.w, 0.]
                                }),
                                0.,
                            ),
                        ),
                        "shin" => {
                            add(SOLE, band(0.48, 1.05, 0.013));
                            add(LEATHER, band(0.44, 0.56, 0.019));
                        }
                        _ => {}
                    }
                }
                _ => continue,
            }
            self.covered[i] = true;
        }
    }
}
