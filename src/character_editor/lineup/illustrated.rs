//! Lineup-only lighting. Keep the standard handles for returning to the other finishes.
use super::*;
use bevy::{asset::embedded_asset, render::render_resource::AsBindGroup, shader::ShaderRef};

pub(crate) fn install(app: &mut App) {
    embedded_asset!(app, "illustrated.wesl");
    app.add_plugins(MaterialPlugin::<Illustrated>::default())
        .add_systems(
            Update,
            apply.after(draw).run_if(in_state(AppMode::Character)),
        );
}

// Keep the shadow camera aligned with the illustrated key light. Fit one
// cascade to the cast so portrait shadows resolve individual features.
pub(super) fn light(commands: &mut Commands, scene: &mut Scene, distance: f32) {
    if scene.finish != Finish::Illustrated {
        if let Some((id, _)) = scene.shadow_light.take() {
            commands.entity(id).despawn();
        }
        return;
    }
    let far = (distance + 1.25).max(2.);
    let config = || {
        bevy::light::CascadeShadowConfigBuilder {
            num_cascades: 1,
            minimum_distance: (distance - 1.25).max(0.01),
            maximum_distance: far,
            ..default()
        }
        .build()
    };
    match scene.shadow_light {
        Some((id, old)) if (old - far).abs() > 0.05 => {
            commands.entity(id).insert(config());
            scene.shadow_light = Some((id, far));
        }
        Some(_) => {}
        None => {
            let id = commands
                .spawn((
                    ChildOf(scene.camera),
                    DirectionalLight {
                        illuminance: 1.,
                        shadow_maps_enabled: true,
                        shadow_depth_bias: 0.0015,
                        shadow_normal_bias: 1.35,
                        ..default()
                    },
                    Transform::default().looking_to(Vec3::new(0.55, -0.76, -0.48), Vec3::Y),
                    config(),
                    RenderLayers::layer(render_layers::LINEUP),
                    Name::new("Lineup shadow light"),
                ))
                .id();
            scene.shadow_light = Some((id, far));
        }
    }
}

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
struct Illustrated {
    #[uniform(0)]
    color: Vec4,
    // XYZ are the local head dimensions. W is negative for skin (cheek center on heads), positive for ink.
    #[uniform(1)]
    head: Vec4,
}

impl Material for Illustrated {
    fn vertex_shader() -> ShaderRef {
        "embedded://grackle/character_editor/lineup/illustrated.wesl".into()
    }
    fn fragment_shader() -> ShaderRef {
        Self::vertex_shader()
    }
    fn enable_prepass() -> bool {
        false
    }
    fn enable_shadows() -> bool {
        true
    }
}

#[derive(Component)]
struct Painted {
    original: MeshMaterial3d<StandardMaterial>,
    outline: Option<Entity>,
}

// Hard facets split vertices at hard edges. Give coincident corners the same
// extrusion direction in the ink mesh so the outline stays continuous.
fn outline_mesh(meshes: &mut Assets<Mesh>, original: &Mesh3d, part: &Part) -> Mesh3d {
    if !matches!(part, Part::Hat(..) | Part::Costume(..) | Part::Bone(..)) {
        return original.clone();
    }
    use bevy::mesh::VertexAttributeValues::Float32x3;
    let Some(mesh) = meshes.get(&original.0) else {
        return original.clone();
    };
    let (Some(Float32x3(points)), Some(Float32x3(normals))) = (
        mesh.attribute(Mesh::ATTRIBUTE_POSITION),
        mesh.attribute(Mesh::ATTRIBUTE_NORMAL),
    ) else {
        return original.clone();
    };
    let key = |p: &[f32; 3]| p.map(|x| (x * 100_000.).round() as i32);
    let mut sums = std::collections::HashMap::new();
    for (p, n) in points.iter().zip(normals) {
        *sums.entry(key(p)).or_insert(Vec3::ZERO) += Vec3::from(*n);
    }
    let smooth: Vec<_> = points
        .iter()
        .zip(normals)
        .map(|(p, n)| {
            sums[&key(p)]
                .try_normalize()
                .unwrap_or(Vec3::from(*n))
                .to_array()
        })
        .collect();
    Mesh3d(
        meshes.add(
            mesh.clone()
                .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, smooth),
        ),
    )
}

fn apply(
    mut commands: Commands,
    lineup: Res<Lineup>,
    standard: Res<Assets<StandardMaterial>>,
    mut paints: ResMut<Assets<Illustrated>>,
    mut meshes: ResMut<Assets<Mesh>>,
    pieces: Query<(
        Ref<Mesh3d>,
        Option<&MeshMaterial3d<StandardMaterial>>,
        Option<&Painted>,
    )>,
) {
    let Some(scene) = &lineup.scene else { return };
    let mut ink = None;
    let mut palette = std::collections::HashMap::new();
    for &(id, slot, ref part) in &scene.parts {
        // Keep the transparent globe in the normal blended pass.
        if matches!(part, Part::Globe) {
            continue;
        }
        let Ok((mesh, material, painted)) = pieces.get(id) else {
            continue;
        };
        if let Some(painted) = painted {
            if scene.finish != Finish::Illustrated {
                if let Some(child) = painted.outline {
                    commands.entity(child).despawn();
                }
                commands
                    .entity(id)
                    .remove::<(Painted, MeshMaterial3d<Illustrated>)>()
                    .insert(painted.original.clone());
            } else if mesh.is_changed()
                && let Some(child) = painted.outline
            {
                commands
                    .entity(child)
                    .insert(outline_mesh(&mut meshes, &mesh, part));
            }
            continue;
        }
        if scene.finish != Finish::Illustrated {
            continue;
        }
        let Some(original) = material else { continue };
        let Some(base) = standard.get(&original.0) else {
            continue;
        };
        let head = match part {
            Part::Bone(i) if slot < 4 && scene.rigs[slot].anatomy().head == Some(*i) => {
                heads::dimensions(slot, &scene.rigs[slot].bones()[*i])
                    .extend(-0.69 * STUDIES[slot].temple)
            }
            // Lids, hands and separate necks use the same light response,
            // without the portrait's local color details.
            _ if slot < 4 && original.0 == scene.paints[skin(slot)] => -Vec4::W,
            _ => Vec4::ZERO,
        };
        let handle = palette
            .entry((original.0.id(), head.to_array().map(f32::to_bits)))
            .or_insert_with(|| {
                paints.add(Illustrated {
                    color: base.base_color.to_linear().to_vec4(),
                    head,
                })
            });
        // Put the expanded copy behind every part so internal seams stay clear.
        let outline = (!matches!(part, Part::Eye(..))).then(|| {
            let black = ink.get_or_insert_with(|| {
                paints.add(Illustrated {
                    color: Vec4::ZERO,
                    head: Vec4::W,
                })
            });
            commands
                .spawn((
                    ChildOf(id),
                    bevy::light::NotShadowCaster,
                    outline_mesh(&mut meshes, &mesh, part),
                    MeshMaterial3d(black.clone()),
                    RenderLayers::layer(render_layers::LINEUP),
                ))
                .id()
        });
        commands
            .entity(id)
            .remove::<MeshMaterial3d<StandardMaterial>>()
            .insert((
                Painted {
                    original: original.clone(),
                    outline,
                },
                MeshMaterial3d(handle.clone()),
            ));
    }
}

#[test]
fn switching_finish_restores_materials_and_removes_ink() {
    use bevy::ecs::system::RunSystemOnce;
    let mut world = World::new();
    world.init_resource::<PackAssets>();
    world.init_resource::<Assets<Mesh>>();
    world.init_resource::<Assets<StandardMaterial>>();
    world.init_resource::<Assets<Illustrated>>();
    world.init_resource::<Time>();
    world.insert_resource(ClassBuilds::shipped());
    let mut images = Assets::<Image>::default();
    let mut studio = Studio::default();
    studio.images[0] = Some(images.add(Image::new_target_texture(
        64,
        64,
        TextureFormat::Rgba8UnormSrgb,
        None,
    )));
    world.insert_resource(images);
    world.insert_resource(studio);
    world.insert_resource(Lineup {
        open: true,
        ..default()
    });
    world.run_system_once(draw).unwrap();
    world.run_system_once(apply).unwrap();
    let scene = world.resource::<Lineup>().scene.as_ref().unwrap();
    let light = scene.shadow_light.unwrap().0;
    assert!(
        world
            .get::<DirectionalLight>(light)
            .unwrap()
            .shadow_maps_enabled
    );
    let id = scene.heads[3].id;
    let painted = world.get::<Painted>(id).unwrap();
    let outline = painted.outline.unwrap();
    assert!(world.get::<bevy::light::NotShadowCaster>(outline).is_some());
    let original = painted.original.0.clone();
    assert_eq!(original, scene.paints[skin(3)]);
    assert_ne!(skin(0), skin(3));
    assert_eq!(Piece::Upper.paint(3), skin(3));
    assert_eq!(Piece::Lower.paint(3), skin(3));
    let paints = world.resource::<Assets<Illustrated>>();
    for &(entity, slot, ref part) in &scene.parts {
        if slot >= 4 {
            continue;
        }
        let material = world.get::<MeshMaterial3d<Illustrated>>(entity).unwrap();
        let params = paints.get(&material.0).unwrap().head;
        let (is_skin, is_head) = match part {
            Part::Bone(i) => {
                let name = scene.rigs[slot].bones()[*i].name;
                (
                    matches!(name, "head" | "neck") || name.starts_with("hand."),
                    name == "head",
                )
            }
            Part::Costume(..) | Part::Skinned if slot == 3 => {
                let painted = world.get::<Painted>(entity).unwrap();
                (painted.original.0 == scene.paints[skin(3)], false)
            }
            Part::Eye(_, _, Piece::Upper | Piece::Lower) => (true, false),
            _ => (false, false),
        };
        assert_eq!(params.w < 0., is_skin);
        assert_eq!(params.y > 0., is_head);
    }
    assert_ne!(world.get::<Mesh3d>(id), world.get::<Mesh3d>(outline));
    world.resource_mut::<Lineup>().finish = Finish::Shaded;
    world.run_system_once(draw).unwrap();
    world.run_system_once(apply).unwrap();
    assert!(world.get_entity(light).is_err());
    assert!(world.get_entity(outline).is_err());
    assert!(world.get::<MeshMaterial3d<Illustrated>>(id).is_none());
    assert_eq!(
        world.get::<MeshMaterial3d<StandardMaterial>>(id).unwrap().0,
        original
    );
}

#[test]
fn split_costume_corners_expand_together() {
    use bevy::mesh::VertexAttributeValues::Float32x3;
    let mut meshes = Assets::<Mesh>::default();
    let source = Mesh3d(meshes.add(Cuboid::default()));
    let ink = outline_mesh(&mut meshes, &source, &Part::Costume(0, Transform::IDENTITY));
    let mesh = meshes.get(&ink.0).unwrap();
    let Some(Float32x3(points)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
        panic!()
    };
    let Some(Float32x3(normals)) = mesh.attribute(Mesh::ATTRIBUTE_NORMAL) else {
        panic!()
    };
    assert_ne!(ink, source);
    for (point, normal) in points.iter().zip(normals) {
        assert!(
            Vec3::from(*point)
                .normalize()
                .abs_diff_eq(Vec3::from(*normal), 1e-5)
        );
    }
}
