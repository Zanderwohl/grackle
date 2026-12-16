//! Leaves the map geometry that the eye's cell does not see out of the player's view, by the cells
//! of [`CellBake`]. See documentation/cell-culling.md.
//!
//! Each slot of a room's walls is parted into a mesh per set of cells that sees it. Unseen meshes
//! are taken off the camera's `VisibleEntities` rather than hidden, because the sun map, lamps'
//! shadows, the editor's viewports and the postcards draw the same meshes from elsewhere.

use std::collections::HashMap;
use std::time::Duration;

use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::{VisibilitySystems, VisibleEntities};
use bevy::ecs::entity::EntityHashMap;
use bevy::light::NotShadowCaster;
use bevy::mesh::MeshTag;
use bevy::platform::time::Instant;
use bevy::prelude::*;
use map_cells::{CellSet, Cells};

use crate::common::air_lit::LitMaterial;
use crate::common::settings::Settings;
use crate::common::world_surface;
use crate::game::decal::PaintedOn;
use crate::game::forward_camera::ForwardCamera;
use crate::game::player::PlayerCamera;
use crate::game::replay::Replay;
use crate::game::world_prop::WorldPropPart;
use crate::material::sky::SkyMaterial;
use crate::tool::bakes::{BakedRoomGeometry, BakedStairs, RoomSlotMesh};
use crate::tool::bake_job::{BakeKind, BakeProgress, BakeState};
use crate::tool::cell_bake::CellBake;

/// How long a frame may spend parting rooms; at least one is parted whatever it takes.
const BUDGET: Duration = Duration::from_millis(3);

/// Half the size in meters of the box round the eye, so that an eye on a plane between two cells is
/// in both.
const EYE: f32 = 0.05;

/// How long a cell's walls stay drawn after the eye leaves it. A cell centimeters thick may see far
/// more than its neighbors, and its walls flashed as the eye passed through.
const LINGER: Duration = Duration::from_secs(1);

/// Grow bounds in meters to include adjacent air for paint and props flush with walls.
const PADDING: f32 = 0.02;

/// The cells that see a mesh.
#[derive(Component, Clone)]
pub struct SeenFrom {
    /// [`CellBake::generation`] of the bake they are from.
    generation: u64,
    /// `None` for a mesh in no cell, which is always drawn.
    cells: Option<CellSet>,
}

/// On a [`RoomSlotMesh`] that is only part of its slot.
#[derive(Component)]
pub struct SlotPiece {
    /// Indices into its [`BakedRoomGeometry`]'s faces.
    pub faces: Vec<usize>,
}

/// Culled by its parent's [`SeenFrom`].
#[derive(Component, Default)]
pub struct CulledWithParent;

pub struct CellCullingPlugin;

impl Plugin for CellCullingPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (
                part_the_slots
                    .in_set(PartTheSlots)
                    .before(VisibilitySystems::VisibilityPropagate)
                    // So a piece's mesh reaches the renderer in the frame its slot goes.
                    .before(bevy::asset::AssetEventSystems),
                (place_by_bounds, cull_by_cell)
                    .chain()
                    .after(VisibilitySystems::CheckVisibility)
                    .after(TransformSystems::Propagate),
            ),
        );
    }
}

/// Anything that adds to a slot goes after this, since it may replace the slot with its pieces.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PartTheSlots;

/// `None` groups the faces in no cell.
fn by_sight(cells: &Cells, faces: &[world_surface::Face], mine: impl Iterator<Item = usize>) -> Vec<(Option<CellSet>, Vec<usize>)> {
    let mut groups: Vec<(Option<CellSet>, Vec<usize>)> = Vec::new();
    let mut found: HashMap<Option<CellSet>, usize> = HashMap::new();
    for index in mine {
        let touched = cells.on_wall(&faces[index].vertices, faces[index].plane.normal);
        let seen = (!touched.is_empty()).then(|| cells.seeing(&touched));
        let group = *found.entry(seen.clone()).or_insert_with(|| {
            groups.push((seen, Vec::new()));
            groups.len() - 1
        });
        groups[group].1.push(index);
    }
    groups
}

/// Not during a replay, which hides any mesh newer than the moment it is showing.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn part_the_slots(
    mut commands: Commands,
    bake: Res<CellBake>,
    settings: Option<Res<Settings>>,
    progress: Option<Res<BakeProgress>>,
    replay: Option<Res<Replay>>,
    mut meshes: ResMut<Assets<Mesh>>,
    bakes: Query<(&BakedRoomGeometry, Option<&BakedStairs>)>,
    slots: Query<(
        Entity,
        &ChildOf,
        &RoomSlotMesh,
        (Option<&SeenFrom>, Has<SlotPiece>),
        Option<&MeshMaterial3d<LitMaterial>>,
        Option<&MeshMaterial3d<SkyMaterial>>,
        Option<&MeshTag>,
        Has<NotShadowCaster>,
    )>,
    children: Query<&Children>,
) {
    let Some(cells) = bake.cells() else { return };
    // Until the rooms are rebaked, their faces may not be the walls the cells were baked from.
    let behind = progress.is_some_and(|progress| progress.get(BakeKind::Rooms).is_some_and(|rooms| rooms.state != BakeState::UpToDate));
    if replay.is_some() || behind || !is_on(settings.as_deref()) {
        return;
    }
    let started = Instant::now();
    let mut parted: Vec<Entity> = Vec::new();
    for (_, parent, _, (seen, _), ..) in &slots {
        let baked = parent.parent();
        if seen.is_some_and(|seen| seen.generation == bake.generation()) || parted.contains(&baked) {
            continue;
        }
        if !parted.is_empty() && started.elapsed() > BUDGET {
            break;
        }
        parted.push(baked);
        let Ok((geometry, stairs)) = bakes.get(baked) else { continue };
        // Several to a slot where earlier cells parted it.
        let standing: Vec<_> = children.get(baked).into_iter().flatten().filter_map(|child| slots.get(*child).ok()).collect();
        let mut pieces = Vec::new();
        for slot in crate::tool::room::RoomSlot::ALL {
            let mut of_slot = standing.iter().filter(|standing| standing.2.slot == slot);
            let Some(first) = of_slot.next() else { continue };
            let mut groups = by_sight(cells, &geometry.faces, world_surface::faces_of_slot(&geometry.faces, slot));
            // One unparted group, so the mesh it has will do.
            if groups.len() == 1 && !first.3.1 {
                let (seen, _) = groups.remove(0);
                commands.entity(first.0).insert(SeenFrom { generation: bake.generation(), cells: seen });
                continue;
            }
            commands.entity(first.0).despawn();
            of_slot.for_each(|(entity, ..)| commands.entity(*entity).despawn());
            pieces.extend(groups.into_iter().map(|(seen, faces)| (first, seen, faces)));
        }
        let grain = stairs.and_then(|stairs| stairs.grain);
        let shown = world_surface::piece_meshes(&geometry.faces, grain.as_ref(), pieces.iter().map(|(_, _, faces)| faces.as_slice()));
        for ((dress, seen, faces), mesh) in pieces.into_iter().zip(shown) {
            let (_, _, slot, _, lit, sky, tag, no_shadow) = dress;
            let mut piece = commands.spawn((
                RoomSlotMesh { room: slot.room, slot: slot.slot },
                SlotPiece { faces },
                SeenFrom { generation: bake.generation(), cells: seen },
                Mesh3d(meshes.add(mesh)),
                ChildOf(baked),
            ));
            // Copied from the slot, or the piece is drawn bare until `paint_rooms` next runs.
            if let Some(lit) = *lit {
                piece.insert(lit.clone());
            }
            if let Some(sky) = *sky {
                piece.insert(sky.clone());
            }
            // Its place on the light sheet, or it is drawn with the ambient for a frame.
            if let Some(tag) = *tag {
                piece.insert(tag.clone());
            }
            if *no_shadow {
                piece.insert(NotShadowCaster);
            }
        }
    }
}

/// Include every cell touched by the world box, even when a prop spans a doorway.
/// Prop parts inherit their root transform and can also spin or move on a bone.
#[allow(clippy::type_complexity)]
fn place_by_bounds(
    mut commands: Commands,
    bake: Res<CellBake>,
    mut last_bake: Local<Option<u64>>,
    pieces: Query<(Entity, Ref<Aabb>, Ref<GlobalTransform>, Option<&SeenFrom>), Or<(With<PaintedOn>, With<WorldPropPart>)>>,
) {
    // Props can move while an edit invalidates the bake, then undo can restore that same bake.
    let Some(cells) = bake.cells() else {
        *last_bake = None;
        return;
    };
    let current = last_bake.replace(bake.generation()) == Some(bake.generation());
    for (entity, bounds, placed, seen) in &pieces {
        if current && !bounds.is_changed() && !placed.is_changed() && seen.is_some() {
            continue;
        }
        let placed = placed.affine();
        let half = placed.matrix3.abs() * bounds.half_extents;
        let touched = cells.in_box(placed.transform_point3a(bounds.center).into(), Vec3::from(half) + PADDING);
        let seen = (!touched.is_empty()).then(|| cells.seeing(&touched));
        commands.entity(entity).insert(SeenFrom { generation: bake.generation(), cells: seen });
    }
}

fn is_on(settings: Option<&Settings>) -> bool {
    settings.is_none_or(|settings| settings.use_bsp_culling)
}

/// An eye in no cell, inside a wall or outside the map, is shown everything.
#[allow(clippy::type_complexity)]
#[derive(Default)]
struct RecentEyes {
    generation: u64,
    /// When the eye was last in each set of cells. `None` is in no cell.
    eyes: Vec<(Duration, Option<CellSet>)>,
}

impl RecentEyes {
    /// `None` if the eye was in no cell lately, so everything is drawn.
    fn join(&mut self, now: Duration, generation: u64, eye: Option<CellSet>) -> Option<CellSet> {
        if self.generation != generation {
            *self = RecentEyes { generation, eyes: Vec::new() };
        }
        self.eyes.retain(|(at, _)| now.saturating_sub(*at) < LINGER);
        match self.eyes.iter_mut().find(|(_, past)| *past == eye) {
            Some((at, _)) => *at = now,
            None => self.eyes.push((now, eye)),
        }
        let mut eyes = self.eyes.iter().map(|(_, cells)| cells.as_ref());
        let mut all = eyes.next()??.clone();
        for cells in eyes {
            all.join(cells?);
        }
        Some(all)
    }
}

fn cull_by_cell(
    bake: Res<CellBake>,
    settings: Option<Res<Settings>>,
    time: Res<Time<Real>>,
    mut cameras: Query<(Entity, Option<&Camera>, &GlobalTransform, &mut VisibleEntities), Or<(With<PlayerCamera>, With<ForwardCamera>)>>,
    seen: Query<&SeenFrom>,
    wires: Query<&ChildOf, With<CulledWithParent>>,
    mut recent: Local<EntityHashMap<RecentEyes>>,
) {
    recent.retain(|camera, _| cameras.contains(*camera));
    let Some(cells) = bake.cells() else { return };
    if !is_on(settings.as_deref()) {
        return;
    }
    for (camera, view, eye, mut visible) in &mut cameras {
        if view.is_some_and(|view| !view.is_active) {
            continue;
        }
        let eye = eye.translation();
        let eye = cells.at(eye).map(|_| cells.in_box(eye, Vec3::splat(EYE)));
        let Some(from) = recent.entry(camera).or_default().join(time.elapsed(), bake.generation(), eye) else { continue };
        visible.get_mut(std::any::TypeId::of::<Mesh3d>()).retain(|&entity| {
            let whose = wires.get(entity).map_or(entity, ChildOf::parent);
            let Ok(seen) = seen.get(whose) else { return true };
            seen.generation != bake.generation() || seen.cells.as_ref().is_none_or(|seen| seen.meets(&from))
        });
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::common::world_surface::Volume;
    use crate::tool::bake_job::BakeStatus;
    use crate::tool::room::Room;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::math::Vec3A;

    /// Two rooms joined by a passage with a corner in it, so neither sees into the other.
    fn volumes() -> Vec<Volume> {
        [
            ((0.0, 0.0), (4.0, 4.0)),
            ((4.0, 1.0), (14.0, 2.0)),
            ((13.0, 2.0), (14.0, 12.0)),
            ((10.0, 12.0), (14.0, 16.0)),
        ]
        .map(|(min, max): ((f32, f32), (f32, f32))| Volume::air(Room::new(Vec3::new(min.0, 0.0, min.1), Vec3::new(max.0, 3.0, max.1))))
        .to_vec()
    }

    pub const NEAR: Vec3 = Vec3::new(2.0, 1.5, 3.5);
    const FAR: Vec3 = Vec3::new(10.5, 1.5, 14.0);

    fn stand_up(app: &mut App, faces: Vec<world_surface::Face>, grain: Option<world_surface::Grain>) -> Entity {
        let room = Entity::PLACEHOLDER;
        let slots = world_surface::slot_meshes(&faces, grain.as_ref());
        let baked = BakedRoomGeometry { room, faces_hash: 0, bounds: None, air: None, faces };
        let baked = app.world_mut().spawn((baked, Transform::default(), Visibility::default())).id();
        for (slot, mesh) in slots {
            let mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
            app.world_mut().spawn((RoomSlotMesh { room, slot }, Mesh3d(mesh), MeshMaterial3d::<LitMaterial>::default(), ChildOf(baked)));
        }
        baked
    }

    pub fn app(add: impl FnOnce(&mut App)) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin, CellCullingPlugin))
            .init_asset::<Mesh>()
            .init_asset::<LitMaterial>()
            .init_resource::<Settings>()
            .insert_resource(CellBake::standing_for_tests(&volumes()));
        add(&mut app);
        for index in 0..volumes().len() {
            stand_up(&mut app, world_surface::share(&volumes(), index), None);
        }
        app
    }

    /// The meshes left once a camera at `eye` has culled.
    pub fn seen_by(app: &mut App, camera: impl Component, eye: Vec3) -> Vec<Entity> {
        // Parting every room takes several frames.
        (0..20).for_each(|_| app.update());
        let mut visible = VisibleEntities::default();
        let all: Vec<Entity> = app.world_mut().query_filtered::<Entity, With<Mesh3d>>().iter(app.world()).collect();
        all.iter().for_each(|&entity| visible.push(entity, std::any::TypeId::of::<Mesh3d>()));
        let camera = app.world_mut().spawn((camera, Transform::from_translation(eye), visible)).id();
        app.update();
        let left = app.world().get::<VisibleEntities>(camera).unwrap().get(std::any::TypeId::of::<Mesh3d>()).to_vec();
        app.world_mut().despawn(camera);
        left
    }

    #[derive(Component)]
    struct SomeOtherCamera;

    fn meshes(app: &mut App) -> usize {
        app.world_mut().query::<&Mesh3d>().iter(app.world()).count()
    }

    fn shows(app: &App, left: &[Entity], min: Vec3, max: Vec3) -> bool {
        let meshes = app.world().resource::<Assets<Mesh>>();
        left.iter().any(|entity| {
            let mesh = meshes.get(&app.world().get::<Mesh3d>(*entity).unwrap().0).unwrap();
            let points = mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap().as_float3().unwrap();
            points.iter().any(|point| Vec3::from(*point).cmpge(min).all() && Vec3::from(*point).cmple(max).all())
        })
    }

    #[test]
    fn a_room_round_the_corner_is_left_out_and_this_one_is_not() {
        let mut app = app(|_| ());
        let near = (Vec3::new(0.0, 0.0, 0.0), Vec3::new(3.0, 3.0, 4.0));
        let far = (Vec3::new(10.0, 0.0, 13.0), Vec3::new(12.0, 3.0, 16.0));
        let left = seen_by(&mut app, PlayerCamera, NEAR);
        assert!(shows(&app, &left, near.0, near.1) && !shows(&app, &left, far.0, far.1));
        let left = seen_by(&mut app, PlayerCamera, FAR);
        assert!(!shows(&app, &left, near.0, near.1) && shows(&app, &left, far.0, far.1));
        let left = seen_by(&mut app, ForwardCamera, FAR);
        assert!(!shows(&app, &left, near.0, near.1));
    }

    #[test]
    fn an_inactive_lens_skips_culling_until_activated() {
        let mut app = app(|_| ());
        let near = seen_by(&mut app, ForwardCamera, NEAR);
        let all: Vec<_> = app.world_mut().query_filtered::<Entity, With<Mesh3d>>().iter(app.world()).collect();
        let mut visible = VisibleEntities::default();
        let kind = std::any::TypeId::of::<Mesh3d>();
        for &entity in &all {
            visible.push(entity, kind);
        }
        let lens = app.world_mut().spawn((
            ForwardCamera, Camera { is_active: false, ..default() }, Transform::from_translation(NEAR), visible,
        )).id();
        app.update();
        assert_eq!(app.world().get::<VisibleEntities>(lens).unwrap().get(kind), all);
        app.world_mut().get_mut::<Camera>(lens).unwrap().is_active = true;
        app.update();
        assert_eq!(app.world().get::<VisibleEntities>(lens).unwrap().get(kind), near);
    }

    /// Breaks if walls blink as the eye crosses into a cell and back, or are never dropped.
    #[test]
    fn walls_stay_drawn_for_a_while_after_the_eye_leaves_their_cells() {
        let mut app = app(|_| ());
        let [near, far] = [NEAR, FAR].map(|eye| seen_by(&mut app, PlayerCamera, eye));
        let all: Vec<Entity> = app.world_mut().query_filtered::<Entity, With<Mesh3d>>().iter(app.world()).collect();
        let step = LINGER / 4;
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(step));
        let camera = app.world_mut().spawn((PlayerCamera, Transform::default(), VisibleEntities::default())).id();
        let mut look = |eye: Vec3| -> Vec<Entity> {
            let mut visible = VisibleEntities::default();
            all.iter().for_each(|&entity| visible.push(entity, std::any::TypeId::of::<Mesh3d>()));
            app.world_mut().entity_mut(camera).insert((visible, Transform::from_translation(eye)));
            app.update();
            app.world().get::<VisibleEntities>(camera).unwrap().get(std::any::TypeId::of::<Mesh3d>()).to_vec()
        };
        let both = all.iter().filter(|entity| near.contains(entity) || far.contains(entity)).count();
        assert!(near.len() < both && far.len() < both && both <= all.len());

        assert_eq!(look(NEAR), near);
        for _ in 0..3 {
            assert_eq!(look(FAR).len(), both, "dropped at once");
            assert_eq!(look(NEAR).len(), both, "dropped at once");
        }
        (0..4).for_each(|_| drop(look(FAR)));
        assert_eq!(look(FAR), far, "never dropped");

        let in_the_rock = Vec3::new(2.0, 1.5, 8.0);
        assert_eq!(look(in_the_rock).len(), all.len());
        assert_eq!(look(FAR).len(), all.len(), "dropped at once on leaving the rock");
        (0..4).for_each(|_| drop(look(FAR)));
        assert_eq!(look(FAR), far, "never dropped");
    }

    /// Breaks if a camera that is not the player's loses a wall, or cells of another map cull one.
    #[test]
    fn everything_is_drawn_where_the_cells_do_not_answer() {
        let mut app = app(|_| ());
        assert!(seen_by(&mut app, PlayerCamera, NEAR).len() < meshes(&mut app));
        assert_eq!(seen_by(&mut app, SomeOtherCamera, NEAR).len(), meshes(&mut app), "another camera was culled");
        let outside = Vec3::new(2.0, 1.5, 8.0);
        assert_eq!(seen_by(&mut app, PlayerCamera, outside).len(), meshes(&mut app), "an eye in no cell was culled");

        app.world_mut().resource_mut::<Settings>().use_bsp_culling = false;
        assert_eq!(seen_by(&mut app, PlayerCamera, NEAR).len(), meshes(&mut app), "culled with the setting off");
        app.world_mut().resource_mut::<Settings>().use_bsp_culling = true;

        // New cells land before the rooms are rebaked.
        app.init_resource::<BakeProgress>();
        app.world_mut()
            .run_system_once(|mut progress: ResMut<BakeProgress>| {
                crate::tool::bake_job::report(&mut progress, BakeKind::Rooms, BakeStatus { state: BakeState::Stale, ..default() });
            })
            .unwrap();
        app.insert_resource(CellBake::standing_again_for_tests(&volumes()));
        assert_eq!(seen_by(&mut app, PlayerCamera, NEAR).len(), meshes(&mut app), "culled by another map's cells");
    }

    /// Breaks if parting a slot drops, doubles or re-charts a triangle.
    #[test]
    fn the_pieces_of_a_slot_are_the_slot() {
        let corners = |mesh: &Mesh| -> Vec<[u32; 10]> {
            let of = |attribute| match mesh.attribute(attribute).unwrap() {
                bevy::mesh::VertexAttributeValues::Float32x2(values) => values.clone(),
                _ => unreachable!(),
            };
            let (points, normals) = (Mesh::ATTRIBUTE_POSITION, Mesh::ATTRIBUTE_NORMAL);
            let [points, normals] = [points, normals].map(|attribute| mesh.attribute(attribute).unwrap().as_float3().unwrap());
            let (uvs, charts) = (of(Mesh::ATTRIBUTE_UV_0), of(Mesh::ATTRIBUTE_UV_1));
            mesh.indices()
                .unwrap()
                .iter()
                .map(|i| {
                    let mut all = points[i].iter().chain(&normals[i]).chain(&uvs[i]).chain(&charts[i]).map(|value| value.to_bits());
                    std::array::from_fn(|_| all.next().unwrap())
                })
                .collect()
        };
        let mut app = app(|_| ());
        let grain = world_surface::Grain { along: Vec3::new(0.6, 0.0, 0.8), fallback: Vec3::Y, up: Vec3::Y };
        let faces = world_surface::of_volumes(&volumes());
        let baked = stand_up(&mut app, faces.clone(), Some(grain));
        app.world_mut().entity_mut(baked).insert(BakedStairs { grain: Some(grain) });
        (0..20).for_each(|_| app.update());

        let mut pieces: Vec<[u32; 10]> = Vec::new();
        let mut count = 0;
        let mut parts = app.world_mut().query::<(&ChildOf, &Mesh3d, &SeenFrom, &MeshMaterial3d<LitMaterial>)>();
        for (_, mesh, ..) in parts.iter(app.world()).filter(|(parent, ..)| parent.parent() == baked) {
            pieces.extend(corners(app.world().resource::<Assets<Mesh>>().get(&mesh.0).unwrap()));
            count += 1;
        }
        let slots = world_surface::slot_meshes(&faces, Some(&grain));
        assert!(count > slots.len(), "nothing was parted");
        let mut whole: Vec<[u32; 10]> = slots.iter().flat_map(|(_, mesh)| corners(mesh)).collect();
        pieces.sort_unstable();
        whole.sort_unstable();
        assert_eq!(pieces, whole);
    }

    #[test]
    fn prop_parts_follow_their_parent_and_use_the_whole_rotated_box() {
        let mut app = app(|_| ());
        let root = app.world_mut().spawn(Transform::from_translation(FAR)).id();
        let bounds = Aabb { center: Vec3A::ZERO, half_extents: Vec3A::splat(0.2) };
        let part = app.world_mut().spawn((WorldPropPart, Mesh3d::default(), ChildOf(root), bounds)).id();
        assert!(!seen_by(&mut app, PlayerCamera, NEAR).contains(&part));
        assert!(seen_by(&mut app, ForwardCamera, FAR).contains(&part));
        assert!(seen_by(&mut app, SomeOtherCamera, NEAR).contains(&part));

        app.world_mut().get_mut::<Transform>(root).unwrap().translation = NEAR;
        assert!(seen_by(&mut app, PlayerCamera, NEAR).contains(&part));
        assert!(!seen_by(&mut app, PlayerCamera, FAR).contains(&part));

        // A long diagonal part reaches the far room even though its origin stays here.
        let span = FAR - NEAR;
        *app.world_mut().get_mut::<Transform>(part).unwrap() =
            Transform::from_rotation(Quat::from_rotation_arc(Vec3::X, span.normalize()));
        *app.world_mut().get_mut::<Aabb>(part).unwrap() = Aabb {
            center: Vec3A::X * (span.length() / 2.0),
            half_extents: Vec3A::new(span.length() / 2.0, 0.2, 0.2),
        };
        assert!(seen_by(&mut app, PlayerCamera, FAR).contains(&part));
        assert!(seen_by(&mut app, PlayerCamera, NEAR).contains(&part));
        *app.world_mut().get_mut::<Aabb>(part).unwrap() = bounds;
        assert!(!seen_by(&mut app, PlayerCamera, FAR).contains(&part));
    }

    #[test]
    fn paint_goes_with_its_wall() {
        let mut app = app(|_| ());
        let baked = app.world_mut().query_filtered::<Entity, With<BakedRoomGeometry>>().iter(app.world()).next().unwrap();
        let bounds = Aabb { center: Vec3A::new(2.0, 1.0, 4.0), half_extents: Vec3A::new(0.5, 0.5, 0.0) };
        let mark = app.world_mut().spawn((PaintedOn(baked), Mesh3d::default(), Transform::default(), bounds)).id();
        assert!(seen_by(&mut app, PlayerCamera, NEAR).contains(&mark));
        assert!(!seen_by(&mut app, PlayerCamera, FAR).contains(&mark));
    }
}
