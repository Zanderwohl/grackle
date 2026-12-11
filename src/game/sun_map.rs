//! Draws the sun map: every solid face turned away from the sun, seen from the sun, into an image
//! of depths that [`crate::common::air_lit`]'s shader reads. What it draws and where is
//! [`crate::common::sun_map`]'s. Added in `launch.rs`, since it renders. See
//! documentation/lighting.md.
//!
//! The camera draws every frame while there is a map. It is one draw of a static mesh, and drawing
//! once would race the pipeline's compilation, which on some platforms finishes frames later and
//! would leave the map empty, so everything sunlit.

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
    AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError, TextureFormat,
};
use bevy::shader::ShaderRef;

use crate::common::palette::Palette;
use crate::common::render_layers::SUN_MAP;
use crate::common::sky::SunPosition;
use crate::common::stable_hash::Fnv;
use crate::common::sun_map::{caster_triangles, SunFrame, SunMap, SunMapUniform, NOTHING};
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

#[derive(Component)]
struct SunMapCamera;

#[derive(Component)]
struct SunMapCasters;

/// What the map was last drawn from, and the entities drawing it.
#[derive(Default)]
struct Drawn {
    from: Option<u64>,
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
) {
    let toward = position.toward();
    let off = sun_bake.skips_the_bake();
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
    let material = SunDepthMaterial { toward: frame.toward.extend(frame.near), range: Vec4::new(frame.range, 0.0, 0.0, 0.0) };
    let projection = Projection::Orthographic(OrthographicProjection {
        near: -0.01,
        far: frame.range + 0.01,
        scaling_mode: ScalingMode::Fixed { width: frame.side, height: frame.side },
        ..OrthographicProjection::default_3d()
    });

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
            let clear = Color::LinearRgba(LinearRgba::new(NOTHING, 0.0, 0.0, 1.0));
            drawn.camera = Some(
                commands
                    .spawn((
                        SunMapCamera,
                        Camera3d::default(),
                        Camera { order: -10, clear_color: ClearColorConfig::Custom(clear), ..default() },
                        RenderTarget::Image(image.clone().into()),
                        // A float main texture keeps the encoded depths; tonemapping, dithering
                        // and multisampling would each change them.
                        Hdr,
                        Msaa::Off,
                        Tonemapping::None,
                        DebandDither::Disabled,
                        projection,
                        frame.camera(),
                        RenderLayers::layer(SUN_MAP),
                        Name::new("Sun map camera"),
                    ))
                    .id(),
            );
        }
    }

    map.image = Some(image);
    map.uniform = frame.uniform(sunlight::SUN_RADIUS.tan());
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
        app.add_plugins(MaterialPlugin::<SunDepthMaterial>::default())
            .init_resource::<SunMap>()
            // Ungated: the map can change during a round, and the editor shows the sun too.
            .add_systems(Update, draw_the_sun_map);
    }
}
