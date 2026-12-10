//! The Histogram window, on [`Action::Histogram`]: the view's luminance, red, green and blue in
//! 256 bins each. Measured on the GPU from the play camera, else the free view, after tonemapping
//! and before a [`CameraFilter`](crate::common::camera_filter::CameraFilter) pass. The Light
//! filter repaints the world's materials, so with it on the histogram measures the light alone.
//!
//! While the window is open, one camera carries [`MeasuredView`], a compute pass counts every
//! second pixel each way, and [`Readback`] brings the counts back. Values are clamped to one and
//! sRGB-encoded, as the screen shows them.
//!
//! Added in `launch.rs`, since it renders.

use std::num::NonZero;

use bevy::asset::embedded_asset;
use bevy::asset::RenderAssetUsages;
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::core_pipeline::{Core3d, Core3dSystems};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{storage_buffer_sized, texture_2d, uniform_buffer};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, CachedComputePipelineId,
    ComputePassDescriptor, ComputePipelineDescriptor, PipelineCache, ShaderStages, TextureSampleType, UniformBuffer,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::storage::{GpuShaderBuffer, ShaderBuffer};
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy_egui::{egui, EguiContexts, EguiPrimaryContextPass};

use crate::common::keybind::{self, Action, Actions};
use crate::editor::multicam::{CameraAxis, Multicam};
use crate::game::player::PlayerCamera;
use crate::get;

const SHADER: &str = "embedded://grackle/game/histogram.wesl";

/// Match `histogram.wesl`.
const BINS: usize = 256;
const CHANNELS: usize = 4;
const GROUP_SAMPLES: u32 = 16 * 4;
const STRIDE: u32 = 2;

const COUNTS_BYTES: u64 = (BINS * CHANNELS * 4) as u64;
const WINDOW_ID: &str = "histogram";
const DEFAULT_SIZE: [f32; 2] = [320.0, 180.0];
const GRAPH_MIN_HEIGHT: f32 = 100.0;

/// In the order of the counts' rows: luminance, red, green, blue.
const COLORS: [egui::Color32; CHANNELS] = [
    egui::Color32::from_rgb(190, 190, 190),
    egui::Color32::from_rgb(225, 60, 60),
    egui::Color32::from_rgb(70, 200, 70),
    egui::Color32::from_rgb(70, 120, 240),
];

pub struct HistogramPlugin;

impl Plugin for HistogramPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "histogram.wesl");
        keybind::ensure(app);
        if !app.world().contains_resource::<Assets<ShaderBuffer>>() {
            app.init_asset::<ShaderBuffer>();
        }
        let counts = app
            .world_mut()
            .resource_mut::<Assets<ShaderBuffer>>()
            .add(ShaderBuffer::with_size(COUNTS_BYTES, RenderAssetUsages::RENDER_WORLD));
        // Kept for the whole run, so a readback landing after the window closes finds its entity.
        app.world_mut().spawn(HistogramReadback).observe(take_the_counts);
        app.init_resource::<HistogramWindow>()
            .insert_resource(HistogramCounts(counts))
            .add_plugins((
                ExtractResourcePlugin::<HistogramCounts>::default(),
                ExtractComponentPlugin::<MeasuredView>::default(),
            ))
            .add_systems(Update, (toggle_the_window, choose_the_view, read_back_while_measuring).chain())
            .add_systems(EguiPrimaryContextPass, show_the_window);

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(Render, prepare_the_viewport.in_set(RenderSystems::Prepare))
            .add_systems(
                Core3d,
                measure
                    .in_set(Core3dSystems::PostProcess)
                    .after(tonemapping)
                    .before(crate::game::camera_filter::FilterPass),
            );
    }
}

#[derive(Resource, Default)]
pub struct HistogramWindow {
    pub open: bool,
    /// Whether a camera carries [`MeasuredView`].
    measuring: bool,
    /// The latest counts, [`BINS`] per channel.
    counts: Option<Vec<u32>>,
}

/// The GPU buffer the pass counts into and [`Readback`] reads.
#[derive(Resource, Clone, ExtractResource)]
#[extract_app(RenderApp)]
struct HistogramCounts(Handle<ShaderBuffer>);

/// On the one camera measured, while the window is open.
#[derive(Component, Clone, Copy, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct MeasuredView;

/// Holds the [`Readback`] while a view is measured.
#[derive(Component)]
struct HistogramReadback;

fn toggle_the_window(actions: Res<Actions>, mut window: ResMut<HistogramWindow>) {
    if actions.just_pressed(Action::Histogram) {
        window.open = !window.open;
    }
}

fn read_back_while_measuring(
    mut commands: Commands,
    mut window: ResMut<HistogramWindow>,
    counts: Res<HistogramCounts>,
    readbacks: Query<(Entity, Has<Readback>), With<HistogramReadback>>,
) {
    let wanted = window.open && window.measuring;
    if !wanted && window.counts.is_some() {
        window.counts = None;
    }
    for (entity, reading) in &readbacks {
        match (wanted, reading) {
            (true, false) => {
                commands.entity(entity).insert(Readback::buffer(counts.0.clone()));
            }
            (false, true) => {
                commands.entity(entity).remove::<Readback>();
            }
            _ => {}
        }
    }
}

fn take_the_counts(done: On<ReadbackComplete>, mut window: ResMut<HistogramWindow>) {
    if !(window.open && window.measuring) || done.data.len() != COUNTS_BYTES as usize {
        return;
    }
    let counts = window.counts.get_or_insert_with(|| vec![0; BINS * CHANNELS]);
    for (count, bytes) in counts.iter_mut().zip(done.data.chunks_exact(4)) {
        *count = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }
}

/// The play camera while it is drawing, else the free view's.
fn choose_the_view(
    mut commands: Commands,
    mut window: ResMut<HistogramWindow>,
    cameras: Query<(Entity, &Camera, Has<PlayerCamera>, Option<&Multicam>, Has<MeasuredView>)>,
) {
    let wanted = window.open.then(|| {
        let active = || cameras.iter().filter(|(_, camera, ..)| camera.is_active);
        active()
            .find(|(_, _, play, ..)| *play)
            .or_else(|| active().find(|(_, _, _, multicam, _)| multicam.is_some_and(|m| m.axis == CameraAxis::None)))
            .map(|(entity, ..)| entity)
    });
    let wanted = wanted.flatten();
    if window.measuring != wanted.is_some() {
        window.measuring = wanted.is_some();
    }
    for (entity, _, _, _, measured) in &cameras {
        match (Some(entity) == wanted, measured) {
            (true, false) => {
                commands.entity(entity).insert(MeasuredView);
            }
            (false, true) => {
                commands.entity(entity).remove::<MeasuredView>();
            }
            _ => {}
        }
    }
}

fn show_the_window(mut contexts: EguiContexts, mut window: ResMut<HistogramWindow>) {
    if !window.open {
        return;
    }
    let ctx = match contexts.ctx_mut() {
        Ok(ctx) => ctx,
        Err(e) => {
            warn!("histogram::show_the_window: no egui context: {e}");
            return;
        }
    };
    show_in(ctx, &mut window);
}

fn show_in(ctx: &egui::Context, window: &mut HistogramWindow) {
    let mut open = true;
    egui::Window::new(get!("histogram.title"))
        .id(egui::Id::new(WINDOW_ID))
        .default_size(DEFAULT_SIZE)
        .resizable(true)
        .open(&mut open)
        .show(ctx, |ui| match &window.counts {
            Some(counts) => draw(ui, counts),
            None => {
                ui.label(get!("histogram.no_view"));
            }
        });
    if !open {
        window.open = false;
    }
}

/// Height over width. A graph sized from the space left makes the window grow every frame.
const GRAPH_ASPECT: f32 = 0.5;

/// Each column's bars are drawn tallest first, so all four show. The scale ignores the two end
/// bins, where clipped black or white would flatten the rest; an end bar past it is cut off.
fn draw(ui: &mut egui::Ui, counts: &[u32]) {
    let width = ui.available_width();
    let size = egui::vec2(width, (width * GRAPH_ASPECT).max(GRAPH_MIN_HEIGHT));
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, egui::Color32::from_gray(20));

    let tallest = tallest_inside(counts);
    if tallest == 0 {
        return;
    }
    let width = rect.width() / BINS as f32;
    for bin in 0..BINS {
        let mut bars: [(u32, egui::Color32); CHANNELS] =
            std::array::from_fn(|channel| (counts[channel * BINS + bin], COLORS[channel]));
        bars.sort_by(|a, b| b.0.cmp(&a.0));
        let left = rect.left() + bin as f32 * width;
        for (count, color) in bars {
            if count == 0 {
                continue;
            }
            let height = (count as f32 / tallest as f32).min(1.0) * rect.height();
            let bar = egui::Rect::from_min_max(
                egui::pos2(left, rect.bottom() - height),
                egui::pos2(left + width, rect.bottom()),
            );
            painter.rect_filled(bar, 0.0, color);
        }
    }
}

fn tallest_inside(counts: &[u32]) -> u32 {
    let inside = counts.chunks_exact(BINS).flat_map(|channel| &channel[1..BINS - 1]).copied().max().unwrap_or(0);
    match inside {
        0 => counts.iter().copied().max().unwrap_or(0),
        inside => inside,
    }
}

#[derive(Resource)]
struct HistogramPipeline {
    layout: BindGroupLayoutDescriptor,
    id: CachedComputePipelineId,
    /// The measured view's viewport: corner, then size, in texels.
    viewport: UniformBuffer<UVec4>,
    /// The render-world view `viewport` was written for. While the measured camera changes, two
    /// views may carry [`MeasuredView`] for a frame, and only this one is measured.
    view: Option<Entity>,
}

fn init_pipeline(mut commands: Commands, asset_server: Res<AssetServer>, pipeline_cache: Res<PipelineCache>) {
    let layout = BindGroupLayoutDescriptor::new(
        "histogram_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                texture_2d(TextureSampleType::Float { filterable: false }),
                uniform_buffer::<UVec4>(false),
                storage_buffer_sized(false, NonZero::new(COUNTS_BYTES)),
            ),
        ),
    );
    let id = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("histogram_pipeline".into()),
        layout: vec![layout.clone()],
        shader: asset_server.load(SHADER),
        entry_point: Some("count".into()),
        ..default()
    });
    commands.insert_resource(HistogramPipeline { layout, id, viewport: UniformBuffer::default(), view: None });
}

fn prepare_the_viewport(
    mut pipeline: ResMut<HistogramPipeline>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    views: Query<(Entity, &ExtractedView), With<MeasuredView>>,
) {
    let Some((entity, view)) = views.iter().next() else {
        pipeline.view = None;
        return;
    };
    pipeline.view = Some(entity);
    if *pipeline.viewport.get() != view.viewport || pipeline.viewport.buffer().is_none() {
        pipeline.viewport.set(view.viewport);
        pipeline.viewport.write_buffer(&device, &queue);
    }
}

fn measure(
    view: ViewQuery<(&ViewTarget, &ExtractedView), With<MeasuredView>>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<HistogramPipeline>,
    counts: Option<Res<HistogramCounts>>,
    buffers: Res<RenderAssets<GpuShaderBuffer>>,
    mut ctx: RenderContext,
) {
    if pipeline.view != Some(view.entity()) {
        return;
    }
    let (target, extracted) = view.into_inner();
    let Some(compute) = pipeline_cache.get_compute_pipeline(pipeline.id) else { return };
    let Some(buffer) = counts.and_then(|counts| buffers.get(&counts.0)) else { return };
    let Some(viewport) = pipeline.viewport.binding() else { return };
    let size = extracted.viewport.zw();
    let groups = (size + UVec2::splat(GROUP_SAMPLES * STRIDE - 1)) / (GROUP_SAMPLES * STRIDE);
    if groups.min_element() == 0 {
        return;
    }
    let bind_group = ctx.render_device().create_bind_group(
        "histogram_bind_group",
        &pipeline_cache.get_bind_group_layout(&pipeline.layout),
        &BindGroupEntries::sequential((target.main_texture_view(), viewport, buffer.buffer.as_entire_buffer_binding())),
    );
    let encoder = ctx.command_encoder();
    encoder.clear_buffer(&buffer.buffer, 0, None);
    let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("histogram_pass"), timestamp_writes: None });
    pass.set_pipeline(compute);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.dispatch_workgroups(groups.x, groups.y, 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails if the graph takes its size from the window, which then grows to hold it.
    #[test]
    fn the_window_keeps_its_height() {
        let ctx = egui::Context::default();
        let mut window = HistogramWindow { open: true, measuring: true, counts: Some(vec![1; BINS * CHANNELS]) };
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0))),
            ..default()
        };
        let mut heights = Vec::new();
        for _ in 0..120 {
            let mut output = ctx.run_ui(input(), |ui| show_in(ui.ctx(), &mut window));
            output.textures_delta.clear();
            heights.push(ctx.memory(|memory| memory.area_rect(egui::Id::new(WINDOW_ID))).expect("the window was not drawn").height());
        }
        let (settled, last) = (heights[10], heights[heights.len() - 1]);
        assert!((last - settled).abs() < 0.5, "the window grew from {settled} to {last}");
    }

    #[test]
    fn the_ends_do_not_set_the_scale() {
        let mut counts = vec![0; BINS * CHANNELS];
        counts[0] = 1000;
        counts[BINS + 100] = 40;
        counts[3 * BINS + BINS - 1] = 900;
        assert_eq!(tallest_inside(&counts), 40);
    }

    #[test]
    fn a_view_all_at_the_ends_still_has_a_scale() {
        let mut counts = vec![0; BINS * CHANNELS];
        counts[BINS - 1] = 7;
        assert_eq!(tallest_inside(&counts), 7);
    }
}
