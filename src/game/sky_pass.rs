//! Draws the sky pass that [`crate::common::sky_light`] describes: [`SKY_MAP_SLOTS`] directions a
//! batch, each a depth map drawn as the sun map is and then a point per baked texel adding that
//! direction's sky, read back and summed on the CPU. Added in `launch.rs`, since it renders; with
//! no [`SkyLightQueue`] the sun bake lands without sky light.
//!
//! A batch's pixels count, in alpha, the directions drawn for them. A batch with fewer than it
//! should (a pipeline still compiling, an asset not ready) is drawn again, so a hitch costs time
//! and never darkens the result. One that fails [`TRIES`] times is left out: each texel's sky is
//! then the average over the directions that were drawn.

use bevy::asset::{embedded_asset, RenderAssetUsages};
use bevy::camera::visibility::{NoFrustumCulling, RenderLayers};
use bevy::camera::{Hdr, RenderTarget};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, MeshVertexBufferLayoutRef, PrimitiveTopology};
use bevy::pbr::{MaterialPipeline, MaterialPipelineKey};
use bevy::prelude::*;
use bevy::render::gpu_readback::{ReadbackComplete, ReadbackOnce};
use bevy::render::render_resource::{
    AsBindGroup, BlendComponent, BlendFactor, BlendOperation, BlendState, CompareFunction, RenderPipelineDescriptor,
    SpecializedMeshPipelineError, TextureFormat, TextureUsages,
};
use bevy::shader::ShaderRef;

use crate::common::render_layers::{SKY_GATHER, SKY_MAP_FIRST, SKY_MAP_SLOTS};
use crate::common::sky_light::{self, SkyLightQueue, SkyLightRequest, SkyLightResult, DIRECTIONS, DIRECTION_TEXELS};
use crate::common::sun_map::{caster_triangles, SunFrame, SunMapUniform};
use crate::common::sunlight::sky_color;
use crate::game::sun_map::{projection_for, sun_camera, SunDepthMaterial};

/// Frames to wait for a batch's readback before drawing it again.
const PATIENCE: u32 = 120;

/// Draws of one batch before it is left out. Each takes a few frames, so this outlasts a pipeline
/// compiling in the background.
const TRIES: u32 = 30;

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub struct GatherMaterial {
    #[uniform(0)]
    frame: SunMapUniform,
    #[uniform(1)]
    direction: Vec4,
    #[uniform(2)]
    color: Vec4,
    #[uniform(3)]
    size: Vec4,
    #[texture(4, sample_type = "float", filterable = false)]
    depth: Handle<Image>,
}

impl Material for GatherMaterial {
    fn vertex_shader() -> ShaderRef {
        "embedded://grackle/game/sky_gather.wesl".into()
    }

    fn fragment_shader() -> ShaderRef {
        "embedded://grackle/game/sky_gather.wesl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Add
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.vertex.buffers = vec![layout.0.get_layout(&[
            Mesh::ATTRIBUTE_POSITION.at_shader_location(0),
            Mesh::ATTRIBUTE_NORMAL.at_shader_location(1),
            Mesh::ATTRIBUTE_UV_0.at_shader_location(2),
        ])?];
        descriptor.primitive.cull_mode = None;
        // Every direction adds to the pixel, alpha included, whatever was drawn first.
        let add = BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::One, operation: BlendOperation::Add };
        if let Some(fragment) = descriptor.fragment.as_mut() {
            for target in fragment.targets.iter_mut().flatten() {
                target.blend = Some(BlendState { color: add, alpha: add });
            }
        }
        if let Some(depth) = descriptor.depth_stencil.as_mut() {
            depth.depth_write_enabled = Some(false);
            depth.depth_compare = Some(CompareFunction::Always);
        }
        Ok(())
    }
}

/// The entities and assets a pass draws with, made when a request arrives and dropped when it is
/// answered.
struct Rig {
    depth_cameras: Vec<Entity>,
    casters: Vec<Handle<Mesh>>,
    depth_materials: Vec<Handle<SunDepthMaterial>>,
    gather_materials: Vec<Handle<GatherMaterial>>,
    points: Vec<Entity>,
    gather_camera: Entity,
    gather: Handle<Image>,
    entities: Vec<Entity>,
}

struct Batch {
    start: usize,
    end: usize,
    readback: Entity,
    waited: u32,
}

#[derive(Resource, Default)]
struct SkyPass {
    request: Option<SkyLightRequest>,
    frames: Vec<Option<SunFrame>>,
    sums: Vec<Vec4>,
    next: usize,
    batch: Option<Batch>,
    received: Option<Vec<u8>>,
    rig: Option<Rig>,
    started: Option<bevy::platform::time::Instant>,
    /// Draws of the batch starting at `next` that came back short.
    failed: u32,
    /// Batches left out of this request.
    left_out: usize,
}

impl SkyPass {
    /// Takes the batch at `start` back to draw again, or leaves it out after [`TRIES`].
    fn retry(&mut self, start: usize, end: usize, why: &str) {
        self.failed += 1;
        if self.failed < TRIES {
            debug!("The sky pass {why} for directions {start} to {end}; drawing them again");
            self.next = start;
            return;
        }
        if self.left_out == 0 {
            warn!("The sky pass {why} for directions {start} to {end} {TRIES} times; leaving them out");
        }
        self.left_out += 1;
        self.failed = 0;
        self.next = end;
    }
}

fn take_the_batch(done: On<ReadbackComplete>, mut pass: ResMut<SkyPass>) {
    if pass.batch.as_ref().is_some_and(|batch| batch.readback == done.entity) {
        pass.received = Some(done.data.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn run_the_sky_pass(
    mut commands: Commands,
    mut pass: ResMut<SkyPass>,
    mut queue: ResMut<SkyLightQueue>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut depth_materials: ResMut<Assets<SunDepthMaterial>>,
    mut gather_materials: ResMut<Assets<GatherMaterial>>,
    mut cameras: Query<(&mut Camera, &mut Transform, &mut Projection)>,
    mut visibilities: Query<&mut Visibility>,
) {
    let pass = &mut *pass;
    if let Some(request) = queue.request.take() {
        tear_down(&mut commands, pass);
        start(&mut commands, pass, request, &mut meshes, &mut images, &mut depth_materials, &mut gather_materials);
    }
    let (Some(request), Some(rig)) = (&pass.request, &pass.rig) else { return };

    if let Some(batch) = &mut pass.batch {
        let Some(bytes) = pass.received.take() else {
            batch.waited += 1;
            if batch.waited > PATIENCE {
                let (start, end) = (batch.start, batch.end);
                commands.entity(batch.readback).despawn();
                pass.batch = None;
                pass.retry(start, end, "got nothing back");
                queue.progress = (pass.next, DIRECTIONS);
            }
            return;
        };
        let (start, end) = (batch.start, batch.end);
        pass.batch = None;
        let drawn = end - start - (start..end).filter(|&i| pass.frames[i].is_none()).count();
        let values: Vec<Vec4> = bytes
            .chunks_exact(8)
            .take(pass.sums.len())
            .map(|pixel| {
                let channel = |i: usize| half::f16::from_le_bytes([pixel[2 * i], pixel[2 * i + 1]]).to_f32();
                Vec4::new(channel(0), channel(1), channel(2), channel(3))
            })
            .collect();
        // Every pixel gets one point per direction drawn, so the mean is a whole number unless a
        // draw went missing.
        let per_pixel = values.iter().map(|value| value.w).sum::<f32>() / values.len().max(1) as f32;
        if values.len() < pass.sums.len() || (per_pixel - drawn as f32).abs() > 0.01 {
            pass.retry(start, end, &format!("drew {per_pixel:.2} of {drawn} directions a pixel"));
            queue.progress = (pass.next, DIRECTIONS);
            return;
        }
        for (sum, value) in pass.sums.iter_mut().zip(values) {
            *sum += value;
        }
        pass.failed = 0;
        debug!("The sky pass drew directions {start} to {end}");
        queue.progress = (end, DIRECTIONS);
    }

    if pass.next >= DIRECTIONS {
        let skipped = pass.frames.iter().filter(|frame| frame.is_none()).count() as u32;
        let sky = pass.sums.iter().map(|sum| sky_light::sky_from(*sum, skipped)).collect();
        info!(
            "Gathered sky light for {} texels over {DIRECTIONS} directions in {:.0} ms, {} batch(es) left out",
            pass.sums.len(),
            pass.started.map_or(0.0, |started| started.elapsed().as_secs_f32() * 1000.0),
            pass.left_out
        );
        queue.result = Some(SkyLightResult { id: request.id, sky });
        queue.progress = (DIRECTIONS, DIRECTIONS);
        tear_down(&mut commands, pass);
        return;
    }

    let start = pass.next;
    let end = (start + SKY_MAP_SLOTS).min(DIRECTIONS);
    let size = images.get(&rig.gather).map_or(Vec2::ONE, |image| image.size().as_vec2());
    for slot in 0..SKY_MAP_SLOTS {
        let index = start + slot;
        let frame = (index < end).then(|| pass.frames[index]).flatten();
        let Some(frame) = frame else {
            if let Ok((mut camera, ..)) = cameras.get_mut(rig.depth_cameras[slot]) {
                camera.is_active = false;
            }
            if let Ok(mut visibility) = visibilities.get_mut(rig.points[slot]) {
                *visibility = Visibility::Hidden;
            }
            continue;
        };
        let d = frame.toward;
        let faces = request.faces.iter().zip(request.sky.iter().copied());
        let positions = caster_triangles(faces, d);
        let _ = meshes.insert(&rig.casters[slot], caster_mesh(positions, d));
        if let Some(mut material) = depth_materials.get_mut(&rig.depth_materials[slot]) {
            *material = SunDepthMaterial::for_frame(&frame);
        }
        if let Ok((mut camera, mut transform, mut projection)) = cameras.get_mut(rig.depth_cameras[slot]) {
            camera.is_active = true;
            *transform = frame.camera();
            *projection = projection_for(&frame);
        }
        if let Some(mut material) = gather_materials.get_mut(&rig.gather_materials[slot]) {
            material.frame = frame.uniform(0.0);
            material.direction = d.extend(0.0);
            material.color = sky_color(&request.light, d).extend(1.0);
            material.size = size.extend(0.0).extend(0.0);
        }
        if let Ok(mut visibility) = visibilities.get_mut(rig.points[slot]) {
            *visibility = Visibility::Visible;
        }
    }
    if let Ok((mut camera, ..)) = cameras.get_mut(rig.gather_camera) {
        camera.is_active = true;
    }
    pass.next = end;
    if (start..end).all(|i| pass.frames[i].is_none()) {
        // No sky from any of them: nothing to draw, and each counts as dark.
        queue.progress = (end, DIRECTIONS);
        return;
    }
    let readback = commands.spawn(ReadbackOnce::texture(rig.gather.clone())).id();
    pass.batch = Some(Batch { start, end, readback, waited: 0 });
}

fn caster_mesh(positions: Vec<[f32; 3]>, toward: Vec3) -> Mesh {
    let count = positions.len() as u32;
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![(-toward).to_array(); positions.len()]);
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_indices(Indices::U32((0..count).collect()));
    mesh
}

#[allow(clippy::too_many_arguments)]
fn start(
    commands: &mut Commands,
    pass: &mut SkyPass,
    request: SkyLightRequest,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    depth_materials: &mut Assets<SunDepthMaterial>,
    gather_materials: &mut Assets<GatherMaterial>,
) {
    let skies: Vec<_> = request.faces.iter().zip(&request.sky).filter(|(_, sky)| **sky).map(|(face, _)| face).collect();
    pass.frames = (0..DIRECTIONS).map(|i| sky_light::frame(sky_light::direction(i), skies.iter().copied(), &request.faces)).collect();
    pass.sums = vec![Vec4::ZERO; request.samples.len()];
    pass.next = if request.samples.is_empty() { DIRECTIONS } else { 0 };
    pass.batch = None;
    pass.received = None;
    pass.failed = 0;
    pass.left_out = 0;
    pass.started = Some(bevy::platform::time::Instant::now());

    let size = sky_light::gather_size(request.samples.len());
    let mut gather = Image::new_target_texture(size.x, size.y, TextureFormat::Rgba16Float, None);
    gather.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let gather = images.add(gather);

    let mut points = Mesh::new(PrimitiveTopology::PointList, RenderAssetUsages::RENDER_WORLD);
    let pixels: Vec<[f32; 2]> =
        (0..request.samples.len() as u32).map(|i| [(i % size.x) as f32, (i / size.x) as f32]).collect();
    points.insert_attribute(Mesh::ATTRIBUTE_POSITION, request.samples.iter().map(|s| s.point.to_array()).collect::<Vec<_>>());
    points.insert_attribute(Mesh::ATTRIBUTE_NORMAL, request.samples.iter().map(|s| s.normal.to_array()).collect::<Vec<_>>());
    points.insert_attribute(Mesh::ATTRIBUTE_UV_0, pixels);
    let points = meshes.add(points);

    let mut rig = Rig {
        depth_cameras: Vec::new(),
        casters: Vec::new(),
        depth_materials: Vec::new(),
        gather_materials: Vec::new(),
        points: Vec::new(),
        gather_camera: Entity::PLACEHOLDER,
        gather: gather.clone(),
        entities: Vec::new(),
    };
    for slot in 0..SKY_MAP_SLOTS {
        let layer = SKY_MAP_FIRST + slot;
        let depth = images.add(Image::new_target_texture(DIRECTION_TEXELS, DIRECTION_TEXELS, TextureFormat::Rgba16Float, None));
        let projection = Projection::Orthographic(OrthographicProjection::default_3d());
        let camera_entity = commands
            .spawn((sun_camera(depth.clone(), projection, Transform::default(), layer, -30 + slot as isize), Name::new("Sky pass depth camera")))
            .id();
        let caster = meshes.add(caster_mesh(Vec::new(), Vec3::Y));
        let depth_material = depth_materials.add(SunDepthMaterial::default());
        let caster_entity = commands
            .spawn((
                Mesh3d(caster.clone()),
                MeshMaterial3d(depth_material.clone()),
                RenderLayers::layer(layer),
                NoFrustumCulling,
                NotShadowCaster,
                Transform::default(),
                Visibility::default(),
                Name::new("Sky pass casters"),
            ))
            .id();
        let gather_material = gather_materials.add(GatherMaterial {
            frame: SunMapUniform::default(),
            direction: Vec4::Y,
            color: Vec4::ZERO,
            size: size.as_vec2().extend(0.0).extend(0.0),
            depth: depth.clone(),
        });
        let point_entity = commands
            .spawn((
                Mesh3d(points.clone()),
                MeshMaterial3d(gather_material.clone()),
                RenderLayers::layer(SKY_GATHER),
                NoFrustumCulling,
                NotShadowCaster,
                Transform::default(),
                Visibility::Hidden,
                Name::new("Sky pass samples"),
            ))
            .id();
        rig.depth_cameras.push(camera_entity);
        rig.casters.push(caster);
        rig.depth_materials.push(depth_material);
        rig.gather_materials.push(gather_material);
        rig.points.push(point_entity);
        rig.entities.extend([camera_entity, caster_entity, point_entity]);
    }
    rig.gather_camera = commands
        .spawn((
            Camera3d::default(),
            Camera { order: -20, is_active: false, clear_color: ClearColorConfig::Custom(Color::NONE), ..default() },
            RenderTarget::Image(gather.into()),
            // A float main texture keeps the sums; tonemapping, dithering and multisampling would
            // each change them.
            Hdr,
            Msaa::Off,
            Tonemapping::None,
            DebandDither::Disabled,
            Projection::Orthographic(OrthographicProjection::default_3d()),
            RenderLayers::layer(SKY_GATHER),
            Name::new("Sky pass gather camera"),
        ))
        .id();
    rig.entities.push(rig.gather_camera);
    pass.rig = Some(rig);
    pass.request = Some(request);
}

fn tear_down(commands: &mut Commands, pass: &mut SkyPass) {
    if let Some(rig) = pass.rig.take() {
        for entity in rig.entities {
            commands.entity(entity).despawn();
        }
    }
    if let Some(batch) = pass.batch.take() {
        commands.entity(batch.readback).despawn();
    }
    pass.request = None;
    pass.received = None;
    pass.sums = Vec::new();
}

pub struct SkyPassPlugin;

impl Plugin for SkyPassPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "sky_gather.wesl");
        app.add_plugins(MaterialPlugin::<GatherMaterial>::default())
            .init_resource::<SkyLightQueue>()
            .init_resource::<SkyPass>()
            .add_observer(take_the_batch)
            .add_systems(Update, run_the_sky_pass);
    }
}
