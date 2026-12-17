//! Bodies as geometry: one child entity per bone, carrying that bone's mesh,
//! rigidly placed by that bone. Nothing tests against the mesh.
//!
//! Geometry is authored in bone space, so a skinned version would replace
//! [`pose_body_meshes`] and leave [`crate::common::skeleton::mesh`] alone.
//! Parts are placed in body-local space, so a moving body carries its mesh
//! even on a frame this does not run.
//!
//! Meshes are cached per build ([`Build`]), not per body: sixty bodies in
//! an animation grid are ten meshes.

use bevy::platform::collections::HashMap;
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use bevy::transform::TransformSystems;

use crate::common::air_lit::{self, lit, LitMaterial};

use crate::character_editor::cast;
use crate::common::class::Class;
use crate::common::flame::OnFire;
use crate::common::noise::NoiseTile;
use crate::common::skeleton::mesh::body_meshes;
use crate::common::assets::Assets as PackAssets;
use crate::common::skeleton::clip::Clip;
use crate::common::skeleton::rig::{Build, Part};
use crate::prop::baked::{BakedProp, PropCache, SurfaceMaterials};
use crate::common::skeleton::{Pose, Skeleton};
use crate::common::player_color::PlayerColor;
use crate::common::team::Team;
use crate::game::player::{LocalPlayer, Player, ViewMode, Watched};
use crate::game::ragdoll::Ragdoll;
use crate::game::skeleton::SkeletonRoot;

/// A body that has had its parts built, holding them so they can be rebuilt.
/// Not `Children`: held weapon parts hang off the body too.
#[derive(Component, Debug)]
pub struct BodyMesh {
    parts: Vec<Entity>,
    /// The [`BakedProp::bake`] of the build's model the parts were made from, if it had one.
    model_bake: Option<u64>,
}

/// One drawn bone: an index into [`Skeleton::posed_bones`]'s list, read per
/// bone per frame.
#[derive(Component, Clone, Copy, Debug)]
pub struct BoneMesh(pub usize);

/// Drawn as part of this body, so hidden from inside its own head: bone meshes
/// and held weapon parts.
#[derive(Component)]
pub struct FirstPersonHidden;

/// A body's color when it has no team and no [`PlayerColor`], which both
/// outrank it: who a body is, and above all which side, is what must read
/// across a room.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct BodyTint(pub Color);

pub const DEFAULT_BODY_COLOR: Color = Color::srgb(0.62, 0.64, 0.70);

/// The emissive light of a body on fire, in linear light. A glow rather than a
/// hue shift, so it reads the same on all four team colors. Faint, since the
/// afterburn's flames ([`crate::game::flame_jet`]) are what show it.
pub const BURNING_GLOW: LinearRgba = LinearRgba::rgb(0.24, 0.055, 0.006);

/// How a body is drawn. Also the material cache's key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyLook {
    pub color: Color,
    pub burning: bool,
}

impl BodyLook {
    /// Color to eight bits a channel, plus the fire.
    fn key(self) -> ([u8; 4], bool) {
        (self.color.to_srgba().to_u8_array(), self.burning)
    }
}

/// What a body looks like. Burning is an input here rather than written onto
/// [`BodyTint`], which would have to be restored when the fire went out.
pub fn body_look(
    team: Option<&Team>,
    player: Option<&PlayerColor>,
    tint: Option<&BodyTint>,
    burning: Option<&OnFire>,
) -> BodyLook {
    BodyLook {
        color: team
            .map(|team| team.color())
            .or_else(|| player.map(|player| player.color()))
            .or_else(|| tint.map(|tint| tint.0))
            .unwrap_or(DEFAULT_BODY_COLOR),
        burning: burning.is_some(),
    }
}

/// One material per look: four teams alight or not is eight materials, not
/// one per body.
#[derive(Resource, Default)]
pub struct BodyMaterials {
    made: HashMap<([u8; 4], bool), Handle<LitMaterial>>,
    noise: Option<Handle<Image>>,
}

impl BodyMaterials {
    /// `pub(crate)` for the viewmodel's arms.
    pub(crate) fn get(
        &mut self,
        look: BodyLook,
        materials: &mut Assets<LitMaterial>,
    ) -> Handle<LitMaterial> {
        self.made
            .entry(look.key())
            .or_insert_with(|| {
                let mut material = lit(StandardMaterial {
                    base_color: look.color,
                    emissive: if look.burning { BURNING_GLOW } else { LinearRgba::BLACK },
                    perceptual_roughness: 0.85,
                    // Coverage writes depth, so overlapping parts do not show through each other.
                    alpha_mode: match look.color.alpha() < 1.0 {
                        true => AlphaMode::AlphaToCoverage,
                        false => AlphaMode::Opaque,
                    },
                    ..default()
                });
                if look.burning && let Some(tile) = &self.noise {
                    material.extension.set_burning_glow(tile.clone());
                }
                materials.add(material)
            })
            .clone()
    }
}

#[derive(Resource, Default)]
pub struct BodyMeshCache(HashMap<BuildKey, (Option<u64>, Vec<Handle<Mesh>>)>);

impl BodyMeshCache {
    /// One handle per bone, in [`Skeleton::bones`] order, built again when the build's model is
    /// baked anew.
    /// Public so the viewmodel's forearms use the same meshes.
    pub fn handles(
        &mut self,
        skeleton: &Skeleton,
        model: Option<&BakedProp>,
        meshes: &mut Assets<Mesh>,
    ) -> &Vec<Handle<Mesh>> {
        let bake = model.map(|model| model.bake);
        let entry = self.0.entry(BuildKey::of(skeleton.build())).or_insert((bake, Vec::new()));
        if entry.1.is_empty() || entry.0 != bake {
            let pieces: Vec<(u32, u32, u32, Mesh)> = model
                .into_iter()
                .flat_map(|model| &model.parts)
                .filter_map(|part| {
                    let body = part.body;
                    Some((body.feature.0, body.index, body.of, meshes.get(&part.mesh)?.clone()))
                })
                .collect();
            let bound = bound_meshes(skeleton, &skeleton.build().parts, &pieces);
            *entry = (
                bake,
                body_meshes(skeleton)
                    .into_iter()
                    .zip(bound)
                    .map(|(generated, bound)| meshes.add(bound.unwrap_or(generated)))
                    .collect(),
            );
        }
        &entry.1
    }

    /// For a build nothing will ask for again: a character editor slider makes one per frame of a
    /// drag. A body still drawn in it keeps its parts' handles until rebuilt.
    pub fn forget(&mut self, build: &Build) {
        self.0.remove(&BuildKey::of(build));
    }
}

/// A [`Build`] as bit patterns: the rig, its scale, girth and belly, its lengths, its model and
/// its parts. Exact equality is right: the numbers are copied from a body file, not computed.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct BuildKey(String, [u32; 3], Vec<(String, u32)>, Option<String>, Vec<Part>);

impl BuildKey {
    fn of(build: &Build) -> BuildKey {
        BuildKey(
            build.kind().to_string(),
            [build.scale.to_bits(), build.girth.to_bits(), build.belly.to_bits()],
            build.lengths.iter().map(|(name, meters)| (name.clone(), meters.to_bits())).collect(),
            build.model.clone(),
            build.parts.clone(),
        )
    }
}

/// For each bone, the model's pieces its parts name, taken into that bone's frame in the rest
/// pose, as one mesh; `None` for a bone with no part, or whose parts name nothing in the model.
/// A piece is a prop body's `(feature, index, of)` and one of its meshes, in the prop's frame,
/// which is the body's: feet at the origin, facing `-Z`.
pub fn bound_meshes(skeleton: &Skeleton, parts: &[Part], pieces: &[(u32, u32, u32, Mesh)]) -> Vec<Option<Mesh>> {
    let mut rest = Vec::with_capacity(skeleton.bones().len());
    skeleton.each_posed_bone(&Pose::rest(), &Transform::IDENTITY, |bone| rest.push((bone.head, bone.rotation)));
    (0..skeleton.bones().len())
        .map(|index| {
            let on: Vec<&Mesh> = parts
                .iter()
                .filter(|part| skeleton.index_of(&part.bone) == Some(index))
                .flat_map(|part| {
                    pieces
                        .iter()
                        .filter(move |(feature, at, of, _)| (*feature, *at, *of) == (part.feature, part.index, part.of))
                        .map(|(.., mesh)| mesh)
                })
                .collect();
            let (head, rotation) = rest[index];
            (!on.is_empty()).then(|| into_bone_space(&on, head, rotation))
        })
        .collect()
}

/// `meshes` as one, moved from the body's frame into a bone's whose head and rotation are given.
/// Laid out as a generated bone mesh is, positions, normals and UVs, so both draw with one pipeline.
fn into_bone_space(meshes: &[&Mesh], head: Vec3, rotation: Quat) -> Mesh {
    use bevy::mesh::{Indices, VertexAttributeValues};
    let into = rotation.inverse();
    let (mut positions, mut normals, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for mesh in meshes {
        let Some(VertexAttributeValues::Float32x3(from)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else { continue };
        let first = positions.len() as u32;
        positions.extend(from.iter().map(|p| (into * (Vec3::from_array(*p) - head)).to_array()));
        match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
            Some(VertexAttributeValues::Float32x3(n)) if n.len() == from.len() => {
                normals.extend(n.iter().map(|n| (into * Vec3::from_array(*n)).to_array()));
            }
            _ => normals.extend(std::iter::repeat_n([0.0, 1.0, 0.0], from.len())),
        }
        match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
            Some(VertexAttributeValues::Float32x2(uv)) if uv.len() == from.len() => uvs.extend_from_slice(uv),
            _ => uvs.extend(std::iter::repeat_n([0.0, 0.0], from.len())),
        }
        match mesh.indices() {
            Some(found) => indices.extend(found.iter().map(|i| first + i as u32)),
            None => indices.extend(first..positions.len() as u32),
        }
    }
    Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// What baking a build's model needs. Optional, since the game's tests run with no prop cache;
/// without one every bone keeps its generated mesh.
#[derive(bevy::ecs::system::SystemParam)]
pub struct BodyModels<'w> {
    cache: Option<ResMut<'w, PropCache>>,
    packs: Option<Res<'w, PackAssets>>,
    surfaces: Option<ResMut<'w, SurfaceMaterials>>,
    clips: Option<ResMut<'w, Assets<Clip>>>,
}

impl BodyModels<'_> {
    /// A system with `BodyModels` cannot also take `Res<Assets<Clip>>`.
    pub fn clips(&self) -> Option<&Assets<Clip>> {
        self.clips.as_deref()
    }

    pub fn model(&mut self, build: &Build, meshes: &mut Assets<Mesh>, materials: &mut Assets<LitMaterial>) -> Option<&BakedProp> {
        let name = build.model.as_deref()?;
        let (Some(cache), Some(packs), Some(surfaces), Some(clips)) =
            (self.cache.as_mut(), self.packs.as_ref(), self.surfaces.as_mut(), self.clips.as_mut())
        else {
            return None;
        };
        cache.ensure(name, packs, meshes, materials, surfaces, clips)
    }
}

/// Marks a body's rig changed, so [`build_body_meshes`] dresses it again, when its build's model
/// was baked anew or forgotten since its parts were made: saved in the prop editor, or the
/// server's copy arriving on a client.
fn rebuild_for_new_models(
    models: Option<Res<PropCache>>,
    mut seen: Local<(u64, u64)>,
    mut bodies: Query<(&mut Skeleton, &BodyMesh)>,
) {
    let Some(models) = models else { return };
    let now = (models.generation(), models.bakes());
    if *seen == now {
        return;
    }
    *seen = now;
    for (mut skeleton, mesh) in &mut bodies {
        let Some(name) = skeleton.build().model.as_deref() else { continue };
        if !models.knows(name) || models.get(name).map(|model| model.bake) != mesh.model_bake {
            skeleton.set_changed();
        }
    }
}

pub struct BodyMeshPlugin;

impl Plugin for BodyMeshPlugin {
    fn build(&self, app: &mut App) {
        air_lit::ensure(app);
        app.init_resource::<BodyMeshCache>()
            .init_resource::<cast::Wardrobe>()
            .add_systems(PostStartup, cast::prepare_cast.run_if(resource_exists::<crate::common::class::ClassBuilds>))
            .init_resource::<BodyMaterials>()
            // Headless skeleton tests can run without an image store.
            .add_systems(Startup, attach_noise.run_if(resource_exists::<Assets<Image>>))
            // `recolor_bodies` after the build, so a body lit on the frame it
            // is dressed ends up lit.
            .add_systems(Update, (rebuild_for_new_models, build_body_meshes, recolor_bodies).chain())
            .add_systems(Update, hide_own_body)
            // Before propagation, or every body is drawn a frame behind its
            // bones.
            .add_systems(PostUpdate, (pose_body_meshes, cast::animate.run_if(resource_exists::<Time>)).before(TransformSystems::Propagate))
        ;
    }
}

fn attach_noise(world: &mut World) {
    let tile = world.get_resource_or_init::<NoiseTile>().0.clone();
    world.resource_mut::<BodyMaterials>().noise = Some(tile);
}

/// Give every body a part per bone, and rebuild them if it changes shape or
/// color. Change detection covers insertion, so this also dresses new bodies.
fn build_body_meshes(
    mut wardrobe: ResMut<cast::Wardrobe>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut cache: ResMut<BodyMeshCache>,
    mut palette: ResMut<BodyMaterials>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut models: BodyModels,
    bodies: Query<
        (
            Entity,
            &Skeleton,
            Option<&Class>,
            Option<&crate::game::hat::Cosmetics>,
            Option<&Team>,
            Option<&PlayerColor>,
            Option<&BodyTint>,
            Option<&OnFire>,
            Option<&BodyMesh>,
            Option<&Ragdoll>,
            Option<&RenderLayers>,
        ),
        Or<(Changed<Skeleton>, Changed<Class>, Changed<crate::game::hat::Cosmetics>, Changed<Team>, Changed<PlayerColor>, Changed<BodyTint>)>,
    >,
) {
    for (body, skeleton, class, cosmetics, team, player, tint, burning, existing, corpse, layers) in &bodies {
        if let Some(existing) = existing {
            for part in &existing.parts {
                commands.entity(*part).despawn();
            }
        }

        let look = body_look(team, player, tint, burning);
        let class = class.copied().or_else(|| corpse.and_then(|r| r.class));
        let cosmetics = corpse.map(|r| &r.cosmetics).or(cosmetics);
        if let Some(slot) = class.and_then(cast::slot)
            && let Some((actor, parts)) = cast::build(
                &mut wardrobe, models.cache.as_ref().map_or(0, |cache| cache.generation()),
                slot, skeleton, look, models.packs.as_deref(), cosmetics, corpse, palette.noise.clone(), layers,
                &mut commands, &mut meshes, &mut materials,
            )
        {
            hang_parts(&mut commands, body, parts.clone(), (actor, BodyMesh { parts, model_bake: None }));
            continue;
        }
        if existing.is_some() {
            commands.entity(body).remove::<cast::Actor>();
        }
        if corpse.is_some_and(|r| r.hat_only) {
            hang_parts(&mut commands, body, vec![], BodyMesh { parts: vec![], model_bake: None });
            continue;
        }
        let material = palette.get(look, &mut materials);

        let model = models.model(skeleton.build(), &mut meshes, &mut materials);
        let model_bake = model.map(|model| model.bake);
        let handles = cache.handles(skeleton, model, &mut meshes);

        let mut parts = Vec::with_capacity(handles.len());
        for (index, handle) in handles.iter().enumerate() {
            let mut part = commands.spawn((
                    BoneMesh(index),
                    FirstPersonHidden,
                    Mesh3d(handle.clone()),
                    MeshMaterial3d(material.clone()),
                    // A part per bone keeps parts in bone order; a piece hides the ones it lacks.
                    match corpse.is_none_or(|corpse| corpse.keeps(index)) {
                        true => Visibility::Inherited,
                        false => Visibility::Hidden,
                    },
                    // Overwritten by `pose_body_meshes` before it is drawn.
                    Transform::from_translation(
                        skeleton.bones()[index].head,
                    ),
                ));
            // From the first frame, or the kill cam's replay records them on the world.
            if let Some(layers) = layers {
                part.insert(layers.clone());
            }
            parts.push(part.id());
        }
        hang_parts(&mut commands, body, parts.clone(), BodyMesh { parts, model_bake });
    }
}

/// Hangs `parts`, already spawned, off `body` and inserts `then` on it, giving it a `Visibility`
/// if it has none (grid cells and spawn-point previews are spawned without one, and their parts
/// would have nothing to inherit). If `body` is gone by the time the command runs, the parts are
/// despawned instead: a system with no order against the dressing one, such as the class
/// picker's taking its portraits down, may despawn a body in the frame it is dressed.
pub fn hang_parts(commands: &mut Commands, body: Entity, parts: Vec<Entity>, then: impl Bundle) {
    commands.queue(move |world: &mut World| match world.get_entity_mut(body) {
        Ok(mut body) => {
            body.insert_if_new(Visibility::default()).add_children(&parts).insert(then);
        }
        Err(_) => {
            for part in parts {
                if let Ok(part) = world.get_entity_mut(part) {
                    part.despawn();
                }
            }
        }
    });
}

/// Swap the material when a body catches fire or goes out, rather than letting
/// `build_body_meshes` respawn every part, which a flamethrower would trigger
/// ten times a second.
fn recolor_bodies(
    mut palette: ResMut<BodyMaterials>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut extinguished: RemovedComponents<OnFire>,
    lit: Query<Entity, Added<OnFire>>,
    bodies: Query<(&BodyMesh, Option<&Team>, Option<&PlayerColor>, Option<&BodyTint>, Option<&OnFire>)>,
    actors: Query<&cast::Actor>,
    mut parts: Query<&mut MeshMaterial3d<LitMaterial>>,
) {
    // Both edges, or a body stays scorched after the fire is out.
    for body in lit.iter().chain(extinguished.read()) {
        // Undressed, or killed by the burn that lit it.
        let Ok((mesh, team, player, tint, burning)) = bodies.get(body) else { continue };

        if let Ok(actor) = actors.get(body) {
            actor.set_fire(burning.is_some(), &mut materials);
            continue;
        }
        let material = palette.get(body_look(team, player, tint, burning), &mut materials);
        for part in &mesh.parts {
            let Ok(mut slot) = parts.get_mut(*part) else { continue };
            slot.0 = material.clone();
        }
    }
}


/// Put every part where its bone is, for bodies whose rig, pose, root offset or
/// parts changed — a settled corpse or a preview is already in place. A
/// rebuilt body is caught by `Changed<BodyMesh>`, inserted with its parts.
fn pose_body_meshes(
    bodies: Query<
        (&Skeleton, &Pose, Option<&SkeletonRoot>, &BodyMesh),
        Or<(Changed<Pose>, Changed<BodyMesh>, Changed<SkeletonRoot>, Changed<Skeleton>)>,
    >,
    mut parts: Query<(&BoneMesh, &mut Transform)>,
) {
    for (skeleton, pose, offset, mesh) in &bodies {
        // The skeleton's root in the body's frame: its feet, below the center
        // of the collision box.
        let root = Transform::from_translation(offset.map_or(Vec3::ZERO, |offset| offset.0));

        // `parts` is built in bone order, so the bone being visited and the
        // part it places share an index. A part that says otherwise is placed
        // by its own bone instead — debug builds call it out, but a release
        // build should not quietly hang a shin where a forearm goes.
        let mut index = 0;
        skeleton.each_posed_bone(pose, &root, |visited| {
            let part = mesh.parts.get(index);
            index += 1;
            let Some(Ok((BoneMesh(bone_index), mut transform))) = part.map(|part| parts.get_mut(*part))
            else {
                return;
            };
            debug_assert_eq!(*bone_index, index - 1, "a part is out of bone order");
            let bone = match *bone_index == index - 1 {
                true => visited,
                false => skeleton.posed_bone(pose, &root, *bone_index),
            };
            // The mesh is already bone-sized; a scale would skew its normals.
            transform.set_if_neq(Transform {
                translation: bone.head,
                rotation: bone.rotation,
                scale: Vec3::ONE,
            });
        });
    }
}

/// Hide the body the camera is inside — ours, or the one a spectator is
/// [`Watched`] — and nobody else's. Every body is visited, so one no longer
/// watched is shown again.
pub(crate) fn hide_own_body(
    mut commands: Commands,
    view: Res<ViewMode>,
    players: Query<(Entity, Ref<Children>, Option<Ref<LocalPlayer>>, Option<Ref<Watched>>), With<Player>>,
    parts: Query<Option<&RenderLayers>, With<FirstPersonHidden>>,
    mut no_longer_ours: RemovedComponents<LocalPlayer>,
    mut no_longer_watched: RemovedComponents<Watched>,
) {
    let everybody = view.is_changed();
    let lost: Vec<Entity> = no_longer_ours.read().chain(no_longer_watched.read()).collect();
    // The body's children rather than `BodyMesh.parts`, so a hat and anything
    // else carrying the marker are covered. Held parts are `show_held_weapons`'s.
    for (body, children, ours, watched) in &players {
        fn arrived<T: Component>(marker: &Option<Ref<T>>) -> bool {
            marker.as_ref().is_some_and(|marker| marker.is_added())
        }
        if !everybody && !children.is_changed() && !arrived(&ours) && !arrived(&watched) && !lost.contains(&body) {
            continue;
        }
        let (ours, watched) = (ours.is_some(), watched.is_some());
        let wanted = crate::common::render_layers::body_layers((ours || watched) && !view.shows_own_body());
        for child in children.iter() {
            let Ok(layers) = parts.get(child) else { continue };
            // Assigned only on change, so parts are not dirtied every frame.
            if layers.cloned().unwrap_or_default() != wanted {
                commands.entity(child).insert(wanted.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
        use super::*;
    use crate::game::player::Player;
    use crate::common::class::Class;
    use crate::common::team::Team;
    use crate::common::skeleton::rig::{bone, humanoid};

    use bevy::ecs::system::RunSystemOnce;

    fn positions(mesh: &Mesh) -> Vec<Vec3> {
        match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
            Some(bevy::mesh::VertexAttributeValues::Float32x3(values)) => values.iter().copied().map(Vec3::from_array).collect(),
            _ => panic!("no positions"),
        }
    }

    /// Fails if a part is not taken into its bone's frame, so that placed at rest it is drawn where
    /// it was modeled, or if a bone with no part loses its generated mesh.
    #[test]
    fn a_bound_part_is_drawn_where_it_was_modeled() {
        let skeleton = humanoid(Build::default());
        let modeled = [Vec3::new(0.0, 1.7, 0.0), Vec3::new(0.1, 1.8, 0.0), Vec3::new(0.0, 1.8, -0.1)];
        let piece = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, modeled.map(|p| p.to_array()).to_vec());
        let parts = [Part { feature: 7, index: 0, of: 1, bone: "head".into() }];
        let other = (8, 0, 1, piece.clone());
        let bound = bound_meshes(&skeleton, &parts, &[(7, 0, 1, piece), other]);

        let head = skeleton.index_of("head").unwrap();
        let rest = skeleton.posed_bone(&Pose::rest(), &Transform::IDENTITY, head);
        let drawn: Vec<Vec3> = positions(bound[head].as_ref().unwrap()).into_iter().map(|p| rest.rotation * p + rest.head).collect();
        for (drawn, modeled) in drawn.iter().zip(modeled) {
            assert!(drawn.abs_diff_eq(modeled, 1e-5), "drawn at {drawn}, modeled at {modeled}");
        }
        assert_eq!(drawn.len(), 3, "a piece of another prop body came along");
        assert_eq!(bound.iter().filter(|mesh| mesh.is_some()).count(), 1);
    }

    /// Only the local body is hidden; `With<Player>` would hide every body.
    #[test]
    fn first_person_hides_only_the_body_the_camera_is_in() {
        let mut world = World::new();
        world.insert_resource(ViewMode::FirstPerson);

        // Children of the body, as `build_body_meshes` makes them.
        let body_with_parts = |world: &mut World, local: bool| {
            let mut body = world.spawn(Player::default());
            if local {
                body.insert(LocalPlayer);
            }
            let body = body.id();

            let mut parts: Vec<Entity> = (0..3)
                .map(|index| {
                    world
                        .spawn((BoneMesh(index), FirstPersonHidden, Visibility::Inherited, ChildOf(body)))
                        .id()
                })
                .collect();
            // A held weapon: marked the same way, not a bone.
            parts.push(
                world
                    .spawn((FirstPersonHidden, Visibility::Inherited, ChildOf(body)))
                    .id(),
            );
            parts
        };

        let mine = body_with_parts(&mut world, true);
        let theirs = body_with_parts(&mut world, false);

        world.run_system_once(hide_own_body).unwrap();
        world.flush();

        let layers = |world: &World, part: Entity| world.get::<RenderLayers>(part).cloned().unwrap_or_default();
        for part in &mine {
            assert_eq!(layers(&world, *part), RenderLayers::layer(crate::common::render_layers::INSIDE_HEAD), "our own body was left across the lens");
        }
        for part in &theirs {
            assert_eq!(layers(&world, *part), RenderLayers::layer(crate::common::render_layers::WORLD), "somebody else's body was hidden with ours");
        }
    }

    /// A burning body keeps its team color and gets a separate material.
    #[test]
    fn burning_lights_a_body_up_without_changing_whose_it_is() {
        let burning = crate::common::flame::OnFire;

        for team in Team::ALL {
            let plain = body_look(Some(&team), None, None, None);
            let alight = body_look(Some(&team), None, None, Some(&burning));

            assert_eq!(plain.color, team.color());
            assert_eq!(alight.color, team.color(), "the fire repainted a {team:?}");
            assert!(!plain.burning);
            assert!(alight.burning);
            assert_ne!(plain.key(), alight.key(), "the two share a material");
        }
    }

    #[test]
    fn a_team_outranks_a_players_color_which_outranks_a_tint_then_the_default() {
        let tint = BodyTint(Color::srgb(0.2, 0.9, 0.3));
        let player = PlayerColor { hue: 200.0 };

        assert_eq!(body_look(None, None, None, None).color, DEFAULT_BODY_COLOR);
        assert_eq!(body_look(None, None, Some(&tint), None).color, tint.0);
        assert_eq!(body_look(None, Some(&player), Some(&tint), None).color, player.color());
        assert_eq!(
            body_look(Some(&Team::Blue), Some(&player), Some(&tint), None).color,
            Team::Blue.color(),
            "which side somebody is on was hidden"
        );
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((
            bevy::asset::AssetPlugin::default(),
            bevy::render::mesh::MeshPlugin,
        ));
        app.init_asset::<StandardMaterial>();
        app.init_resource::<ViewMode>();
        app.add_plugins(BodyMeshPlugin);
        app
    }

    #[test]
    fn cast_shares_rigid_meshes_and_releases_each_actors_deformations() {
        let builds = crate::common::class::ClassBuilds::shipped();
        let mut app = app();
        app.insert_resource(builds.clone()).init_resource::<Time>().init_resource::<PackAssets>();
        app.update();
        let retained = app.world().resource::<Assets<Mesh>>().len();
        for class in [Class::Cowboy, Class::SocietyLady, Class::Strongman] {
            let bodies = [Team::Blue, Team::Red].map(|team| {
                app.world_mut().spawn((class, builds.rig_for(class), team, Pose::rest(), Transform::IDENTITY)).id()
            });
            app.update();
            let [a,b] = bodies.map(|body| {
                let world = app.world();
                world.get::<BodyMesh>(body).unwrap().parts.iter()
                    .map(|e| world.get::<Mesh3d>(*e).unwrap().0.id())
                    .collect::<std::collections::HashSet<_>>()
            });
            assert!(a.intersection(&b).count() >= 7);
            // At least the face, two hands and clothing deform independently.
            assert!(a.difference(&b).count() >= 4);
            for body in bodies { app.world_mut().despawn(body); }
            for _ in 0..4 { app.update(); }
            assert_eq!(app.world().resource::<Assets<Mesh>>().len(), retained);
            assert_eq!(app.world().resource::<Assets<LitMaterial>>().len(), 0);
        }
    }

    #[test]
    #[ignore = "manual body lifecycle timing"]
    fn cast_lifecycle_cost() {
        use std::time::Instant;
        use crate::game::{death::Dying, hat::Cosmetics, ragdoll::{BlownApart, raise_ragdolls}};
        let builds = crate::common::class::ClassBuilds::shipped();
        let mut app = app();
        app.init_resource::<Time>().init_resource::<PackAssets>()
            .init_resource::<crate::game::collision::CollisionWorld>()
            .init_resource::<crate::common::weapon::WeaponCatalog>();
        app.insert_resource(builds.clone());
        let startup=Instant::now();
        app.update();
        eprintln!("wardrobe startup {:?}",startup.elapsed());
        let retained=app.world().resource::<Assets<Mesh>>().len();

        for count in [1, 24] {
            for round in 0..6 {
                let start = Instant::now();
                let bodies: Vec<_> = (0..count).map(|i| {
                    let class = [Class::Cowboy,Class::SocietyLady,Class::Strongman][(i+round)%3];
                    app.world_mut().spawn((class,builds.rig_for(class),Team::Blue,Pose::rest(),
                        Transform::IDENTITY,GlobalTransform::default(), Cosmetics::wearing(cast::signature_hat(cast::slot(class).unwrap()).map(str::to_owned)))).id()
                }).collect();
                app.update();
                let spawn = start.elapsed();
                let live = app.world().resource::<Assets<Mesh>>().len();
                let start = Instant::now();
                if count == 1 {
                    app.world_mut().entity_mut(bodies[0]).insert((Dying,BlownApart::Torso));
                    app.world_mut().run_system_once(raise_ragdolls).unwrap();
                }
                for e in bodies { app.world_mut().despawn(e); }
                app.update();
                let death = start.elapsed();
                let peak = app.world().resource::<Assets<Mesh>>().len();
                let start = Instant::now();
                let world = app.world_mut();
                let corpses: Vec<_> = world.query_filtered::<Entity,With<Ragdoll>>().iter(world).collect();
                for e in corpses { world.despawn(e); }
                for _ in 0..4 { app.update(); }
                assert_eq!(app.world().resource::<Assets<Mesh>>().len(),retained);
                assert_eq!(app.world().resource::<Assets<LitMaterial>>().len(),0);
                eprintln!("cycle {count} {round} spawn {spawn:?} death {death:?} drain {:?} meshes {live}/{peak}/{} materials {}",start.elapsed(),app.world().resource::<Assets<Mesh>>().len(),app.world().resource::<Assets<LitMaterial>>().len());
            }
        }
    }

    #[test]
    fn fallen_cast_keeps_costumes_and_only_the_hat_gib_wears_the_hat() {
        use crate::game::{death::Dying, hat::{Cosmetics, HatPlugin, HatPart}, ragdoll::{BlownApart, raise_ragdolls}};
        let builds = crate::common::class::ClassBuilds::shipped();
        for (class, name) in [(Class::Cowboy, "cowboy_hat"), (Class::SocietyLady, "society_lady_hat"), (Class::Strongman, "top_hat")] {
            for explode in [false, true] {
                let mut app = app();
                app.add_plugins((crate::common::skeleton::ClipAssetsPlugin, HatPlugin))
                    .init_resource::<Time>().init_resource::<PackAssets>()
                    .init_resource::<crate::game::collision::CollisionWorld>()
                    .init_resource::<crate::common::weapon::WeaponCatalog>();
                let body = app.world_mut().spawn((
                    class, builds.rig_for(class), Team::Blue, Pose::rest(), Transform::IDENTITY,
                    GlobalTransform::default(), Dying, Cosmetics::wearing(Some(name.to_string())),
                )).id();
                if explode { app.world_mut().entity_mut(body).insert(BlownApart::Torso); }
                app.world_mut().run_system_once(raise_ragdolls).unwrap();
                app.world_mut().despawn(body);
                app.update();
                let world = app.world_mut();
                let mut hats = 0;
                let mut drawn = 0;
                for (r, mesh, actor, children) in world.query::<(&Ragdoll, &BodyMesh, Option<&cast::Actor>, Option<&Children>)>().iter(world) {
                    assert!(actor.is_some());
                    if r.cosmetics.hat.is_some() {
                        hats += 1;
                        assert_eq!(r.hat_only, explode);
                        assert!(children.unwrap().iter().any(|e| world.get::<HatPart>(e).is_some() || actor.unwrap().is_hat(e)));
                    }
                    for &e in &mesh.parts {
                        assert!(world.get::<Transform>(e).unwrap().translation.is_finite());
                        assert!(world.get::<BoneMesh>(e).is_none());
                        if r.hat_only { assert!(actor.unwrap().is_hat(e)); }
                        else { drawn += 1; }
                    }
                }
                assert_eq!(hats, 1);
                assert!(drawn > 0);
            }
        }
    }

    #[test]
    fn arena_cast_poses_in_game_and_keeps_its_team_accents() {
        let mut app = app();
        app.init_resource::<Time>().init_resource::<PackAssets>();
        let builds = crate::common::class::ClassBuilds::shipped();
        let bodies = [Class::Cowboy, Class::SocietyLady, Class::Strongman].map(|class| {
            app.world_mut().spawn((
                class, builds.rig_for(class), Team::Blue, Player::default(),
                Pose::rest(), Transform::IDENTITY,
            )).id()
        });
        app.update();
        for id in bodies {
            app.world_mut().get_mut::<Player>(id).unwrap().yaw = 0.4;
        }
        app.update();
        let world = app.world();
        let materials = world.resource::<Assets<LitMaterial>>();
        for id in bodies {
            assert!(world.get::<cast::Actor>(id).is_some());
            let parts = &world.get::<BodyMesh>(id).unwrap().parts;
            assert!(parts.iter().all(|&e| world.get::<Transform>(e).unwrap().translation.is_finite()));
            assert!(parts.iter().any(|&e| {
                let m = world.get::<MeshMaterial3d<LitMaterial>>(e).unwrap();
                materials.get(&m.0).unwrap().base.base_color == Team::Blue.color()
            }));
        }
    }

    /// A body with only a rig gets one part per bone.
    #[test]
    fn a_body_is_dressed_from_its_rig_alone() {
        let mut app = app();
        let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Heavy));
        let bones = skeleton.bones().len();
        let body = app
            .world_mut()
            .spawn((skeleton, Pose::rest(), Transform::IDENTITY))
            .id();

        app.update();

        let mesh = app.world().get::<BodyMesh>(body).expect("nothing was built");
        assert_eq!(mesh.parts.len(), bones);
    }

    /// The class picker's portraits as they were when Play started: a body despawned by a system
    /// whose commands are applied before `build_body_meshes`'s in the frame it is dressed.
    /// Inserting on it panicked the app; it must leave no parts behind either.
    #[test]
    fn a_body_despawned_as_it_is_dressed_leaves_nothing() {
        let mut app = app();
        let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Heavy));
        let body = app.world_mut().spawn((skeleton, Pose::rest(), Transform::IDENTITY)).id();
        app.add_systems(Update, (move |mut commands: Commands| commands.entity(body).try_despawn()).before_ignore_deferred(build_body_meshes));
        app.update();
        assert_eq!(app.world_mut().query::<&BoneMesh>().iter(app.world()).count(), 0, "parts outlived their body");
    }

    /// Fails if a piece of a body draws bones it does not have.
    #[test]
    fn a_piece_of_a_body_draws_only_its_own_bones() {
        use crate::common::skeleton::rig::bone;
        use crate::game::ragdoll::Ragdoll;

        let mut app = app();
        let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Heavy));
        let foot = skeleton.posed_bones(&Pose::rest(), &Transform::IDENTITY)[skeleton.index_of(bone::FOOT_L).unwrap()].head;
        let pieces = Ragdoll::blown_apart(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, foot);
        let piece = pieces.into_iter().max_by_key(Ragdoll::bones_kept).unwrap();
        let kept: Vec<bool> = (0..skeleton.bones().len()).map(|index| piece.keeps(index)).collect();
        assert!(kept.contains(&false), "the blast took nothing");
        let body = app.world_mut().spawn((piece, skeleton, Pose::rest(), Transform::IDENTITY)).id();

        app.update();

        let parts = app.world().get::<BodyMesh>(body).expect("nothing was built").parts.clone();
        for (index, part) in parts.iter().enumerate() {
            let hidden = app.world().get::<Visibility>(*part) == Some(&Visibility::Hidden);
            assert_eq!(hidden, !kept[index], "bone {index} drawn wrongly");
        }
    }

    /// Bodies of one build share meshes; two builds do not.
    #[test]
    fn bodies_of_one_build_share_their_meshes() {
        let mut app = app();
        for class in [Class::Heavy, Class::Heavy, Class::Scout] {
            app.world_mut()
                .spawn((humanoid(crate::common::class::ClassBuilds::shipped().of(class)), Pose::rest(), Transform::IDENTITY));
        }

        app.update();

        assert_eq!(app.world().resource::<BodyMeshCache>().0.len(), 2);
    }

    /// Each part is placed by the bone at its own index. A wrong index gives a
    /// heap of parts that each look right.
    #[test]
    fn each_part_stands_where_its_bone_does() {
        let mut app = app();
        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let head = skeleton.index_of(bone::HEAD).expect("the rig has a head");
        let expected = skeleton
            .posed_bones(&Pose::rest(), &Transform::IDENTITY)
            .swap_remove(head)
            .head;
        let body = app
            .world_mut()
            .spawn((skeleton, Pose::rest(), Transform::IDENTITY))
            .id();

        app.update();

        let part = app.world().get::<BodyMesh>(body).unwrap().parts[head];
        let placed = app.world().get::<Transform>(part).unwrap().translation;
        assert!(
            (placed - expected).length() < 1e-4,
            "the head part is at {placed}, and the head bone at {expected}",
        );
    }

    #[test]
    fn burning_teams_share_one_tile_and_extinguishing_restores_the_plain_material() {
        let mut app = app();
        app.init_asset::<Image>();
        let mut spawn = |team| {
            app.world_mut().spawn((
                humanoid(crate::common::skeleton::rig::Build::default()),
                Pose::rest(),
                Transform::IDENTITY,
                team,
                OnFire,
            )).id()
        };
        let red = spawn(Team::Red);
        let blue = spawn(Team::Blue);
        app.update();
        let material = |world: &World, body| {
            let part = world.get::<BodyMesh>(body).unwrap().parts[0];
            let handle = world.get::<MeshMaterial3d<LitMaterial>>(part).unwrap();
            world.resource::<Assets<LitMaterial>>().get(&handle.0).unwrap().clone()
        };
        let tile = &app.world().resource::<NoiseTile>().0;
        for body in [red, blue] {
            let lit = material(app.world(), body);
            assert_eq!(lit.extension.triplanar_color.as_ref(), Some(tile));
            assert!(lit.extension.triplanar.w > 0.0);
            assert_eq!(lit.base.emissive, BURNING_GLOW);
        }
        app.world_mut().entity_mut(red).remove::<OnFire>();
        app.update();
        let plain = material(app.world(), red);
        assert_eq!(plain.base.base_color, Team::Red.color());
        assert_eq!(plain.base.emissive, LinearRgba::BLACK);
        assert!(plain.extension.triplanar_color.is_none());
    }

    /// Bodies with the same tint share one material.
    #[test]
    fn a_tint_paints_a_body_without_multiplying_materials() {
        let mut app = app();
        let green = Color::srgb(0.13, 0.95, 0.35);
        let rig = || (humanoid(crate::common::skeleton::rig::Build::default()), Pose::rest(), Transform::IDENTITY);

        let plain = app.world_mut().spawn(rig()).id();
        let first = app.world_mut().spawn((rig(), BodyTint(green))).id();
        let second = app.world_mut().spawn((rig(), BodyTint(green))).id();

        app.update();

        let material = |body: Entity| {
            let part = app.world().get::<BodyMesh>(body).expect("dressed").parts[0];
            app.world()
                .get::<MeshMaterial3d<LitMaterial>>(part)
                .expect("a part is painted")
                .0
                .clone()
        };

        assert_eq!(material(first), material(second), "two green bodies, two materials");
        assert_ne!(material(plain), material(first), "the tint was ignored");
        // The default and the green, and nothing else.
        assert_eq!(app.world().resource::<BodyMaterials>().made.len(), 2);
    }

    /// Changing build replaces the old parts rather than keeping them.
    #[test]
    fn changing_build_replaces_the_parts() {
        let mut app = app();
        let body = app
            .world_mut()
            .spawn((humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Scout)), Pose::rest(), Transform::IDENTITY))
            .id();
        app.update();

        let before = app.world().get::<BodyMesh>(body).unwrap().parts.clone();
        app.world_mut()
            .entity_mut(body)
            .insert(humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Heavy)));
        app.update();

        let after = app.world().get::<BodyMesh>(body).unwrap().parts.clone();
        assert!(before.iter().all(|part| !after.contains(part)), "old parts were kept");
        for part in before {
            assert!(app.world().get_entity(part).is_err(), "an old part is still around");
        }
    }

    /// When each of a body's parts last had its `Transform` written.
    fn part_ticks(app: &App, body: Entity) -> Vec<bevy::ecs::change_detection::Tick> {
        app.world()
            .get::<BodyMesh>(body)
            .unwrap()
            .parts
            .iter()
            .map(|part| {
                app.world()
                    .entity(*part)
                    .get_change_ticks::<Transform>()
                    .unwrap()
                    .changed
            })
            .collect()
    }

    /// A body nothing moved leaves its parts alone, and a pose that moved one
    /// arm writes that arm and not the legs.
    ///
    /// A settled corpse and a spawn point's preview are the case: rewriting
    /// their parts every frame hands every one of them to propagation, and
    /// undoes the ragdoll's own care not to touch a sleeping corpse's pose.
    #[test]
    fn a_body_that_did_not_move_leaves_its_parts_alone() {
        let mut app = app();
        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let forearm = skeleton.index_of(bone::FOREARM_R).unwrap();
        let shin = skeleton.index_of(bone::SHIN_L).unwrap();
        let body = app
            .world_mut()
            .spawn((skeleton, Pose::rest(), Transform::IDENTITY))
            .id();
        app.update();
        let dressed = part_ticks(&app, body);

        app.update();
        assert_eq!(part_ticks(&app, body), dressed, "a still body's parts were rewritten");

        let bent = Quat::from_rotation_x(1.0);
        app.world_mut().get_mut::<Pose>(body).unwrap().set(bone::FOREARM_R, bent);
        app.update();
        let moved = part_ticks(&app, body);
        assert_ne!(moved[forearm], dressed[forearm], "the bent forearm was not placed");
        assert_eq!(moved[shin], dressed[shin], "a leg was rewritten for an arm moving");

        let skeleton = app.world().get::<Skeleton>(body).unwrap();
        let mut pose = Pose::rest();
        pose.set(bone::FOREARM_R, bent);
        let expected = skeleton.posed_bones(&pose, &Transform::IDENTITY).swap_remove(forearm);
        let part = app.world().get::<BodyMesh>(body).unwrap().parts[forearm];
        let placed = app.world().get::<Transform>(part).unwrap();
        assert!((placed.translation - expected.head).length() < 1e-4);
        assert!(placed.rotation.angle_between(expected.rotation) < 1e-3);
    }

    /// A body rebuilt as another build is placed on the frame its new parts
    /// exist, root offset and all, though its pose did not change.
    ///
    /// The rebuild is the one input that is not the pose, and the parts are
    /// spawned at their bones' rest heads — near enough to look right in a
    /// test that only checks one bone, and off by the root offset everywhere.
    #[test]
    fn a_rebuilt_body_is_placed_on_the_frame_its_parts_exist() {
        let mut app = app();
        let offset = Vec3::new(0.0, -0.9, 0.0);
        let body = app
            .world_mut()
            .spawn((
                humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Scout)),
                Pose::rest(),
                SkeletonRoot(offset),
                Transform::IDENTITY,
            ))
            .id();
        app.update();
        app.update();

        app.world_mut()
            .entity_mut(body)
            .insert(humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Heavy)));
        app.update();

        let skeleton = app.world().get::<Skeleton>(body).unwrap();
        let expected = skeleton.posed_bones(&Pose::rest(), &Transform::from_translation(offset));
        let parts = &app.world().get::<BodyMesh>(body).unwrap().parts;
        assert_eq!(parts.len(), expected.len());
        for (part, bone) in parts.iter().zip(&expected) {
            let placed = app.world().get::<Transform>(*part).unwrap();
            assert!(
                (placed.translation - bone.head).length() < 1e-4
                    && placed.rotation.dot(bone.rotation).abs() > 1.0 - 1.0e-6,
                "{} is at {} {:?}, and its bone at {} {:?}",
                bone.name,
                placed.translation, placed.rotation,
                bone.head, bone.rotation,
            );
        }
    }
}
