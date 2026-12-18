//! The third and fourth bakes: the nav graph ([`crate::game::nav`]) with its knockback and pickup
//! fields, then its sightlines ([`crate::game::nav_field::SightBake`]), each in the background and
//! kept until a new one replaces it. Sightlines are a bake of their own because they are most of
//! the time, and a round waits only for the first. See documentation/bots.md.
//!
//! Built from the map's volumes rather than from the collision world standing now: entering Play
//! puts rooms past the rollback bar in before the collision world is rebuilt, and the bake for the
//! round runs between the two.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::common::app_mode::AppMode;
use crate::common::match_phase::MatchPhase;
use crate::common::movement_rules::MovementRules;
use crate::common::round_settings::RoundSettings;
use crate::common::stairs::{Stairs, StairsShape};
use crate::common::trigger::TriggerVolume;
use crate::common::world_surface::{Face, Volume};
use crate::common::weapon::WeaponCatalog;
use crate::editor::prop::{PropMarker, PropModel};
use crate::editor::spawn_point::SpawnPointMarker;
use crate::editor::weapon_pickup::WeaponPickupSpec;
use crate::game::world_prop::{self, GivesWeapon, WorldProp};
use crate::game::collision::CollisionWorld;
use crate::common::weapon::WeaponAction;
use crate::game::nav::{self, Cell, CellId, Launcher, Leaping, Link, NavGraph, Reach};
use crate::game::nav_field::{FieldBake, Pickup, Sight, SightBake};
use crate::game::nav_rating::MapStatistics;
use crate::game::player::running_speed;
use crate::get;
use crate::game::collision::PropShape;
use crate::common::net::NetRole;
use crate::tool::bake_job::{self, BackgroundBake, BakeJob, BakeKind, BakeProgress, BakeStatus};
use crate::tool::bakes::BakeSystems;
use crate::tool::nav_cache;
use crate::tool::room::{Block, MapVolumes, Room, VolumeOrder};

/// Thousandths of the bar for the surface, the floors, the walks, the leaps, the pruning and
/// the fields, from how long each takes on Halls.
const STAGE_SHARES: [usize; 6] = [5, 5, 30, 720, 5, 235];

/// Cells linked per item, so progress moves while the links, the bulk of the work, are found.
/// Walks and leaps are separate passes of batches, since a leap is kept only if walking is slower.
const LINK_BATCH: usize = 256;

/// Seconds the map must go unchanged before a snapshot is taken, so a drag does not clone and
/// hash every volume each frame. A host also waits for replicated props on request.
const STILL_SECONDS: f32 = 0.25;

/// What a placed pickup is, compared each frame without building its label.
#[derive(PartialEq)]
enum PickupKey {
    Weapon(crate::common::weapon::WeaponId, Vec3),
    Prop(String, Vec3),
}

#[derive(Resource)]
pub struct NavBake {
    graph: NavGraph,
    /// Bumped whenever `graph` or its fields change, for what draws it.
    generation: u64,
    /// Bumped whenever `graph` is replaced: what the sightlines are a bake of.
    built: u64,
    /// What `graph` was built from, for the sightlines to be cast against.
    built_from: Surface,
    /// The snapshot hash `graph` is a bake of, which names its cache file.
    built_hash: Option<u64>,
    /// The last hash looked for in the cache, so a miss is not read again every frame.
    looked_up: Option<u64>,
    /// What the map was when last looked at; taken again only on a change.
    snapshot: Option<Snapshot>,
    /// When the map last changed, while `snapshot` is behind it.
    dirty_since: Option<f32>,
    /// When the map last changed before `snapshot` was taken, which the bake's wait counts from.
    changed_at: Option<f32>,
    /// The props and pickups last seen, which are compared rather than change-detected.
    seen_props: (Vec<PropShape>, Vec<PropShape>),
    seen_pickups: Vec<PickupKey>,
    bake: BackgroundBake<Job>,
    sight: BackgroundBake<SightJob>,
    /// Of `graph`, kept rather than worked out each frame the panel is up.
    statistics: MapStatistics,
    /// Every cell's links counted, for the same reason.
    link_count: usize,
    /// Cache writes still running, and how many have finished, so the host's window tells its
    /// server to read the cache only once the file is there.
    #[cfg(not(target_arch = "wasm32"))]
    writing: Vec<bevy::tasks::Task<()>>,
    written: u64,
}

impl Default for NavBake {
    fn default() -> Self {
        Self {
            graph: NavGraph::default(),
            generation: 0,
            built: 0,
            built_from: Surface::default(),
            built_hash: None,
            looked_up: None,
            snapshot: None,
            dirty_since: None,
            changed_at: None,
            seen_props: (Vec::new(), Vec::new()),
            seen_pickups: Vec::new(),
            // Off: several seconds on Halls in a debug build, too much to redo on every still moment.
            bake: BackgroundBake::new(false),
            // On: it follows the graph rather than the map.
            sight: BackgroundBake::new(true),
            statistics: MapStatistics::default(),
            link_count: 0,
            #[cfg(not(target_arch = "wasm32"))]
            writing: Vec::new(),
            written: 0,
        }
    }
}

impl NavBake {
    pub fn graph(&self) -> &NavGraph {
        &self.graph
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn statistics(&self) -> &MapStatistics {
        &self.statistics
    }

    pub fn link_count(&self) -> usize {
        self.link_count
    }

    /// Cache writes finished so far; a change means `cache/nav/` holds something new.
    pub fn written(&self) -> u64 {
        self.written
    }

    fn write_to_cache(&mut self, hash: u64) {
        #[cfg(not(target_arch = "wasm32"))]
        self.writing.push(nav_cache::write_task(hash, self.graph.clone()));
        #[cfg(target_arch = "wasm32")]
        let _ = hash;
    }

    fn count_writes(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.writing.retain_mut(|task| {
            let done = bevy::tasks::futures::check_ready(task).is_some();
            if done {
                self.written += 1;
            }
            !done
        });
    }

    /// Holding `graph`, as if it had just been baked.
    #[cfg(test)]
    pub(crate) fn holding(graph: NavGraph) -> Self {
        let mut bake = NavBake::default();
        bake.replace(None, (graph, Surface::default()));
        bake
    }

    fn replace(&mut self, hash: Option<u64>, (graph, surface): (NavGraph, Surface)) {
        self.graph = graph;
        self.built_from = surface;
        self.built_hash = hash;
        self.generation += 1;
        self.built += 1;
        self.statistics = MapStatistics::of(&self.graph);
        self.link_count = (0..self.graph.cells().len() as u32).map(|id| self.graph.links(id).len()).sum();
    }

    /// A bake that just landed, which is also written to the cache.
    fn landed(&mut self, hash: Option<u64>, built: (NavGraph, Surface)) {
        self.replace(hash, built);
        if let Some(hash) = hash {
            self.write_to_cache(hash);
        }
    }

    /// Takes the graph of `snapshot` from the cache, sightlines and all if they were written.
    /// Looked for once per hash.
    fn take_from_cache(&mut self, snapshot: &Snapshot) -> bool {
        if self.bake.baked() == Some(snapshot.hash) || self.looked_up == Some(snapshot.hash) {
            return false;
        }
        self.looked_up = Some(snapshot.hash);
        let Some(graph) = nav_cache::read(snapshot.hash) else { return false };
        let sighted = graph.fields().has_sight();
        info!("Read the nav graph from the cache: {} cell(s){}", graph.cells().len(), if sighted { ", with sightlines" } else { "" });
        self.replace(Some(snapshot.hash), (graph, snapshot.surface()));
        self.bake.adopt(snapshot.hash);
        if sighted {
            self.sight.adopt(self.built);
        }
        true
    }

    /// The server app's only way to a graph. Reads every time it is asked, unless this graph with
    /// sightlines is already loaded.
    fn read_from_cache(&mut self, snapshot: &Snapshot) -> bool {
        if self.built_hash == Some(snapshot.hash) && self.graph.fields().has_sight() {
            return true;
        }
        let Some(graph) = nav_cache::read(snapshot.hash) else { return false };
        let sighted = graph.fields().has_sight();
        info!("Read the host's nav graph from the cache: {} cell(s){}", graph.cells().len(), if sighted { ", with sightlines" } else { "" });
        self.replace(Some(snapshot.hash), (graph, snapshot.surface()));
        self.bake.adopt(snapshot.hash);
        if sighted {
            self.sight.adopt(self.built);
        }
        true
    }

    /// Dropped if the graph was replaced while the sightlines were cast.
    fn add_sight(&mut self, (of, sight): (u64, Sight)) {
        if of != self.built {
            return;
        }
        let mut fields = self.graph.fields().clone();
        fields.add_sight(sight);
        self.graph.set_fields(fields);
        self.generation += 1;
        self.statistics = MapStatistics::of(&self.graph);
        if let Some(hash) = self.built_hash {
            self.write_to_cache(hash);
        }
    }

    pub fn auto(&self) -> bool {
        self.bake.auto()
    }

    pub fn set_auto(&mut self, auto: bool) {
        self.bake.set_auto(auto);
    }

    pub fn is_baking(&self) -> bool {
        self.bake.is_baking() || self.sight.is_baking()
    }
}

/// A request to bake now, whatever auto-bake is doing.
#[derive(Message)]
pub struct BakeNav;

/// A request to forget the graph.
#[derive(Message)]
pub struct ClearNav;

/// What the graph's collision world is built from.
#[derive(Clone, Default)]
struct Surface {
    volumes: Vec<Volume>,
    stairs: Vec<StairsShape>,
}

impl Surface {
    /// The collision world, and the faces floor is sampled from.
    fn world(&self) -> (CollisionWorld, Vec<Face>) {
        let mut world = CollisionWorld::default();
        let faces = world.rebuild_map(&self.volumes, &self.stairs);
        (world, faces)
    }
}

/// Everything the graph is built from.
#[derive(Clone)]
struct Snapshot {
    volumes: Vec<Volume>,
    stairs: Vec<StairsShape>,
    props: Vec<PropShape>,
    /// What stops shots, which sightlines are traced against.
    shots: Vec<PropShape>,
    triggers: Vec<TriggerVolume>,
    spawns: Vec<Vec3>,
    pickups: Vec<Pickup>,
    /// The weapon rocket jumps are baked for, if the catalog has one.
    launcher: Option<Launcher>,
    rules: MovementRules,
    hash: u64,
}

impl Snapshot {
    fn job(&self) -> Job {
        Job {
            snapshot: self.clone(),
            world: None,
            faces: Vec::new(),
            cells: None,
            found: None,
            on_foot: Vec::new(),
            links: Vec::new(),
            leaps: Vec::new(),
            graph: None,
            fields: None,
            fielded: false,
        }
    }

    fn surface(&self) -> Surface {
        Surface { volumes: self.volumes.clone(), stairs: self.stairs.clone() }
    }

    fn reaches(&self) -> Vec<Reach> {
        self.pickups.iter().map(|pickup| pickup.reach).collect()
    }
}

#[derive(SystemParam)]
struct NavInputs<'w, 's> {
    volumes: MapVolumes<'w, 's>,
    collision: Res<'w, CollisionWorld>,
    rules: Res<'w, MovementRules>,
    triggers: Query<'w, 's, &'static TriggerVolume>,
    stairs: Query<'w, 's, &'static Stairs>,
    spawns: Query<'w, 's, &'static Transform, With<SpawnPointMarker>>,
    edited: Query<'w, 's, (), Or<(Changed<Room>, Changed<Block>, Changed<VolumeOrder>, Changed<TriggerVolume>, Changed<Stairs>)>>,
    moved_spawns: Query<'w, 's, (), (With<SpawnPointMarker>, Changed<Transform>)>,
    removed_rooms: RemovedComponents<'w, 's, Room>,
    removed_blocks: RemovedComponents<'w, 's, Block>,
    removed_triggers: RemovedComponents<'w, 's, TriggerVolume>,
    removed_stairs: RemovedComponents<'w, 's, Stairs>,
    removed_spawns: RemovedComponents<'w, 's, SpawnPointMarker>,
    weapon_pickups: Query<'w, 's, (&'static Transform, &'static WeaponPickupSpec)>,
    placed_props: Query<'w, 's, &'static PropModel, With<PropMarker>>,
    instances: Query<'w, 's, (), (With<WorldProp>, Without<GivesWeapon>)>,
    prop_pickups: Query<'w, 's, &'static WorldProp, (With<world_prop::Pickup>, Without<GivesWeapon>)>,
    catalog: Option<Res<'w, WeaponCatalog>>,
}

impl NavInputs<'_, '_> {
    /// Drains the removals either way, or one seen on a frame with a change is seen again next frame.
    fn changed_since_last_frame(&mut self) -> bool {
        let removed = self.removed_rooms.read().count()
            + self.removed_blocks.read().count()
            + self.removed_triggers.read().count()
            + self.removed_stairs.read().count()
            + self.removed_spawns.read().count();
        removed > 0
            || !self.edited.is_empty()
            || !self.moved_spawns.is_empty()
            || self.rules.is_changed()
            || self.catalog.as_ref().is_some_and(|catalog| catalog.is_changed())
    }

    fn pickups_match(&self, seen: &[PickupKey]) -> bool {
        let mut seen = seen.iter();
        for (placed, spec) in &self.weapon_pickups {
            match seen.next() {
                Some(PickupKey::Weapon(weapon, at)) if *weapon == spec.weapon && *at == placed.translation => {}
                _ => return false,
            }
        }
        for prop in &self.prop_pickups {
            match seen.next() {
                Some(PickupKey::Prop(model, at)) if *model == prop.model && *at == prop.at => {}
                _ => return false,
            }
        }
        seen.next().is_none()
    }

    fn pickup_keys(&self) -> Vec<PickupKey> {
        self.weapon_pickups
            .iter()
            .map(|(placed, spec)| PickupKey::Weapon(spec.weapon, placed.translation))
            .chain(self.prop_pickups.iter().map(|prop| PickupKey::Prop(prop.model.clone(), prop.at)))
            .collect()
    }

    /// Compared rather than change-detected, like props: placed pickups are stood up again by
    /// systems that do not mark them.
    fn pickups(&self) -> Vec<Pickup> {
        let weapon = |spec: &WeaponPickupSpec| {
            let weapon = self.catalog.as_ref().and_then(|catalog| catalog.get(spec.weapon));
            weapon.map_or_else(|| format!("{:?}", spec.weapon), |weapon| get!(&weapon.name_key))
        };
        let mut pickups: Vec<Pickup> = self
            .weapon_pickups
            .iter()
            .map(|(placed, spec)| Pickup::weapon(weapon(spec), placed.translation).giving(spec.weapon))
            .chain(self.prop_pickups.iter().map(|prop| Pickup::prop(prop.model.clone(), prop.at)))
            .collect();
        pickups.sort_by(|a, b| a.label.cmp(&b.label).then(a.feet.to_array().partial_cmp(&b.feet.to_array()).unwrap_or(std::cmp::Ordering::Equal)));
        pickups
    }

    fn snapshot(&self) -> Snapshot {
        let volumes = self.volumes.volumes();
        let mut stairs: Vec<StairsShape> = self.stairs.iter().map(|flight| flight.0).collect();
        // Query order follows archetypes; the hash must not.
        stairs.sort_by_cached_key(|flight| format!("{flight:?}"));
        // Props are rebuilt without change detection, so they are compared instead.
        let props = self.collision.props().to_vec();
        let shots = self.collision.shots().to_vec();
        let triggers: Vec<TriggerVolume> = self.triggers.iter().copied().collect();
        let mut spawns: Vec<Vec3> = self.spawns.iter().map(|placed| placed.translation).collect();
        spawns.sort_by(|a, b| a.to_array().partial_cmp(&b.to_array()).unwrap_or(std::cmp::Ordering::Equal));
        let rules = *self.rules;
        let pickups = self.pickups();
        let launcher = self.launcher();
        // Debug writes an `f32` as its shortest exact decimal, so equal inputs hash equal.
        let hash = nav_cache::stable_hash(&format!("{volumes:?}{stairs:?}{props:?}{shots:?}{triggers:?}{spawns:?}{pickups:?}{launcher:?}{rules:?}"));
        Snapshot { volumes, stairs, props, shots, triggers, spawns, pickups, launcher, rules, hash }
    }

    fn launcher(&self) -> Option<Launcher> {
        launcher_in(self.catalog.as_ref()?)
    }
}

/// The flat-flying, splashing rocket that throws a body hardest, which is the one a rocket jump is
/// worth baking for.
fn launcher_in(catalog: &WeaponCatalog) -> Option<Launcher> {
    catalog
        .weapons()
        .iter()
        .filter_map(|weapon| match weapon.primary.action {
            WeaponAction::Projectile(rocket) if rocket.gravity_factor.get() == 0.0 && rocket.explosion_radius.get() > 0.0 && rocket.base_damage() > 0 => {
                Some(Launcher { weapon: weapon.id, rocket })
            }
            _ => None,
        })
        .max_by_key(|launcher| launcher.rocket.base_damage())
}

/// Items: the surface, the cells, a batch of walks and then of leaps per [`LINK_BATCH`] cells,
/// pruning to what a spawn can reach, then the fields' batches. Until the cells are found their number is not known, so one batch is
/// assumed and `scheduled` grows once.
struct Job {
    snapshot: Snapshot,
    world: Option<CollisionWorld>,
    faces: Vec<Face>,
    cells: Option<(Vec<Cell>, std::collections::HashMap<IVec2, Vec<CellId>>)>,
    /// How many cells were found, kept once they are handed to the graph.
    found: Option<usize>,
    /// Per pickup, whether some cell takes it standing.
    on_foot: Vec<bool>,
    links: Vec<Vec<Link>>,
    leaps: Vec<Vec<Link>>,
    graph: Option<NavGraph>,
    fields: Option<FieldBake>,
    /// Every field batch is done; only [`FieldBake::finish`] is left.
    fielded: bool,
}

impl BakeJob for Job {
    type Output = (NavGraph, Surface);

    /// In thousandths, each stage a fixed share filled by its own fraction: how much a stage
    /// has to do is only known once it starts, and counting items let the total grow under a
    /// bar already part full, which ran it back.
    fn progress(&self) -> (usize, usize) {
        let part = |(done, of): (usize, usize)| if of == 0 { 1.0 } else { (done as f32 / of as f32).min(1.0) };
        let whole = |done: bool| if done { 1.0 } else { 0.0 };
        let cells = self.found.unwrap_or(0);
        let linked = self.graph.is_some();
        let stages = [
            (STAGE_SHARES[0], whole(self.world.is_some())),
            (STAGE_SHARES[1], whole(self.found.is_some())),
            (STAGE_SHARES[2], if linked { 1.0 } else { part((self.links.len(), cells)) * whole(self.found.is_some()) }),
            (STAGE_SHARES[3], if linked { 1.0 } else { part((self.leaps.len(), cells)) * whole(self.found.is_some()) }),
            (STAGE_SHARES[4], whole(linked)),
            (STAGE_SHARES[5], match &self.fields {
                Some(_) if self.fielded => 1.0,
                Some(fields) => part(fields.progress()),
                None => 0.0,
            }),
        ];
        let completed = stages.iter().map(|(share, done)| *share as f32 * done).sum::<f32>().round() as usize;
        (completed, STAGE_SHARES.iter().sum())
    }

    fn doing(&self) -> String {
        match (&self.world, &self.cells) {
            (None, _) => get!("bakes.doing.surface"),
            (Some(_), None) if self.found.is_none() => get!("bakes.doing.floors"),
            (Some(_), Some((cells, _))) if self.links.len() < cells.len() => get!("bakes.doing.links"),
            (Some(_), Some((cells, _))) if self.leaps.len() < cells.len() => get!("bakes.doing.leaps"),
            _ if self.fields.is_none() => get!("bakes.doing.reach"),
            _ if self.fields.as_ref().is_some_and(FieldBake::routing) => get!("bakes.doing.routes"),
            _ => get!("bakes.doing.knockback"),
        }
    }

    fn step(&mut self) {
        if let (Some(graph), Some(world), Some(fields)) = (&self.graph, &self.world, &mut self.fields) {
            let snapshot = &self.snapshot;
            self.fielded = fields.step(world, graph, &snapshot.triggers, &snapshot.rules);
            return;
        }
        let Some(world) = &self.world else {
            let (mut world, faces) = self.snapshot.surface().world();
            self.faces = faces;
            world.set_props(self.snapshot.props.clone(), self.snapshot.shots.clone());
            self.world = Some(world);
            return;
        };
        let Some((cells, columns)) = &self.cells else {
            let cells = nav::floor_cells(world, &self.faces, &self.snapshot.triggers);
            let columns = nav::columns(&cells);
            let reaches = self.snapshot.reaches();
            self.on_foot = Leaping { triggers: &self.snapshot.triggers, reaches: &reaches, launcher: self.snapshot.launcher }.on_foot(&cells);
            self.found = Some(cells.len());
            self.cells = Some((cells, columns));
            return;
        };
        if self.links.len() < cells.len() {
            let speed = running_speed(&self.snapshot.rules);
            let end = (self.links.len() + LINK_BATCH).min(cells.len());
            for id in self.links.len()..end {
                self.links.push(nav::walk_links(world, cells, columns, id as CellId, speed));
            }
            return;
        }
        if self.leaps.len() < cells.len() {
            let end = (self.leaps.len() + LINK_BATCH).min(cells.len());
            let snapshot = &self.snapshot;
            let reaches = snapshot.reaches();
            let leaping = Leaping { triggers: &snapshot.triggers, reaches: &reaches, launcher: snapshot.launcher };
            for id in self.leaps.len()..end {
                self.leaps.push(nav::leap_links(world, cells, columns, &self.links, &leaping, &self.on_foot, &snapshot.rules, id as CellId));
            }
            return;
        }
        let (cells, _) = self.cells.take().expect("found above");
        let mut links = std::mem::take(&mut self.links);
        for (links, leaps) in links.iter_mut().zip(std::mem::take(&mut self.leaps)) {
            links.extend(leaps);
        }
        let graph = NavGraph::reachable(cells, links, &self.snapshot.spawns);
        self.fields = Some(FieldBake::new(&graph, self.snapshot.pickups.clone(), self.snapshot.spawns.clone()));
        self.graph = Some(graph);
    }

    fn finish(self) -> (NavGraph, Surface) {
        let mut graph = self.graph.unwrap_or_default();
        if let Some(fields) = self.fields {
            let fields = fields.finish();
            graph.set_fields(fields);
        }
        info!("Baked the nav graph: {} cell(s)", graph.cells().len());
        (graph, self.snapshot.surface())
    }
}

/// Items: the surface, then the sightlines' batches.
struct SightJob {
    /// Which graph, as [`NavBake::built`] counts them.
    of: u64,
    surface: Surface,
    world: Option<CollisionWorld>,
    graph: NavGraph,
    bake: SightBake,
    /// Only [`SightBake::finish`] is left.
    cast: bool,
}

impl SightJob {
    fn new(of: u64, surface: Surface, graph: NavGraph) -> Self {
        let bake = SightBake::new(&graph);
        SightJob { of, surface, world: None, graph, bake, cast: false }
    }
}

impl BakeJob for SightJob {
    type Output = (u64, Sight);

    fn progress(&self) -> (usize, usize) {
        let (cast, rows) = self.bake.progress();
        let cast = if self.cast { rows } else { cast };
        (usize::from(self.world.is_some()) + cast, 1 + rows)
    }

    fn doing(&self) -> String {
        if self.world.is_none() { get!("bakes.doing.surface") } else { get!("bakes.doing.sight") }
    }

    fn step(&mut self) {
        let Some(world) = &self.world else {
            self.world = Some(self.surface.world().0);
            return;
        };
        self.cast = self.bake.step(world);
    }

    fn finish(self) -> (u64, Sight) {
        (self.of, self.bake.finish(&self.graph))
    }
}

fn auto_bake_nav(
    mut requests: MessageReader<BakeNav>,
    mut clears: MessageReader<ClearNav>,
    mut state: ResMut<NavBake>,
    mut inputs: NavInputs,
    role: Option<Res<NetRole>>,
    time: Res<Time<Real>>,
    (mode, settings, phase): (Option<Res<State<AppMode>>>, Option<Res<RoundSettings>>, Option<Res<State<MatchPhase>>>),
) {
    let state = &mut *state;
    // Nothing in a round without bots reads the graph; it catches up back in the editor.
    let playing = mode.is_some_and(|mode| *mode.get() == AppMode::Play);
    if playing && !RoundSettings::wants_bots(settings.as_deref()) {
        return;
    }
    if clears.read().count() > 0 {
        state.replace(None, (NavGraph::default(), Surface::default()));
        state.bake.forget();
        state.sight.forget();
        info!("Cleared the nav graph");
    }
    if requests.read().count() > 0 {
        state.bake.ask();
    }
    if let Some(built) = state.bake.poll() {
        let hash = state.bake.baked();
        state.landed(hash, built);
    }
    let now = time.elapsed_secs();
    let mut changed = inputs.changed_since_last_frame();
    // A breakable broken in a match is standing again before the next one, so the graph of the
    // map as it started still holds; counted as a change it would rebake mid-match.
    let fought_over = phase.is_some_and(|phase| matches!(phase.get(), MatchPhase::Live | MatchPhase::PostGame));
    if fought_over {
        changed = false;
    } else {
        if state.seen_props.0 != inputs.collision.props() || state.seen_props.1 != inputs.collision.shots() {
            state.seen_props = (inputs.collision.props().to_vec(), inputs.collision.shots().to_vec());
            changed = true;
        }
        if !inputs.pickups_match(&state.seen_pickups) {
            state.seen_pickups = inputs.pickup_keys();
            changed = true;
        }
    }
    // The host gets weapon pickups from the blueprint, but prop pickups
    // arrive with the server's WorldProps. sync_world_props creates one per
    // nonempty model. During play a missing prop may simply be broken.
    let waiting_for_props = !playing
        && state.bake.would_bake()
        && role.is_some_and(|role| role.takes_the_servers_world())
        && inputs.instances.iter().len() < inputs.placed_props.iter().filter(|model| !model.0.is_empty()).count();
    if changed || waiting_for_props {
        state.dirty_since = Some(now);
    }
    let due = state.dirty_since.is_some_and(|since| now - since >= STILL_SECONDS);
    if !waiting_for_props && (state.snapshot.is_none() || (state.dirty_since.is_some() && (due || state.bake.asked()))) {
        state.snapshot = Some(inputs.snapshot());
        state.changed_at = state.dirty_since.take();
    }
    // While the map is moving the snapshot is stale, and a bake of it must not start.
    if state.dirty_since.is_none() {
        let snapshot = state.snapshot.take().expect("taken above");
        state.take_from_cache(&snapshot);
        let snapshot = state.snapshot.insert(snapshot);
        state.bake.update_since(snapshot.hash, true, now, state.changed_at, || snapshot.job());
    }

    if let Some(sight) = state.sight.poll() {
        state.add_sight(sight);
    }
    let NavBake { graph, built, built_from, sight, .. } = state;
    // The graph it reads already waited for the map to settle.
    sight.update_since(*built, true, time.elapsed_secs(), Some(f32::NEG_INFINITY), || SightJob::new(*built, built_from.clone(), graph.clone()));
}

/// Solo, the host's window and a dedicated server bake. A hosted server app reads its window's
/// cache instead, and a client's server runs its bots.
fn bakes_the_graph(role: Option<Res<NetRole>>, own: Option<Res<crate::common::net::Dedicated>>) -> bool {
    own.is_some() || crate::common::net::edits_the_map(role)
}

/// A hosted server app, whose window bakes.
fn reads_the_hosts_graph(role: Option<Res<NetRole>>, own: Option<Res<crate::common::net::Dedicated>>) -> bool {
    own.is_none() && crate::common::net::is_hosting(role)
}

/// A round never starts on a stale graph: bots will walk it.
fn bake_nav_for_the_round(mut state: ResMut<NavBake>, inputs: NavInputs, settings: Option<Res<RoundSettings>>) {
    if !RoundSettings::wants_bots(settings.as_deref()) {
        return;
    }
    let snapshot = inputs.snapshot();
    state.take_from_cache(&snapshot);
    if let Some(built) = state.bake.for_the_round(snapshot.hash, || snapshot.job()) {
        state.landed(Some(snapshot.hash), built);
    }
    state.snapshot = Some(snapshot);
    state.dirty_since = None;
}

/// Round prep kept the host's `Play` back until the window's graph was baked. If the cache write
/// has not finished, [`LookInTheCache`] arrives once it has.
fn read_the_graph_for_the_round(mut state: ResMut<NavBake>, inputs: NavInputs, settings: Option<Res<RoundSettings>>) {
    if !RoundSettings::wants_bots(settings.as_deref()) {
        return;
    }
    let snapshot = inputs.snapshot();
    if !state.read_from_cache(&snapshot) {
        warn!("The nav graph for this round is not in the cache yet; bots wait for the host's window to write it");
    }
}

/// Asks the server app to read the nav cache again: the host's window wrote to it.
#[derive(Message)]
pub struct LookInTheCache;

fn read_the_graph_the_host_baked(
    mut asked: MessageReader<LookInTheCache>,
    mut state: ResMut<NavBake>,
    inputs: NavInputs,
    settings: Option<Res<RoundSettings>>,
) {
    if asked.read().count() == 0 || !RoundSettings::wants_bots(settings.as_deref()) {
        return;
    }
    let snapshot = inputs.snapshot();
    state.read_from_cache(&snapshot);
}

fn report_nav(mut state: ResMut<NavBake>, mut progress: ResMut<BakeProgress>, role: Option<Res<NetRole>>, own: Option<Res<crate::common::net::Dedicated>>) {
    state.count_writes();
    if !bakes_the_graph(role, own) {
        for kind in [BakeKind::Nav, BakeKind::Sight] {
            bake_job::report(&mut progress, kind, BakeStatus { state: bake_job::BakeState::Skipped, ..default() });
        }
        return;
    }
    let mut status = state.bake.status();
    // A change not yet snapshot may or may not be what was baked; say so, so a round asks.
    if state.dirty_since.is_some() && status.state == bake_job::BakeState::UpToDate {
        status.state = if state.bake.would_bake() { bake_job::BakeState::Waiting } else { bake_job::BakeState::Stale };
    }
    bake_job::report(&mut progress, BakeKind::Nav, status);
    bake_job::report(&mut progress, BakeKind::Sight, state.sight.status());
}

/// Only the server's bots walk a graph. One kept from before joining is dropped, so going back to
/// solo bakes the map as it stands then.
fn forget_the_graph_as_a_client(mut state: ResMut<NavBake>) {
    if state.graph.cells().is_empty() && !state.bake.is_baking() && !state.sight.is_baking() {
        return;
    }
    state.replace(None, (NavGraph::default(), Surface::default()));
    state.bake.forget();
    state.sight.forget();
    state.snapshot = None;
    state.dirty_since = None;
    info!("Dropped the nav graph: the server runs the bots");
}

pub struct NavBakePlugin;

impl Plugin for NavBakePlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::net::NetSetsExt::net_sets_in(app, OnEnter(AppMode::Play));
        app.init_resource::<NavBake>()
            .add_message::<BakeNav>()
            .add_message::<ClearNav>()
            .add_message::<LookInTheCache>()
            .add_systems(
                Update,
                (
                    forget_the_graph_as_a_client.run_if(crate::common::net::takes_the_servers_files),
                    auto_bake_nav.run_if(bakes_the_graph),
                    read_the_graph_the_host_baked.run_if(reads_the_hosts_graph),
                    report_nav,
                )
                    .chain(),
            )
            .add_systems(
                OnEnter(AppMode::Play),
                (
                    bake_nav_for_the_round.run_if(bakes_the_graph),
                    read_the_graph_for_the_round.run_if(reads_the_hosts_graph),
                )
                    .in_set(BakeSystems::All),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::GamePlugin;
    use crate::tool::bakes::{BakePlugin, RoomBake};

    fn snapshot_of(volumes: Vec<Volume>) -> Snapshot {
        Snapshot { volumes, stairs: Vec::new(), props: Vec::new(), shots: Vec::new(), triggers: Vec::new(), spawns: Vec::new(), pickups: Vec::new(), launcher: None, rules: MovementRules::default(), hash: 0 }
    }

    /// Breaks if a bar drawn from this job could run backwards or stop short.
    #[test]
    fn progress_only_climbs_and_ends_complete() {
        let mut job = snapshot_of(vec![Volume::air(Room::new(Vec3::ZERO, Vec3::new(20.0, 3.0, 20.0)))]).job();
        let share = |(done, of): (usize, usize)| done as f32 / of as f32;
        let mut last = job.progress();
        let mut steps = 0;
        while !job.is_done() {
            job.step();
            steps += 1;
            let now = job.progress();
            assert_eq!(now.1, last.1, "the total changed under a bar already part full");
            assert!(share(now) >= share(last), "the bar ran back: {last:?} then {now:?}");
            assert!(now.0 <= now.1, "completed passed scheduled: {now:?}");
            last = now;
        }
        assert_eq!(last.0, last.1, "the bake ended short of a full bar");
        assert!(steps > 4, "a 20 m room was linked in one batch");
        assert!(!job.finish().0.cells().is_empty());
    }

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
        app.init_asset::<crate::common::air_lit::LitMaterial>();
        app.add_plugins((GamePlugin, BakePlugin, NavBakePlugin));
        app.world_mut().resource_mut::<RoomBake>().set_auto(false);
        app.world_mut().spawn(Room::new(Vec3::ZERO, Vec3::new(6.0, 3.0, 6.0)));
        app.update();
        app
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn host_waits_for_replicated_pickups_before_starting_a_requested_bake() {
        let mut app = headless();
        app.insert_resource(NetRole::Host { port: 27015 });
        app.world_mut().spawn((PropMarker, PropModel("late_pickup".into()), Transform::from_translation(Vec3::ONE)));
        app.world_mut().spawn((PropMarker, PropModel::default(), Transform::default()));
        app.world_mut().write_message(BakeNav);
        app.update();
        let nav = app.world().resource::<NavBake>();
        assert!(nav.bake.asked() && !nav.bake.is_baking());
        assert_eq!(app.world().resource::<BakeProgress>().get(BakeKind::Nav).unwrap().state, bake_job::BakeState::Waiting);

        // Even a long gap between the blueprint and replication cannot
        // turn an incomplete pickup list into a valid cache key.
        app.world_mut().resource_mut::<NavBake>().dirty_since = Some(-STILL_SECONDS);
        app.update();
        assert!(app.world().resource::<NavBake>().bake.asked());
        app.world_mut().spawn((
            WorldProp { model: "late_pickup".into(), at: Vec3::ONE, rotation: Quat::IDENTITY, given: default() },
            world_prop::Pickup::default(),
        ));
        app.update();
        let nav = app.world().resource::<NavBake>();
        assert_eq!(nav.snapshot.as_ref().unwrap().pickups.len(), 1);
        assert!(!nav.bake.asked());
        assert!(nav.bake.is_baking() || nav.built_hash == nav.snapshot.as_ref().map(|s| s.hash));
    }

    #[test]
    fn entering_play_bakes_the_graph_and_reports_it() {
        let mut app = headless();
        assert!(app.world().resource::<NavBake>().graph().cells().is_empty());
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        app.update();
        app.update();
        assert!(!app.world().resource::<NavBake>().graph().cells().is_empty(), "the round started with no graph");
        let status = app.world().resource::<BakeProgress>().get(BakeKind::Nav).cloned().unwrap();
        assert_eq!(status.state, bake_job::BakeState::UpToDate);
        assert_eq!(status.completed, status.scheduled);
    }

    /// Breaks if a round without bots still bakes a graph nothing reads.
    #[test]
    fn a_round_without_bots_bakes_no_graph() {
        let mut app = headless();
        app.insert_resource(RoundSettings { bots_enabled: false, ..default() });
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        for _ in 0..4 {
            app.update();
        }
        assert!(app.world().resource::<NavBake>().graph().cells().is_empty(), "a round without bots baked the graph");
        assert!(!app.world().resource::<NavBake>().bake.is_baking(), "a nav bake started in a round without bots");
    }

    /// Breaks if a client bakes a graph, or keeps one from before it joined: its server runs the bots.
    #[test]
    fn a_client_bakes_no_graph_and_drops_the_one_it_had() {
        let mut app = headless();
        // A map of its own, so the graph it caches is not found by the tests that expect none.
        app.world_mut().spawn(Room::new(Vec3::new(20.0, 0.0, 0.0), Vec3::new(25.0, 3.0, 5.0)));
        app.update();
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        app.update();
        app.update();
        assert!(!app.world().resource::<NavBake>().graph().cells().is_empty(), "solo baked no graph to drop");
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Editor);
        app.update();
        app.insert_resource(NetRole::Client { host: "localhost".into(), port: 1 });
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        for _ in 0..4 {
            app.update();
        }
        let nav = app.world().resource::<NavBake>();
        assert!(nav.graph().cells().is_empty(), "a client kept a nav graph");
        assert!(!nav.bake.is_baking() && !nav.sight.is_baking(), "a client started a nav bake");
        let status = app.world().resource::<BakeProgress>().get(BakeKind::Nav).cloned().unwrap();
        assert_eq!(status.state, bake_job::BakeState::Skipped);
    }

    /// Times each stage of the bake on a real map:
    /// `NAV_MAP=path/to/map.gmb cargo test --lib time_the_nav_bake -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn time_the_nav_bake() {
        use bevy::ecs::system::RunSystemOnce;
        use crate::editor::editable::FeatureTimeline;
        use crate::editor::volume_order::place_volumes;

        let path = std::env::var("NAV_MAP").expect("NAV_MAP names the map to time");
        let loaded = crate::editor::save::load(std::path::Path::new(&path)).expect("the map loads");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(loaded.timeline);
        app.add_systems(Update, (FeatureTimeline::sync_entities, place_volumes).chain());
        app.update();
        app.update();
        let snapshot = app
            .world_mut()
            .run_system_once(|volumes: MapVolumes, triggers: Query<&TriggerVolume>, spawns: Query<&Transform, With<SpawnPointMarker>>, pickups: Query<(&Transform, &WeaponPickupSpec)>| Snapshot {
                volumes: volumes.volumes(),
                stairs: Vec::new(),
                props: Vec::new(),
                shots: Vec::new(),
                triggers: triggers.iter().copied().collect(),
                spawns: spawns.iter().map(|placed| placed.translation).collect(),
                pickups: pickups.iter().map(|(placed, spec)| Pickup::weapon(format!("{:?}", spec.weapon), placed.translation)).collect(),
                launcher: launcher_in(&crate::common::weapon_file::default_catalog()),
                rules: MovementRules::default(),
                hash: 0,
            })
            .unwrap();
        println!("{} volume(s), {} trigger(s), {} spawn(s), {} weapon pickup(s)", snapshot.volumes.len(), snapshot.triggers.len(), snapshot.spawns.len(), snapshot.pickups.len());

        fn timed<J: BakeJob>(mut job: J) -> J::Output {
            let mut stage = job.doing();
            let (mut started, whole) = (std::time::Instant::now(), std::time::Instant::now());
            while !job.is_done() {
                job.step();
                let doing = job.doing();
                if doing != stage || job.is_done() {
                    println!("{stage:>24}: {:.2} s", started.elapsed().as_secs_f32());
                    (stage, started) = (doing, std::time::Instant::now());
                }
            }
            let finished = std::time::Instant::now();
            let output = job.finish();
            println!("{:>24}: {:.2} s", "finishing", finished.elapsed().as_secs_f32());
            println!("{:>24}: {:.2} s", "in all", whole.elapsed().as_secs_f32());
            output
        }
        let (mut graph, surface) = timed(snapshot.job());
        let (_, sight) = timed(SightJob::new(0, surface, graph.clone()));
        let mut fields = graph.fields().clone();
        fields.add_sight(sight);
        graph.set_fields(fields);
        let lines = &graph.fields().sightlines;
        let pairs: usize = lines.standing.iter().map(Vec::len).sum();
        println!("{} cell(s), {} viewpoint(s), {} visible ordered pair(s)", graph.cells().len(), lines.viewpoints.len(), pairs);
        let bytes = postcard::to_allocvec(&graph).unwrap();
        if let Ok(out) = std::env::var("NAV_OUT") {
            std::fs::write(out, &bytes).unwrap();
        }
        let reading = std::time::Instant::now();
        let _: NavGraph = postcard::from_bytes(&bytes).unwrap();
        println!("cached as {:.1} MB, read back in {:.2} s", bytes.len() as f32 / 1.0e6, reading.elapsed().as_secs_f32());
    }
}
