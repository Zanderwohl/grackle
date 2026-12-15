//! Draws the sun map: every solid face turned away from the sun, seen from the sun, into an image
//! of depths that [`crate::common::air_lit`]'s shader reads. What it draws and where is
//! [`crate::common::sun_map`]'s. Added in `launch.rs`, since it renders. See
//! documentation/lighting.md.
//!
//! The camera draws every frame while there is a map. It is one draw of a static mesh, and drawing
//! once would race the pipeline's compilation, which on some platforms finishes frames later and
//! would leave the map empty, so everything sunlit.
//!
//! The fine map is drawn every frame round the view, from a shadow proxy for every mesh under a
//! [`FineShadowCaster`]. It holds no walls: with them, reading it cost 4 ms a frame on Canyon.

use std::hash::{Hash, Hasher};

use bevy::asset::{embedded_asset, RenderAssetUsages};
use bevy::camera::visibility::{NoFrustumCulling, RenderLayers};
use bevy::camera::{Hdr, RenderTarget, ScalingMode};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, MeshVertexBufferLayoutRef, PrimitiveTopology};
use bevy::pbr::{MaterialPipeline, MaterialPipelineKey};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, Face as CullFace, RenderPipelineDescriptor, SpecializedMeshPipelineError, TextureFormat,
};
use bevy::shader::ShaderRef;

use crate::common::air_lit::LitMaterial;
use crate::common::palette::Palette;
use crate::common::render_layers::{SUN_MAP, SUN_MAP_FINE};
use crate::editor::multicam::Multicam;
use crate::game::player::PlayerCamera;
use crate::common::sky::SunPosition;
use crate::common::stable_hash::Fnv;
use crate::common::sun_map::{caster_triangles, PlaceSunMaps, SunFrame, SunMap, SunMapUniform, FINE_SLACK, FINE_TEXELS, NOTHING};
use crate::common::sunlight;
use crate::common::world_surface::Face;
use crate::tool::room::RoomSurfaces;
use crate::common::team::Side;
use crate::tool::bakes::BakedRoomGeometry;
use crate::tool::sun_bake::{sky_per_face, sky_slots, SunBake};

/// Writes each fragment's distance from the near plane, encoded as
/// [`crate::common::sun_map::encode`] does.
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug, Default)]
pub struct SunDepthMaterial {
    /// Toward the sun in `xyz`, the near plane along it in `w`.
    #[uniform(0)]
    toward: Vec4,
    /// `x`: meters from the near plane to the far one.
    #[uniform(1)]
    range: Vec4,
}

impl SunDepthMaterial {
    pub fn for_frame(frame: &SunFrame) -> Self {
        SunDepthMaterial { toward: frame.toward.extend(frame.near), range: Vec4::new(frame.range, 0.0, 0.0, 0.0) }
    }
}

impl Material for SunDepthMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://grackle/game/sun_map.wesl".into()
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // Only casters are in the mesh, so neither side is culled.
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

/// The depth material for things that move. It culls the faces toward the sun, so a lit face is
/// not shaded by itself, and a body's arm or weapon still shades the rest of it.
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug, Default)]
pub struct FineCasterMaterial {
    #[uniform(0)]
    toward: Vec4,
    #[uniform(1)]
    range: Vec4,
}

impl FineCasterMaterial {
    fn for_frame(frame: &SunFrame) -> Self {
        FineCasterMaterial { toward: frame.toward.extend(frame.near), range: Vec4::new(frame.range, 0.0, 0.0, 0.0) }
    }
}

impl Material for FineCasterMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://grackle/game/sun_map.wesl".into()
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // Meshes wind counter-clockwise seen from outside, and the camera looks from the sun.
        descriptor.primitive.cull_mode = Some(CullFace::Front);
        Ok(())
    }
}

/// On a root whose meshes cast into the fine map: a body, a corpse or gib, a placed prop, a weapon in
/// hand, a projectile. A mesh marked `NotShadowCaster` (a flash, a beam) does not.
#[derive(Component, Default, Clone, Copy)]
pub struct FineShadowCaster;

/// A child of a mesh under a [`FineShadowCaster`], drawing it into the fine map. The mesh cannot
/// join the layer itself, since every camera would draw it with its own material.
#[derive(Component)]
struct ShadowProxy;

#[derive(Component)]
struct ProxiedBy(Entity);

#[derive(Resource)]
struct FineCasters(Handle<FineCasterMaterial>);

impl FromWorld for FineCasters {
    fn from_world(world: &mut World) -> Self {
        FineCasters(world.resource_mut::<Assets<FineCasterMaterial>>().add(FineCasterMaterial::default()))
    }
}

/// Only walk a subtree when it joins a caster. A mesh may also arrive on an
/// existing child, or change its handle without changing the hierarchy.
#[allow(clippy::type_complexity)]
fn keep_shadow_proxies(
    mut commands: Commands,
    casters: Res<FineCasters>,
    roots: Query<(), With<FineShadowCaster>>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    joined: Query<Entity, (Or<(Added<FineShadowCaster>, Changed<ChildOf>)>, Without<ShadowProxy>)>,
    changed: Query<(Entity, &Mesh3d, Option<&ProxiedBy>), (Changed<Mesh3d>, Without<ShadowProxy>, Without<NotShadowCaster>)>,
    meshes: Query<&Mesh3d, (Without<ProxiedBy>, Without<ShadowProxy>, Without<NotShadowCaster>)>,
    mut proxies: Query<&mut Mesh3d, With<ShadowProxy>>,
    mut pending: Local<bevy::platform::collections::HashSet<Entity>>,
) {
    let casts = |entity| roots.contains(entity) || parents.iter_ancestors(entity).any(|parent| roots.contains(parent));
    for (entity, mesh, proxied) in &changed {
        if let Some(ProxiedBy(proxy)) = proxied {
            if let Ok(mut drawn) = proxies.get_mut(*proxy)
                && drawn.0 != mesh.0
            {
                drawn.0 = mesh.0.clone();
            }
        } else if casts(entity) {
            pending.insert(entity);
        }
    }
    for root in &joined {
        if casts(root) {
            pending.extend(std::iter::once(root).chain(children.iter_descendants(root)).filter(|e| meshes.contains(*e)));
        }
    }
    for entity in pending.drain() {
        let Ok(mesh) = meshes.get(entity) else { continue };
        let proxy = commands
            .spawn((
                ShadowProxy,
                Mesh3d(mesh.0.clone()),
                MeshMaterial3d(casters.0.clone()),
                RenderLayers::layer(SUN_MAP_FINE),
                NotShadowCaster,
                Transform::default(),
                Visibility::Inherited,
                ChildOf(entity),
            ))
            .id();
        commands.entity(entity).try_insert(ProxiedBy(proxy));
    }
}

#[derive(Component)]
struct FineMapCamera;

#[derive(Default)]
struct FineDrawn {
    camera: Option<Entity>,
    frame: Option<SunFrame>,
}

/// Where the fine map is centered: the play camera, else the map editor's perspective viewport.
fn the_view(views: &Query<(&Camera, &GlobalTransform, &Projection, Has<PlayerCamera>), (Or<(With<PlayerCamera>, With<Multicam>)>, Without<FineMapCamera>)>) -> Option<Vec3> {
    let active = || views.iter().filter(|(camera, ..)| camera.is_active);
    active()
        .find(|(.., play)| *play)
        .or_else(|| active().find(|(_, _, projection, _)| matches!(projection, Projection::Perspective(_))))
        .map(|(_, at, ..)| at.translation())
}

/// Moves the fine map only once the view is [`FINE_SLACK`] from its center, level, since moving it
/// changes every lit material.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn draw_the_fine_map(
    mut commands: Commands,
    mut map: ResMut<SunMap>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<FineCasterMaterial>>,
    casters: Res<FineCasters>,
    views: Query<(&Camera, &GlobalTransform, &Projection, Has<PlayerCamera>), (Or<(With<PlayerCamera>, With<Multicam>)>, Without<FineMapCamera>)>,
    mut cameras: Query<(&mut Camera, &mut Transform, &mut Projection), (With<FineMapCamera>, Without<PlayerCamera>, Without<Multicam>)>,
    mut drawn: Local<FineDrawn>,
) {
    let frame = map.frame.filter(|_| map.uniform.flags.x == 1);
    let (Some(frame), Some(view)) = (frame, the_view(&views)) else {
        if let Some(camera) = drawn.camera
            && let Ok((mut camera, ..)) = cameras.get_mut(camera)
            && camera.is_active
        {
            camera.is_active = false;
        }
        if map.fine.flags.x != 0 || map.fine_center.is_some() {
            map.fine = SunMapUniform::default();
            map.fine_center = None;
        }
        drawn.frame = None;
        return;
    };
    let moved = map.fine_center.is_none_or(|center| (view - center).xz().length() > FINE_SLACK);
    if !moved && drawn.frame == Some(frame) {
        if let Some(camera) = drawn.camera
            && let Ok((mut camera, ..)) = cameras.get_mut(camera)
            && !camera.is_active
        {
            camera.is_active = true;
        }
        return;
    }
    let center = if moved { view } else { map.fine_center.unwrap_or(view) };
    let fine = frame.fine(center);
    if drawn.frame.is_none_or(|was| was.toward != frame.toward || was.near != frame.near || was.range != frame.range)
        && let Some(mut material) = materials.get_mut(&casters.0)
    {
        *material = FineCasterMaterial::for_frame(&frame);
    }
    drawn.frame = Some(frame);

    let image = match &map.fine_image {
        Some(image) => image.clone(),
        None => images.add(Image::new_target_texture(FINE_TEXELS, FINE_TEXELS, TextureFormat::Rgba16Float, None)),
    };
    match drawn.camera.and_then(|camera| cameras.get_mut(camera).ok()) {
        Some((mut camera, mut transform, mut projection)) => {
            camera.is_active = true;
            *transform = fine.camera();
            *projection = projection_for(&fine);
        }
        None => {
            drawn.camera = Some(
                commands
                    .spawn((FineMapCamera, sun_camera(image.clone(), projection_for(&fine), fine.camera(), SUN_MAP_FINE, -9), Name::new("Fine sun map camera")))
                    .id(),
            );
        }
    }
    map.fine_image = Some(image);
    map.fine = fine.uniform(sunlight::SUN_RADIUS.tan());
    map.fine_center = Some(center);
}

#[derive(Component)]
struct SunMapCamera;

/// The orthographic box a depth camera draws `frame` through, from its near plane.
pub(crate) fn projection_for(frame: &SunFrame) -> Projection {
    Projection::Orthographic(OrthographicProjection {
        near: -0.01,
        far: frame.range + 0.01,
        scaling_mode: ScalingMode::Fixed { width: frame.side, height: frame.side },
        ..OrthographicProjection::default_3d()
    })
}

/// As the sun map's camera is set up: the view's half of its pipeline key. The sky pass's
/// direction maps are drawn by cameras set up the same way.
pub(crate) fn sun_camera(target: Handle<Image>, projection: Projection, transform: Transform, layer: usize, order: isize) -> impl Bundle {
    let clear = Color::LinearRgba(LinearRgba::new(NOTHING, 0.0, 0.0, 1.0));
    (
        Camera3d::default(),
        Camera { order, clear_color: ClearColorConfig::Custom(clear), ..default() },
        RenderTarget::Image(target.into()),
        // A float main texture keeps the encoded depths; tonemapping, dithering and
        // multisampling would each change them.
        Hdr,
        Msaa::Off,
        Tonemapping::None,
        DebandDither::Disabled,
        projection,
        transform,
        RenderLayers::layer(layer),
    )
}

/// Compiles the sun map's pipeline, and the walls' (a `LitMaterial` with a lightmap) for the views
/// that draw the world, before either is first drawn. Each mesh is one point, so nothing is
/// rasterized.
fn warm_up_the_sun_map(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut depth: ResMut<Assets<SunDepthMaterial>>,
    mut lit: ResMut<Assets<LitMaterial>>,
    mut fine_casters: ResMut<Assets<FineCasterMaterial>>,
    gate: Option<Res<crate::game::warm_up::WarmUpGate>>,
) {
    use crate::game::warm_up::WarmUp;

    let mut casters = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    casters.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 1.0, 0.0]; 3]);
    casters.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, -1.0, 0.0]; 3]);
    casters.insert_indices(Indices::U32(vec![0, 1, 2]));
    let target = images.add(Image::new_target_texture(4, 4, TextureFormat::Rgba16Float, None));
    let projection = Projection::Orthographic(OrthographicProjection {
        scaling_mode: ScalingMode::Fixed { width: 1.0, height: 1.0 },
        ..OrthographicProjection::default_3d()
    });
    let mut camera = commands.spawn((WarmUp, sun_camera(target, projection, Transform::default(), SUN_MAP, -10), Name::new("Warm-up camera (sun map)")));
    let movers = fine_casters.add(FineCasterMaterial::default());
    if !crate::game::warm_up::is_open(gate) {
        camera.insert(Camera { is_active: false, order: -10, ..default() });
    }
    let casters = meshes.add(casters);
    commands.spawn((
        WarmUp,
        Mesh3d(casters.clone()),
        MeshMaterial3d(depth.add(SunDepthMaterial::default())),
        RenderLayers::layer(SUN_MAP),
        NoFrustumCulling,
        NotShadowCaster,
        Transform::default(),
        Visibility::default(),
    ));
    commands.spawn((
        WarmUp,
        Mesh3d(casters),
        MeshMaterial3d(movers),
        RenderLayers::layer(SUN_MAP),
        NoFrustumCulling,
        NotShadowCaster,
        Transform::default(),
        Visibility::default(),
    ));

    // Laid out as a room slot's mesh is.
    let mut wall = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    wall.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, 0.0, -1.0]; 3]);
    wall.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 3]);
    wall.insert_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.5, 0.5]; 3]);
    wall.insert_attribute(Mesh::ATTRIBUTE_UV_1, vec![[0.5, 0.5]; 3]);
    wall.insert_attribute(Mesh::ATTRIBUTE_TANGENT, vec![[1.0, 0.0, 0.0, 1.0]; 3]);
    wall.insert_indices(Indices::U32(vec![0, 1, 2]));
    commands.spawn((
        WarmUp,
        Mesh3d(meshes.add(wall)),
        MeshMaterial3d(lit.add(crate::common::air_lit::map_lit(StandardMaterial::default()))),
        RenderLayers::layer(crate::common::render_layers::WARM_UP),
        NoFrustumCulling,
        NotShadowCaster,
        Transform::default(),
        Visibility::default(),
    ));
}

#[derive(Component)]
struct SunMapCasters;

/// What the map was last drawn from, and the entities drawing it.
#[derive(Default)]
struct Drawn {
    from: Option<u64>,
    skipped: Option<bool>,
    camera: Option<Entity>,
    casters: Option<Entity>,
    mesh: Option<Handle<Mesh>>,
    material: Option<Handle<SunDepthMaterial>>,
}

#[allow(clippy::too_many_arguments)]
fn draw_the_sun_map(
    mut commands: Commands,
    bakes: Query<&BakedRoomGeometry>,
    paint: Query<(Option<&RoomSurfaces>, Option<&Side>)>,
    palette: Res<Palette>,
    position: Res<SunPosition>,
    sun_bake: Res<SunBake>,
    mut map: ResMut<SunMap>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<SunDepthMaterial>>,
    mut cameras: Query<(&mut Camera, &mut Transform, &mut Projection, &mut RenderTarget), With<SunMapCamera>>,
    mut drawn: Local<Drawn>,
    frames: Res<bevy::diagnostic::FrameCount>,
    changed: Query<(), Or<(Changed<BakedRoomGeometry>, Changed<RoomSurfaces>, Changed<Side>)>>,
    (mut rebuilt, mut unpainted, mut unsided): (
        RemovedComponents<BakedRoomGeometry>, RemovedComponents<RoomSurfaces>, RemovedComponents<Side>,
    ),
) {
    let removed = rebuilt.read().count() + unpainted.read().count() + unsided.read().count();
    let off = sun_bake.skips_the_bake();
    if drawn.skipped == Some(off) && removed == 0 && !position.is_changed() && !palette.is_changed() && changed.is_empty() {
        return;
    }
    drawn.skipped = Some(off);
    let toward = position.toward();
    // By what the rooms are, not by entity, which a client adopting a map renumbers.
    let mut rooms: Vec<(&BakedRoomGeometry, [bool; 3])> = bakes
        .iter()
        .map(|baked| {
            let (surfaces, side) = paint.get(baked.room).unwrap_or((None, None));
            (baked, sky_slots(&palette, surfaces, side.copied()))
        })
        .collect();
    rooms.sort_by_key(|(baked, sky)| (baked.faces_hash, *sky));
    let mut hasher = Fnv::default();
    toward.to_array().map(f32::to_bits).hash(&mut hasher);
    off.hash(&mut hasher);
    for (baked, sky) in &rooms {
        (baked.faces_hash, sky).hash(&mut hasher);
    }
    let from = hasher.finish();
    if drawn.from == Some(from) {
        return;
    }
    drawn.from = Some(from);
    map.drawn_at = frames.0;

    let mut faces: Vec<(&Face, bool)> = Vec::new();
    for (baked, sky) in &rooms {
        faces.extend(baked.faces.iter().zip(sky_per_face(&baked.faces, *sky)));
    }
    let frame = (!off)
        .then(|| SunFrame::of(toward, faces.iter().filter(|(_, sky)| *sky).map(|(face, _)| *face), faces.iter().map(|(face, _)| *face)))
        .flatten();
    let Some(frame) = frame else {
        if let Some(camera) = drawn.camera
            && let Ok((mut camera, ..)) = cameras.get_mut(camera)
        {
            camera.is_active = false;
        }
        map.uniform = SunMapUniform::default();
        map.frame = None;
        return;
    };

    let positions = caster_triangles(faces.iter().copied(), toward);
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    let count = positions.len() as u32;
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![(-toward).to_array(); positions.len()]);
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_indices(Indices::U32((0..count).collect()));

    let image = match map.image.as_ref().filter(|image| images.get(*image).is_some_and(|image| image.width() == frame.texels)) {
        Some(image) => image.clone(),
        None => images.add(Image::new_target_texture(frame.texels, frame.texels, TextureFormat::Rgba16Float, None)),
    };
    let material = SunDepthMaterial::for_frame(&frame);
    let projection = projection_for(&frame);

    match (&drawn.mesh, &drawn.material) {
        (Some(mesh_handle), Some(material_handle)) => {
            let _ = meshes.insert(mesh_handle, mesh);
            if let Some(mut existing) = materials.get_mut(material_handle) {
                *existing = material;
            }
        }
        _ => {
            let mesh = meshes.add(mesh);
            let material = materials.add(material);
            drawn.casters = Some(
                commands
                    .spawn((
                        SunMapCasters,
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(material.clone()),
                        RenderLayers::layer(SUN_MAP),
                        NoFrustumCulling,
                        NotShadowCaster,
                        Transform::default(),
                        Visibility::default(),
                        Name::new("Sun map casters"),
                    ))
                    .id(),
            );
            (drawn.mesh, drawn.material) = (Some(mesh), Some(material));
        }
    }

    match drawn.camera.and_then(|camera| cameras.get_mut(camera).ok()) {
        Some((mut camera, mut transform, mut current, mut target)) => {
            camera.is_active = true;
            *transform = frame.camera();
            *current = projection;
            if !matches!(&*target, RenderTarget::Image(drawn) if drawn.handle == image) {
                *target = RenderTarget::Image(image.clone().into());
            }
        }
        None => {
            drawn.camera = Some(
                commands
                    .spawn((SunMapCamera, sun_camera(image.clone(), projection, frame.camera(), SUN_MAP, -10), Name::new("Sun map camera")))
                    .id(),
            );
        }
    }

    map.image = Some(image);
    map.uniform = frame.uniform(sunlight::SUN_RADIUS.tan());
    map.frame = Some(frame);
    info!(
        "Drew the sun map: {} texels a side, {:.1} cm a texel, {} casting triangles",
        frame.texels,
        frame.texel() * 100.0,
        count / 3
    );
}

pub struct SunMapPlugin;

impl Plugin for SunMapPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "sun_map.wesl");
        app.add_plugins((MaterialPlugin::<SunDepthMaterial>::default(), MaterialPlugin::<FineCasterMaterial>::default()))
            .init_resource::<SunMap>()
            .init_resource::<FineCasters>()
            .add_systems(Startup, warm_up_the_sun_map)
            // Ungated: the map can change during a round, and the editor shows the sun too.
            .add_systems(Update, (draw_the_sun_map, draw_the_fine_map, keep_shadow_proxies).chain().in_set(PlaceSunMaps));
        crate::common::air_lit::ensure(app);
        crate::game::warm_up::ensure(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subtree_joins_a_caster_and_a_mesh_changes_in_place() {
        let mut app = App::new();
        app.insert_resource(FineCasters(default())).add_systems(Update, keep_shadow_proxies);
        let root = app.world_mut().spawn(FineShadowCaster).id();
        let branch = app.world_mut().spawn_empty().id();
        let part = app.world_mut().spawn((ChildOf(branch), Mesh3d::default())).id();
        app.update();
        assert!(app.world().get::<ProxiedBy>(part).is_none());

        app.world_mut().entity_mut(branch).insert(ChildOf(root));
        app.update();
        let proxy = app.world().get::<ProxiedBy>(part).unwrap().0;
        let mut meshes = Assets::<Mesh>::default();
        let replacement = meshes.add(Cuboid::default());
        app.world_mut().entity_mut(part).insert(Mesh3d(replacement.clone()));
        app.world_mut().entity_mut(branch).insert(Mesh3d::default());
        app.update();
        app.update();
        assert_eq!(app.world().get::<Mesh3d>(proxy).unwrap().0, replacement);
        assert!(app.world().get::<ProxiedBy>(branch).is_some());
        assert_eq!(app.world_mut().query::<&ShadowProxy>().iter(app.world()).count(), 2);
    }
}
