//! Draws the [`CameraFilter`] in force over the play view. A filter that
//! [`CameraFilter::is_post_process`] is a pass over the play camera's picture after its
//! tonemapping, so the viewmodel and HUD cameras drawn later are not filtered; the filter reaches
//! the GPU as one uniform, written only when it changes. Light paints the walls white
//! ([`LightOnly`]) and gives each world mesh a white copy of its [`LitMaterial`]
//! ([`OwnMaterial`]): thumbnails, the viewmodel and portraits draw with the shared materials.
//! Wireframe is [`crate::game::wireframe`]'s.
//!
//! [`LightOnly`]: crate::common::camera_filter::LightOnly

use bevy::asset::embedded_asset;
use bevy::core_pipeline::prepass::{DepthPrepass, NormalPrepass, ViewPrepassTextures};
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::core_pipeline::{Core3d, Core3dSystems, FullscreenShader};
use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::ExtractResourcePlugin;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, texture_2d_multisampled, uniform_buffer};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, CachedRenderPipelineId, ColorTargetState,
    ColorWrites, FragmentState, Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor,
    RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages, TextureFormat,
    TextureSampleType, UniformBuffer,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::texture::FallbackImage;
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::ShaderDefVal;

use crate::common::air_lit::LitMaterial;
use crate::common::app_mode::AppMode;
use crate::common::camera_filter::{in_force, CameraFilter};
use crate::common::keybind::{self, Action, Actions};
use crate::common::settings::Settings;
use crate::game::chat::{ChatEntry, ChatLog};
use crate::common::render_layers;
use crate::game::player::PlayerCamera;
use crate::game::viewmodel::ViewmodelCamera;

const SHADER: &str = "embedded://grackle/game/camera_filter.wesl";

/// Added in `launch.rs`, since it renders.
pub struct CameraFilterPlugin;

impl Plugin for CameraFilterPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "camera_filter.wesl");
        keybind::ensure(app);
        crate::common::air_lit::ensure(app);
        app.init_resource::<CameraFilter>()
            .init_resource::<WhiteTwins>()
            .add_plugins((crate::game::wireframe::WireframePlugin, ExtractResourcePlugin::<CameraFilter>::default(), ExtractComponentPlugin::<FilteredView>::default()))
            .add_systems(
                Update,
                (
                    step_the_filter.run_if(in_state(AppMode::Play)),
                    follow_the_settings,
                    (dress_the_view, untonemap_the_viewmodel, whiten_the_world, note_the_switch),
                )
                    .chain(),
            );

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(Render, prepare_the_filter.in_set(RenderSystems::Prepare))
            .add_systems(Core3d, draw_the_filter.in_set(Core3dSystems::PostProcess).in_set(FilterPass).after(tonemapping));
    }
}

/// The pass that draws a post-process filter, which a measurement of the unfiltered view runs before.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct FilterPass;

/// On the play camera while a filter drawn as a pass is in force.
#[derive(Component, Clone, Copy, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct FilteredView;

fn step_the_filter(actions: Res<Actions>, settings: Option<ResMut<Settings>>, mut filter: ResMut<CameraFilter>) {
    let step = actions.just_pressed(Action::NextFilter) as i32 - actions.just_pressed(Action::PreviousFilter) as i32;
    if step == 0 {
        return;
    }
    let next = filter.stepped(step);
    info!("Camera filter: {}", next.name());
    *filter = next;
    if let Some(mut settings) = settings {
        settings.camera_filter = next;
    }
}

fn follow_the_settings(settings: Option<Res<Settings>>, mut filter: ResMut<CameraFilter>) {
    let Some(settings) = settings.filter(|settings| settings.is_changed()) else { return };
    if *filter != settings.camera_filter {
        *filter = settings.camera_filter;
    }
}

/// Only for a switch made in Play, not for the filter read from the settings at startup.
fn note_the_switch(
    filter: Res<CameraFilter>,
    mode: Res<State<AppMode>>,
    time: Res<Time<Real>>,
    log: Option<ResMut<ChatLog>>,
) {
    if !filter.is_changed() || filter.is_added() || *mode.get() != AppMode::Play {
        return;
    }
    if let Some(mut log) = log {
        log.push(ChatEntry::FilterSwitched(*filter), time.elapsed_secs());
    }
}

/// The normal prepass costs a second draw of the map, so only Normal turns it on.
fn dress_the_view(
    mut commands: Commands,
    filter: Res<CameraFilter>,
    mode: Res<State<AppMode>>,
    cameras: Query<(Entity, Has<FilteredView>, Has<NormalPrepass>), With<PlayerCamera>>,
    added: Query<(), Added<PlayerCamera>>,
) {
    if !(filter.is_changed() || mode.is_changed() || !added.is_empty()) {
        return;
    }
    let shown = in_force(Some(&filter), Some(&mode));
    let wanted = shown.is_post_process();
    let normals = shown == CameraFilter::Normal;
    for (camera, filtered, prepassed) in &cameras {
        let mut camera = commands.entity(camera);
        if wanted && !filtered {
            camera.insert(FilteredView);
        } else if !wanted && filtered {
            camera.remove::<FilteredView>();
        }
        if normals && !prepassed {
            camera.insert((DepthPrepass, NormalPrepass));
        } else if !normals && prepassed {
            camera.remove::<(DepthPrepass, NormalPrepass)>();
        }
    }
}

/// What the viewmodel camera tonemapped with before a pass filter turned it off.
#[derive(Component)]
struct TonemappingBeforeFilter(Tonemapping);

/// The viewmodel camera shares the play camera's main texture and tonemaps all of it, which
/// would tonemap the filtered world a second time. While a pass filter is in force the viewmodel
/// is drawn untonemapped instead.
fn untonemap_the_viewmodel(
    mut commands: Commands,
    filter: Res<CameraFilter>,
    mode: Res<State<AppMode>>,
    mut cameras: Query<(Entity, &mut Tonemapping, Option<&TonemappingBeforeFilter>), With<ViewmodelCamera>>,
    added: Query<(), Added<ViewmodelCamera>>,
) {
    if !(filter.is_changed() || mode.is_changed() || !added.is_empty()) {
        return;
    }
    let wanted = in_force(Some(&filter), Some(&mode)).is_post_process();
    for (camera, mut tonemapping, before) in &mut cameras {
        match (wanted, before) {
            (true, None) => {
                commands.entity(camera).insert(TonemappingBeforeFilter(*tonemapping));
                *tonemapping = Tonemapping::None;
            }
            (false, Some(before)) => {
                *tonemapping = before.0;
                commands.entity(camera).remove::<TonemappingBeforeFilter>();
            }
            _ => {}
        }
    }
}

/// The material a world mesh had before Light gave it a white copy. Anything copying a world
/// mesh's material elsewhere (the viewmodel) copies this one.
#[derive(Component)]
pub struct OwnMaterial(pub Handle<LitMaterial>);

#[derive(Resource, Default)]
struct WhiteTwins {
    by_original: HashMap<AssetId<LitMaterial>, Handle<LitMaterial>>,
    twins: HashSet<AssetId<LitMaterial>>,
}

fn in_the_world(layers: Option<&RenderLayers>) -> bool {
    layers.is_none_or(|layers| layers.intersects(&RenderLayers::layer(render_layers::WORLD)))
}

fn whiten_the_world(
    mut commands: Commands,
    filter: Res<CameraFilter>,
    mode: Res<State<AppMode>>,
    mut twins: ResMut<WhiteTwins>,
    mut materials: ResMut<Assets<LitMaterial>>,
    // Walls and what is painted on them are whitened where they are painted (`LightOnly`).
    meshes: Query<
        (Entity, Ref<MeshMaterial3d<LitMaterial>>, Option<&RenderLayers>),
        (Without<crate::tool::bakes::RoomSlotMesh>, Without<crate::game::decal::Lit>),
    >,
    whitened: Query<(Entity, &OwnMaterial, &MeshMaterial3d<LitMaterial>)>,
) {
    let everything = filter.is_changed() || mode.is_changed();
    if in_force(Some(&filter), Some(&mode)) != CameraFilter::Light {
        if everything {
            for (entity, own, drawn) in &whitened {
                let mut entity = commands.entity(entity);
                // Something else may have given it a material since; that one stands.
                if twins.twins.contains(&drawn.0.id()) {
                    entity.insert(MeshMaterial3d(own.0.clone()));
                }
                entity.remove::<OwnMaterial>();
            }
            twins.by_original.clear();
            twins.twins.clear();
        }
        return;
    }
    for (entity, drawn, layers) in &meshes {
        if !(everything || drawn.is_changed()) || !in_the_world(layers) || twins.twins.contains(&drawn.0.id()) {
            continue;
        }
        let original = drawn.0.clone();
        let twin = match twins.by_original.get(&original.id()) {
            Some(twin) => twin.clone(),
            None => {
                let Some(mut white) = materials.get(&original).cloned() else { continue };
                white.extension.filter = UVec4::new(CameraFilter::Light.code(), 0, 0, 0);
                let twin = materials.add(white);
                twins.by_original.insert(original.id(), twin.clone());
                twins.twins.insert(twin.id());
                twin
            }
        };
        commands.entity(entity).insert((OwnMaterial(original), MeshMaterial3d(twin)));
    }
}

#[derive(Resource)]
struct FilterPipeline {
    /// By whether the normal prepass is multisampled.
    layouts: [BindGroupLayoutDescriptor; 2],
    sampler: Sampler,
    shader: Handle<Shader>,
    pipelines: HashMap<(TextureFormat, bool), CachedRenderPipelineId>,
    /// `x` is [`CameraFilter::code`].
    uniform: UniformBuffer<UVec4>,
}

#[derive(Component)]
struct FilterPipelineId {
    id: CachedRenderPipelineId,
    multisampled: bool,
}

fn init_pipeline(mut commands: Commands, device: Res<RenderDevice>, asset_server: Res<AssetServer>) {
    let normals = TextureSampleType::Float { filterable: false };
    let single = BindGroupLayoutDescriptor::new(
        "camera_filter_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<UVec4>(false),
                texture_2d(normals),
            ),
        ),
    );
    let multisampled = BindGroupLayoutDescriptor::new(
        "camera_filter_layout_multisampled",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<UVec4>(false),
                texture_2d_multisampled(normals),
            ),
        ),
    );
    commands.insert_resource(FilterPipeline {
        layouts: [single, multisampled],
        sampler: device.create_sampler(&SamplerDescriptor::default()),
        shader: asset_server.load(SHADER),
        pipelines: HashMap::default(),
        uniform: UniformBuffer::default(),
    });
}

fn prepare_the_filter(
    mut commands: Commands,
    filter: Option<Res<CameraFilter>>,
    mut pipeline: ResMut<FilterPipeline>,
    pipeline_cache: Res<PipelineCache>,
    fullscreen: Res<FullscreenShader>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    views: Query<(Entity, &ExtractedView, &Msaa, Has<NormalPrepass>), With<FilteredView>>,
) {
    if let Some(filter) = filter
        && (filter.is_changed() || pipeline.uniform.buffer().is_none())
    {
        pipeline.uniform.set(UVec4::new(filter.code(), 0, 0, 0));
        pipeline.uniform.write_buffer(&device, &queue);
    }
    for (entity, view, msaa, normals) in &views {
        // Without the prepass a single-sampled fallback stands in for the normals.
        let multisampled = normals && msaa.samples() > 1;
        let key = (view.target_format, multisampled);
        let id = match pipeline.pipelines.get(&key) {
            Some(id) => *id,
            None => {
                let id = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
                    label: Some("camera_filter_pipeline".into()),
                    layout: vec![pipeline.layouts[multisampled as usize].clone()],
                    vertex: fullscreen.to_vertex_state(),
                    fragment: Some(FragmentState {
                        shader: pipeline.shader.clone(),
                        shader_defs: vec![ShaderDefVal::Bool("MULTISAMPLED".into(), multisampled)],
                        targets: vec![Some(ColorTargetState {
                            format: view.target_format,
                            blend: None,
                            write_mask: ColorWrites::ALL,
                        })],
                        ..default()
                    }),
                    ..default()
                });
                pipeline.pipelines.insert(key, id);
                id
            }
        };
        commands.entity(entity).insert(FilterPipelineId { id, multisampled });
    }
}

fn draw_the_filter(
    view: ViewQuery<(&ViewTarget, Option<&ViewPrepassTextures>, Has<NormalPrepass>, &FilterPipelineId), With<FilteredView>>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<FilterPipeline>,
    fallback: Res<FallbackImage>,
    mut ctx: RenderContext,
) {
    let (target, prepass, wants_normals, id) = view.into_inner();
    let Some(render_pipeline) = pipeline_cache.get_render_pipeline(id.id) else { return };
    let normals = match prepass.and_then(ViewPrepassTextures::normal_view) {
        Some(normals) if wants_normals => normals,
        // The frame the prepass is first asked for, its texture may not exist yet.
        _ if wants_normals => return,
        _ => &fallback.d2.texture_view,
    };
    let Some(uniform) = pipeline.uniform.binding() else { return };
    let post = target.post_process_write();
    let bind_group = ctx.render_device().create_bind_group(
        "camera_filter_bind_group",
        &pipeline_cache.get_bind_group_layout(&pipeline.layouts[id.multisampled as usize]),
        &BindGroupEntries::sequential((post.source, &pipeline.sampler, uniform, normals)),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("camera_filter_pass"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations::default(),
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::air_lit::lit;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), bevy::state::app::StatesPlugin))
            .init_asset::<LitMaterial>()
            .insert_state(AppMode::Play)
            .init_resource::<CameraFilter>()
            .init_resource::<WhiteTwins>()
            .add_systems(Update, whiten_the_world);
        app
    }

    #[test]
    fn light_whitens_world_meshes_only_and_puts_them_back() {
        let mut app = app();
        let shared = app.world_mut().resource_mut::<Assets<LitMaterial>>().add(lit(StandardMaterial::default()));
        let world = app.world_mut().spawn(MeshMaterial3d(shared.clone())).id();
        let viewmodel =
            app.world_mut().spawn((MeshMaterial3d(shared.clone()), RenderLayers::layer(render_layers::VIEWMODEL))).id();
        app.update();

        *app.world_mut().resource_mut::<CameraFilter>() = CameraFilter::Light;
        app.update();
        let drawn = |app: &App, entity: Entity| app.world().get::<MeshMaterial3d<LitMaterial>>(entity).unwrap().0.clone();
        let white = drawn(&app, world);
        assert_ne!(white, shared, "the world mesh kept the shared material");
        let materials = app.world().resource::<Assets<LitMaterial>>();
        assert_eq!(materials.get(&white).unwrap().extension.filter.x, CameraFilter::Light.code());
        assert_eq!(materials.get(&shared).unwrap().extension.filter.x, 0, "the shared material was written");
        assert_eq!(drawn(&app, viewmodel), shared, "an off-world mesh was whitened");

        *app.world_mut().resource_mut::<CameraFilter>() = CameraFilter::None;
        app.update();
        assert_eq!(drawn(&app, world), shared);
        assert!(app.world().get::<OwnMaterial>(world).is_none());
    }
}
