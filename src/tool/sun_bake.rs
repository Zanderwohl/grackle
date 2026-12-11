//! The second bake: sunlight through sky surfaces, into one lightmap per room. See
//! documentation/sun.md.
//!
//! Light anywhere can depend on a room anywhere — open a skylight and the corridor beyond it
//! brightens — so this is never incremental: any change to the faces, what is sky, the sun or
//! the sky's time bakes the whole map, once the map has been still for [`bake_job::SETTLE_SECONDS`], in the
//! background ([`BackgroundBake`]), a room at a time.
//!
//! **Light is only ever replaced, never dropped.** A room's light is kept by its `Room` entity,
//! which outlives every rebuild of its meshes; a rebuilt room has the light it had carried onto its
//! new layout ([`Atlas::carry_over`]) until a bake returns, and only [`ClearSunlight`] takes it
//! away.
//!
//! Every bake is also written to `cache/lightmap/{hash}.bin` ([`bake_cache`]), keyed by the
//! snapshot, and a map whose snapshot is there takes its light from it instead of baking. After
//! changing how light is baked, bump [`FORMAT`] or delete `cache/lightmap/`.
//!
//! **Halfbright** skips the bake for testing: no surface takes a lightmap, the global ambient is
//! half the sun ([`SunBake::ambient`]), and nothing that moves is sunlit. The light already baked is
//! kept, so turning it off puts that back at once.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::pbr::Lightmap;
use std::time::Duration;

use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

use crate::common::air_light::{AirBake, AirLight};
use crate::common::app_mode::AppMode;
use crate::common::lightmap::{self, daylight, Atlas, LightmapBake};
use crate::common::palette::Palette;
use crate::common::sky::{Brightness, SkyTime, SunPosition, SKYBOX};
use crate::common::stable_hash::Fnv;
use crate::common::sunlight::{self, Daylight, LitSurface};
use crate::common::team::Side;
use crate::common::world_surface::Face;
use crate::get;
use crate::tool::bake_cache;
use crate::tool::bake_job::{self, BackgroundBake, BakeJob, BakeKind, BakeProgress, BakeState, BakeStatus, VolumeLabels};
use crate::tool::bakes::{BakePlugin, BakeSystems, BakedRoomGeometry, RoomBake, RoomSlotMesh};
use crate::tool::room::{Block, Room, RoomSlot, RoomSurfaces};

const FORMAT: u32 = 3;

pub const CACHE_FOLDER: &str = "lightmap";

/// Not saved. The flat modes are for testing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LightMode {
    #[default]
    Sunlight,
    Fullbright,
    Halfbright,
}

impl LightMode {
    pub const ALL: [LightMode; 3] = [LightMode::Sunlight, LightMode::Fullbright, LightMode::Halfbright];

    pub fn label(self) -> String {
        match self {
            LightMode::Sunlight => get!("bakes.light.sunlight"),
            LightMode::Fullbright => get!("bakes.light.fullbright"),
            LightMode::Halfbright => get!("bakes.light.halfbright"),
        }
    }
}

#[derive(Resource)]
pub struct SunBake {
    /// The light standing now, by `Room` entity. May since have been carried onto new layouts.
    lit: HashMap<Entity, RoomLight>,
    /// Kept like `lit` until a bake replaces it.
    air: AirLight,
    bake: BackgroundBake<Job>,
    /// The last snapshot looked for on disk, so a miss is not read again every frame.
    looked_up: Option<u64>,
    /// Off in tests, which would otherwise read each other's bakes back.
    use_disk: bool,
    /// The last snapshot taken, reused until something it reads changes.
    snapshot: Option<Snapshot>,
    /// Bumped whenever `lit` changes, so the systems that read it can skip an unchanged frame.
    generation: u64,
    /// When something it reads other than the rooms' meshes last changed, in real seconds.
    painted_at: f32,
    mode: LightMode,
    /// Set on going back to the sunlight bake and kept until the map is looked at again.
    recheck: bool,
    no_air: AirLight,
}

impl Default for SunBake {
    fn default() -> Self {
        Self { lit: HashMap::new(), air: AirLight::default(), bake: BackgroundBake::new(true), looked_up: None, use_disk: true, snapshot: None, generation: 0, painted_at: 0.0, mode: LightMode::Sunlight, recheck: false, no_air: AirLight::default() }
    }
}

impl SunBake {
    /// The light standing for `room`, if it is for the layout `faces_hash` charts.
    pub fn light_for(&self, room: Entity, faces_hash: u64) -> Option<&Handle<Image>> {
        if self.skips_the_bake() {
            return None;
        }
        self.lit.get(&room).filter(|light| light.faces_hash == faces_hash).map(|light| &light.image)
    }

    pub fn auto(&self) -> bool {
        self.bake.auto()
    }

    /// The hash of the light standing now, whether baked here or read back from disk.
    pub fn baked_hash(&self) -> Option<u64> {
        self.bake.baked()
    }

    /// After a bake was put on disk by other means (a server's), so a miss already looked up is
    /// read again.
    pub fn look_on_disk_again(&mut self) {
        self.looked_up = None;
    }

    pub fn set_auto(&mut self, auto: bool) {
        self.bake.set_auto(auto);
    }

    pub fn is_baking(&self) -> bool {
        self.bake.is_baking()
    }

    pub fn mode(&self) -> LightMode {
        self.mode
    }

    /// In fullbright or halfbright: no slot takes a lightmap and nothing that moves is sunlit.
    pub fn skips_the_bake(&self) -> bool {
        self.mode != LightMode::Sunlight
    }

    /// Bumped whenever the light or the air changes. Read this rather than change detection:
    /// `auto_bake_sunlight` holds the resource mutably every frame.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Bumps the generation, so every slot drops or takes back its lightmap.
    pub fn set_mode(&mut self, mode: LightMode) {
        if self.mode != mode {
            let was_skipping = self.skips_the_bake();
            self.mode = mode;
            if was_skipping != self.skips_the_bake() {
                self.recheck = !self.skips_the_bake();
            }
            self.generation += 1;
        }
    }

    /// A texel and the global ambient are in the same units.
    pub fn ambient(&self, brightness: &Brightness) -> f32 {
        match self.mode {
            LightMode::Sunlight => brightness.ambient,
            LightMode::Fullbright => brightness.sun.max(brightness.ambient),
            LightMode::Halfbright => (brightness.sun * 0.5).max(brightness.ambient),
        }
    }

    /// Empty while the bake is skipped, so everything that moves takes the global ambient as it is.
    pub fn air(&self) -> &AirLight {
        if self.skips_the_bake() { &self.no_air } else { &self.air }
    }

    fn status(&self) -> BakeStatus {
        let status = self.bake.status();
        if self.skips_the_bake() { BakeStatus { state: BakeState::Skipped, doing: String::new(), ..status } } else { status }
    }

    /// Lands every room of a bake, as one replacement for the whole map's light. A room whose
    /// layout is the one already lit is written into the same image, so its `Lightmap` never
    /// changes: Bevy reads a new handle only by a removal and an insertion, a frame unlit.
    fn land(&mut self, baked: BakedSun, images: &mut Assets<Image>) {
        self.generation += 1;
        self.air = baked.air;
        for room in baked.rooms {
            let new = lightmap_image(room.atlas.size, &room.light);
            let image = match self.lit.get(&room.room).filter(|old| old.faces_hash == room.faces_hash) {
                Some(old) if images.insert(&old.image, new.clone()).is_ok() => old.image.clone(),
                _ => images.add(new),
            };
            self.lit.insert(
                room.room,
                RoomLight { faces_hash: room.faces_hash, atlas: room.atlas, light: room.light, image },
            );
        }
    }

    /// Writes a finished bake to disk, then lands it.
    fn landed(&mut self, baked: BakedSun, images: &mut Assets<Image>) {
        if self.use_disk
            && let Some(hash) = self.bake.baked()
        {
            let rooms = baked.rooms.iter().map(|room| CachedRoom { faces_hash: room.faces_hash, light: room.light.clone() });
            bake_cache::write(CACHE_FOLDER, hash, CachedSun { rooms: rooms.collect(), air: baked.air.to_list() });
        }
        self.land(baked, images);
    }

    /// Lands the light of `snapshot` from disk, if it was written there. Looked for once per hash.
    fn take_from_cache(&mut self, snapshot: &Snapshot, bakes: &Query<(Entity, &BakedRoomGeometry)>, images: &mut Assets<Image>) {
        if !self.use_disk || self.bake.baked() == Some(snapshot.hash) || self.looked_up == Some(snapshot.hash) {
            return;
        }
        self.looked_up = Some(snapshot.hash);
        let Some(cached) = bake_cache::read::<CachedSun>(CACHE_FOLDER, snapshot.hash) else { return };
        let Some(baked) = snapshot.from_cache(cached, bakes) else {
            warn!("Ignoring cached sunlight {:016x}: it does not fit the rooms", snapshot.hash);
            return;
        };
        info!("Read sunlight for {} room(s) from the cache", baked.rooms.len());
        self.bake.adopt(snapshot.hash);
        self.land(baked, images);
    }

    #[cfg(test)]
    fn using_the_disk(&mut self, use_disk: bool) {
        self.use_disk = use_disk;
    }
}

/// The map's surface for the sun on things that move, rebuilt when the faces or the sky paint
/// change rather than waiting for a bake.
#[derive(Resource, Default)]
pub struct OpenSky {
    surface: Option<LitSurface>,
    /// What `surface` was built from: every room's faces hash and sky slots.
    built_from: Option<u64>,
}

impl OpenSky {
    #[cfg(test)]
    pub(crate) fn of(surface: LitSurface) -> Self {
        Self { surface: Some(surface), built_from: None }
    }

    pub fn sees_sun(&self, point: Vec3, toward: Vec3) -> bool {
        self.surface.as_ref().is_some_and(|surface| surface.sees_sun(point, toward))
    }

    fn refresh(&mut self, snapshot: &Snapshot, bakes: &Query<(Entity, &BakedRoomGeometry)>) {
        let mut hasher = Fnv::default();
        for (_, _, faces_hash, is_sky) in &snapshot.rooms {
            (faces_hash, is_sky).hash(&mut hasher);
        }
        let built_from = hasher.finish();
        if self.built_from == Some(built_from) {
            return;
        }
        let (mut faces, mut sky) = (Vec::new(), Vec::new());
        for (entity, _, _, is_sky) in &snapshot.rooms {
            let Ok((_, baked)) = bakes.get(*entity) else { continue };
            sky.extend(sky_per_face(&baked.faces, *is_sky));
            faces.extend(baked.faces.iter().cloned());
        }
        self.surface = Some(LitSurface::from_faces(faces, sky));
        self.built_from = Some(built_from);
    }
}

fn sky_per_face(faces: &[Face], is_sky: [bool; 3]) -> Vec<bool> {
    faces
        .iter()
        .map(|face| {
            is_sky[RoomSlot::of(face.plane.normal).index()]
        })
        .collect()
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CachedSun {
    rooms: Vec<CachedRoom>,
    air: Vec<(IVec3, Vec3)>,
}

/// One room's light as written to disk. Its atlas is not: it is [`Atlas::of`] its faces.
#[derive(serde::Serialize, serde::Deserialize)]
struct CachedRoom {
    faces_hash: u64,
    light: Vec<Vec3>,
}

/// A request to bake now, whatever auto-bake is doing.
#[derive(Message)]
pub struct BakeSunlight;

/// A request to forget every room's light.
#[derive(Message)]
pub struct ClearSunlight;

/// One room's light, for the layout its faces chart to.
struct RoomLight {
    faces_hash: u64,
    atlas: Atlas,
    /// Kept so an edit can carry it over without baking.
    light: Vec<Vec3>,
    image: Handle<Image>,
}

struct BakedSun {
    rooms: Vec<BakedLight>,
    air: AirLight,
}

/// What a bake hands back for a room. Images are made on the main thread, when it lands.
struct BakedLight {
    room: Entity,
    faces_hash: u64,
    atlas: Atlas,
    light: Vec<Vec3>,
}

/// What the light depends on, cheap enough to take every frame: rooms by their faces' hash and
/// which of their slots are sky. Turned into a [`Job`] only when there is something to bake.
struct Snapshot {
    /// The `BakedRoomGeometry`, its `Room`, its faces' hash, and whether each slot is sky.
    rooms: Vec<(Entity, Entity, u64, [bool; 3])>,
    light: Daylight,
    hash: u64,
}

impl Snapshot {
    fn take(
        bakes: &Query<(Entity, &BakedRoomGeometry)>,
        paint: &Query<(Option<&RoomSurfaces>, Option<&Side>)>,
        palette: &Palette,
        sun: &SunPosition,
        sky: SkyTime,
        brightness: Brightness,
    ) -> Snapshot {
        let toward = sun.toward();
        let mut rooms: Vec<(Entity, Entity, u64, [bool; 3])> = bakes
            .iter()
            .map(|(entity, baked)| {
                let (surfaces, side) = paint.get(baked.room).unwrap_or((None, None));
                let is_sky = palette.paint_slots(surfaces, side.copied()).map(|paint| paint.is_some_and(|paint| paint.name == SKYBOX));
                (entity, baked.room, baked.faces_hash, is_sky)
            })
            .collect();
        // By what the rooms are, not by entity, which a client adopting a map renumbers.
        rooms.sort_by_key(|room| (room.2, room.3));
        let mut hasher = Fnv::default();
        FORMAT.hash(&mut hasher);
        // So retuning the bake is a miss rather than old light.
        lightmap::tuning().hash(&mut hasher);
        sunlight::tuning().hash(&mut hasher);
        toward.to_array().map(f32::to_bits).hash(&mut hasher);
        sky.hash(&mut hasher);
        [brightness.ambient, brightness.sun, brightness.sky].map(f32::to_bits).hash(&mut hasher);
        for (_, _, faces_hash, is_sky) in &rooms {
            (faces_hash, is_sky).hash(&mut hasher);
        }
        Snapshot { rooms, light: daylight(toward, sky, brightness), hash: hasher.finish() }
    }

    /// Each room's cached light on the layout its faces chart to now, or `None` if any room has
    /// none or it does not fit. Matched by place, since a bake is written in snapshot order and
    /// rooms may share a faces hash (no faces of their own).
    fn from_cache(&self, cached: CachedSun, bakes: &Query<(Entity, &BakedRoomGeometry)>) -> Option<BakedSun> {
        if cached.rooms.len() != self.rooms.len() {
            return None;
        }
        let rooms = self
            .rooms
            .iter()
            .zip(cached.rooms)
            .map(|((entity, room, faces_hash, _), cached)| {
                let (_, baked) = bakes.get(*entity).ok()?;
                let atlas = Atlas::of(&baked.faces);
                let light = cached.light;
                (cached.faces_hash == *faces_hash && light.len() == (atlas.size.x * atlas.size.y) as usize)
                    .then_some(BakedLight { room: *room, faces_hash: *faces_hash, atlas, light })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(BakedSun { rooms, air: AirLight::from_list(cached.air) })
    }

    fn job(&self, bakes: &Query<(Entity, &BakedRoomGeometry)>, labels: &VolumeLabels) -> Job {
        let rooms = self
            .rooms
            .iter()
            .filter_map(|(entity, room, faces_hash, is_sky)| {
                let (_, baked) = bakes.get(*entity).ok()?;
                let sky = sky_per_face(&baked.faces, *is_sky);
                Some(JobRoom {
                    room: *room,
                    label: labels.label(*room),
                    faces: baked.faces.clone(),
                    air: baked.air,
                    sky,
                    faces_hash: *faces_hash,
                })
            })
            .collect();
        Job {
            rooms,
            light: self.light,
            surface: None,
            planned: Vec::new(),
            baked: Vec::new(),
            air: None,
            air_light: None,
            rays: 0,
            finished_rays: 0,
            busy: Duration::ZERO,
        }
    }
}

struct JobRoom {
    room: Entity,
    label: String,
    faces: Vec<Face>,
    air: Option<(Vec3, Vec3)>,
    sky: Vec<bool>,
    faces_hash: u64,
}

/// Everything a bake reads, copied out of the world so it can run elsewhere. One step builds the
/// map's surface, which every room's rays are cast against. Then one step plans each room and one
/// the air, so every ray is counted before any is cast. Then each step bakes a row of a room's
/// chart, and last a few air samples.
struct Job {
    rooms: Vec<JobRoom>,
    light: Daylight,
    surface: Option<LitSurface>,
    /// One per room, taken as each is finished.
    planned: Vec<Option<LightmapBake>>,
    baked: Vec<BakedLight>,
    air: Option<AirBake>,
    air_light: Option<AirLight>,
    /// Planned in all, and cast in the rooms and air already finished.
    rays: usize,
    finished_rays: usize,
    /// Time spent stepping, not counting a wasm bake's waits between chunks.
    busy: Duration,
}

impl BakeJob for Job {
    type Output = BakedSun;

    /// Rays, and one for each item — the surface, each room, the air — so a bake of nothing to
    /// cast still has something to finish.
    fn progress(&self) -> (usize, usize) {
        let items = 2 + self.rooms.len();
        if !self.planned() {
            return (0, items);
        }
        let current = self.planned.get(self.baked.len()).and_then(Option::as_ref).map_or(0, LightmapBake::cast);
        let air = self.air.as_ref().map_or(0, AirBake::cast);
        let done_items = 1 + self.baked.len() + usize::from(self.air_light.is_some());
        (done_items + self.finished_rays + current + air, items + self.rays)
    }

    fn doing(&self) -> String {
        let rays = |name: String, cast: usize, rays: usize| get!("bakes.doing.rays", "name", name, "cast", cast, "rays", rays);
        if self.surface.is_none() {
            return get!("bakes.doing.surface");
        }
        if !self.planned() {
            let name = self.rooms.get(self.planned.len()).map_or_else(|| get!("bakes.doing.air"), |room| room.label.clone());
            return get!("bakes.doing.planning", "name", name);
        }
        if let (Some(room), Some(Some(bake))) = (self.rooms.get(self.baked.len()), self.planned.get(self.baked.len())) {
            return rays(room.label.clone(), bake.cast(), bake.rays());
        }
        self.air.as_ref().map_or_else(|| get!("bakes.doing.air"), |air| rays(get!("bakes.doing.air"), air.cast(), air.rays()))
    }

    fn step(&mut self) {
        let started = Instant::now();
        self.do_step();
        self.busy += started.elapsed();
    }

    fn finish(self) -> BakedSun {
        info!(
            "Baked sunlight for {} room(s), {} texels, {} rays, in {:.0} ms",
            self.baked.len(),
            self.baked.iter().map(|room| room.light.len()).sum::<usize>(),
            self.rays,
            self.busy.as_secs_f32() * 1000.0
        );
        BakedSun { rooms: self.baked, air: self.air_light.unwrap_or_default() }
    }
}

impl Job {
    /// Whether every room and the air are planned, so every ray is counted.
    fn planned(&self) -> bool {
        self.air.is_some() || self.air_light.is_some()
    }

    fn do_step(&mut self) {
        let Some(surface) = &self.surface else {
            let faces = self.rooms.iter().flat_map(|room| room.faces.iter().cloned()).collect();
            let sky = self.rooms.iter().flat_map(|room| room.sky.iter().copied()).collect();
            self.surface = Some(LitSurface::from_faces(faces, sky));
            return;
        };
        if let Some(room) = self.rooms.get(self.planned.len()) {
            let bake = LightmapBake::plan(Atlas::of(&room.faces), &room.faces, &room.sky, &self.light);
            self.rays += bake.rays();
            self.planned.push(Some(bake));
            return;
        }
        if !self.planned() {
            let bounds: Vec<(Vec3, Vec3)> = self.rooms.iter().filter_map(|room| room.air).collect();
            let air = AirBake::plan(&bounds);
            self.rays += air.rays();
            self.air = Some(air);
            return;
        }
        let index = self.baked.len();
        if let Some(room) = self.rooms.get(index) {
            let bake = self.planned[index].as_mut().expect("a room is planned until it is finished");
            bake.step(&room.faces, surface, &self.light);
            if bake.is_done() {
                let bake = self.planned[index].take().expect("just stepped");
                self.finished_rays += bake.cast();
                let (atlas, light) = bake.finish();
                self.baked.push(BakedLight { room: room.room, faces_hash: room.faces_hash, atlas, light });
            }
            return;
        }
        let air = self.air.as_mut().expect("the air is planned with the rooms");
        air.step(surface, &self.light);
        if air.is_done() {
            self.finished_rays += air.cast();
            self.air_light = self.air.take().map(AirBake::finish);
        }
    }
}

/// Half floats: light runs well past 1, and a 32-bit float texture is not filterable everywhere.
fn lightmap_image(size: UVec2, light: &[Vec3]) -> Image {
    let data = light
        .iter()
        .flat_map(|texel| [texel.x, texel.y, texel.z, 1.0])
        .flat_map(|channel| half::f16::from_f32(channel).to_le_bytes())
        .collect();
    let mut image = Image::new(
        Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba16Float,
        // `RoomLight::light` is the CPU copy.
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::linear();
    image
}

/// A room rebuilt since its light was baked keeps that light, laid onto its new layout. No rays,
/// so it is cheap enough to do the frame the room changes. A room that is gone loses its light.
#[allow(clippy::too_many_arguments)]
fn carry_light_over(
    mut state: ResMut<SunBake>,
    bakes: Query<&BakedRoomGeometry>,
    rooms: Query<(), Or<(With<Room>, With<Block>)>>,
    brightness: Res<Brightness>,
    mut images: ResMut<Assets<Image>>,
    rebaked: Query<(), Changed<BakedRoomGeometry>>,
    mut gone_rooms: RemovedComponents<Room>,
    mut gone_blocks: RemovedComponents<Block>,
    mut seen: Local<Option<u64>>,
) {
    // Going back to the bake bumps the generation, and that pass carries every room over.
    if state.skips_the_bake() {
        return;
    }
    let gone = gone_rooms.read().count() + gone_blocks.read().count() > 0;
    if !gone && rebaked.is_empty() && *seen == Some(state.generation) {
        return;
    }
    let state = &mut *state;
    let before = state.lit.len();
    state.lit.retain(|room, _| rooms.contains(*room));
    let mut changed = state.lit.len() != before;
    for baked in &bakes {
        let Some(old) = state.lit.get(&baked.room) else { continue };
        if old.faces_hash == baked.faces_hash {
            continue;
        }
        let atlas = Atlas::of(&baked.faces);
        let light = atlas.carry_over(&old.atlas, &old.light, brightness.ambient);
        let image = images.add(lightmap_image(atlas.size, &light));
        state.lit.insert(baked.room, RoomLight { faces_hash: baked.faces_hash, atlas, light, image });
        changed = true;
    }
    if changed {
        state.generation += 1;
    }
    *seen = Some(state.generation);
}

#[allow(clippy::too_many_arguments)]
fn auto_bake_sunlight(
    mut requests: MessageReader<BakeSunlight>,
    mut clears: MessageReader<ClearSunlight>,
    mut state: ResMut<SunBake>,
    rooms: Res<RoomBake>,
    time: Res<Time<Real>>,
    bakes: Query<(Entity, &BakedRoomGeometry)>,
    paint: Query<(Option<&RoomSurfaces>, Option<&Side>)>,
    labels: VolumeLabels,
    palette: Res<Palette>,
    sun: Res<SunPosition>,
    sky: Res<SkyTime>,
    brightness: Res<Brightness>,
    (rebaked, repainted): (Query<(), Changed<BakedRoomGeometry>>, Query<(), Or<(Changed<RoomSurfaces>, Changed<Side>)>>),
    (mut rebuilt, mut unpainted, mut unsided): (
        RemovedComponents<BakedRoomGeometry>,
        RemovedComponents<RoomSurfaces>,
        RemovedComponents<Side>,
    ),
    mut images: ResMut<Assets<Image>>,
    mut open_sky: ResMut<OpenSky>,
) {
    let state = &mut *state;
    let rooms_rebuilt = rebuilt.read().count() > 0 || !rebaked.is_empty();
    let repainted = unpainted.read().count() > 0
        || unsided.read().count() > 0
        || !repainted.is_empty()
        || palette.is_changed()
        || sun.is_changed()
        || sky.is_changed()
        || brightness.is_changed();
    if repainted {
        state.painted_at = time.elapsed_secs();
    }
    let inputs_changed = rooms_rebuilt || repainted || state.recheck;
    if clears.read().count() > 0 {
        state.generation += 1;
        state.lit.clear();
        state.air = AirLight::default();
        state.bake.forget();
        info!("Cleared the sunlight");
    }
    if requests.read().count() > 0 && !state.skips_the_bake() {
        state.bake.ask();
    }
    // A bake running when the mode changed still lands, and shows once Sunlight Bake is back.
    if let Some(baked) = state.bake.poll() {
        state.landed(baked, &mut images);
    }
    // Half-rebuilt rooms leave holes for light to come through, so the bake waits for them. The sun
    // on things that move is drawn live and does not wait. While the bake is skipped nothing reads either.
    if inputs_changed && !state.skips_the_bake() {
        let snapshot = Snapshot::take(&bakes, &paint, &palette, &sun, *sky, *brightness);
        open_sky.refresh(&snapshot, &bakes);
        state.snapshot = Some(snapshot);
    }
    if !rooms.is_settled() || state.skips_the_bake() {
        return;
    }
    // With nothing to bake, a snapshot only says whether the light is stale.
    if !(state.bake.would_bake() || inputs_changed) {
        return;
    }
    let snapshot = match state.snapshot.take() {
        Some(snapshot) => snapshot,
        None => {
            let snapshot = Snapshot::take(&bakes, &paint, &palette, &sun, *sky, *brightness);
            open_sky.refresh(&snapshot, &bakes);
            snapshot
        }
    };
    state.take_from_cache(&snapshot, &bakes, &mut images);
    // The rooms waited for the map to settle before rebuilding, so their part of the wait is
    // counted from the edit, not from the rebuild.
    let changed_at = rooms.last_edit().max(state.painted_at);
    state.recheck = false;
    state.bake.update_since(snapshot.hash, rooms.is_settled(), time.elapsed_secs(), Some(changed_at), || snapshot.job(&bakes, &labels));
    state.snapshot = Some(snapshot);
}

/// A round is never played in stale light. A map unchanged since its last bake needs nothing: its
/// rooms were rebuilt just before this, but their light is kept by room.
#[allow(clippy::too_many_arguments)]
fn bake_sunlight_for_the_round(
    mut state: ResMut<SunBake>,
    bakes: Query<(Entity, &BakedRoomGeometry)>,
    paint: Query<(Option<&RoomSurfaces>, Option<&Side>)>,
    labels: VolumeLabels,
    palette: Res<Palette>,
    sun: Res<SunPosition>,
    sky: Res<SkyTime>,
    brightness: Res<Brightness>,
    mut images: ResMut<Assets<Image>>,
    mut open_sky: ResMut<OpenSky>,
) {
    if state.skips_the_bake() {
        return;
    }
    let snapshot = Snapshot::take(&bakes, &paint, &palette, &sun, *sky, *brightness);
    open_sky.refresh(&snapshot, &bakes);
    state.take_from_cache(&snapshot, &bakes, &mut images);
    if let Some(baked) = state.bake.for_the_round(snapshot.hash, || snapshot.job(&bakes, &labels)) {
        state.landed(baked, &mut images);
    }
}

fn report_sunlight(state: Res<SunBake>, mut progress: ResMut<BakeProgress>) {
    bake_job::report(&mut progress, BakeKind::Sunlight, state.status());
}

/// Every frame, as `paint_rooms` is: a slot takes its room's lightmap while it is drawn with a
/// `StandardMaterial`, which is the only material that reads one, and while that light is for the
/// layout its `UV_1` is. A sky slot never has one.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn attach_lightmaps(
    mut commands: Commands,
    state: Res<SunBake>,
    mut slots: Query<(Entity, Ref<ChildOf>, Option<Mut<MeshMaterial3d<StandardMaterial>>>, Option<Ref<Lightmap>>), With<RoomSlotMesh>>,
    bakes: Query<&BakedRoomGeometry>,
    rebaked: Query<(), Changed<BakedRoomGeometry>>,
    mut unmaterialed: RemovedComponents<MeshMaterial3d<StandardMaterial>>,
    mut unlit: RemovedComponents<Lightmap>,
    mut seen: Local<Option<u64>>,
) {
    // With nothing it reads changed, only a slot whose own components changed needs looking at.
    let removed = unmaterialed.read().count() + unlit.read().count() > 0;
    let everything = removed || !rebaked.is_empty() || *seen != Some(state.generation);
    *seen = Some(state.generation);
    for (entity, parent, material, drawn) in &mut slots {
        if !everything
            && !parent.is_changed()
            && material.as_ref().is_none_or(|material| !material.is_changed())
            && drawn.as_ref().is_none_or(|drawn| !drawn.is_changed())
        {
            continue;
        }
        let Some(mut material) = material else {
            if drawn.is_some() {
                commands.entity(entity).remove::<Lightmap>();
            }
            continue;
        };
        let wanted = bakes.get(parent.parent()).ok().and_then(|baked| state.light_for(baked.room, baked.faces_hash));
        keep_lightmap(&mut commands, entity, wanted, drawn.as_deref(), &mut material);
    }
}

/// Gives `entity` the lightmap `wanted`, or takes its own away, for anything drawn with a
/// `StandardMaterial` that takes a room's light: wall slots and decal pieces.
///
/// Two things about Bevy 0.20 shape this. Adding or removing a `Lightmap` does not re-specialize
/// the mesh's pipeline, so the bind group and pipeline disagree and wgpu stops the frame; marking
/// the material changed is what does. And a lightmap's image is only read when the component
/// first arrives, so a new image is a removal one frame and an insertion the next.
pub fn keep_lightmap(
    commands: &mut Commands,
    entity: Entity,
    wanted: Option<&Handle<Image>>,
    drawn: Option<&Lightmap>,
    material: &mut Mut<MeshMaterial3d<StandardMaterial>>,
) {
    match (wanted, drawn) {
        (Some(image), Some(drawn)) if drawn.image == *image => return,
        (None, None) => return,
        (Some(image), None) => {
            commands.entity(entity).insert(Lightmap { image: image.clone(), uv_rect: Rect::new(0.0, 0.0, 1.0, 1.0), bicubic_sampling: false });
        }
        (_, Some(_)) => {
            commands.entity(entity).remove::<Lightmap>();
        }
    }
    material.set_changed();
}

pub struct SunBakePlugin;

impl Plugin for SunBakePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SunBake>()
            .init_resource::<OpenSky>()
            .add_message::<BakeSunlight>()
            .add_message::<ClearSunlight>()
            // Ungated, as the room bake is: the map can change during a round.
            .add_systems(
                Update,
                (auto_bake_sunlight, report_sunlight, carry_light_over, attach_lightmaps)
                    .chain()
                    .after(BakePlugin::auto_bake_rooms),
            )
            .add_systems(
                OnEnter(AppMode::Play),
                bake_sunlight_for_the_round.in_set(BakeSystems::All).after(BakePlugin::bake_everything_for_the_round),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::GamePlugin;
    use crate::tool::bake_job::BakeState;
    use crate::tool::room::CalculateRoomGeometry;

    /// Enough to swap into Play, with one room under an open sky. Both auto-bakes off unless a test
    /// turns one on.
    fn headless() -> App {
        let mut app = App::new();
        app.add_plugins((
            bevy::state::app::StatesPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::diagnostic::FrameCountPlugin,
            bevy::input::InputPlugin,
            bevy::time::TimePlugin,
            bevy::app::TaskPoolPlugin::default(),
        ));
        app.init_asset::<Mesh>();
        app.init_asset::<StandardMaterial>();
        app.init_asset::<Image>();
        app.init_resource::<Palette>().init_resource::<SunPosition>().init_resource::<SkyTime>().init_resource::<Brightness>();
        app.add_plugins((GamePlugin, BakePlugin, SunBakePlugin));
        app.world_mut().resource_mut::<RoomBake>().set_auto(false);
        app.world_mut().resource_mut::<SunBake>().set_auto(false);
        app.world_mut().resource_mut::<SunBake>().using_the_disk(false);
        app.world_mut().spawn((
            Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 4.0)),
            RoomSurfaces { ceiling: Some(SKYBOX.into()), ..default() },
        ));
        app.update();
        app
    }

    fn enter(app: &mut App, mode: AppMode) {
        app.world_mut().resource_mut::<NextState<AppMode>>().set(mode);
        app.update();
    }

    fn lightmaps(app: &App) -> Vec<AssetId<Image>> {
        app.world().resource::<SunBake>().lit.values().map(|light| light.image.id()).collect()
    }

    fn light(app: &App) -> Vec<Vec<Vec3>> {
        app.world().resource::<SunBake>().lit.values().map(|light| light.light.clone()).collect()
    }

    /// Slots drawn with a lightmap right now.
    fn lit_slots(app: &mut App) -> usize {
        app.world_mut().query_filtered::<(), (With<RoomSlotMesh>, With<Lightmap>)>().iter(app.world()).count()
    }

    fn the_room(app: &mut App) -> Entity {
        app.world_mut().query_filtered::<Entity, With<Room>>().single(app.world()).unwrap()
    }

    /// Every room is rebuilt on entering Play; the light is the same, so it is not baked again.
    #[test]
    fn a_second_round_on_an_unchanged_map_reuses_the_light() {
        let mut app = headless();
        enter(&mut app, AppMode::Play);
        let first = lightmaps(&app);
        assert_eq!(first.len(), 1, "the round started unlit");

        enter(&mut app, AppMode::Editor);
        enter(&mut app, AppMode::Play);
        assert_eq!(lightmaps(&app), first, "an unchanged map was baked again");

        let before = light(&app);
        enter(&mut app, AppMode::Editor);
        app.world_mut().resource_mut::<SunPosition>().altitude = 20.0;
        enter(&mut app, AppMode::Play);
        assert_ne!(light(&app), before, "the sun moved and the light did not");
        // Written into the image already drawn, so no slot loses its lightmap to a new handle.
        assert_eq!(lightmaps(&app), first);
    }

    #[test]
    fn a_round_after_the_brightness_changed_bakes_again() {
        let mut app = headless();
        enter(&mut app, AppMode::Play);
        let before = light(&app);
        enter(&mut app, AppMode::Editor);
        app.world_mut().resource_mut::<Brightness>().ambient = 20.0;
        enter(&mut app, AppMode::Play);
        assert_ne!(light(&app), before, "the ambient changed and the light did not");
    }

    /// With the sun's auto-bake off nothing will replace it, and a reshaped room still keeps the
    /// light it had, laid onto its new layout.
    #[test]
    fn a_reshaped_room_keeps_its_light_until_a_bake_replaces_it() {
        let mut app = headless();
        enter(&mut app, AppMode::Play);
        enter(&mut app, AppMode::Editor);
        app.update();
        assert!(lit_slots(&mut app) > 0, "nothing was lit to begin with");

        let room = the_room(&mut app);
        *app.world_mut().get_mut::<Room>(room).unwrap() = Room::new(Vec3::ZERO, Vec3::new(6.0, 3.0, 4.0));
        app.world_mut().write_message(CalculateRoomGeometry);
        for _ in 0..3 {
            app.update();
        }

        let baked = app.world_mut().query::<&BakedRoomGeometry>().single(app.world()).unwrap().faces_hash;
        let light = &app.world().resource::<SunBake>().lit[&room];
        assert_eq!(light.faces_hash, baked, "the light was not carried onto the new layout");
        assert!(lit_slots(&mut app) > 0, "the room went unlit while it waited for a bake");
    }

    /// The bake runs on the task pool, and the light already standing stays up until it lands.
    #[test]
    fn auto_bake_replaces_the_light_in_the_background() {
        let mut app = headless();
        enter(&mut app, AppMode::Play);
        enter(&mut app, AppMode::Editor);
        let first = light(&app);
        let slots = lit_slots(&mut app);
        assert!(slots > 0, "nothing was lit to begin with");
        app.world_mut().resource_mut::<SunBake>().set_auto(true);
        app.world_mut().resource_mut::<SunPosition>().azimuth = 300.0;

        let started = std::time::Instant::now();
        while light(&app) == first {
            assert!(started.elapsed().as_secs() < 10, "the bake never landed");
            app.update();
            assert_eq!(lit_slots(&mut app), slots, "a slot lost its light before the replacement came");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn a_bake_reports_its_rays_as_it_goes() {
        let mut app = headless();
        app.world_mut().write_message(CalculateRoomGeometry);
        app.update();
        let status = |app: &App| app.world().resource::<BakeProgress>().get(BakeKind::Sunlight).cloned().unwrap();
        assert_eq!(status(&app).state, BakeState::Stale);

        app.world_mut().write_message(BakeSunlight);
        app.update();
        assert_eq!(status(&app).state, BakeState::Baking);
        let started = std::time::Instant::now();
        while status(&app).state != BakeState::UpToDate {
            assert!(started.elapsed().as_secs() < 10, "the bake never landed");
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let done = status(&app);
        // The surface, the one room and the air, and every ray the room and the air planned.
        assert_eq!(done.completed, done.scheduled);
        assert!(done.scheduled > 3, "{} counts no rays", done.scheduled);
    }

    /// A second launch on the same map, as a second app, takes the light off disk without baking.
    #[test]
    fn a_map_baked_before_reads_its_light_from_the_cache() {
        let with_disk = || {
            let mut app = headless();
            app.world_mut().resource_mut::<SunBake>().using_the_disk(true);
            // Nobody else bakes under this sun, so nothing but this test's bake is on disk for it.
            *app.world_mut().resource_mut::<SunPosition>() = SunPosition { azimuth: 123.25, altitude: 31.5 };
            app
        };
        let mut first = with_disk();
        enter(&mut first, AppMode::Play);
        let hash = first.world().resource::<SunBake>().bake.baked().expect("the round was baked");
        let started = std::time::Instant::now();
        while bake_cache::read::<Vec<CachedRoom>>(CACHE_FOLDER, hash).is_none() {
            assert!(started.elapsed().as_secs() < 10, "the bake was never written");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let mut second = with_disk();
        second.world_mut().write_message(CalculateRoomGeometry);
        second.update();
        second.update();
        let status = second.world().resource::<BakeProgress>().get(BakeKind::Sunlight).cloned().unwrap();
        assert_eq!(status.state, BakeState::UpToDate, "the light was not taken from the cache");
        assert!(!second.world().resource::<SunBake>().is_baking());
        assert_eq!(light(&second), light(&first));
    }

    /// A round in halfbright bakes nothing and lights no slot, and leaving it puts back what was
    /// baked before, without baking again.
    #[test]
    fn halfbright_skips_the_bake_and_keeps_the_light_for_later() {
        let mut app = headless();
        app.world_mut().resource_mut::<SunBake>().set_mode(LightMode::Halfbright);
        enter(&mut app, AppMode::Play);
        app.update();
        assert!(lightmaps(&app).is_empty(), "a round in halfbright was baked");
        assert_eq!(lit_slots(&mut app), 0);
        let status = app.world().resource::<BakeProgress>().get(BakeKind::Sunlight).cloned().unwrap();
        assert_eq!(status.state, BakeState::Skipped);

        enter(&mut app, AppMode::Editor);
        app.world_mut().resource_mut::<SunBake>().set_mode(LightMode::Sunlight);
        enter(&mut app, AppMode::Play);
        app.update();
        let first = lightmaps(&app);
        assert_eq!(first.len(), 1, "the round out of halfbright started unlit");

        enter(&mut app, AppMode::Editor);
        app.world_mut().resource_mut::<SunBake>().set_mode(LightMode::Halfbright);
        app.update();
        app.update();
        assert_eq!(lit_slots(&mut app), 0, "a slot kept its lightmap in halfbright");
        app.world_mut().resource_mut::<SunBake>().set_mode(LightMode::Sunlight);
        app.update();
        app.update();
        assert!(lit_slots(&mut app) > 0, "the baked light did not come back");
        assert_eq!(lightmaps(&app), first, "leaving halfbright baked again");
    }

    /// Moving between the two flat modes bakes nothing, and going back puts the kept light back.
    #[test]
    fn fullbright_and_halfbright_both_skip_the_bake() {
        let mut app = headless();
        enter(&mut app, AppMode::Play);
        app.update();
        let first = lightmaps(&app);
        assert_eq!(first.len(), 1);

        enter(&mut app, AppMode::Editor);
        for mode in [LightMode::Fullbright, LightMode::Halfbright] {
            app.world_mut().resource_mut::<SunBake>().set_mode(mode);
            app.update();
            app.update();
            assert_eq!(lit_slots(&mut app), 0, "a slot kept its lightmap in {mode:?}");
            assert!(!app.world().resource::<SunBake>().is_baking(), "{mode:?} started a bake");
            let status = app.world().resource::<BakeProgress>().get(BakeKind::Sunlight).cloned().unwrap();
            assert_eq!(status.state, BakeState::Skipped);
        }
        app.world_mut().resource_mut::<SunBake>().set_mode(LightMode::Sunlight);
        app.update();
        app.update();
        assert!(lit_slots(&mut app) > 0, "the baked light did not come back");
        assert_eq!(lightmaps(&app), first, "leaving the flat modes baked again");
    }

    #[test]
    fn flat_ambients_are_the_sun_or_half_of_it_and_never_darker_than_the_map() {
        let mut state = SunBake::default();
        let brightness = Brightness::default();
        let night = Brightness { sun: 0.0, ..brightness };
        assert_eq!(state.ambient(&brightness), brightness.ambient);
        state.set_mode(LightMode::Halfbright);
        assert_eq!(state.ambient(&brightness), brightness.sun * 0.5);
        assert_eq!(state.ambient(&night), night.ambient, "a map with no sun went dark");
        state.set_mode(LightMode::Fullbright);
        assert!(state.skips_the_bake());
        assert_eq!(state.ambient(&brightness), brightness.sun);
        assert_eq!(state.ambient(&night), night.ambient, "a map with no sun went dark");
    }

    /// With auto-bake off, an edit made in halfbright leaves the light stale once it is off.
    #[test]
    fn leaving_halfbright_finds_the_light_stale() {
        let mut app = headless();
        enter(&mut app, AppMode::Play);
        enter(&mut app, AppMode::Editor);
        app.world_mut().resource_mut::<SunBake>().set_mode(LightMode::Halfbright);
        app.update();
        app.world_mut().resource_mut::<SunPosition>().altitude = 20.0;
        app.update();
        app.world_mut().resource_mut::<SunBake>().set_mode(LightMode::Sunlight);
        for _ in 0..2 {
            app.update();
        }
        let status = app.world().resource::<BakeProgress>().get(BakeKind::Sunlight).cloned().unwrap();
        assert_eq!(status.state, BakeState::Stale, "the light baked before halfbright reads as up to date");
    }

    #[test]
    fn clearing_forgets_the_light() {
        let mut app = headless();
        enter(&mut app, AppMode::Play);
        enter(&mut app, AppMode::Editor);
        app.world_mut().write_message(ClearSunlight);
        app.update();
        app.update();
        assert!(lightmaps(&app).is_empty());
        assert_eq!(lit_slots(&mut app), 0);
    }
}
