//! Draws each path texture as one blended piece per room it reaches, cut by
//! [`crate::common::path_texture::cut`] and lit by the room's lightmap as a decal is. See
//! `documentation/path-textures.md`.
//!
//! Cutting and dressing are apart: the cut follows the band, the path's line and the rooms, and
//! waits [`SETTLE_SECONDS`] after the latest change once it has been cut once; the dressing puts
//! the stamp's material on every piece each frame, so a material that bakes late arrives by itself.

use bevy::light::NotShadowCaster;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

use crate::common::air_lit::LitMaterial;
use crate::common::decal;
use crate::common::lightmap::Atlas;
use crate::common::palette::Palette;
use crate::common::path_texture::{cut, Band, Line, REACH};
use crate::common::sky::SKYBOX;
use crate::common::team::Side;
use crate::editor::editable::{FeatureId, FeatureTag};
use crate::editor::mirror::MirrorCopy;
use crate::editor::path::{PathLay, PathLine};
use crate::editor::path_texture::PathTextureSpec;
use crate::game::decal::{light_decals, Charted, Lit, PaintedOn};
use crate::material::library::MaterialLibrary;
use crate::material::pit::PIT;
use crate::tool::bake_job::SETTLE_SECONDS;
use crate::tool::bakes::BakedRoomGeometry;
use crate::tool::room::RoomSurfaces;

/// One room's share of a path texture.
#[derive(Component)]
pub struct StampPiece;

#[derive(Component)]
#[relationship(relationship_target = StampPieces)]
pub struct StampPieceOf(pub Entity);

#[derive(Component, Default)]
#[relationship_target(relationship = StampPieceOf, linked_spawn)]
pub struct StampPieces(Vec<Entity>);

/// On the feature's entity: when it last needs cutting, and where its pieces can reach.
#[derive(Component, Default)]
struct Stamp {
    /// `Time<Real>` seconds of the latest change not yet cut.
    dirty_since: Option<f32>,
    cut_once: bool,
    /// The box a cut can put a piece in; `None` before the first cut, which every room meets.
    reach: Option<(Vec3, Vec3)>,
}

impl Stamp {
    fn touch(&mut self, now: f32) {
        self.dirty_since = Some(now);
    }

    fn reaches(&self, bounds: Option<(Vec3, Vec3)>) -> bool {
        match (self.reach, bounds) {
            (None, _) => true,
            (Some(reach), Some(bounds)) => decal::overlaps(reach, bounds),
            (Some(_), None) => false,
        }
    }

    fn due(&self, now: f32) -> bool {
        self.dirty_since.is_some_and(|since| !self.cut_once || now - since >= SETTLE_SECONDS)
    }
}

/// `true` for a slot painted something nothing may be laid over.
fn refuses(material: Option<&str>) -> bool {
    matches!(material, Some(SKYBOX) | Some(PIT))
}

/// The path line each path feature carries, by its id. A Mirror's copy carries the source's tag
/// too, so copies are left out.
fn lines_by_path<'a>(lines: impl IntoIterator<Item = (&'a FeatureTag, &'a PathLine)>) -> HashMap<FeatureId, &'a PathLine> {
    lines.into_iter().map(|(tag, line)| (FeatureId::from_raw(tag.feature_id), line)).collect()
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn notice_changes(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut stamps: Query<(Entity, Ref<PathTextureSpec>, Option<&mut Stamp>)>,
    redrawn: Query<&FeatureTag, (Changed<PathLine>, Without<MirrorCopy>)>,
    mut undrawn: RemovedComponents<PathLine>,
    rebaked: Query<&BakedRoomGeometry, Changed<BakedRoomGeometry>>,
    repainted: Query<(), Or<(Changed<RoomSurfaces>, Changed<Side>)>>,
    (mut unpainted, mut unsided): (RemovedComponents<RoomSurfaces>, RemovedComponents<Side>),
    palette: Option<Res<Palette>>,
) {
    let now = time.elapsed_secs();
    let redrawn: HashSet<FeatureId> = redrawn.iter().map(|tag| FeatureId::from_raw(tag.feature_id)).collect();
    // Summed rather than `||`, so every reader is drained.
    let everything = undrawn.read().count() + unpainted.read().count() + unsided.read().count() > 0
        || !repainted.is_empty()
        || palette.is_some_and(|palette| palette.is_changed());
    // Changed scans every room, even on an idle frame. Scan once for all stamps.
    if stamps.is_empty() {
        return;
    }
    let bounds: Vec<_> = rebaked.iter().map(|baked| baked.bounds).collect();
    for (entity, spec, stamp) in &mut stamps {
        let Some(mut stamp) = stamp else {
            let mut stamp = Stamp::default();
            stamp.touch(now);
            commands.entity(entity).insert(stamp);
            continue;
        };
        if everything || spec.is_changed() || redrawn.contains(&spec.path) || bounds.iter().copied().any(|room| stamp.reaches(room)) {
            stamp.touch(now);
        }
    }
}

/// Each room's lightmap layout, kept while its faces stay the same.
#[derive(Default)]
struct Charts(HashMap<Entity, (u64, Atlas)>);

#[allow(clippy::too_many_arguments)]
fn cut_stamps(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut stamps: Query<(Entity, &PathTextureSpec, &mut Stamp)>,
    lines: Query<(&FeatureTag, &PathLine, Option<&PathLay>), Without<MirrorCopy>>,
    bakes: Query<(Entity, &BakedRoomGeometry)>,
    paint: Query<(Option<&RoomSurfaces>, Option<&Side>)>,
    palette: Option<Res<Palette>>,
    mut charts: Local<Charts>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    let now = time.elapsed_secs();
    if !stamps.iter().any(|(_, _, stamp)| stamp.due(now)) {
        return;
    }
    charts.0.retain(|entity, _| bakes.contains(*entity));
    // A floating path lies on no floor to paint.
    let lines = lines_by_path(lines.iter().filter(|(_, _, lay)| PathLay::followed(*lay)).map(|(tag, line, _)| (tag, line)));
    let fallback = Palette::default();
    let palette = palette.as_deref().unwrap_or(&fallback);
    for (root, spec, mut stamp) in &mut stamps {
        if !stamp.due(now) {
            continue;
        }
        commands.entity(root).despawn_related::<StampPieces>();
        *stamp = Stamp { dirty_since: None, cut_once: true, reach: None };
        let Some(path_line) = lines.get(&spec.path) else { continue };
        let line = Line::new(&path_line.0, spec.band.reach());
        let Some((low, high)) = line.bounds() else { continue };
        let spread = Vec3::new(spec.band.reach(), REACH, spec.band.reach());
        let reach = (low - spread, high + spread);
        stamp.reach = Some(reach);
        for (room, baked) in &bakes {
            if !baked.bounds.is_some_and(|bounds| decal::overlaps(bounds, reach)) {
                continue;
            }
            let (surfaces, side) = paint.get(baked.room).unwrap_or((None, None));
            let painted = palette.paint_slots(surfaces, side.copied());
            let mut band: Band = spec.band;
            for (takes, material) in band.slots.iter_mut().zip(painted) {
                *takes &= !refuses(material.map(|paint| paint.name.as_str()));
            }
            let stale = charts.0.get(&room).is_none_or(|(hash, _)| *hash != baked.faces_hash);
            if stale {
                charts.0.insert(room, (baked.faces_hash, Atlas::of(&baked.faces)));
            }
            let piece = cut(&band, &line, &baked.faces, &charts.0[&room].1);
            if piece.is_empty() {
                continue;
            }
            let mut mesh = piece.mesh();
            if let Err(e) = mesh.generate_tangents() {
                debug!("A path texture's piece has no tangents, so its normal map is flat: {e}");
            }
            commands.spawn((
                StampPiece,
                StampPieceOf(root),
                PaintedOn(room),
                Charted(baked.faces_hash),
                Lit,
                Mesh3d(meshes.add(mesh)),
                Transform::default(),
                Visibility::default(),
                NotShadowCaster,
            ));
        }
    }
}

/// The blended copy of each library material a stamp is drawn in, by the library's own handle.
#[derive(Default)]
struct Blended(HashMap<AssetId<LitMaterial>, Handle<LitMaterial>>);

/// Bevy sorts blended meshes by camera distance plus this, so a stamp draws before any decal or
/// particle over it. In the depth test it also keeps the stamp in front of its floor.
const STAMP_DEPTH_BIAS: f32 = 1000.0;

pub(crate) fn blended(source: &LitMaterial) -> LitMaterial {
    LitMaterial {
        base: StandardMaterial { alpha_mode: AlphaMode::Blend, depth_bias: STAMP_DEPTH_BIAS, ..source.base.clone() },
        extension: source.extension.clone(),
    }
}

enum Wanted {
    Material(Handle<LitMaterial>),
    /// Nothing to draw: no material, one that refuses, or one no pack has.
    Nothing,
    /// The material is baking: whatever the pieces show stays until it lands.
    Keep,
}

/// Every frame: a stamp's material may bake late, and a role resolves by the feature's side.
/// While the camera filter shows light alone, every piece is the white the rooms are.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn dress_stamps(
    mut commands: Commands,
    stamps: Query<(&PathTextureSpec, Option<&Side>, Option<&StampPieces>)>,
    pieces: Query<Option<&MeshMaterial3d<LitMaterial>>, With<StampPiece>>,
    palette: Option<Res<Palette>>,
    mut library: Option<ResMut<MaterialLibrary>>,
    mut standard: ResMut<Assets<LitMaterial>>,
    mut light_only: crate::common::camera_filter::LightOnly,
    mut blends: Local<Blended>,
) {
    let white = light_only.white(&mut standard);
    let fallback = Palette::default();
    let palette = palette.as_deref().unwrap_or(&fallback);
    let mut used = HashSet::new();
    for (spec, side, mine) in &stamps {
        let Some(mine) = mine else { continue };
        let name = spec
            .material
            .as_ref()
            .and_then(|paint| palette.resolve(paint, side.copied(), &spec.defined))
            .filter(|paint| !refuses(Some(paint.name.as_str())));
        let wanted = match (name, library.as_mut()) {
            (None, _) | (_, None) => Wanted::Nothing,
            (Some(name), Some(library)) => match library.bypass_change_detection().request_first(name).map(|entry| entry.material.clone()) {
                Some(source) => {
                    used.insert(source.id());
                    match blends.0.get(&source.id()) {
                        Some(handle) => Wanted::Material(handle.clone()),
                        None => match standard.get(&source).map(blended) {
                            Some(material) => {
                                let handle = standard.add(material);
                                blends.0.insert(source.id(), handle.clone());
                                Wanted::Material(handle)
                            }
                            None => Wanted::Keep,
                        },
                    }
                }
                None if library.missing(name) => Wanted::Nothing,
                None => Wanted::Keep,
            },
        };
        let wanted = match (&white, wanted) {
            (Some(white), Wanted::Material(_) | Wanted::Keep) => Wanted::Material(white.clone()),
            (_, wanted) => wanted,
        };
        for piece in mine.iter() {
            let Ok(drawn) = pieces.get(piece) else { continue };
            match (&wanted, drawn) {
                (Wanted::Material(wanted), Some(drawn)) if drawn.0 == *wanted => {}
                (Wanted::Material(wanted), _) => {
                    commands.entity(piece).insert(MeshMaterial3d(wanted.clone()));
                }
                (Wanted::Nothing, Some(_)) => {
                    commands.entity(piece).remove::<MeshMaterial3d<LitMaterial>>();
                }
                (Wanted::Nothing, None) | (Wanted::Keep, _) => {}
            }
        }
    }
    blends.0.retain(|source, _| used.contains(source));
}

/// Added in `launch.rs` beside `DecalPlugin`: it builds meshes and materials, which neither the
/// game's tests nor the server app have.
pub struct PathTexturePlugin;

impl Plugin for PathTexturePlugin {
    fn build(&self, app: &mut App) {
        // Ungated: the map's stamps stand in the editor and in a round alike.
        app.add_systems(
            Update,
            (notice_changes, cut_stamps, dress_stamps)
                .chain()
                .after(crate::tool::bakes::BakeSystems::Rooms)
                .before(light_decals),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::world_surface;
    use crate::tool::room::Room;

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<LitMaterial>>()
            .init_resource::<Time<Real>>()
            .add_systems(Update, (notice_changes, cut_stamps, dress_stamps).chain());
        // The clock's first update is its start and moves nothing.
        app.world_mut().resource_mut::<Time<Real>>().update_with_duration(std::time::Duration::ZERO);
        app
    }

    fn wait(app: &mut App, seconds: f32) {
        app.world_mut().resource_mut::<Time<Real>>().update_with_duration(std::time::Duration::from_secs_f32(seconds));
    }

    fn a_room(app: &mut App, surfaces: RoomSurfaces) -> (Entity, Entity) {
        let room = app.world_mut().spawn(surfaces).id();
        let faces = world_surface::of_rooms(&[Room::new(Vec3::ZERO, Vec3::new(10.0, 3.0, 10.0))]);
        let baked = BakedRoomGeometry { room, faces_hash: 1, bounds: decal::bounds_of(&faces), faces, air: None };
        (room, app.world_mut().spawn(baked).id())
    }

    fn a_path(app: &mut App, id: u64, z: f32) -> Entity {
        let line = PathLine(vec![vec![Vec3::new(2.0, 0.02, z), Vec3::new(8.0, 0.02, z)]]);
        app.world_mut().spawn((FeatureTag { feature_id: id }, line)).id()
    }

    fn a_stamp(app: &mut App, path: u64) -> Entity {
        let spec = PathTextureSpec { path: FeatureId::from_raw(path), band: Band::default(), material: None, defined: default() };
        app.world_mut().spawn(spec).id()
    }

    fn pieces(app: &App, stamp: Entity) -> usize {
        app.world().get::<StampPieces>(stamp).map_or(0, |pieces| pieces.len())
    }

    fn floor_vertices(app: &mut App, stamp: Entity) -> usize {
        let Some(list) = app.world().get::<StampPieces>(stamp) else { return 0 };
        let handles: Vec<Handle<Mesh>> = list.iter().map(|piece| app.world().get::<Mesh3d>(piece).unwrap().0.clone()).collect();
        let meshes = app.world().resource::<Assets<Mesh>>();
        handles.iter().map(|handle| meshes.get(handle).unwrap().count_vertices()).sum()
    }

    /// Fails if a stamp over a room is not cut into a lit piece on it at once.
    #[test]
    fn a_stamp_is_cut_into_a_lit_piece_on_the_room_it_crosses() {
        let mut app = app();
        let (_, bake) = a_room(&mut app, RoomSurfaces::default());
        a_path(&mut app, 3, 5.0);
        let stamp = a_stamp(&mut app, 3);
        app.update();
        app.update();
        assert_eq!(pieces(&app, stamp), 1);
        let piece = app.world().get::<StampPieces>(stamp).unwrap().iter().next().unwrap();
        assert_eq!(app.world().get::<PaintedOn>(piece).map(|p| p.0), Some(bake));
        assert_eq!(app.world().get::<Charted>(piece), Some(&Charted(1)));
        assert!(app.world().get::<Lit>(piece).is_some());
    }

    /// Fails if a stamp naming a path that is not there cuts anything, or a stamp's pieces outlive it.
    #[test]
    fn a_stamp_with_no_path_has_no_pieces_and_a_despawned_one_takes_its_own() {
        let mut app = app();
        a_room(&mut app, RoomSurfaces::default());
        a_path(&mut app, 3, 5.0);
        let lost = a_stamp(&mut app, 99);
        let stamp = a_stamp(&mut app, 3);
        app.update();
        app.update();
        assert_eq!(pieces(&app, lost), 0);
        let piece = app.world().get::<StampPieces>(stamp).unwrap().iter().next().unwrap();
        app.world_mut().despawn(stamp);
        assert!(app.world().get_entity(piece).is_err());
    }

    /// Fails if a floor painted sky or pit takes a stamp, or painting it back does not recut it.
    #[test]
    fn a_sky_or_pit_floor_refuses_a_stamp_until_it_is_repainted() {
        let mut app = app();
        let (room, _) = a_room(&mut app, RoomSurfaces { floor: Some(SKYBOX.into()), ..default() });
        a_path(&mut app, 3, 5.0);
        let stamp = a_stamp(&mut app, 3);
        app.update();
        app.update();
        assert_eq!(pieces(&app, stamp), 0);

        app.world_mut().get_mut::<RoomSurfaces>(room).unwrap().floor = Some(PIT.into());
        app.update();
        assert_eq!(pieces(&app, stamp), 0);

        app.world_mut().get_mut::<RoomSurfaces>(room).unwrap().floor = None;
        // Waits out the settle before cutting again.
        wait(&mut app, SETTLE_SECONDS * 2.0);
        app.update();
        assert_eq!(pieces(&app, stamp), 0, "cut before the settle had passed since the change");
        wait(&mut app, SETTLE_SECONDS * 2.0);
        app.update();
        assert_eq!(pieces(&app, stamp), 1);
    }

    /// Fails if a moved path line is not followed once the settle has passed.
    #[test]
    fn a_moved_line_is_followed_after_the_settle() {
        let mut app = app();
        a_room(&mut app, RoomSurfaces::default());
        let path = a_path(&mut app, 3, 5.0);
        let stamp = a_stamp(&mut app, 3);
        app.update();
        app.update();
        let before = floor_vertices(&mut app, stamp);
        assert!(before > 0);

        // Against the wall, so half the band is cut away.
        app.world_mut().get_mut::<PathLine>(path).unwrap().0 = vec![vec![Vec3::new(2.0, 0.02, 0.2), Vec3::new(8.0, 0.02, 0.2)]];
        app.update();
        assert_eq!(floor_vertices(&mut app, stamp), before, "recut before the settle");
        wait(&mut app, SETTLE_SECONDS * 2.0);
        app.update();
        let after = floor_vertices(&mut app, stamp);
        assert!(after < before, "{after} vertices against {before}");
    }

    #[test]
    fn a_blend_keeps_the_library_materials_maps() {
        let source = crate::common::air_lit::map_lit(StandardMaterial { perceptual_roughness: 0.3, normal_map_texture: Some(Handle::default()), ..default() });
        let blend = blended(&source);
        assert_eq!(blend.base.alpha_mode, AlphaMode::Blend);
        assert!(blend.base.depth_bias > crate::game::decal::DEPTH_BIAS, "a stamp would sort over a decal");
        assert_eq!(blend.base.perceptual_roughness, 0.3);
        assert!(blend.base.normal_map_texture.is_some());
        assert_eq!(blend.extension.sun_map.flags.y, 1, "a stamp is not lit by the sun map");
    }
}
