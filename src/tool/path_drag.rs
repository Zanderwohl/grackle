//! Handles on a selected path: one per node, its controls in another color.
//! A floor path's are dragged onto whatever surface is under the cursor in
//! the perspective view; a floating path's along the level plane they are on.
//! Either is dragged across the view's plane in an orthographic one, and
//! straight up and down with the modifier held.

use bevy::prelude::*;

use crate::common::app_mode::AppMode;
use crate::editor::editable::{EditEvent, FeatureId, FeatureTimeline};
use crate::editor::input::{CurrentKeyboardInput, CurrentMouseInput};
use crate::editor::path::PathLay;
use crate::editor::multicam::{on_top, HandleMaterial, Multicam};
use crate::prop::sketch::SketchId;
use crate::tool::room::MapVolumes;
use crate::tool::tool_helpers::{closest_param_on_axis, compute_cursor, level_cursor, snap_vec3};
use crate::tool::Tools;

const SNAP: f32 = 0.1;

pub struct PathDragPlugin;

impl Plugin for PathDragPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PathDragState>()
            .add_systems(
                Update,
                (PathDragState::spawn_handles, PathDragState::place_handles, PathDragState::drag)
                    .chain()
                    .run_if(in_state(Tools::Select))
                    .run_if(in_state(AppMode::Editor)),
            )
            .add_systems(OnExit(Tools::Select), PathDragState::despawn_handles);
    }
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathHandle {
    pub node: SketchId,
    pub control: bool,
}

#[derive(Resource, Default)]
pub struct PathDragState {
    end_mesh: Option<Handle<Mesh>>,
    control_mesh: Option<Handle<Mesh>>,
    idle: Option<Handle<HandleMaterial>>,
    control: Option<Handle<HandleMaterial>>,
    highlight: Option<Handle<HandleMaterial>>,
    /// A node added, removed or turned into a control makes a new set.
    tracked: Option<(FeatureId, Vec<PathHandle>)>,
    grabbed: Option<SketchId>,
    /// The grabbed handle has moved since it was grabbed. A press let go
    /// without moving is a click, which selection answers as one.
    moved: bool,
    /// A handle was let go this frame. Selection runs in no set order with
    /// [`PathDragState::drag`], so the release still counts as part of the
    /// drag, and a Shift held through a vertical drag picks no named point.
    /// Only after a handle moved: a Shift-click on a node still picks it.
    let_go: bool,
}

fn handle_positions(features: &FeatureTimeline, id: &FeatureId) -> Vec<(PathHandle, Vec3)> {
    let Some(path) = features.get_feature(id).and_then(|feature| feature.object().path()) else { return vec![] };
    path.handles().into_iter().map(|(node, at, control)| (PathHandle { node, control }, at)).collect()
}

impl PathDragState {
    pub fn is_dragging(&self) -> bool {
        self.grabbed.is_some() || self.let_go
    }

    fn ensure_assets(&mut self, meshes: &mut Assets<Mesh>, materials: &mut Assets<HandleMaterial>) {
        if self.end_mesh.is_some() {
            return;
        }
        self.end_mesh = Some(meshes.add(Cuboid::new(0.22, 0.22, 0.22)));
        self.control_mesh = Some(meshes.add(Sphere::new(0.12)));
        self.idle = Some(materials.add(on_top(StandardMaterial {
            base_color: Color::srgb_u8(255, 200, 110),
            emissive: LinearRgba::rgb(0.35, 0.2, 0.05),
            ..default()
        })));
        self.control = Some(materials.add(on_top(StandardMaterial {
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
        handles: Query<Entity, With<PathHandle>>,
        mut commands: Commands,
        mut meshes: ResMut<Assets<Mesh>>,
        mut materials: ResMut<Assets<HandleMaterial>>,
    ) {
        let selected = features.selected_feature().filter(|id| features.get_feature(id).is_some_and(|feature| feature.object().path().is_some()));
        let positions = selected.map(|id| (id, handle_positions(&features, &id)));
        let should_track = positions.as_ref().map(|(id, handles)| (*id, handles.iter().map(|(handle, _)| *handle).collect()));
        if state.tracked == should_track {
            return;
        }
        for entity in &handles {
            commands.entity(entity).despawn();
        }
        state.tracked = should_track;
        state.grabbed = None;

        let Some((_, positions)) = positions else { return };
        state.ensure_assets(&mut meshes, &mut materials);
        let (Some(end_mesh), Some(control_mesh), Some(idle), Some(control)) =
            (state.end_mesh.clone(), state.control_mesh.clone(), state.idle.clone(), state.control.clone())
        else {
            return;
        };
        for (handle, at) in positions {
            let (mesh, material) = match handle.control {
                true => (control_mesh.clone(), control.clone()),
                false => (end_mesh.clone(), idle.clone()),
            };
            commands.spawn((handle, Mesh3d(mesh), MeshMaterial3d(material), crate::editor::multicam::editor_only(), Transform::from_translation(at)));
        }
    }

    fn place_handles(state: Res<Self>, features: Res<FeatureTimeline>, mut handles: Query<(&PathHandle, &mut Transform)>) {
        let Some((id, _)) = &state.tracked else { return };
        let positions = handle_positions(&features, id);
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
        mut handles: Query<(Entity, &PathHandle, &mut MeshMaterial3d<HandleMaterial>)>,
        mut ray_cast: MeshRayCast,
        mouse_input: Res<CurrentMouseInput>,
        keyboard: Res<CurrentKeyboardInput>,
        cameras: Query<(Entity, &Multicam)>,
        volumes: MapVolumes,
        mut commands: Commands,
        mut state: ResMut<Self>,
        mut features: ResMut<FeatureTimeline>,
        mut edit_events: MessageWriter<EditEvent>,
    ) {
        state.let_go = false;
        let Some((feature_id, _)) = state.tracked.clone() else { return };
        let (Some(idle), Some(control), Some(highlight)) = (state.idle.clone(), state.control.clone(), state.highlight.clone()) else { return };
        let paint = |handles: &mut Query<(Entity, &PathHandle, &mut MeshMaterial3d<HandleMaterial>)>, lit: Option<Entity>| {
            for (entity, handle, mut material) in handles.iter_mut() {
                let wanted = match () {
                    _ if lit == Some(entity) => &highlight,
                    _ if handle.control => &control,
                    _ => &idle,
                };
                // Written only when it changes: a written material is extracted again.
                if material.0 != *wanted {
                    material.0 = wanted.clone();
                }
            }
        };

        let released = mouse_input.released == Some(MouseButton::Left);
        let just_pressed = mouse_input.just_pressed && mouse_input.pressed == Some(MouseButton::Left);
        let Some(ray) = mouse_input.world_pos.filter(|_| !released) else {
            state.let_go = state.grabbed.is_some() && state.moved;
            state.grabbed = None;
            state.moved = false;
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
                state.grabbed = Some(handle.node);
                state.moved = false;
            }
            return;
        };

        // Snapping would move a node off the grid on a click, which must edit nothing.
        if !state.moved && mouse_input.travel <= crate::editor::input::CLICK_SLOP {
            return;
        }
        let Some(at) = handle_positions(&features, &feature_id).into_iter().find(|(h, _)| h.node == grabbed).map(|(_, at)| at) else { return };
        let lay = features.get_feature(&feature_id).and_then(|feature| feature.object().path()).map(|path| path.lay());
        let wanted = match (keyboard.modify, lay) {
            (true, _) => up_and_down(ray, at),
            (false, Some(PathLay::Floating)) => level_cursor(&mouse_input, &cameras, at.y, at, SNAP),
            (false, _) => compute_cursor(&mouse_input, &cameras, at, true, SNAP, &volumes),
        };
        let Some(wanted) = wanted else { return };
        if wanted == at {
            return;
        }
        let Some(mut feature) = features.features_mut().remove(&feature_id) else { return };
        let moved = feature.object_mut().path_mut().is_some_and(|path| path.drag_node(grabbed, wanted));
        state.moved |= moved;
        if moved {
            feature.object_mut().resolve_references(features.features_map());
            if let Some(entity) = feature.object().entity() {
                feature.object_mut().apply_to_entity(&mut commands, entity);
                edit_events.write(EditEvent { editor_id: feature_id._id(), feature_id, entity });
            }
        }
        features.features_mut().insert(feature_id, feature);
    }

    fn despawn_handles(handles: Query<Entity, With<PathHandle>>, mut commands: Commands, mut state: ResMut<Self>) {
        for entity in &handles {
            commands.entity(entity).despawn();
        }
        state.tracked = None;
        state.grabbed = None;
        state.let_go = false;
    }
}

/// The point on the vertical line through `at` nearest the ray, its height snapped.
fn up_and_down(ray: Ray3d, at: Vec3) -> Option<Vec3> {
    let rise = closest_param_on_axis(ray, at, Vec3::Y)?;
    Some(Vec3::new(at.x, snap_vec3(Vec3::Y * (at.y + rise), SNAP).y, at.z))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modifier_moves_a_handle_straight_up_to_where_the_ray_passes() {
        let at = Vec3::new(2.0, 1.0, 3.0);
        let ray = Ray3d::new(Vec3::new(2.0, 4.0, 13.0), Dir3::NEG_Z);
        let moved = up_and_down(ray, at).unwrap();
        assert_eq!(moved, Vec3::new(2.0, 4.0, 3.0));
        assert!(up_and_down(Ray3d::new(Vec3::ZERO, Dir3::Y), at).is_none(), "a ray along the line says nothing");
    }
}
