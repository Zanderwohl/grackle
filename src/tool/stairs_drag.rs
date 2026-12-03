//! Handles on a selected flight of stairs, one per point: the start, end and width point dragged
//! level at the start's height, and the height point dragged up and down. Those are the only parts of
//! each point the flight reads ([`StairsShape::frame`]), so a handle never moves one in a way that
//! does nothing.

use bevy::prelude::*;

use crate::common::app_mode::AppMode;
use crate::common::stairs::StairsShape;
use crate::editor::editable::{EditEvent, FeatureId, FeatureTimeline};
use crate::editor::input::CurrentMouseInput;
use crate::editor::multicam::{on_top, HandleMaterial};
use crate::tool::stairs::LEAST_HEIGHT;
use crate::tool::tool_helpers::{closest_param_on_axis, snap_vec3};
use crate::tool::Tools;

const SNAP: f32 = 0.1;

pub struct StairsDragPlugin;

impl Plugin for StairsDragPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StairsDragState>()
            .add_systems(
                Update,
                (StairsDragState::spawn_handles, StairsDragState::place_handles, StairsDragState::drag)
                    .chain()
                    .run_if(in_state(Tools::Select))
                    .run_if(in_state(AppMode::Editor)),
            )
            .add_systems(OnExit(Tools::Select), StairsDragState::despawn_handles);
    }
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub enum StairsHandle {
    Start,
    End,
    Width,
    Height,
}

impl StairsHandle {
    #[cfg(test)]
    const ALL: [StairsHandle; 4] = [StairsHandle::Start, StairsHandle::End, StairsHandle::Width, StairsHandle::Height];

    /// The point's key on [`crate::editor::stairs::EditorStairs`].
    fn key(self) -> &'static str {
        match self {
            StairsHandle::Start => "start",
            StairsHandle::End => "end",
            StairsHandle::Width => "width",
            StairsHandle::Height => "height",
        }
    }

    fn vertical(self) -> bool {
        self == StairsHandle::Height
    }
}

#[derive(Resource, Default)]
pub struct StairsDragState {
    mesh: Option<Handle<Mesh>>,
    idle: Option<Handle<HandleMaterial>>,
    height: Option<Handle<HandleMaterial>>,
    highlight: Option<Handle<HandleMaterial>>,
    tracked: Option<FeatureId>,
    grabbed: Option<StairsHandle>,
    /// From where the pointer met the handle's line or plane to the handle.
    grab_offset: Option<Vec3>,
    /// A handle was let go this frame. Selection reads [`StairsDragState::is_dragging`] in no set
    /// order with [`StairsDragState::drag`], so the release still counts as part of the drag and
    /// does not select whatever is under the handle.
    let_go: bool,
}

/// The base points at the start's height, where the flight puts them, and the height point
/// where it is.
fn handle_positions(shape: &StairsShape) -> [(StairsHandle, Vec3); 4] {
    let level = |at: Vec3| Vec3::new(at.x, shape.start.y, at.z);
    [
        (StairsHandle::Start, shape.start),
        (StairsHandle::End, level(shape.end)),
        (StairsHandle::Width, level(shape.width)),
        (StairsHandle::Height, shape.height),
    ]
}

fn shape_of(features: &FeatureTimeline, id: &FeatureId) -> Option<StairsShape> {
    features.get_feature(id).and_then(|feature| feature.object().stairs())
}

/// Where the pointer is on a handle's level plane, or, for the height point, its vertical line.
/// In a side view the plane is seen edge on, so the point on the ray nearest the handle stands in.
fn pointer_on(handle: StairsHandle, ray: Ray3d, at: Vec3) -> Option<Vec3> {
    let direction = Vec3::from(ray.direction);
    if handle.vertical() {
        let y = closest_param_on_axis(ray, Vec3::new(at.x, 0.0, at.z), Vec3::Y)?;
        return Some(Vec3::new(at.x, y, at.z));
    }
    let on_ray = if direction.y.abs() < 1.0e-4 {
        ray.origin + direction * (at - ray.origin).dot(direction)
    } else {
        let t = (at.y - ray.origin.y) / direction.y;
        if t < 0.0 {
            return None;
        }
        ray.origin + direction * t
    };
    Some(Vec3::new(on_ray.x, at.y, on_ray.z))
}

/// A height point dragged to `wanted` (meters), kept at least [`LEAST_HEIGHT`] above or below the
/// start, on the side it was on (`was`), so a drag never makes the flight flat.
fn kept_off_the_start(wanted: f32, start: f32, was: f32) -> f32 {
    if was < start { wanted.min(start - LEAST_HEIGHT) } else { wanted.max(start + LEAST_HEIGHT) }
}

impl StairsDragState {
    pub fn is_dragging(&self) -> bool {
        self.grabbed.is_some() || self.let_go
    }

    fn ensure_assets(&mut self, meshes: &mut Assets<Mesh>, materials: &mut Assets<HandleMaterial>) {
        if self.mesh.is_some() {
            return;
        }
        self.mesh = Some(meshes.add(Cuboid::new(0.22, 0.22, 0.22)));
        self.idle = Some(materials.add(on_top(StandardMaterial {
            base_color: Color::srgb(0.55, 0.85, 0.45),
            emissive: LinearRgba::rgb(0.1, 0.3, 0.05),
            ..default()
        })));
        self.height = Some(materials.add(on_top(StandardMaterial {
            base_color: Color::srgb_u8(120, 200, 255),
            emissive: LinearRgba::rgb(0.05, 0.2, 0.35),
            ..default()
        })));
        self.highlight = Some(materials.add(on_top(StandardMaterial {
            base_color: Color::srgb_u8(255, 255, 220),
            emissive: LinearRgba::rgb(0.45, 0.4, 0.25),
            ..default()
        })));
    }

    fn spawn_handles(
        mut state: ResMut<Self>,
        features: Res<FeatureTimeline>,
        handles: Query<Entity, With<StairsHandle>>,
        mut commands: Commands,
        mut meshes: ResMut<Assets<Mesh>>,
        mut materials: ResMut<Assets<HandleMaterial>>,
    ) {
        let selected = features.selected_feature().filter(|id| shape_of(&features, id).is_some());
        if state.tracked == selected {
            return;
        }
        for entity in &handles {
            commands.entity(entity).despawn();
        }
        state.tracked = selected;
        state.grabbed = None;
        state.grab_offset = None;

        let Some(shape) = selected.and_then(|id| shape_of(&features, &id)) else { return };
        state.ensure_assets(&mut meshes, &mut materials);
        let (Some(mesh), Some(idle), Some(height)) = (state.mesh.clone(), state.idle.clone(), state.height.clone()) else { return };
        for (handle, at) in handle_positions(&shape) {
            let material = if handle.vertical() { height.clone() } else { idle.clone() };
            commands.spawn((handle, Mesh3d(mesh.clone()), MeshMaterial3d(material), crate::editor::multicam::editor_only(), Transform::from_translation(at)));
        }
    }

    fn place_handles(state: Res<Self>, features: Res<FeatureTimeline>, mut handles: Query<(&StairsHandle, &mut Transform)>) {
        let Some(shape) = state.tracked.and_then(|id| shape_of(&features, &id)) else { return };
        let positions = handle_positions(&shape);
        for (handle, mut transform) in &mut handles {
            if let Some((_, at)) = positions.iter().find(|(h, _)| h == handle)
                && transform.translation != *at
            {
                transform.translation = *at;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn drag(
        mut handles: Query<(Entity, &StairsHandle, &mut MeshMaterial3d<HandleMaterial>)>,
        mut ray_cast: MeshRayCast,
        mouse_input: Res<CurrentMouseInput>,
        mut commands: Commands,
        mut state: ResMut<Self>,
        mut features: ResMut<FeatureTimeline>,
        mut edit_events: MessageWriter<EditEvent>,
    ) {
        state.let_go = false;
        let Some(feature_id) = state.tracked else { return };
        let (Some(idle), Some(height), Some(highlight)) = (state.idle.clone(), state.height.clone(), state.highlight.clone()) else { return };
        // A material is written only when it changes: a written one is extracted again.
        let paint = |handles: &mut Query<(Entity, &StairsHandle, &mut MeshMaterial3d<HandleMaterial>)>, lit: Option<Entity>| {
            for (entity, handle, mut material) in handles.iter_mut() {
                let wanted = match () {
                    _ if lit == Some(entity) => &highlight,
                    _ if handle.vertical() => &height,
                    _ => &idle,
                };
                if material.0 != *wanted {
                    material.0 = wanted.clone();
                }
            }
        };

        let released = mouse_input.released == Some(MouseButton::Left);
        let just_pressed = mouse_input.just_pressed && mouse_input.pressed == Some(MouseButton::Left);
        let Some(ray) = mouse_input.world_pos.filter(|_| !released) else {
            state.let_go = state.grabbed.is_some();
            state.grabbed = None;
            state.grab_offset = None;
            paint(&mut handles, None);
            return;
        };

        let Some(grabbed) = state.grabbed else {
            let hit = {
                let filter = |entity: Entity| handles.contains(entity);
                let settings = MeshRayCastSettings::default().with_filter(&filter);
                ray_cast.cast_ray(ray, &settings).first().map(|(entity, _)| *entity)
            };
            paint(&mut handles, hit);
            if let (Some(hit), true) = (hit, just_pressed)
                && let Ok((_, handle, _)) = handles.get(hit)
            {
                state.grabbed = Some(*handle);
                state.grab_offset = None;
            }
            return;
        };

        let Some(shape) = shape_of(&features, &feature_id) else { return };
        let Some((_, at)) = handle_positions(&shape).into_iter().find(|(h, _)| *h == grabbed) else { return };
        let Some(pointer) = pointer_on(grabbed, ray, at) else { return };
        let offset = *state.grab_offset.get_or_insert(at - pointer);
        let mut wanted = snap_vec3(pointer + offset, SNAP);
        if grabbed.vertical() {
            wanted.y = kept_off_the_start(wanted.y, shape.start.y, at.y);
        }
        if wanted == at {
            return;
        }

        let Some(mut feature) = features.features_mut().remove(&feature_id) else { return };
        let moved = feature.object_mut().get_point_ref_mut(grabbed.key()).is_some_and(|point| {
            if grabbed.vertical() {
                point.drag_axis(1, wanted.y)
            } else {
                let x = point.drag_axis(0, wanted.x);
                let z = point.drag_axis(2, wanted.z);
                x || z
            }
        });
        if moved {
            feature.object_mut().resolve_references(features.features_map());
            if let Some(entity) = feature.object().entity() {
                feature.object_mut().apply_to_entity(&mut commands, entity);
                edit_events.write(EditEvent { editor_id: feature_id._id(), feature_id, entity });
            }
        }
        features.features_mut().insert(feature_id, feature);
    }

    fn despawn_handles(handles: Query<Entity, With<StairsHandle>>, mut commands: Commands, mut state: ResMut<Self>) {
        for entity in &handles {
            commands.entity(entity).despawn();
        }
        state.tracked = None;
        state.grabbed = None;
        state.grab_offset = None;
        state.let_go = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::stairs::StairsStyle;
    use crate::editor::editable::{FeatureTrait, PointRef};
    use crate::editor::stairs::EditorStairs;
    use bevy::platform::collections::HashMap;

    /// Breaks if a handle stands where the flight does not read its point from.
    #[test]
    fn the_base_handles_sit_level_with_the_start() {
        let shape = StairsShape {
            start: Vec3::new(0.0, 1.0, 0.0),
            end: Vec3::new(4.0, 3.0, 0.0),
            width: Vec3::new(1.0, -1.0, 2.0),
            height: Vec3::new(3.0, 3.0, 1.0),
            style: StairsStyle::default(),
        };
        let positions = handle_positions(&shape);
        for (handle, at) in positions {
            if !handle.vertical() {
                assert_eq!(at.y, 1.0, "{handle:?}");
            }
        }
        assert_eq!(positions[3].1, shape.height);
    }

    /// Breaks if a handle's key names no point, so dragging it would do nothing.
    #[test]
    fn every_handle_names_a_point() {
        let mut stairs = EditorStairs::new(
            PointRef::absolute(0.0, 0.0, 0.0),
            PointRef::absolute(4.0, 0.0, 0.0),
            PointRef::absolute(0.0, 0.0, 2.0),
            PointRef::absolute(4.0, 2.0, 0.0),
        );
        for handle in StairsHandle::ALL {
            let point = stairs.get_point_ref_mut(handle.key()).unwrap();
            assert!(point.drag_axis(0, 7.0), "{handle:?}");
        }
        stairs.resolve_references(&HashMap::new());
        assert_eq!(stairs.stairs().unwrap().start.x, 7.0);
    }

    #[test]
    fn the_height_point_stays_on_its_side_of_the_start() {
        assert_eq!(kept_off_the_start(0.02, 0.0, 2.0), LEAST_HEIGHT);
        assert_eq!(kept_off_the_start(-1.0, 0.0, 2.0), LEAST_HEIGHT);
        assert_eq!(kept_off_the_start(3.0, 0.0, 2.0), 3.0);
        assert_eq!(kept_off_the_start(-0.02, 0.0, -2.0), -LEAST_HEIGHT);
        assert_eq!(kept_off_the_start(-3.0, 0.0, -2.0), -3.0);
    }

    #[test]
    fn a_level_handle_follows_the_pointer_across_its_plane_in_a_side_view() {
        let ray = Ray3d::new(Vec3::new(3.0, 2.0, 10.0), Dir3::NEG_Z);
        let at = Vec3::new(1.0, 0.5, 0.0);
        assert_eq!(pointer_on(StairsHandle::End, ray, at), Some(Vec3::new(3.0, 0.5, 0.0)));
        let down = Ray3d::new(Vec3::new(3.0, 10.0, -2.0), Dir3::NEG_Y);
        assert_eq!(pointer_on(StairsHandle::Width, down, at), Some(Vec3::new(3.0, 0.5, -2.0)));
    }
}
