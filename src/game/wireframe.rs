//! The Wireframe [`CameraFilter`]: the map's walls, and what is painted on them, are hidden and the
//! edges of their triangles drawn instead, colored by distance. Bodies and props are drawn as usual
//! and hide the lines behind them.

use bevy::asset::embedded_asset;
use bevy::camera::visibility::{NoFrustumCulling, RenderLayers, VisibilitySystems};
use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use bevy::render::render_resource::AsBindGroup;
use bevy::shader::ShaderRef;

use crate::common::app_mode::AppMode;
use crate::common::camera_filter::{in_force, CameraFilter};
use crate::common::{render_layers, world_surface};
use crate::game::cell_culling::{CulledWithParent, PartTheSlots, SlotPiece};
use crate::game::decal::PaintedOn;
use crate::game::forward_camera::ForwardCamera;
use crate::game::player::PlayerCamera;
use crate::game::replay::Unreplayed;
use crate::game::warm_up::{self, WarmUp};
use crate::tool::bakes::{BakedRoomGeometry, RoomSlotMesh};

pub struct WireframePlugin;

impl Plugin for WireframePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "wireframe.wesl");
        warm_up::ensure(app);
        app.add_plugins(MaterialPlugin::<WireframeMaterial>::default())
            .add_systems(Startup, warm_up_the_wires)
            // After every bake, so a wall rebuilt this frame is never drawn solid.
            .add_systems(PostUpdate, (draw_the_wires.after(PartTheSlots), blacken_the_view).before(VisibilitySystems::VisibilityPropagate).before(bevy::asset::AssetEventSystems));
    }
}

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug, Default)]
pub struct WireframeMaterial {}

impl Material for WireframeMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://grackle/game/wireframe.wesl".into()
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }
}

/// A child of its [`RoomSlotMesh`], so it goes and is culled with the wall.
#[derive(Component)]
#[require(Unreplayed, CulledWithParent)]
struct Wires;

/// On a [`RoomSlotMesh`] whose [`Wires`] stand.
#[derive(Component)]
struct Wired;

/// Both ends of the line are one point, so nothing is rasterized.
fn warm_up_the_wires(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<WireframeMaterial>>) {
    commands.spawn((
        WarmUp,
        Mesh3d(meshes.add(world_surface::line_list(vec![[0.0, 0.0, -1.0]; 2]))),
        MeshMaterial3d(materials.add(WireframeMaterial {})),
        RenderLayers::layer(render_layers::WARM_UP),
        NoFrustumCulling,
        NotShadowCaster,
        Transform::default(),
        Visibility::default(),
    ));
}

type OnTheWalls = Or<(With<RoomSlotMesh>, With<PaintedOn>)>;

/// Hides walls by putting them on no render layer. A kill cam replays recorded `Visibility`, so
/// walls hidden that way would stay hidden when the filter changes during one.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn draw_the_wires(
    mut commands: Commands,
    filter: Res<CameraFilter>,
    mode: Res<State<AppMode>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<WireframeMaterial>>,
    bakes: Query<&BakedRoomGeometry>,
    bare: Query<(Entity, &ChildOf, &RoomSlotMesh, Option<&SlotPiece>), Without<Wired>>,
    wires: Query<(Entity, &ChildOf), With<Wires>>,
    solid: Query<Entity, (OnTheWalls, Without<RenderLayers>)>,
    hidden: Query<Entity, (OnTheWalls, With<RenderLayers>)>,
    mut material: Local<Option<Handle<WireframeMaterial>>>,
    mut up: Local<bool>,
) {
    let wanted = in_force(Some(&filter), Some(&mode)) == CameraFilter::Wireframe;
    if !wanted && !*up {
        return;
    }
    if !wanted {
        for wall in &hidden {
            commands.entity(wall).remove::<RenderLayers>();
        }
        for (wires, wall) in &wires {
            commands.entity(wires).despawn();
            commands.entity(wall.parent()).remove::<Wired>();
        }
    } else {
        for wall in &solid {
            commands.entity(wall).insert(RenderLayers::none());
        }
        let material = material.get_or_insert_with(|| materials.add(WireframeMaterial {}));
        for (wall, room, slot, piece) in &bare {
            let Ok(baked) = bakes.get(room.parent()) else { continue };
            let faces: Vec<usize> = match piece {
                Some(piece) => piece.faces.clone(),
                None => world_surface::faces_of_slot(&baked.faces, slot.slot).collect(),
            };
            commands.entity(wall).insert(Wired).with_child((
                Wires,
                Mesh3d(meshes.add(world_surface::wire_mesh(faces.iter().map(|&index| &baked.faces[index])))),
                MeshMaterial3d(material.clone()),
                NotShadowCaster,
            ));
        }
    }
    *up = wanted;
}

/// Far lines are too dark to read on the default gray.
fn blacken_the_view(
    filter: Res<CameraFilter>,
    mode: Res<State<AppMode>>,
    mut cameras: Query<&mut Camera, Or<(With<PlayerCamera>, With<ForwardCamera>)>>,
) {
    let black = in_force(Some(&filter), Some(&mode)) == CameraFilter::Wireframe;
    for mut camera in &mut cameras {
        if black != matches!(camera.clear_color, ClearColorConfig::Custom(_)) {
            camera.clear_color = if black { ClearColorConfig::Custom(Color::BLACK) } else { ClearColorConfig::Default };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::world_surface::room_share;
    use crate::tool::room::{Room, RoomSlot};

    fn baked() -> BakedRoomGeometry {
        let faces = room_share(&[Room::new(Vec3::ZERO, Vec3::splat(4.0))], 0);
        BakedRoomGeometry { room: Entity::PLACEHOLDER, faces_hash: 0, bounds: None, air: None, faces }
    }

    fn app(filter: CameraFilter) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), bevy::state::app::StatesPlugin, TransformPlugin))
            .init_asset::<Mesh>()
            .init_asset::<WireframeMaterial>()
            .insert_state(AppMode::Play)
            .insert_resource(filter)
            .add_systems(PostUpdate, (draw_the_wires, blacken_the_view).before(VisibilitySystems::VisibilityPropagate));
        app
    }

    fn slot() -> impl Bundle {
        (RoomSlotMesh { room: Entity::PLACEHOLDER, slot: RoomSlot::Floor }, Mesh3d::default(), Transform::default(), Visibility::default())
    }

    fn set(app: &mut App, filter: CameraFilter) {
        *app.world_mut().resource_mut::<CameraFilter>() = filter;
        app.update();
    }

    /// The number of `Wires`, and whether the one wall is drawn.
    fn state(app: &mut App) -> (usize, bool) {
        let wires = app.world_mut().query_filtered::<(), With<Wires>>().iter(app.world()).count();
        let walls = app.world_mut().query_filtered::<Has<RenderLayers>, With<RoomSlotMesh>>().single(app.world()).unwrap();
        (wires, !walls)
    }

    #[test]
    fn wires_replace_the_walls_follow_a_rebake_and_go() {
        let mut app = app(CameraFilter::Wireframe);
        let bake = app.world_mut().spawn((baked(), Transform::default(), Visibility::default(), children![slot()])).id();
        app.update();
        app.update();
        assert_eq!(state(&mut app), (1, false));

        // As `stand_up_bake` rebuilds a room in place.
        app.world_mut().entity_mut(bake).despawn_children().insert(baked()).with_child(slot());
        app.update();
        app.update();
        assert_eq!(state(&mut app), (1, false));

        set(&mut app, CameraFilter::None);
        assert_eq!(state(&mut app), (0, true));

        set(&mut app, CameraFilter::Wireframe);
        assert_eq!(state(&mut app), (1, false));
    }

    /// Breaks if the lines of a wall that is culled are drawn, or the reverse.
    #[test]
    fn the_wires_are_culled_with_their_walls() {
        use crate::game::cell_culling::tests::{self as culling, NEAR};
        let mut app = culling::app(|app| {
            app.add_plugins(bevy::state::app::StatesPlugin)
                .init_asset::<WireframeMaterial>()
                .insert_state(AppMode::Play)
                .insert_resource(CameraFilter::Wireframe)
                .add_systems(PostUpdate, draw_the_wires.after(PartTheSlots));
        });
        let left = culling::seen_by(&mut app, PlayerCamera, NEAR);
        let walls = app.world_mut().query_filtered::<(), With<RoomSlotMesh>>().iter(app.world()).count();
        let mut wires = app.world_mut().query_filtered::<(Entity, &ChildOf), With<Wires>>();
        let (shown, hidden): (Vec<_>, Vec<_>) = wires.iter(app.world()).partition(|(wires, _)| left.contains(wires));
        assert!(!shown.is_empty() && !hidden.is_empty());
        assert!(shown.iter().all(|(_, wall)| left.contains(&wall.parent())));
        assert!(hidden.iter().all(|(_, wall)| !left.contains(&wall.parent())));
        assert_eq!(shown.len() + hidden.len(), walls, "a wall has no wires, or two");
    }

    /// Breaks if the replay moves the lines or the walls out of sight when the filter changes
    /// during a kill cam.
    #[test]
    fn the_filter_can_change_during_a_frozen_replay() {
        for (before, after) in [(CameraFilter::None, CameraFilter::Wireframe), (CameraFilter::Wireframe, CameraFilter::None)] {
            let mut app = app(before);
            app.init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>();
            app.add_plugins((bevy::camera::visibility::VisibilityPlugin, crate::game::replay::ReplayPlugin));
            app.world_mut().spawn((baked(), Transform::default(), Visibility::default(), children![slot()]));
            app.update();
            app.insert_resource(crate::game::replay::Replay { view: 0.0, frozen: false, speed: 1.0 });
            app.update();
            app.world_mut().resource_mut::<crate::game::replay::Replay>().frozen = true;
            app.update();
            set(&mut app, after);
            app.update();

            let wanted = after == CameraFilter::Wireframe;
            assert_eq!(state(&mut app), (wanted as usize, !wanted));
            let mut drawn = app.world_mut().query_filtered::<(&GlobalTransform, &InheritedVisibility), (With<Mesh3d>, Without<RenderLayers>)>();
            let drawn: Vec<_> = drawn.iter(app.world()).map(|(placed, shown)| (placed.translation(), shown.get())).collect();
            assert_eq!(drawn, vec![(Vec3::ZERO, true)], "{before:?} to {after:?}");
        }
    }

    #[test]
    fn the_view_and_the_lens_are_black_only_in_wireframe() {
        let mut app = app(CameraFilter::Wireframe);
        app.world_mut().spawn((PlayerCamera, Camera::default()));
        app.world_mut().spawn((ForwardCamera, Camera::default()));
        let black = |app: &mut App| -> Vec<bool> {
            let mut cameras = app.world_mut().query::<&Camera>();
            cameras.iter(app.world()).map(|camera| matches!(camera.clear_color, ClearColorConfig::Custom(Color::BLACK))).collect()
        };
        app.update();
        assert_eq!(black(&mut app), [true, true]);
        set(&mut app, CameraFilter::None);
        assert_eq!(black(&mut app), [false, false]);
    }
}
