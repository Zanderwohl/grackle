//! Live reflections for the first-person camera. Capture one world-aligned
//! face per frame and crossfade each face over the following six frames.
//! Only the viewmodel samples the cube, so the capture never sees itself.
use bevy::camera::{Exposure, Hdr, RenderTarget, visibility::RenderLayers};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::prelude::*;
use bevy::render::{
    Render, RenderApp, RenderSystems,
    extract_resource::{ExtractResource, ExtractResourcePlugin},
    render_asset::RenderAssets,
    render_resource::{TextureFormat, TextureUsages, TextureViewDescriptor, TextureViewDimension},
    renderer::{RenderDevice, RenderQueue},
    texture::GpuImage,
};

use super::player::{PlayerCamera, ViewMode};
use super::viewmodel::ViewmodelCamera;
use crate::common::render_layers::WORLD;

const SIZE: u32 = 64;
// Cube array order, accounting for Bevy's environment lookup negating world Z.
const FACES: [(Vec3, Vec3); 6] = [
    (Vec3::X, Vec3::Y),
    (Vec3::NEG_X, Vec3::Y),
    (Vec3::Y, Vec3::Z),
    (Vec3::NEG_Y, Vec3::NEG_Z),
    (Vec3::NEG_Z, Vec3::Y),
    (Vec3::Z, Vec3::Y),
];

pub struct LiveReflectionPlugin;

impl Plugin for LiveReflectionPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(ExtractResourcePlugin::<Capture>::default())
            .add_systems(Startup, setup)
            .add_systems(PostUpdate, aim.before(TransformSystems::Propagate));
        app.sub_app_mut(RenderApp)
            .add_systems(Render, blend_faces.in_set(RenderSystems::Cleanup));
    }
}

#[derive(Resource, Clone, ExtractResource)]
#[extract_app(RenderApp)]
struct Capture {
    target: Handle<Image>,
    light: EnvironmentMapLight,
    face: Option<usize>,
    reset: bool,
}

#[derive(Component)]
struct ReflectionCamera;

fn setup(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let target = Image::new_target_texture(SIZE, SIZE, TextureFormat::Rgba16Float, None);
    let target = images.add(target);
    let mut cube = Image::new_target_texture(SIZE, SIZE * 6, TextureFormat::Rgba16Float, None);
    cube.reinterpret_stacked_2d_as_array(6).unwrap();
    cube.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::Cube),
        usage: Some(TextureUsages::TEXTURE_BINDING),
        ..default()
    });
    cube.texture_descriptor.usage =
        TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING;
    // The capture is already exposed. Undo that scale before the viewmodel applies it again.
    let mut light = EnvironmentMapLight::solid_color(&mut images, Color::BLACK);
    light.specular_map = images.add(cube);
    light.intensity = Exposure::default().exposure().recip();
    commands.spawn((
        ReflectionCamera,
        Camera3d::default(),
        Camera {
            order: 97,
            is_active: false,
            ..default()
        },
        RenderTarget::Image(target.clone().into()),
        Hdr,
        Msaa::Off,
        Tonemapping::None,
        DebandDither::Disabled,
        Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            near: 0.05,
            ..default()
        }),
        RenderLayers::layer(WORLD),
        Name::new("Live reflection"),
    ));
    commands.insert_resource(Capture {
        target,
        light,
        face: None,
        reset: true,
    });
}

fn aim(
    mut commands: Commands,
    settings: Res<crate::common::settings::Settings>,
    view: Res<ViewMode>,
    viewed: Query<Entity, super::player::Viewed>,
    mut last_body: Local<Option<Entity>>,
    eyes: Query<&Transform, (With<PlayerCamera>, Without<ReflectionCamera>)>,
    models: Query<
        (Entity, &Camera, Has<EnvironmentMapLight>),
        (With<ViewmodelCamera>, Without<ReflectionCamera>),
    >,
    mut cameras: Query<(&mut Transform, &mut Camera), With<ReflectionCamera>>,
    mut capture: ResMut<Capture>,
) {
    let Ok((mut pose, mut camera)) = cameras.single_mut() else {
        return;
    };
    let eye = eyes.single().ok().filter(|_| {
        settings.live_reflections
            && !view.shows_own_body()
            && models.iter().any(|(_, model, _)| model.is_active)
    });
    camera.is_active = eye.is_some();
    for (entity, model, lit) in &models {
        let wanted = camera.is_active && model.is_active;
        if wanted && !lit {
            commands.entity(entity).insert(capture.light.clone());
        } else if !wanted && lit {
            commands.entity(entity).remove::<EnvironmentMapLight>();
        }
    }
    let Some(eye) = eye else {
        capture.face = None;
        return;
    };
    let body = viewed.single().ok();
    // A new body or a discontinuous eye movement invalidates all six faces.
    capture.reset = capture.face.is_none()
        || *last_body != body
        || pose.translation.distance_squared(eye.translation) > 4.0 * 4.0;
    *last_body = body;
    let face = if capture.reset {
        0
    } else {
        (capture.face.unwrap() + 1) % FACES.len()
    };
    capture.face = Some(face);
    let (forward, up) = FACES[face];
    *pose = Transform::from_translation(eye.translation).looking_to(forward, up);
}

struct Blend {
    pipeline: wgpu::ComputePipeline,
    history: wgpu::Buffer,
    face: wgpu::Buffer,
    bindings: wgpu::BindGroup,
    textures: (wgpu::Texture, wgpu::Texture),
}

impl Blend {
    fn new(device: &wgpu::Device, src: &GpuImage, dst: &GpuImage) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("live_reflection.wgsl"));
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Live reflection blend"),
            layout: None,
            module: &shader,
            entry_point: Some("blend"),
            compilation_options: default(),
            cache: None,
        });
        let buffer = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Live reflection"),
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        // Two linear RGBA float values per texel, matching History in the shader.
        let history = buffer(u64::from(SIZE * SIZE * 6 * 32), wgpu::BufferUsages::STORAGE);
        let face = buffer(4, wgpu::BufferUsages::UNIFORM);
        let output = dst.texture.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            usage: Some(TextureUsages::STORAGE_BINDING),
            ..default()
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Live reflection blend"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&src.texture_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&output),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: history.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: face.as_entire_binding(),
                },
            ],
        });
        Self {
            pipeline,
            history,
            face,
            bindings,
            textures: ((*src.texture).clone(), (*dst.texture).clone()),
        }
    }
}

// Blend after all views finish. The next frame samples the updated cube.
fn blend_faces(
    capture: Option<Res<Capture>>,
    images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut cached: Local<Option<Blend>>,
) {
    let Some(capture) = capture else { return };
    let Some(face) = capture.face else { return };
    let Some(src) = images.get(&capture.target) else {
        return;
    };
    let Some(dst) = images.get(&capture.light.specular_map) else {
        return;
    };
    if cached
        .as_ref()
        .is_some_and(|b| b.textures.0 != *src.texture || b.textures.1 != *dst.texture)
    {
        *cached = None;
    }
    let blend = cached.get_or_insert_with(|| Blend::new(device.wgpu_device(), src, dst));
    queue.write_buffer(&blend.face, 0, &(face as u32).to_le_bytes());
    let mut encoder = device.create_command_encoder(&default());
    if capture.reset {
        encoder.clear_buffer(&blend.history, 0, None);
    }
    {
        let mut pass = encoder.begin_compute_pass(&default());
        pass.set_pipeline(&blend.pipeline);
        pass.set_bind_group(0, &blend.bindings, &[]);
        pass.dispatch_workgroups(SIZE / 8, SIZE / 8, 6);
    }
    queue.submit([encoder.finish()]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::settings::Settings;

    #[test]
    fn graphics_setting_stops_capture_and_restarts_with_fresh_history() {
        let mut app = App::new();
        app.init_resource::<Settings>()
            .insert_resource(ViewMode::FirstPerson)
            .insert_resource(Capture {
                target: default(),
                light: default(),
                face: None,
                reset: false,
            })
            .add_systems(Update, aim);
        app.world_mut().spawn((PlayerCamera, Transform::default()));
        let model = app
            .world_mut()
            .spawn((ViewmodelCamera, Camera::default()))
            .id();
        let probe = app
            .world_mut()
            .spawn((ReflectionCamera, Camera::default(), Transform::default()))
            .id();
        for enabled in [true, false, true] {
            app.world_mut().resource_mut::<Settings>().live_reflections = enabled;
            app.update();
            let world = app.world();
            assert_eq!(world.get::<Camera>(probe).unwrap().is_active, enabled);
            assert_eq!(world.get::<EnvironmentMapLight>(model).is_some(), enabled);
            assert_eq!(world.resource::<Capture>().face, enabled.then_some(0));
            if enabled {
                assert!(world.resource::<Capture>().reset);
                app.update();
                assert!(!app.world().resource::<Capture>().reset);
            }
        }
    }
}
