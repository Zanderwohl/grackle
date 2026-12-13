//! The BSP bake: the map's air divided into convex cells, and which cells see which
//! ([`map_cells`]), so a view draws only the walls some line from its cell reaches
//! ([`crate::game::cell_culling`]). See documentation/cell-culling.md.
//!
//! It is keyed by a hash of the volumes alone, so painting a wall does not stale it. Moving one
//! corner can open a sight line across the map, so the whole map is baked each time. A round never
//! waits for it.
//!
//! Every bake is kept at `cache/cells/{hash}.bin` ([`bake_cache`]). After changing how cells are
//! made, bump [`FORMAT`].

use std::hash::{Hash, Hasher};
use std::time::Duration;

use bevy::ecs::system::SystemParam;
use bevy::platform::time::Instant;
use bevy::prelude::*;
use map_cells::{Cells, Search, Wall};

use crate::common::stable_hash::Fnv;
use crate::common::world_surface::{self, Fill, Volume};
use crate::get;
use crate::tool::bake_cache;
use crate::tool::bake_job::{self, BackgroundBake, BakeJob, BakeKind, BakeProgress};
use crate::tool::room::{Block, MapVolumes, Room, VolumeOrder};

const FORMAT: u32 = 1;

pub const CACHE_FOLDER: &str = "cells";

/// Per step, since one opening of a small map takes less time than reporting a step.
const OPENINGS_PER_STEP: usize = 4;

#[derive(Resource)]
pub struct CellBake {
    /// With the hash of the volumes they were baked from, which may no longer be `current`.
    cells: Option<(u64, Cells)>,
    bake: BackgroundBake<Job>,
    /// The volumes' hash as they stand.
    current: Option<u64>,
    /// The last hash looked for on disk, so a miss is not looked for again every frame.
    looked_up: Option<u64>,
    /// Off in tests, which would otherwise read each other's bakes back.
    use_disk: bool,
    generation: u64,
}

impl Default for CellBake {
    fn default() -> Self {
        Self { cells: None, bake: BackgroundBake::new(true), current: None, looked_up: None, use_disk: true, generation: 0 }
    }
}

impl CellBake {
    /// `None` unless they are of the map as it stands.
    pub fn cells(&self) -> Option<&Cells> {
        self.cells.as_ref().filter(|(hash, _)| self.current == Some(*hash)).map(|(_, cells)| cells)
    }

    /// Bumped whenever other cells land or they are cleared.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn baked_hash(&self) -> Option<u64> {
        self.bake.baked()
    }

    /// For when a server's bake was put on disk after this one looked.
    pub fn look_on_disk_again(&mut self) {
        self.looked_up = None;
    }

    pub fn auto(&self) -> bool {
        self.bake.auto()
    }

    pub fn set_auto(&mut self, auto: bool) {
        self.bake.set_auto(auto);
    }

    fn land(&mut self, hash: u64, cells: Cells) {
        self.cells = Some((hash, cells));
        self.generation += 1;
    }

    fn take_from_cache(&mut self, hash: u64) {
        if !self.use_disk || self.bake.baked() == Some(hash) || self.looked_up == Some(hash) {
            return;
        }
        self.looked_up = Some(hash);
        let Some(cells) = bake_cache::read::<Cells>(CACHE_FOLDER, hash) else { return };
        // It may have come from a server.
        if !cells.is_sound() {
            return warn!("Ignoring cached cells {hash:016x}: the tree leads nowhere");
        }
        info!("Read {} cell(s) from the cache", cells.count());
        self.bake.adopt(hash);
        self.land(hash, cells);
    }

    #[cfg(test)]
    pub fn standing_for_tests(volumes: &[Volume]) -> Self {
        let hash = hash_of(volumes);
        Self { current: Some(hash), cells: Some((hash, bake_now(volumes))), use_disk: false, generation: 1, ..default() }
    }

    #[cfg(test)]
    pub fn standing_again_for_tests(volumes: &[Volume]) -> Self {
        Self { generation: 2, ..Self::standing_for_tests(volumes) }
    }
}

#[derive(Message)]
pub struct BakeCells;

#[derive(Message)]
pub struct ClearCells;

/// The Bakes panel's switch and buttons.
#[derive(SystemParam)]
pub struct CellPanel<'w> {
    bake: ResMut<'w, CellBake>,
    ask: MessageWriter<'w, BakeCells>,
    clear: MessageWriter<'w, ClearCells>,
}

impl CellPanel<'_> {
    pub fn auto(&self) -> bool {
        self.bake.auto()
    }

    pub fn apply(&mut self, auto: bool, bake: bool, clear: bool) {
        if auto != self.bake.auto() {
            self.bake.bake.set_auto(auto);
        }
        if bake {
            self.ask.write(BakeCells);
        }
        if clear {
            self.clear.write(ClearCells);
        }
    }
}

fn hash_of(volumes: &[Volume]) -> u64 {
    let mut hasher = Fnv::default();
    FORMAT.hash(&mut hasher);
    let mut number = |value: f32| (value + 0.0).to_bits().hash(&mut hasher);
    for volume in volumes {
        let shape = &volume.shape;
        number(match volume.fill {
            Fill::Air => 1.0,
            Fill::Solid => 2.0,
        });
        number(shape.floor);
        number(shape.ceiling);
        number(shape.holes().len() as f32);
        for outline in std::iter::once(shape.footprint()).chain(shape.holes().iter().map(Vec::as_slice)) {
            number(outline.len() as f32);
            outline.iter().for_each(|corner| corner.to_array().into_iter().for_each(&mut number));
        }
    }
    hasher.finish()
}

/// One step per volume for its share of the walls, one for the tree, then a few openings a step.
struct Job {
    volumes: Vec<Volume>,
    cut: usize,
    walls: Vec<Wall>,
    search: Option<Search>,
    /// Leaves out a wasm bake's waits between chunks.
    busy: Duration,
}

impl Job {
    fn new(volumes: Vec<Volume>) -> Self {
        Self { volumes, cut: 0, walls: Vec::new(), search: None, busy: Duration::ZERO }
    }

    fn do_step(&mut self) {
        if let Some(search) = &mut self.search {
            for opening in search.take(OPENINGS_PER_STEP) {
                let found = search.search(opening);
                search.land(found);
            }
        } else if self.cut < self.volumes.len() {
            let share = world_surface::share(&self.volumes, self.cut);
            self.walls.extend(share.into_iter().map(|face| Wall { corners: face.vertices, normal: face.plane.normal }));
            self.cut += 1;
        } else {
            let volumes = &self.volumes;
            let tree = map_cells::tree::build(&std::mem::take(&mut self.walls), &|point| world_surface::is_air(volumes, point));
            self.search = Some(Search::new(tree));
        }
    }
}

impl BakeJob for Job {
    type Output = Cells;

    fn progress(&self) -> (usize, usize) {
        let (finished, openings) = self.search.as_ref().map_or((0, 0), |search| (search.finished(), search.portals()));
        (self.cut + usize::from(self.search.is_some()) + finished, self.volumes.len() + 1 + openings)
    }

    fn doing(&self) -> String {
        match &self.search {
            Some(search) => get!("bakes.doing.openings", "done", search.finished(), "openings", search.portals()),
            None => get!("bakes.doing.surface"),
        }
    }

    fn step(&mut self) {
        let started = Instant::now();
        self.do_step();
        self.busy += started.elapsed();
    }

    fn finish(self) -> Cells {
        let search = self.search.expect("finished only once every opening is searched");
        info!("Baked {} cell(s) and {} opening(s) in {:.0} ms", search.cells(), search.portals() / 2, self.busy.as_secs_f32() * 1000.0);
        if search.gave_up > 0 {
            warn!("Too much is open round {} opening(s) to work out what they hide, so they hide little", search.gave_up);
        }
        search.finish()
    }
}

#[cfg(test)]
pub fn bake_now(volumes: &[Volume]) -> Cells {
    let mut job = Job::new(volumes.to_vec());
    while !job.is_done() {
        job.step();
    }
    job.finish()
}

#[allow(clippy::type_complexity)]
fn auto_bake_cells(
    mut requests: MessageReader<BakeCells>,
    mut clears: MessageReader<ClearCells>,
    mut state: ResMut<CellBake>,
    volumes: MapVolumes,
    time: Res<Time<Real>>,
    changed: Query<(), Or<(Changed<Room>, Changed<Block>, Changed<VolumeOrder>)>>,
    (mut rooms, mut blocks, mut orders): (RemovedComponents<Room>, RemovedComponents<Block>, RemovedComponents<VolumeOrder>),
) {
    let state = &mut *state;
    if clears.read().count() > 0 {
        state.cells = None;
        state.generation += 1;
        state.bake.forget();
        info!("Cleared the cells");
    }
    if requests.read().count() > 0 {
        state.bake.ask();
    }
    let removed = rooms.read().count() + blocks.read().count() + orders.read().count() > 0;
    if removed || !changed.is_empty() || state.current.is_none() {
        state.current = Some(hash_of(&volumes.volumes()));
    }
    if let Some(cells) = state.bake.poll() {
        let hash = state.bake.baked().unwrap_or_default();
        if state.use_disk {
            bake_cache::write(CACHE_FOLDER, hash, cells.clone());
        }
        state.land(hash, cells);
    }
    let Some(hash) = state.current else { return };
    // A clear leaves `looked_up` as it was, so the cleared bake is not read straight back.
    state.take_from_cache(hash);
    state.bake.update(hash, true, time.elapsed_secs(), || Job::new(volumes.volumes()));
}

fn report_cells(state: Res<CellBake>, mut progress: ResMut<BakeProgress>) {
    bake_job::report(&mut progress, BakeKind::Cells, state.bake.status());
}

pub struct CellBakePlugin;

impl Plugin for CellBakePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CellBake>()
            .init_resource::<BakeProgress>()
            .add_message::<BakeCells>()
            .add_message::<ClearCells>()
            // Ungated, as the room bake is: the map can change during a round.
            .add_systems(Update, (auto_bake_cells, report_cells).chain());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::bake_job::BakeState;

    fn shipped(name: &str) -> Vec<Volume> {
        let path = std::path::PathBuf::from(format!("assets/default/blueprints/{name}.gmb"));
        let mut timeline = crate::editor::save::load(&path).unwrap().timeline;
        timeline.resolve_all();
        timeline
            .active_features()
            .flat_map(|(_, feature)| std::iter::once(feature.object()).chain(feature.object().standing_copies().into_iter().map(|copy| copy.object)))
            .flat_map(|object| object.volumes())
            .collect()
    }

    /// Breaks if a wall some eye sees would not be drawn for it.
    #[test]
    fn every_wall_seen_in_a_shipped_map_is_in_a_cell_its_eye_sees() {
        use rand::{rngs::StdRng, Rng, SeedableRng};
        for name in ["arena", "cloister", "waterworks", "showcase"] {
            let volumes = shipped(name);
            let cells = bake_now(&volumes);
            let faces = world_surface::of_volumes(&volumes);
            let (min, max) = crate::common::decal::bounds_of(&faces).unwrap();
            let mut rng = StdRng::seed_from_u64(7);
            let (mut looks, mut hidden) = (0, 0);
            while looks < 1500 {
                let eye = Vec3::from_array(std::array::from_fn(|axis| rng.random_range(min[axis]..max[axis])));
                if !world_surface::is_air(&volumes, eye) {
                    continue;
                }
                looks += 1;
                let from = cells.at(eye).unwrap_or_else(|| panic!("{name}: {eye} is air and in no cell"));
                let toward = Dir3::new(Vec3::from_array(std::array::from_fn(|_| rng.random_range(-1.0f32..1.0)))).unwrap();
                let ray = Ray3d::new(eye, toward);
                let seen = faces
                    .iter()
                    .filter_map(|face| world_surface::ray_from_inside([face], &ray).map(|(distance, _)| (distance, face)))
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, face)| face)
                    .expect("the map is closed");
                let seers = cells.seeing(&cells.on_wall(&seen.vertices, seen.plane.normal));
                assert!(seers.contains(from), "{name}: the wall {:?} is seen from {eye}, whose cell does not draw it", seen.vertices);
                let other = &faces[rng.random_range(0..faces.len())];
                hidden += usize::from(!cells.seeing(&cells.on_wall(&other.vertices, other.plane.normal)).contains(from));
            }
            println!("{name}: {} cells, {:.0}% of walls hidden from a point picked at random", cells.count(), hidden as f32 / looks as f32 * 100.0);
            // The arena is one open hall.
            assert!(hidden > if name == "arena" { 0 } else { looks / 5 }, "{name} hides next to nothing");
        }
    }

    /// Breaks if a face that lies in no plane of the tree is missing from a cell that sees it.
    #[test]
    fn every_stair_seen_is_in_a_cell_its_eye_sees() {
        use crate::common::stairs::{StairsShape, StairsStyle};
        use rand::{rngs::StdRng, Rng, SeedableRng};
        let room = |min: [f32; 3], max: [f32; 3]| Volume::air(Room::new(Vec3::from(min), Vec3::from(max)));
        // The flight climbs from one room through a doorway into another, 2 m up.
        let volumes = [room([0.0, 0.0, 0.0], [5.0, 6.0, 5.0]), room([5.0, 0.0, 1.5], [7.0, 5.0, 3.0]), room([7.0, 2.0, 0.0], [12.0, 6.0, 5.0])];
        let flight = StairsShape {
            start: Vec3::new(2.0, 0.0, 1.5),
            end: Vec3::new(7.0, 0.0, 1.5),
            width: Vec3::new(2.0, 0.0, 3.0),
            height: Vec3::new(0.0, 2.0, 0.0),
            style: StairsStyle::default(),
        };
        let cells = bake_now(&volumes);
        let (walls, steps) = (world_surface::of_volumes(&volumes), flight.faces());
        let mut rng = StdRng::seed_from_u64(3);
        let mut seen = 0;
        for _ in 0..20_000 {
            let eye = Vec3::new(rng.random_range(0.0..12.0), rng.random_range(0.0..6.0), rng.random_range(0.0..5.0));
            let step = &steps[rng.random_range(0..steps.len())];
            let mut weights: Vec<f32> = step.vertices.iter().map(|_| rng.random_range(0.0..1.0)).collect();
            let total: f32 = weights.iter().sum();
            weights.iter_mut().for_each(|weight| *weight /= total);
            let on = step.vertices.iter().zip(&weights).map(|(corner, weight)| *corner * *weight).sum::<Vec3>();
            let Ok((toward, away)) = Dir3::new_and_length(on - eye) else { continue };
            let clear = world_surface::ray_from_inside(&walls, &Ray3d::new(eye, toward)).is_some_and(|(distance, _)| distance > away + 0.01);
            if !world_surface::is_air(&volumes, eye) || !clear || step.plane.normal.dot(*toward) >= 0.0 {
                continue;
            }
            seen += 1;
            let from = cells.at(eye).expect("air is in a cell");
            let seers = cells.seeing(&cells.on_wall(&step.vertices, step.plane.normal));
            assert!(seers.contains(from), "{:?} is seen from {eye}", step.vertices);
        }
        assert!(seen > 1000, "only {seen} looks reached a step");
    }

    fn app(auto: bool, use_disk: bool) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, CellBakePlugin));
        let mut state = app.world_mut().resource_mut::<CellBake>();
        state.use_disk = use_disk;
        state.bake.set_auto(auto);
        app
    }

    fn until_baked(app: &mut App) {
        let started = Instant::now();
        while app.world().resource::<CellBake>().cells().is_none() {
            assert!(started.elapsed().as_secs() < 20, "the cells never landed");
            app.update();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn state(app: &App) -> BakeState {
        app.world().resource::<BakeProgress>().get(BakeKind::Cells).unwrap().state
    }

    #[test]
    fn an_edited_map_has_no_cells_until_it_is_baked_again() {
        let mut app = app(false, false);
        let room = app.world_mut().spawn(Room::new(Vec3::ZERO, Vec3::splat(4.0))).id();
        app.update();
        assert_eq!(state(&app), BakeState::Stale, "baked unasked");
        app.world_mut().write_message(BakeCells);
        until_baked(&mut app);
        assert_eq!(app.world().resource::<CellBake>().cells().unwrap().count(), 1);

        app.world_mut().entity_mut(room).insert(Room::new(Vec3::ZERO, Vec3::splat(5.0)));
        app.update();
        assert!(app.world().resource::<CellBake>().cells().is_none(), "the last map's cells stood for this one");
        assert_eq!(state(&app), BakeState::Stale);
    }

    /// Breaks if a map opens without the cells an earlier session baked for it.
    #[test]
    fn a_map_baked_before_takes_its_cells_from_disk() {
        let room = Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 7.25));
        let volumes = [Volume::air(room.clone())];
        bake_cache::store(CACHE_FOLDER, hash_of(&volumes), bake_now(&volumes)).unwrap();
        let mut app = app(false, true);
        app.world_mut().spawn(room);
        app.update();
        assert!(app.world().resource::<CellBake>().cells().is_some());
        assert_eq!(state(&app), BakeState::UpToDate);
    }
}
