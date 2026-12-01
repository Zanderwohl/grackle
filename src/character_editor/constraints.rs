//! The character editor's joint constraints, drawn over the body: each joint's hard stops as a
//! yellow cone (a swing) or arc (a hinge), its soft stops as a green one, its twist as a ring
//! half way down the bone, a black line at its center and a white one where the bone points now.
//! See `documentation/skeleton-files.md`.
//!
//! Each kind is drawn by its own camera stacked over the View, clearing depth and drawing one
//! layer: the hard regions, then the soft ones, then the lines and bones. So the body hides none
//! of it, and the soft region lands on the hard one from any side.

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, RenderTarget};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use std::f32::consts::TAU;

use super::{CharacterBody, CharacterCamera, CharacterEditor, Pane, FOV};
use crate::common::render_layers;
use crate::common::skeleton::joints::{twist_of, JointConstraint, Shape, Stops};
use crate::common::skeleton::rig::{PosedBone, Pose, Skeleton};

/// A cone's or arc's length, as a share of its bone's.
const REACH: f32 = 0.6;
/// A twist ring's radius as a share of its bone's length, and the least it may be, meters.
const TWIST_RADIUS: f32 = 0.2;
const TWIST_RADIUS_LEAST: f32 = 0.04;
/// A twist tick's length, as a share of the ring's radius.
const TICK: f32 = 1.25;
/// Segments round a full turn.
const SEGMENTS: usize = 72;

const HARD: Color = Color::srgb(1.0, 0.8, 0.1);
const SOFT: Color = Color::srgb(0.25, 0.85, 0.3);
const CENTER: Color = Color::BLACK;
const CURRENT: Color = Color::WHITE;
const PLANE: Color = Color::srgb(0.6, 0.6, 0.6);
const BONE: Color = Color::srgb(0.35, 0.8, 1.0);
/// Region alphas for the selected joint, then for every other.
const HARD_ALPHA: [f32; 2] = [0.35, 0.07];
const SOFT_ALPHA: [f32; 2] = [0.55, 0.12];
/// Line alpha for a joint not selected.
const DIM: f32 = 0.3;

/// Above the View camera's order, in the order they are drawn.
const ORDERS: [(usize, isize); 3] =
    [(render_layers::CHARACTER_HARD, -39), (render_layers::CHARACTER_SOFT, -38), (render_layers::CHARACTER_MARKS, -37)];

#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct ConstraintGizmos;

/// A camera that draws only regions, switched off while no constraint is shown. The marks camera
/// also draws the View's label, so it stays on.
#[derive(Component)]
pub(super) struct RegionCamera;

pub(super) fn any_shown(editor: &CharacterEditor) -> bool {
    editor.constraint_view.shows_all() || editor.joint.is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// Where the bone may point.
    Region(Stops),
    Twist(Stops),
}

#[derive(Component, Debug, Clone, Copy)]
pub(super) struct Mark {
    bone: usize,
    part: Part,
}

#[derive(Resource, Default)]
pub struct Marks {
    built_from: Option<Vec<(&'static str, JointConstraint)>>,
    entities: Vec<Entity>,
    /// Hard then soft, each selected then dimmed.
    materials: Option<[[Handle<StandardMaterial>; 2]; 2]>,
}

pub fn spawn_the_cameras(commands: &mut Commands, image: &Handle<Image>) -> Vec<Entity> {
    ORDERS
        .into_iter()
        .map(|(layer, order)| {
            let mut camera = commands.spawn((
                    // As the View, so it is sized, placed and switched on and off with it.
                    CharacterCamera(Pane::View),
                    Camera3d::default(),
                    Camera { order, clear_color: ClearColorConfig::None, ..default() },
                    RenderTarget::Image(image.clone().into()),
                    Projection::Perspective(PerspectiveProjection { fov: FOV, near: 0.05, ..default() }),
                    // Matching the View's, or the stacked cameras draw to different textures.
                    Tonemapping::default(),
                    DebandDither::Enabled,
                    Transform::default(),
                    RenderLayers::layer(layer),
                    Name::new(format!("Character editor constraint camera {order}")),
                ));
            if layer != render_layers::CHARACTER_MARKS {
                camera.insert(RegionCamera);
            }
            camera.id()
        })
        .collect()
}

/// The frame a bone's constraint is stated in, in world space: its parent's as posed, turned by
/// the bone's rest. `None` for a bone with no joint.
fn constraint_frame(skeleton: &Skeleton, posed: &[PosedBone], index: usize) -> Option<Quat> {
    let parent = skeleton.bones()[index].parent?;
    Some(posed[parent].rotation * skeleton.bones()[index].rest)
}

/// Where along a hinge's arc `angle` points, in the bone's rest frame.
fn on_the_arc(constraint: &JointConstraint, angle: f32) -> Vec3 {
    match constraint.shape() {
        Shape::Abduct => constraint.pointing(0.0, angle),
        _ => constraint.pointing(angle, 0.0),
    }
}

/// Where on a twist ring `angle` is, in the ring's frame: the bone's swung frame, whose `+X` is
/// no twist (`Quat::from_rotation_y(angle) * X`).
fn on_the_ring(angle: f32) -> Vec3 {
    Vec3::new(angle.cos(), 0.0, -angle.sin())
}

fn fan(apex: Vec3, rim: &[Vec3]) -> Mesh {
    let mut positions = vec![apex];
    positions.extend_from_slice(rim);
    let normals = vec![Vec3::Y; positions.len()];
    let indices: Vec<u32> = (1..rim.len() as u32).flat_map(|k| [0, k, k + 1]).collect();
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_indices(Indices::U32(indices))
}

/// No segment is wider than [`SEGMENTS`] allows.
fn arc(from: f32, to: f32, at: impl Fn(f32) -> Vec3) -> Vec<Vec3> {
    let steps = ((to - from).abs() / TAU * SEGMENTS as f32).ceil().max(1.0) as usize;
    (0..=steps).map(|step| at(from + (to - from) * step as f32 / steps as f32)).collect()
}

/// Where a bone may point within `stops`, at unit length in its rest frame: a cone round a swing's
/// edge, or a slice of a hinge's plane. `None` for a held joint or a hinge with no room.
fn region(constraint: &JointConstraint, stops: Stops) -> Option<Mesh> {
    let range = match constraint.shape() {
        Shape::Held => return None,
        Shape::Swing => return Some(fan(Vec3::ZERO, &arc(0.0, TAU, |around| constraint.edge(stops, around)))),
        Shape::Flex => stops.of(&constraint.flex),
        Shape::Abduct => stops.of(&constraint.abduct),
    };
    (range[1] > range[0]).then(|| fan(Vec3::ZERO, &arc(range[0], range[1], |angle| on_the_arc(constraint, angle))))
}

/// A twist's slice of a unit ring, in the ring's frame.
fn twist(constraint: &JointConstraint, stops: Stops) -> Option<Mesh> {
    let range = stops.of(&constraint.twist);
    (range[1] > range[0]).then(|| fan(Vec3::ZERO, &arc(range[0], range[1], on_the_ring)))
}

fn mark_layer(stops: Stops) -> usize {
    match stops {
        Stops::Hard => render_layers::CHARACTER_HARD,
        Stops::Soft => render_layers::CHARACTER_SOFT,
    }
}

/// Stands the marks up again whenever the body's constraints change, which a build's lengths
/// never do, so dragging a slider rebuilds nothing.
pub(super) fn build_the_marks(
    mut commands: Commands,
    mut marks: ResMut<Marks>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    bodies: Query<&Skeleton, With<CharacterBody>>,
) {
    let Ok(skeleton) = bodies.single() else { return };
    let now = || skeleton.bones().iter().map(|bone| (bone.name, bone.constraint));
    // Compared rather than change-detected: a limit edit replaces the rig without marking it.
    if marks.built_from.as_ref().is_some_and(|built| built.iter().copied().eq(now())) {
        return;
    }
    let constraints: Vec<(&'static str, JointConstraint)> = now().collect();
    for entity in marks.entities.drain(..) {
        commands.entity(entity).despawn();
    }
    let looks = marks
        .materials
        .get_or_insert_with(|| {
            let mut material = |color: Color, alpha: f32| {
                materials.add(StandardMaterial {
                    base_color: color.with_alpha(alpha),
                    unlit: true,
                    alpha_mode: AlphaMode::Blend,
                    cull_mode: None,
                    double_sided: true,
                    ..default()
                })
            };
            [HARD_ALPHA.map(|alpha| material(HARD, alpha)), SOFT_ALPHA.map(|alpha| material(SOFT, alpha))]
        })
        .clone();

    let mut spawned = Vec::new();
    for (index, bone) in skeleton.bones().iter().enumerate() {
        if bone.parent.is_none() {
            continue;
        }
        for stops in [Stops::Hard, Stops::Soft] {
            let looks = &looks[usize::from(stops == Stops::Soft)];
            let parts = [(Part::Region(stops), region(&bone.constraint, stops)), (Part::Twist(stops), twist(&bone.constraint, stops))];
            for (part, mesh) in parts {
                let Some(mesh) = mesh else { continue };
                let entity = commands
                    .spawn((
                        Mark { bone: index, part },
                        Mesh3d(meshes.add(mesh)),
                        MeshMaterial3d(looks[1].clone()),
                        Transform::default(),
                        Visibility::Hidden,
                        RenderLayers::layer(mark_layer(stops)),
                        Name::new(format!("Constraint of {}", bone.name)),
                    ))
                    .id();
                spawned.push(entity);
            }
        }
    }
    marks.entities = spawned;
    marks.built_from = Some(constraints);
}

pub(super) fn clear_the_marks(mut commands: Commands, mut marks: ResMut<Marks>) {
    for entity in marks.entities.drain(..) {
        commands.entity(entity).despawn();
    }
    marks.built_from = None;
}

fn selected(editor: &CharacterEditor, skeleton: &Skeleton) -> Option<usize> {
    editor.joint.as_deref().and_then(|name| skeleton.index_of(name))
}

/// Before propagation, from the body's own `Transform`, so the marks are where the pose is this
/// frame; the pose chain has finished in `Update`.
#[allow(clippy::type_complexity)]
pub(super) fn place_the_marks(
    editor: Res<CharacterEditor>,
    marks: Res<Marks>,
    mut gizmos: Gizmos<ConstraintGizmos>,
    bodies: Query<(&Skeleton, &Pose, &Transform), With<CharacterBody>>,
    mut entities: Query<(&Mark, &mut Transform, &mut Visibility, &mut MeshMaterial3d<StandardMaterial>), Without<CharacterBody>>,
) {
    let Ok((skeleton, pose, root)) = bodies.single() else { return };
    let Some(looks) = marks.materials.as_ref() else { return };
    if !any_shown(&editor) && !editor.show_bones && !editor.editing_parts {
        for (_, _, mut visibility, _) in &mut entities {
            visibility.set_if_neq(Visibility::Hidden);
        }
        return;
    }
    let posed = skeleton.posed_bones(pose, root);
    let chosen = selected(&editor, skeleton);
    let shown = |index: usize| editor.constraint_view.shows_all() || chosen == Some(index);

    for (mark, mut transform, mut visibility, mut material) in &mut entities {
        let wanted = if shown(mark.bone) { Visibility::Inherited } else { Visibility::Hidden };
        visibility.set_if_neq(wanted);
        if wanted == Visibility::Hidden || mark.bone >= posed.len() {
            continue;
        }
        let Some(frame) = constraint_frame(skeleton, &posed, mark.bone) else { continue };
        let bone = &posed[mark.bone];
        let (stops, placed) = match mark.part {
            Part::Region(stops) => (stops, Transform::from_translation(bone.head).with_rotation(frame).with_scale(Vec3::splat(bone.length * REACH))),
            Part::Twist(stops) => (stops, ring_placement(frame, bone)),
        };
        transform.set_if_neq(placed);
        let look = &looks[usize::from(stops == Stops::Soft)][usize::from(chosen != Some(mark.bone))];
        if material.0 != *look {
            material.0 = look.clone();
        }
    }

    for (index, bone) in posed.iter().enumerate() {
        if editor.show_bones || editor.editing_parts || editor.constraint_view.shows_all() {
            gizmos.line(bone.head, bone.tail, BONE);
        }
        if !shown(index) {
            continue;
        }
        let Some(frame) = constraint_frame(skeleton, &posed, index) else { continue };
        let constraint = &skeleton.bones()[index].constraint;
        let alpha = if chosen == Some(index) { 1.0 } else { DIM };
        let reach = bone.length * REACH;
        let pointing = (bone.tail - bone.head).normalize_or(frame * Vec3::Y);
        if constraint.shape() != Shape::Held {
            gizmos.line(bone.head, bone.head + frame * constraint.center() * reach, CENTER.with_alpha(alpha));
            gizmos.line(bone.head, bone.head + pointing * reach, CURRENT.with_alpha(alpha));
        }
        if matches!(constraint.shape(), Shape::Flex | Shape::Abduct) {
            let around = arc(0.0, TAU, |angle| bone.head + frame * on_the_arc(constraint, angle) * reach);
            gizmos.linestrip(around, PLANE.with_alpha(alpha));
        }
        if !constraint.twist.is_held() {
            let ring = ring_placement(frame, bone);
            let at = |angle: f32, length: f32| ring.translation + ring.rotation * on_the_ring(angle) * ring.scale.x * length;
            gizmos.linestrip(arc(0.0, TAU, |angle| at(angle, 1.0)), PLANE.with_alpha(alpha));
            let now = twist_of(skeleton.joint(pose, index));
            gizmos.line(ring.translation, at(constraint.twist.center, TICK), CENTER.with_alpha(alpha));
            gizmos.line(ring.translation, at(now, TICK), CURRENT.with_alpha(alpha));
        }
    }
}

/// A twist ring's place: half way down the bone, square to it, in its frame swung to where it
/// points, at the ring's radius.
fn ring_placement(frame: Quat, bone: &PosedBone) -> Transform {
    let local = (frame.inverse() * (bone.tail - bone.head)).normalize_or(Vec3::Y);
    let swung = frame * Quat::from_rotation_arc(Vec3::Y, local);
    let radius = (bone.length * TWIST_RADIUS).max(TWIST_RADIUS_LEAST);
    Transform::from_translation(bone.head + (bone.tail - bone.head) * 0.5).with_rotation(swung).with_scale(Vec3::splat(radius))
}

pub fn configure(app: &mut App) {
    let mut gizmos = GizmoConfig { render_layers: RenderLayers::layer(render_layers::CHARACTER_MARKS), ..default() };
    gizmos.line.width = 2.0;
    app.init_resource::<Marks>().insert_gizmo_config(ConstraintGizmos, gizmos);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::skeleton::rig::{humanoid, Build};
    use crate::common::skeleton::rig_file::RigFile;

    fn rigs() -> [Skeleton; 2] {
        let raptor = crate::common::class_file::tests::builds_with_a_raptor().rig_for(crate::common::class::Class::Mercenary);
        [humanoid(Build::default()), raptor]
    }

    /// Fails if the marks' frame is not the solver's: in the natural posture each black line lies
    /// along its bone.
    #[test]
    fn in_the_natural_posture_every_center_line_lies_along_its_bone() {
        for skeleton in rigs() {
            let posed = skeleton.posed_bones(&RigFile::natural_pose(&skeleton), &Transform::IDENTITY);
            for (index, bone) in posed.iter().enumerate() {
                let Some(frame) = constraint_frame(&skeleton, &posed, index) else { continue };
                let center = frame * skeleton.bones()[index].constraint.center();
                let along = (bone.tail - bone.head).normalize();
                assert!(center.dot(along) > 1.0 - 1.0e-4, "{}'s center line is off its bone by {}°", bone.name, center.angle_between(along).to_degrees());
            }
        }
    }

    /// Fails if the current twist tick does not point along the bone's own roll.
    #[test]
    fn a_twist_tick_points_where_the_bone_is_rolled() {
        let skeleton = humanoid(Build::default());
        let index = skeleton.index_of(crate::common::skeleton::rig::bone::THIGH_L).unwrap();
        let joint = Quat::from_rotation_x(0.6) * Quat::from_rotation_z(0.2) * Quat::from_rotation_y(0.4);
        let pose = Pose::rest().with(crate::common::skeleton::rig::bone::THIGH_L, joint);
        let posed = skeleton.posed_bones(&pose, &Transform::IDENTITY);
        let frame = constraint_frame(&skeleton, &posed, index).unwrap();
        let ring = ring_placement(frame, &posed[index]);
        let tick = ring.rotation * on_the_ring(twist_of(skeleton.joint(&pose, index)));
        let rolled = posed[index].rotation * Vec3::X;
        assert!(tick.dot(rolled) > 1.0 - 1.0e-4, "the tick is {}° off the bone's roll", tick.angle_between(rolled).to_degrees());
    }

    /// Fails if a joint that moves draws nothing, or a point at infinity.
    #[test]
    fn every_joint_that_moves_has_finite_marks() {
        for skeleton in rigs() {
            for bone in skeleton.bones().iter().filter(|bone| bone.parent.is_some()) {
                let constraint = &bone.constraint;
                for stops in [Stops::Hard, Stops::Soft] {
                    let meshes = [region(constraint, stops), twist(constraint, stops)];
                    if constraint.shape() != Shape::Held && stops == Stops::Hard {
                        assert!(meshes[0].is_some(), "{} moves and has no region", bone.name);
                    }
                    for mesh in meshes.into_iter().flatten() {
                        let Some(bevy::mesh::VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
                            panic!("{} has no positions", bone.name)
                        };
                        assert!(positions.iter().flatten().all(|value| value.is_finite()), "{} has a point at infinity", bone.name);
                    }
                }
            }
        }
    }
}
