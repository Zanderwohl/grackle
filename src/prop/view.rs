//! Showing a prop in the editor's four viewports. On the way in, everything
//! that is not [`PropScene`] is hidden (not unloaded), the cameras are framed
//! (see [`super::camera`]) and the prop gets its own lights; all of it is
//! undone on the way out. See "Modeling a prop" in `CLAUDE.md`.
//!
//! The hiding rule names what to keep rather than what to hide, because
//! loose entities (grid bodies, corpses, projectiles) are not feature
//! entities. A root on no layer the viewports draw is kept too: it is not in
//! the way, and hiding it would blank whatever camera does draw it.
//!
//! Rebuilt on [`PropEditor::generation`] rather than `Changed`, since
//! evaluation is expensive and egui marks changes on hover. The generation is
//! only the cue to look: it rebuilds only if the shown features differ.

use core::time::Duration;

use bevy::camera::visibility::RenderLayers;
use bevy::platform::collections::HashMap;
use bevy::platform::time::Instant;
use bevy::prelude::*;

use crate::common::air_lit::LitMaterial;

use crate::common::app_mode::AppMode;
use crate::editor::multicam::viewport_layers;
use crate::prop::baked::{parts_of_bodies, SurfaceMaterials};
use crate::prop::figure::{clear_the_figure, pose_the_figure, refresh_the_figure, ScaleFigure};
use crate::prop::document::{Pick, PropEditor};
use crate::prop::gizmo::{DoomedPick, HoveredPick};
use crate::prop::plane::{draw_square, shown_planes, Datum};
use crate::editor::multicam::Multicam;
use crate::editor::viewport_gizmos::{self, ViewportGizmos};
use crate::for_each_viewport;
use crate::prop::feature::{Axis, BodyRef, FeatureOp, PatternKind, PropFeatureId};
use crate::prop::refs::{CurveRef, Resolve};
use crate::prop::tool::ActiveTool;
use crate::prop::region::RegionRef;
use crate::prop::sketch_edit::SketchSession;
use crate::tool::tool_helpers::dashed_line;
use crate::prop::reference::Located;
use crate::prop::feature::{Evaluated, PropFeature};

/// A set so the camera can order after the build without naming its systems.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PropSceneSystems {
    Build,
}

#[derive(Component)]
pub struct PropStage;

/// On every root entity the prop editor owns; anything without it is hidden.
#[derive(Component, Clone)]
pub struct PropScene;

#[derive(Component, Clone)]
struct PropStageLight;

/// What was hidden and its previous value, restored exactly rather than set
/// to `Inherited`, since some things are hidden on purpose.
#[derive(Resource, Default)]
struct HiddenForModeling(HashMap<Entity, Visibility>);

/// The last evaluation, reused by the panels.
#[derive(Resource, Default)]
pub struct PropBuild {
    pub evaluated: Evaluated,
    built: Option<u64>,
    /// The features `evaluated` was built from: the real key, since most of a
    /// document is not geometry and a geometry-only counter could go stale.
    input: Option<Vec<PropFeature>>,
    /// Decides whether the next rebuild is debounced.
    cost: Duration,
    /// The features a deferred rebuild waits on, and since when, so a hold
    /// dragged while a prop settles does not restart the clock.
    waiting: Option<(Vec<PropFeature>, Duration)>,
    /// Of `evaluated`, taken once per evaluation since both walk every vertex.
    bounds: Option<(Vec3, Vec3)>,
    triangles: usize,
    /// [`PropEditor::opened`] when `evaluated` was built.
    opened: u64,
}

impl PropBuild {
    /// [`Evaluated::bounds`] of `evaluated`.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        self.bounds
    }

    /// Whether `evaluated` was built from these features, by id: a peek or the
    /// rollback bar changes which are shown before the next build lands.
    pub fn shows(&self, shown: &[PropFeature]) -> bool {
        self.input.as_deref().is_some_and(|input| input.len() == shown.len() && input.iter().zip(shown).all(|(a, b)| a.id == b.id))
    }

    /// [`Evaluated::triangle_count`] of `evaluated`.
    pub fn triangle_count(&self) -> usize {
        self.triangles
    }

    /// Whether the geometry on screen is behind the document.
    pub fn settling(&self) -> bool {
        self.waiting.is_some()
    }

    /// The editor generation `evaluated` stands for; a cue that it changed.
    pub fn built(&self) -> Option<u64> {
        self.built
    }
}

/// Half a frame at 60 Hz. A cheaper evaluation rebuilds every frame.
const REBUILD_BUDGET: Duration = Duration::from_millis(8);

/// How long the document must be unchanged before an expensive prop is
/// rebuilt.
const REBUILD_DEBOUNCE: Duration = Duration::from_millis(120);

pub struct PropViewPlugin;

impl Plugin for PropViewPlugin {
    fn build(&self, app: &mut App) {
        crate::common::air_lit::ensure(app);
        viewport_gizmos::ensure(app);
        app.init_resource::<PropBuild>()
            .init_resource::<SurfaceMaterials>()
            .init_resource::<HiddenForModeling>()
            .init_resource::<ScaleFigure>()
            .init_resource::<crate::prop::lighting::PropLighting>()
            .init_resource::<crate::prop::figure::FigureStage>()
            // Chained: framing reads the prop's bounds, which are stale from
            // a previous visit until the rebuild. Registered for both prop
            // modes; swapping runs exit and entry in one `StateTransition`, so
            // nothing flickers.
            .add_systems(
                OnEnter(AppMode::Prop),
                (light_the_stage, refresh_the_figure, pose_the_figure, set_the_world_aside, rebuild_the_prop)
                    .chain()
                    .in_set(PropSceneSystems::Build),
            )
            .add_systems(
                OnEnter(AppMode::Animation),
                (light_the_stage, refresh_the_figure, pose_the_figure, set_the_world_aside, rebuild_the_prop)
                    .chain()
                    .in_set(PropSceneSystems::Build),
            )
            .add_systems(
                OnExit(AppMode::Prop),
                (clear_the_stage, clear_the_figure, put_the_world_back),
            )
            .add_systems(
                OnExit(AppMode::Animation),
                (clear_the_stage, clear_the_figure, put_the_world_back),
            )
            .add_systems(
                Update,
                (
                    refresh_the_figure,
                    pose_the_figure,
                    // Every frame: map edits and replication land mid-session.
                    set_the_world_aside,
                    rebuild_the_prop,
                    settle_the_picks,
                    // After the rebuild, which respawns the stage at the
                    // origin, so an animated prop does not snap home a frame.
                    carry_the_prop,
                    draw_the_bench,
                    ghost_the_operands,
                    ghost_the_hidden.run_if(in_state(AppMode::Prop)),
                    preview_the_result,
                )
                    .chain()
                    .in_set(PropSceneSystems::Build)
                    .run_if(crate::common::app_mode::showing_a_prop),
            )
            .add_systems(
                Update,
                crate::prop::lighting::follow_the_lighting.run_if(crate::common::app_mode::showing_a_prop),
            );
    }
}

/// Which of [`PropBuild::evaluated`]'s bodies a stage mesh was cut from, so its bone is asked
/// each frame and binding a body needs no rebuild.
#[derive(Component, Clone, Copy)]
pub struct StageBody(usize);

/// [`carry_the_prop`]'s rig and each body's bone, keyed on the generation and build.
pub struct StageRig {
    key: (u64, Option<u64>),
    rig: crate::prop::rig::PropRig,
    bones: Vec<Option<usize>>,
}

/// Moves the prop where an animation holds it (identity while modeling), poses
/// its bones from the figure's clips, and hides it when the staged figure is
/// holding nothing. Separate from the rebuild, which only runs on edits.
#[allow(clippy::too_many_arguments)]
pub fn carry_the_prop(
    editor: Res<PropEditor>,
    build: Res<PropBuild>,
    held: Res<crate::prop::figure::FigureWeapon>,
    figure: Option<Res<crate::prop::figure::FigureStage>>,
    beneath: Option<Res<crate::prop::figure::FigureBeneath>>,
    performance: Option<Res<crate::prop::figure::FigurePerformance>>,
    clips: Option<Res<Assets<crate::common::skeleton::clip::Clip>>>,
    mode: Option<Res<State<AppMode>>>,
    mut stage: Query<(&mut Transform, &mut Visibility), With<PropStage>>,
    mut parts: Query<(&StageBody, &mut Transform, &mut Visibility), Without<PropStage>>,
    mut rigged: Local<Option<StageRig>>,
) {
    let key = (editor.generation(), build.built);
    if rigged.as_ref().is_none_or(|rigged| rigged.key != key) {
        let doc = editor.doc();
        *rigged = Some(StageRig {
            key,
            rig: crate::prop::rig::PropRig::of(&doc.bones),
            bones: crate::prop::rig::bone_of_each_body(editor.shown(), &doc.bones, &build.evaluated),
        });
    }
    let Some(rigged) = rigged.as_ref() else { return };
    let deltas = match (performance.as_deref(), clips.as_deref()) {
        (Some(performance), Some(clips)) => rigged.rig.deltas_for(&performance.0, clips),
        _ => vec![],
    };
    // Products hidden while modeling; the animation editor shows the whole prop.
    let modeling = mode.as_deref().is_some_and(|mode| *mode.get() == AppMode::Prop);
    for (body, mut transform, mut visibility) in &mut parts {
        let bone = rigged.bones.get(body.0).copied().flatten().map(crate::prop::rig::OnPropBone);
        let wanted = crate::prop::rig::place_part(Transform::IDENTITY, &deltas, bone.as_ref());
        if *transform != wanted {
            *transform = wanted;
        }
        let hidden = modeling && build.evaluated.bodies.get(body.0).is_some_and(|(made, _)| editor.is_hidden(*made));
        let shown = match hidden {
            true => Visibility::Hidden,
            false => Visibility::Inherited,
        };
        if *visibility != shown {
            *visibility = shown;
        }
    }
    let staged = crate::prop::figure::stage_in_force(figure.as_deref(), mode.as_deref());
    let hidden = beneath.is_some_and(|beneath| beneath.hides_weapon);
    let wanted = match staged.holding && !hidden {
        true => Visibility::Inherited,
        false => Visibility::Hidden,
    };
    for (mut transform, mut visibility) in &mut stage {
        if *transform != held.0 {
            *transform = held.0;
        }
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

/// Roots only, because `Visibility` inherits and other systems hide
/// individual children. `Without<Node>` keeps the viewport labels (UI).
fn set_the_world_aside(
    mut hidden: ResMut<HiddenForModeling>,
    mut entities: Query<
        (Entity, &mut Visibility, Option<&RenderLayers>),
        (Without<ChildOf>, Without<Node>, Without<PropScene>),
    >,
    alive: Query<()>,
) {
    // Shots and corpses come and go while modeling; forget the ones gone.
    hidden.0.retain(|entity, _| alive.contains(*entity));
    let viewports = viewport_layers();
    for (entity, mut visibility, layers) in &mut entities {
        if layers.is_some_and(|layers| !layers.intersects(&viewports)) {
            continue;
        }
        // Hidden by someone else: not recorded, so leaving keeps it hidden.
        if *visibility == Visibility::Hidden {
            continue;
        }
        hidden.0.entry(entity).or_insert(*visibility);
        *visibility = Visibility::Hidden;
    }
}

fn put_the_world_back(
    mut hidden: ResMut<HiddenForModeling>,
    mut entities: Query<&mut Visibility>,
) {
    for (entity, was) in hidden.0.drain() {
        if let Ok(mut visibility) = entities.get_mut(entity) {
            *visibility = was;
        }
    }
}

fn light_the_stage(mut commands: Commands) {
    crate::prop::lighting::spawn_lights(&mut commands, (PropStageLight, PropScene));
}

fn clear_the_stage(
    mut commands: Commands,
    stage: Query<Entity, With<PropStage>>,
    lights: Query<Entity, With<PropStageLight>>,
    mut build: ResMut<PropBuild>,
) {
    for entity in stage.iter().chain(lights.iter()) {
        commands.entity(entity).despawn();
    }
    // The geometry too, rather than holding it until the next visit.
    *build = PropBuild::default();
}

/// Marks the editor changed only when [`PropEditor::settle_picks`] changes
/// the picks.
fn settle_the_picks(mut editor: ResMut<PropEditor>, build: Res<PropBuild>, mut settled: Local<Option<u64>>) {
    if editor.bypass_change_detection().settle_picks(&build.evaluated) {
        editor.set_changed();
    }
    // Once per build: matching measures every standing body's box.
    if *settled != build.built {
        *settled = build.built;
        if editor.bypass_change_detection().settle_hidden(&build.evaluated) {
            editor.set_changed();
        }
    }
}

fn rebuild_the_prop(
    mut commands: Commands,
    mut editor: ResMut<PropEditor>,
    time: Res<Time>,
    mut build: ResMut<PropBuild>,
    mut surfaces: ResMut<SurfaceMaterials>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    stage: Query<Entity, With<PropStage>>,
) {
    let generation = editor.generation();
    if build.built == Some(generation) && !stage.is_empty() {
        build.waiting = None;
        return;
    }
    // Down to the rollback bar; everything downstream reads this.
    let shown = editor.shown();
    // Another document's last values are not this one's.
    if build.opened != editor.opened() {
        build.evaluated.resolved.clear();
        build.opened = editor.opened();
    }

    // The document moved and the geometry did not: the stage is already right,
    // and only the colliders, which are drawn as gizmos, need taking again.
    if !stage.is_empty() && build.input.as_deref().is_some_and(|input| crate::prop::feature::same_geometry(input, shown)) {
        let resolved = crate::prop::feature::resolve(shown, &build.evaluated.resolved).features;
        build.evaluated.colliders = crate::prop::feature::colliders_of(&resolved);
        build.input = Some(shown.to_vec());
        editor.bypass_change_detection().remember_values(&resolved);
        build.evaluated.resolved = resolved;
        build.built = Some(generation);
        build.waiting = None;
        return;
    }

    // Debounce only props whose last evaluation was expensive. Gizmos draw
    // from the document, so handles keep following the pointer meanwhile.
    // Not when other features are shown (a peek, the rollback bar, one added):
    // picking reads this build, and a re-pick must see the prop before its feature.
    let same_features = build.input.as_deref().is_some_and(|input| {
        input.len() == shown.len() && input.iter().zip(shown).all(|(a, b)| a.id == b.id)
    });
    if build.cost > REBUILD_BUDGET && !stage.is_empty() && same_features {
        let now = time.elapsed();
        let since = match &build.waiting {
            Some((waiting_for, since)) if waiting_for.as_slice() == shown => Some(*since),
            _ => None,
        };
        match since {
            Some(since) if now.saturating_sub(since) >= REBUILD_DEBOUNCE => {}
            Some(_) => return,
            // Still moving, or only now started: the clock runs from here.
            None => {
                build.waiting = Some((shown.to_vec(), now));
                return;
            }
        }
    }
    build.waiting = None;

    build.built = Some(generation);
    // Bevy's `Instant`, not the standard library's, which panics on wasm.
    let started = Instant::now();
    let previous = std::mem::take(&mut build.evaluated.resolved);
    build.evaluated = crate::prop::feature::evaluate_after(shown, &previous);
    build.bounds = build.evaluated.bounds();
    build.triangles = build.evaluated.triangle_count();
    build.cost = started.elapsed();
    build.input = Some(shown.to_vec());
    editor.bypass_change_detection().remember_values(&build.evaluated.resolved);

    for entity in &stage {
        commands.entity(entity).despawn();
    }

    let mut root = commands.spawn((
        PropStage,
        PropScene,
        Transform::IDENTITY,
        Visibility::Inherited,
        Name::new("Prop"),
    ));
    root.with_children(|parent| {
        let mut parts: Vec<_> = parts_of_bodies(&build.evaluated).into_iter()
            .map(|(body, surface, mesh)| (body, surfaces.get(surface, &mut materials), mesh)).collect();
        parts.extend(super::detail::parts(&build.evaluated).into_iter()
            .map(|(body, ink, mesh)| (body, surfaces.ink.get(ink, &mut materials), mesh)));
        for (body, material, mesh) in parts {
            parent.spawn((
                Mesh3d(meshes.add(mesh)),
                MeshMaterial3d(material),
                StageBody(body),
                Visibility::Inherited,
                RenderLayers::from_layers(&[crate::common::render_layers::WORLD, crate::common::render_layers::FIRST_PERSON]),
            ));
        }
    });
}

/// Origin, axes, and a 1 m floor grid of 10 cm cells for judging size.
fn draw_the_bench(
    mut gizmos: Gizmos,
    editor: Res<PropEditor>,
    build: Res<PropBuild>,
    hovered: Res<HoveredPick>,
    doomed: Res<DoomedPick>,
    session: Res<SketchSession>,
    tool: Res<ActiveTool>,
    mode: Res<State<AppMode>>,
    mut rig: Local<Option<(u64, crate::prop::rig::PropRig)>>,
    mut regions: Local<RegionHatching>,
    cameras: Query<(&Camera, &GlobalTransform, &Projection, &Multicam)>,
    mut viewport_gizmos: ViewportGizmos,
) {
    gizmos.grid(
        Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
        UVec2::splat(10),
        Vec2::splat(0.1),
        Color::srgba(1.0, 1.0, 1.0, 0.08),
    );
    let primary = editor.primary();
    let marker = build.bounds().map_or(MIN_MARKER, |(min, max)| (max - min).length() * MARKER_SIZE).max(MIN_MARKER);
    let picked_color = |pick: &Pick| match Some(pick) == primary {
        true => PICKED,
        false => PICKED.with_alpha(0.5),
    };
    // Across the origin planes, which is also how far they can be picked.
    for (axis, color) in [
        (Axis::X, Color::srgb(0.9, 0.3, 0.3)),
        (Axis::Y, Color::srgb(0.3, 0.9, 0.3)),
        (Axis::Z, Color::srgb(0.3, 0.5, 0.9)),
    ] {
        let pick = Pick::Axis(axis);
        let Some((a, b)) = build.evaluated.drawn_curve(&CurveRef::Axis { axis }) else { continue };
        let (positive, negative) = if editor.picks().contains(&pick) {
            (picked_color(&pick), picked_color(&pick))
        } else if hovered.0.as_ref() == Some(&pick) {
            (HOVERED, HOVERED)
        } else {
            (color, color.with_alpha(0.3))
        };
        gizmos.line(Vec3::ZERO, b, positive);
        gizmos.line(a, Vec3::ZERO, negative);
    }
    if rig.as_ref().is_none_or(|(generation, _)| *generation != editor.generation()) {
        *rig = Some((editor.generation(), crate::prop::rig::PropRig::of(&editor.doc().bones)));
    }
    let Some((_, rig)) = rig.as_ref() else { return };
    for bone in &rig.bones {
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            gizmos.line(bone.pivot - axis * marker, bone.pivot + axis * marker, BONE);
        }
        if let Some(parent) = bone.parent {
            gizmos.line(rig.bones[parent].pivot, bone.pivot, BONE.with_alpha(0.5));
        }
    }
    for pick in editor.picks() {
        match pick {
            Pick::Body(picked) => draw_body_box(&mut gizmos, &build, *picked, picked_color(pick)),
            Pick::Geom(reference) => draw_geom(&mut gizmos, &build.evaluated, reference, marker, picked_color(pick)),
            // Drawn with every other plane, axis and datum.
            Pick::Plane(_) | Pick::Axis(_) | Pick::DatumAxis(_) | Pick::DatumPoint(_) => {}
            Pick::SketchCurve { .. } | Pick::SketchPoint { .. } | Pick::Seam(_) | Pick::Junction(_) => {
                draw_reference(&mut gizmos, &build, pick, marker, picked_color(pick));
            }
            Pick::Region { sketch, region } => {
                draw_region(&mut gizmos, &build, &mut regions, *sketch, region, picked_color(pick))
            }
        }
    }
    match &hovered.0 {
        Some(Pick::Geom(reference)) => draw_geom(&mut gizmos, &build.evaluated, reference, marker * 0.8, HOVERED),
        Some(Pick::Region { sketch, region }) => draw_region(&mut gizmos, &build, &mut regions, *sketch, region, HOVERED),
        Some(pick @ (Pick::SketchCurve { .. } | Pick::SketchPoint { .. } | Pick::Seam(_) | Pick::Junction(_))) => {
            draw_reference(&mut gizmos, &build, pick, marker * 0.8, HOVERED);
        }
        Some(Pick::Body(body)) if tool.task.is_some() => draw_body_box(&mut gizmos, &build, *body, HOVERED),
        _ => {}
    }
    if let Some(pick) = &doomed.0 {
        draw_pick(&mut gizmos, &build, &mut regions, pick, marker * 1.2, DOOMED);
    }
    let picked_features = editor.picked_features(&build.evaluated);
    // The line a revolve, rotate or pattern is about is one among many; drawn long
    // and dashed, it says which. The line's direction sets a rotate's sense, so
    // that is drawn too.
    let about = editor
        .primary_feature(&build.evaluated)
        // The resolved copy, where an expression has its value.
        .and_then(|id| build.evaluated.resolved.iter().find(|feature| feature.id == id).or_else(|| editor.doc().feature(id)))
        .and_then(|feature| match &feature.op {
            FeatureOp::Revolve { axis, .. } | FeatureOp::Pattern { along: PatternKind::Radial { axis, .. }, .. } => {
                Some((axis.clone(), None))
            }
            FeatureOp::Rotate { axis, degrees, .. } => Some((axis.clone(), degrees.value())),
            FeatureOp::Pattern { along: PatternKind::Linear { direction, .. }, .. } => direction.curve().cloned().map(|curve| (curve, None)),
            _ => None,
        });
    if let Some(((a, b), turn)) = about.and_then(|(curve, turn)| Some((build.evaluated.drawn_curve(&curve)?, turn))) {
        let middle = (a + b) / 2.0;
        let reach = (b - a).normalize_or_zero() * build.evaluated.origin_half.max(a.distance(b));
        dashed_line(&mut gizmos, middle - reach, middle + reach, HOVERED, marker * 2.0, marker);
        if let (Some(degrees), Ok(along)) = (turn, Dir3::new(b - a)) {
            draw_turn(&mut gizmos, middle, along, degrees, marker * 4.0);
        }
    }
    // The sketch being edited is drawn by the session, from the document. A clip is not keyed against
    // sketches or planes, so the animation editor draws neither.
    let animating = *mode.get() == AppMode::Animation;
    let sketches = build.evaluated.sketches.iter().filter(|placed| {
        !animating && Some(placed.id) != session.editing() && !editor.is_guide_hidden(placed.id)
    });
    for placed in sketches {
        let color = match picked_features.contains(&placed.id) {
            true => PICKED,
            false => SKETCH,
        };
        for (a, b, construction) in placed.world_lines() {
            match construction {
                true => dashed_line(&mut gizmos, a, b, color, marker * 2.0, marker),
                false => {
                    gizmos.line(a, b, color);
                }
            }
        }
    }
    let datum_color = |pick: &Pick| {
        if editor.picks().contains(pick) {
            picked_color(pick)
        } else if hovered.0.as_ref() == Some(pick) {
            HOVERED
        } else {
            PLANE
        }
    };
    for axis in &build.evaluated.axes {
        let color = datum_color(&Pick::DatumAxis(axis.id));
        dashed_line(&mut gizmos, axis.a, axis.b, color, marker * 3.0, marker);
    }
    for point in &build.evaluated.points {
        let color = datum_color(&Pick::DatumPoint(point.id));
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            gizmos.line(point.at - axis * marker, point.at + axis * marker, color);
        }
    }
    let plane_color = |pick: &Pick| {
        if editor.picks().contains(pick) {
            picked_color(pick)
        } else if hovered.0.as_ref() == Some(pick) {
            HOVERED
        } else {
            PLANE
        }
    };
    if animating {
        return;
    }
    let made = build.evaluated.planes.iter().filter(|datum| datum.id.feature().is_some_and(|id| !editor.is_guide_hidden(id)));
    for datum in made {
        draw_square(&mut gizmos, &datum.corners, plane_color(&Pick::Plane(datum.id)));
    }
    let origins: Vec<Datum> = build.evaluated.planes.iter().filter(|datum| datum.id.feature().is_none()).cloned().collect();
    for (camera, at, projection, multicam) in &cameras {
        if !camera.is_active {
            continue;
        }
        let scale = viewport_gizmos::pixels_per_meter(camera, projection, at, Vec3::ZERO);
        for (datum, alpha) in shown_planes(&origins, scale) {
            // Always there, so quieter than planes somebody made.
            let color = plane_color(&Pick::Plane(datum.id));
            let color = color.with_alpha(color.alpha() * alpha * 0.35);
            for_each_viewport!(viewport_gizmos, |id, g| {
                if id == multicam.id {
                    draw_square(g, &datum.corners, color);
                }
            });
        }
    }
}

/// Any pick, wherever it resolves: a body by its box, a plane by its square.
fn draw_pick(gizmos: &mut Gizmos, build: &PropBuild, regions: &mut RegionHatching, pick: &Pick, size: f32, color: Color) {
    let evaluated = &build.evaluated;
    match pick {
        Pick::Body(body) => draw_body_box(gizmos, build, *body, color),
        Pick::Geom(reference) => draw_geom(gizmos, evaluated, reference, size, color),
        Pick::Region { sketch, region } => draw_region(gizmos, build, regions, *sketch, region, color),
        Pick::SketchCurve { .. } | Pick::SketchPoint { .. } | Pick::Seam(_) | Pick::Junction(_) => {
            draw_reference(gizmos, build, pick, size, color);
        }
        Pick::Axis(axis) => {
            if let Some((a, b)) = evaluated.drawn_curve(&CurveRef::Axis { axis: *axis }) {
                gizmos.line(a, b, color);
            }
        }
        Pick::DatumAxis(id) => {
            if let Some(axis) = evaluated.axes.iter().find(|axis| axis.id == *id) {
                gizmos.line(axis.a, axis.b, color);
            }
        }
        Pick::DatumPoint(id) => {
            if let Some(point) = evaluated.points.iter().find(|point| point.id == *id) {
                draw_located(gizmos, Located::Point(point.at), size, color);
            }
        }
        Pick::Plane(id) => {
            if let Some(datum) = evaluated.planes.iter().find(|datum| datum.id == *id) {
                draw_square(gizmos, &datum.corners, color);
            }
        }
    }
}

/// A pick that stands for a point or a curve, drawn where it resolves: a
/// sketch's point or line from outside it, a seam or a junction.
fn draw_reference(gizmos: &mut Gizmos, build: &PropBuild, pick: &Pick, size: f32, color: Color) {
    let scope = build.evaluated.scope();
    if let Some(at) = pick.as_point().and_then(|point| point.resolve(&scope)) {
        draw_located(gizmos, Located::Point(at), size, color);
        return;
    }
    let Some(curve) = pick.as_curve().and_then(|curve| curve.resolve(&scope)) else { return };
    match curve.line() {
        Some((a, b)) => draw_located(gizmos, Located::Edge(a, b), size, color),
        None => {
            for (a, b) in curve.segments() {
                gizmos.line(a, b, color);
            }
        }
    }
}

const PICKED: Color = Color::srgb(1.0, 0.8, 0.2);
/// Arrows for which way `along` runs and which way the turn goes.
fn draw_turn(gizmos: &mut Gizmos, center: Vec3, along: Dir3, degrees: f32, radius: f32) {
    // A whole turn would end where it started, with nothing to say its sense.
    const MOST: f32 = 330.0;
    let sweep = degrees.clamp(-MOST, MOST).to_radians();
    if sweep.abs() < 1e-3 {
        return;
    }
    let start = along.any_orthonormal_vector() * radius;
    let steps = ((sweep.abs() / 0.15).ceil() as usize).max(2);
    let at = |t: f32| center + Quat::from_axis_angle(*along, sweep * t) * start;
    gizmos.linestrip((0..=steps).map(|i| at(i as f32 / steps as f32)), HOVERED);
    let (end, before) = (at(1.0), at((1.0 - 0.15 / sweep.abs()).max(0.0)));
    gizmos.arrow(before, end, HOVERED).with_tip_length(radius * 0.4);
    gizmos.arrow(center, center + *along * radius * 1.5, HOVERED).with_tip_length(radius * 0.4);
}

const HOVERED: Color = Color::srgb(0.5, 0.9, 1.0);
const DOOMED: Color = Color::srgb(1.0, 0.15, 0.15);
const BONE: Color = Color::srgb(0.85, 0.45, 0.95);
const PLANE: Color = Color::srgb(0.55, 0.55, 0.55);
const SKETCH: Color = Color::srgb(0.92, 0.92, 0.98);

/// An eaten feature has no body and is not outlined.
fn draw_body_box(gizmos: &mut Gizmos, build: &PropBuild, body: BodyRef, color: Color) {
    let bounds = build.evaluated.bodies.iter().find(|(id, _)| *id == body).and_then(|(_, solid)| solid.bounds());
    if let Some((min, max)) = bounds {
        gizmos.cube(Transform::from_translation((min + max) / 2.0).with_scale(max - min), color);
    }
}

/// Region hatching in its sketch's plane, kept while the build it came from stands.
#[derive(Default)]
struct RegionHatching {
    built: Option<u64>,
    hatched: Vec<((PropFeatureId, RegionRef), Vec<(Vec2, Vec2)>)>,
}

fn draw_region(
    gizmos: &mut Gizmos,
    build: &PropBuild,
    cache: &mut RegionHatching,
    sketch: PropFeatureId,
    region: &RegionRef,
    color: Color,
) {
    let Some(placed) = build.evaluated.sketch(sketch) else { return };
    if cache.built != build.built() {
        cache.built = build.built();
        cache.hatched.clear();
    }
    let at = match cache.hatched.iter().position(|((id, named), _)| *id == sketch && named == region) {
        Some(at) => at,
        None => {
            let lines = placed.arrangement.find(region).map_or_else(Vec::new, |found| {
                // Meters; a floor so a speck of a region is not hatched a thousand times.
                let spacing = (crate::prop::region::reach_of(&found.outer) / 10.0).max(1e-4);
                crate::prop::sketch_edit::hatch(&found.outer, &found.holes, spacing)
            });
            cache.hatched.push(((sketch, region.clone()), lines));
            cache.hatched.len() - 1
        }
    };
    for (a, b) in &cache.hatched[at].1 {
        gizmos.line(placed.world(*a), placed.world(*b), color);
    }
}

/// A corner's marker as a fraction of the prop's size. Not camera-relative,
/// for the same reason a feature's handles are not: four viewports.
const MARKER_SIZE: f32 = 0.012;
/// Meters.
const MIN_MARKER: f32 = 0.002;
/// Meters: the smallest marker sphere, so a small prop's corners still show.
const MIN_SPHERE: f32 = 0.001;

fn sphere_radius(size: f32) -> f32 {
    (size / 6.0).max(MIN_SPHERE)
}

fn draw_geom(gizmos: &mut Gizmos, evaluated: &crate::prop::feature::Evaluated, reference: &crate::prop::reference::GeomRef, size: f32, color: Color) {
    if let Some(segments) = evaluated.merged_face_outline(reference) {
        for (a, b) in &segments {
            gizmos.line(*a, *b, color);
        }
        let center = segments.iter().map(|(a, b)| a + b).sum::<Vec3>() / (2 * segments.len()) as f32;
        gizmos.sphere(Isometry3d::from_translation(center), sphere_radius(size), color);
        return;
    }
    if let Some(at) = evaluated.locate(reference) {
        draw_located(gizmos, at, size, color);
    }
}

fn draw_located(gizmos: &mut Gizmos, at: Located, size: f32, color: Color) {
    match at {
        Located::Face { facets, .. } => {
            for points in &facets {
                for i in 0..points.len() {
                    gizmos.line(points[i], points[(i + 1) % points.len()], color);
                }
            }
            let points = facets.concat();
            let center = points.iter().sum::<Vec3>() / points.len().max(1) as f32;
            gizmos.sphere(Isometry3d::from_translation(center), sphere_radius(size), color);
        }
        Located::Point(p) => {
            gizmos.sphere(Isometry3d::from_translation(p), sphere_radius(size), color);
        }
        Located::Edge(a, b) => {
            gizmos.line(a, b, color);
            gizmos.sphere(Isometry3d::from_translation((a + b) / 2.0), sphere_radius(size), color);
        }
    }
}

#[derive(Default)]
struct GhostCache {
    /// The generation and selection last looked at: the cue to compare.
    key: Option<(u64, crate::prop::feature::PropFeatureId)>,
    /// What the edges were drawn from: the features before the selected one and
    /// the operands it consumes. Not the selected feature itself, so dragging
    /// one of its numbers does not re-evaluate an unchanged prefix.
    input: Option<(Vec<PropFeature>, Vec<crate::prop::feature::BodyRef>)>,
    edges: Vec<(Vec3, Vec3)>,
}

/// Wireframe of the selected feature's operands as they stood before it ran.
/// Cached on the features before it and what it consumes, since it
/// re-evaluates the list up to that feature.
fn ghost_the_operands(
    mut gizmos: Gizmos,
    editor: Res<PropEditor>,
    build: Res<PropBuild>,
    mut cache: Local<GhostCache>,
) {
    let Some(selected) = editor.primary_feature(&build.evaluated) else {
        cache.key = None;
        cache.input = None;
        cache.edges.clear();
        return;
    };
    let key = (editor.generation(), selected);
    if cache.key != Some(key) {
        cache.key = Some(key);
        let features = editor.shown();
        let at = features.iter().position(|feature| feature.id == selected);
        let (before, operands) = match at {
            Some(at) => (&features[..at], features[at].op.eats()),
            None => (&[][..], Vec::new()),
        };
        let unchanged = cache
            .input
            .as_ref()
            .is_some_and(|(built_from, consumed)| built_from.as_slice() == before && *consumed == operands);
        if !unchanged {
            cache.edges.clear();
            if !operands.is_empty() {
                let evaluated = crate::prop::feature::evaluate(before);
                cache.edges = face_outlines(&evaluated, |body| operands.contains(body));
            }
            cache.input = Some((before.to_vec(), operands));
        }
    }
    for (a, b) in &cache.edges {
        gizmos.line(*a, *b, GHOST);
    }
}

#[derive(Default)]
struct HiddenGhosts {
    key: Option<(Option<u64>, Vec<crate::prop::feature::BodyRef>)>,
    edges: Vec<(Vec3, Vec3)>,
}

/// Hidden products that are selected, or whose feature is, as wireframe in
/// the operands' ghost color.
fn ghost_the_hidden(mut gizmos: Gizmos, editor: Res<PropEditor>, build: Res<PropBuild>, mut cache: Local<HiddenGhosts>) {
    let picked = editor.picked_bodies(&build.evaluated);
    let hidden: Vec<_> = editor.hidden().into_iter().filter(|body| picked.contains(body)).collect();
    if cache.key.as_ref().is_none_or(|(built, was)| *built != build.built || *was != hidden) {
        cache.edges = face_outlines(&build.evaluated, |body| hidden.contains(body));
        cache.key = Some((build.built, hidden));
    }
    for (a, b) in &cache.edges {
        gizmos.line(*a, *b, GHOST);
    }
}

const GHOST: Color = Color::srgba(0.5, 0.8, 1.0, 0.25);

#[derive(Default)]
struct PreviewCache {
    key: Option<(u64, Vec<Pick>, crate::prop::tool::Marks, crate::prop::tool::Task)>,
    edges: Vec<(Vec3, Vec3)>,
    color: Color,
}

const PREVIEW: Color = Color::srgba(1.0, 0.85, 0.35, 0.6);

/// Wireframe of what Enter would make while a tool waits on it. Skipped for a
/// prop whose rebuild is held back for cost, since it evaluates the whole list
/// in the frame.
fn preview_the_result(
    mut gizmos: Gizmos,
    editor: Res<PropEditor>,
    build: Res<PropBuild>,
    tool: Res<ActiveTool>,
    mut cache: Local<PreviewCache>,
) {
    let Some(task) = tool.task.filter(|_| build.cost <= REBUILD_BUDGET) else {
        if cache.key.is_some() {
            *cache = PreviewCache::default();
        }
        return;
    };
    let same = cache.key.as_ref().is_some_and(|(generation, picks, marks, was)| {
        *generation == editor.generation() && picks == editor.picks() && *marks == tool.marks && *was == task
    });
    if !same {
        cache.key = Some((editor.generation(), editor.picks().to_vec(), tool.marks.clone(), task));
        (cache.edges, cache.color) = preview_edges(&tool, &editor, &build.evaluated);
    }
    for (a, b) in &cache.edges {
        gizmos.line(*a, *b, cache.color);
    }
}

fn preview_edges(tool: &ActiveTool, editor: &PropEditor, evaluated: &Evaluated) -> (Vec<(Vec3, Vec3)>, Color) {
    let Some((features, made)) = crate::prop::tool::would_make(tool, editor, evaluated) else { return (vec![], PREVIEW) };
    // A delete makes nothing, so what it would take away is drawn instead.
    if let Some(FeatureOp::Delete { targets }) = features.iter().find(|feature| feature.id == made).map(|feature| &feature.op) {
        return (face_outlines(evaluated, |body| targets.contains(body)), DOOMED);
    }
    let previewed = crate::prop::feature::evaluate(&features);
    (face_outlines(&previewed, |body| body.feature == made), PREVIEW)
}

/// Edges between distinct faces rather than the kernel's polygons, plus edges
/// with no neighbor, so broken geometry still shows.
fn face_outlines(evaluated: &Evaluated, keep: impl Fn(&BodyRef) -> bool) -> Vec<(Vec3, Vec3)> {
    let mut edges = Vec::new();
    for (body, solid) in evaluated.bodies.iter().filter(|(body, _)| keep(body)) {
        let (seams, _) = crate::prop::seam::find(body.feature, solid, &evaluated.faces);
        edges.extend(seams.iter().flat_map(|seam| seam.segments()));
        edges.extend(crate::prop::seam::open_edges(solid));
    }
    edges
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    #[test]
    fn a_box_is_outlined_by_its_twelve_edges() {
        let doc = {
            let mut doc = crate::prop::document::PropDoc::new("box");
            doc.push(crate::prop::feature::FeatureOp::Primitive {
                shape: crate::prop::solid::Shape::boxed([0.1; 3]),
                placement: crate::prop::profile::Placement::default(),
                surface: crate::prop::surface::Surface::default(),
            });
            doc
        };
        assert_eq!(face_outlines(&doc.evaluate(), |_| true).len(), 12);
    }

    #[test]
    fn the_preview_draws_only_what_enter_would_make() {
        use crate::prop::feature::{BodyRef, BooleanOp, FeatureOp};
        use crate::prop::tool::{Task, Tool};
        let cube = |x: f32| FeatureOp::Primitive {
            shape: crate::prop::solid::Shape::boxed([0.1; 3]),
            placement: crate::prop::profile::Placement::at(x, 0.0, 0.0),
            surface: crate::prop::surface::Surface::default(),
        };
        let mut doc = crate::prop::document::PropDoc::new("preview");
        let [a, b] = [doc.push(cube(0.0)), doc.push(cube(0.05))];
        doc.push(cube(1.0));
        let mut editor = PropEditor::default();
        editor.open(doc, None);
        editor.set_picks(vec![Pick::Body(BodyRef::whole(a)), Pick::Body(BodyRef::whole(b))]);
        let evaluated = editor.doc().evaluate();
        let mut tool = ActiveTool { task: Some(Task::Make(Tool::Combine(BooleanOp::Union))), marks: crate::prop::tool::Marks::default() };
        let (edges, color) = preview_edges(&tool, &editor, &evaluated);
        assert!(!edges.is_empty());
        assert_eq!(color, PREVIEW);
        assert!(edges.iter().all(|(p, q)| p.x < 0.2 && q.x < 0.2), "the far cube is not drawn");
        tool.task = Some(Task::Make(Tool::Delete));
        let (edges, color) = preview_edges(&tool, &editor, &evaluated);
        assert_eq!((edges.len(), color), (24, DOOMED), "a delete outlines the two cubes it would take");
        tool.task = None;
        assert!(preview_edges(&tool, &editor, &evaluated).0.is_empty());
    }

    /// Covers a loose root, a child, the prop scene, a UI node and something
    /// already hidden; fails if any is hidden or restored wrongly.
    #[test]
    fn everything_but_the_prop_is_hidden_and_then_put_back_as_it_was() {
        let mut world = World::new();
        world.init_resource::<HiddenForModeling>();

        let loose = world.spawn(Visibility::Inherited).id();
        let parent = world.spawn(Visibility::Visible).id();
        let child = world.spawn((Visibility::Inherited, ChildOf(parent))).id();
        let prop = world.spawn((Visibility::Inherited, PropScene)).id();
        let label = world.spawn((Visibility::Inherited, Node::default())).id();
        let already_hidden = world.spawn(Visibility::Hidden).id();
        let elsewhere = world
            .spawn((Visibility::Inherited, RenderLayers::layer(crate::common::render_layers::THUMBNAIL)))
            .id();

        world.run_system_once(set_the_world_aside).unwrap();

        let seen = |world: &World, entity: Entity| *world.get::<Visibility>(entity).unwrap();
        assert_eq!(seen(&world, loose), Visibility::Hidden, "a loose body stayed in the viewport");
        assert_eq!(seen(&world, parent), Visibility::Hidden);
        assert_eq!(
            seen(&world, child),
            Visibility::Inherited,
            "a child was hidden in its own right; it should follow its parent",
        );
        assert_eq!(seen(&world, prop), Visibility::Inherited, "the prop hid itself");
        assert_eq!(seen(&world, label), Visibility::Inherited, "the viewport labels went out");
        assert_eq!(seen(&world, elsewhere), Visibility::Inherited, "hid what no viewport draws");

        world.run_system_once(put_the_world_back).unwrap();

        assert_eq!(seen(&world, loose), Visibility::Inherited);
        assert_eq!(seen(&world, parent), Visibility::Visible);
        assert_eq!(
            seen(&world, already_hidden),
            Visibility::Hidden,
            "something hidden before the mode opened was turned on by leaving it",
        );
    }

    /// Fails if a hold edit rebuilds the stage, or if a feature edit, undo or
    /// the rollback bar does not.
    #[test]
    fn only_the_geometry_rebuilds_the_stage() {
        use crate::prop::feature::FeatureOp;

        let mut world = World::new();
        world.insert_resource(Time::<()>::default());
        world.init_resource::<PropBuild>();
        world.init_resource::<SurfaceMaterials>();
        world.init_resource::<Assets<LitMaterial>>();
        world.init_resource::<Assets<Mesh>>();
        let mut editor = PropEditor::default();
        let first = editor.edit(|doc| doc.push(FeatureOp::default()));
        world.insert_resource(editor);

        let build = |world: &mut World| {
            // Cheap by fiat, so the debounce is not what is being measured.
            world.resource_mut::<PropBuild>().cost = Duration::ZERO;
            world.run_system_once(rebuild_the_prop).unwrap();
            let mut stage = world.query_filtered::<Entity, With<PropStage>>();
            let stages: Vec<Entity> = stage.iter(world).collect();
            assert_eq!(stages.len(), 1, "one stage, always");
            stages[0]
        };
        let built = build(&mut world);
        assert!(!world.resource::<PropBuild>().evaluated.bodies.is_empty());

        let generation = world.resource::<PropEditor>().generation();
        {
            let mut editor = world.resource_mut::<PropEditor>();
            editor.begin_gesture();
            editor.doc_mut().hold.grip[0] += 0.1;
            editor.doc_mut().viewmodel = Default::default();
            editor.end_gesture();
        }
        assert_ne!(world.resource::<PropEditor>().generation(), generation);
        assert_eq!(build(&mut world), built, "moving the grip rebuilt the prop");

        world.resource_mut::<PropEditor>().edit(|doc| doc.push(FeatureOp::default()));
        let after_edit = build(&mut world);
        assert_ne!(after_edit, built, "a new feature did not rebuild the prop");

        world.resource_mut::<PropEditor>().roll_back_to(Some(first));
        let rolled_back = build(&mut world);
        assert_ne!(rolled_back, after_edit, "moving the rollback bar did not rebuild");

        world.resource_mut::<PropEditor>().roll_back_to(None);
        let whole = build(&mut world);
        assert_ne!(whole, rolled_back, "taking the bar away did not rebuild");

        world.resource_mut::<PropEditor>().undo();
        let undone = build(&mut world);
        assert_ne!(undone, whole, "undo did not rebuild");
        assert_eq!(world.resource::<PropBuild>().input.as_deref().map(<[_]>::len), Some(1));
    }

    /// Fails if a hidden product's meshes stay drawn in the prop editor, or are
    /// hidden in the animation editor, which shows the whole prop.
    #[test]
    fn a_hidden_product_is_hidden_only_while_modeling() {
        use crate::prop::feature::{BodyRef, FeatureOp};

        let mut world = World::new();
        world.insert_resource(Time::<()>::default());
        world.init_resource::<PropBuild>();
        world.init_resource::<SurfaceMaterials>();
        world.init_resource::<Assets<LitMaterial>>();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<crate::prop::figure::FigureWeapon>();
        let mut editor = PropEditor::default();
        let hidden = editor.edit(|doc| doc.push(FeatureOp::default()));
        let shown = editor.edit(|doc| doc.push(FeatureOp::default()));
        world.insert_resource(editor);
        world.run_system_once(rebuild_the_prop).unwrap();
        let evaluated = world.resource::<PropBuild>().evaluated.clone();
        world.resource_mut::<PropEditor>().toggle_hidden(BodyRef::whole(hidden), &evaluated);

        let visibility_of = |world: &mut World, mode: AppMode| {
            world.insert_resource(State::new(mode));
            world.run_system_once(carry_the_prop).unwrap();
            let bodies = world.resource::<PropBuild>().evaluated.bodies.clone();
            let mut parts = world.query::<(&StageBody, &Visibility)>();
            let mut seen = vec![];
            for (body, visibility) in parts.iter(world) {
                seen.push((bodies[body.0].0.feature, *visibility));
            }
            seen
        };
        let modeling = visibility_of(&mut world, AppMode::Prop);
        assert!(!modeling.is_empty());
        for (feature, visibility) in &modeling {
            let wanted = if *feature == hidden { Visibility::Hidden } else { Visibility::Inherited };
            assert_eq!(*visibility, wanted, "feature {feature:?} while modeling");
        }
        assert!(modeling.iter().any(|(feature, _)| *feature == shown));
        for (feature, visibility) in visibility_of(&mut world, AppMode::Animation) {
            assert_eq!(visibility, Visibility::Inherited, "feature {feature:?} while animating");
        }
    }

    /// Fails if a second sweep overwrites what the first recorded.
    #[test]
    fn a_second_pass_does_not_forget_what_the_first_one_saved() {
        let mut world = World::new();
        world.init_resource::<HiddenForModeling>();
        let was_visible = world.spawn(Visibility::Visible).id();

        world.run_system_once(set_the_world_aside).unwrap();
        let latecomer = world.spawn(Visibility::Inherited).id();
        world.run_system_once(set_the_world_aside).unwrap();

        assert_eq!(*world.get::<Visibility>(latecomer).unwrap(), Visibility::Hidden);

        world.run_system_once(put_the_world_back).unwrap();
        assert_eq!(
            *world.get::<Visibility>(was_visible).unwrap(),
            Visibility::Visible,
            "the second pass recorded it as hidden and put back the wrong answer",
        );
        assert_eq!(*world.get::<Visibility>(latecomer).unwrap(), Visibility::Inherited);
    }
}
