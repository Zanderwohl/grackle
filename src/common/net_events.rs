//! Relaying events to clients, as against replicating state.
//!
//! Two hits of thirty and one of sixty leave the same health, so damage
//! records, deaths, effects and shoves travel as messages. On a client they
//! are feedback only, since `DamageSystems` does not run there: a lost record
//! costs a floating number, never agreement on who is alive.
//!
//! **An event never lands before the state it follows.** Each is stamped with the server tick it
//! was sent on, which is the tick that frame's replication carries, and a client holds it until it
//! has applied replication from that tick or later. Replicon's own server events would give this
//! ordering, but Lightyear 0.31 bridges only replicon's three replication channels.
//!
//! **Its entities are mapped as it arrives**, before the frame's replication is applied: a body
//! gets `Dying` on the tick it is killed and is despawned the tick after, and a client that applies
//! both in one frame no longer knows the body by the time the event is released. An entity not
//! known yet, as a body spawned on the event's own tick, is mapped again at release.
//!
//! **A client is told only what it could see** ([`Unseen`], [`Relayed::told`]): a body it is not
//! sent is named to it as `Entity::PLACEHOLDER`, so it does not hold the event waiting for a body
//! that will not come, and an effect out of its sight is not sent at all.

use bevy::ecs::entity::hash_map::EntityHashMap;
use bevy::ecs::entity::EntityHashSet;
use bevy::platform::collections::HashSet;
use map_cells::{CellSet, Cells};
use bevy::ecs::entity::{EntityMapper, MapEntities};
use bevy::prelude::*;
use bevy_replicon::client::{ClientSystems, ServerUpdateTick};
use bevy_replicon::shared::server_entity_map::ServerEntityMap;
use lightyear::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::common::channels::EventChannel;
use crate::common::damage::{DamageDealt, Died, PlayerId};
use crate::common::effects::Effect;
use crate::common::net::{NetRole, NetSystems};
use crate::game::ragdoll::RagdollShove;
use crate::tool::cell_bake::CellBake;

/// Real seconds after which a held event is let through anyway. Replicon sends nothing in a frame
/// where nothing replicated changed, so an event from such a frame has no replication to wait for.
const HOLD_LIMIT: f32 = 0.25;

/// An event and the server tick it was sent on. Its entities are the server's until released.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Stamped<E> {
    pub tick: Tick,
    pub event: E,
}

/// What can be relayed. `map` turns the server's entities into this machine's.
pub trait Relayed: bevy::prelude::Message + Clone + Serialize + DeserializeOwned {
    fn map(&mut self, _entities: &mut ServerEntities) {}

    /// What a client is told of it, by what that client is not sent ([`Sight`]).
    fn told(&self, _sight: &Sight) -> Told<Self> {
        Told::AsIs
    }
}

pub enum Told<E> {
    AsIs,
    Instead(E),
    Not,
}

impl Relayed for DamageDealt {
    fn map(&mut self, entities: &mut ServerEntities) {
        self.map_entities(entities);
    }

    fn told(&self, sight: &Sight) -> Told<Self> {
        hidden_named(self, sight)
    }
}

impl Relayed for Died {
    fn map(&mut self, entities: &mut ServerEntities) {
        self.map_entities(entities);
    }

    fn told(&self, sight: &Sight) -> Told<Self> {
        hidden_named(self, sight)
    }
}

fn hidden_named<E: MapEntities + Clone>(event: &E, sight: &Sight) -> Told<E> {
    if sight.unseen.entities.is_empty() {
        return Told::AsIs;
    }
    let mut hidden = event.clone();
    let mut hiding = Hiding { hidden: &sight.unseen.entities, hid: false };
    hidden.map_entities(&mut hiding);
    match hiding.hid {
        true => Told::Instead(hidden),
        false => Told::AsIs,
    }
}

/// A hitscan's trail is always sent: working out whether any of a line is seen would cost a walk
/// of the tree along it for each client. The rest are sent where their box meets a cell the client
/// sees, so one is never missing from a client that could see any of it.
impl Relayed for Effect {
    fn told(&self, sight: &Sight) -> Told<Self> {
        let shown = match *self {
            Effect::Tracer { .. } => true,
            Effect::Blast { at, radius } => sight.sees_box(at, Vec3::splat(radius)),
            Effect::Gust { from, toward, range, spread, .. } => {
                let across = range * spread.tan().clamp(0.0, 1.0);
                sight.sees_box(from + toward * range * 0.5, Vec3::splat(range * 0.5 + across))
            }
            // Starts a recoil on a body the client does not have.
            Effect::Fired { by, .. } => !sight.unseen.players.contains(&by),
        };
        match shown {
            true => Told::AsIs,
            false => Told::Not,
        }
    }
}

/// Corpses are sent to everybody, so the shoves that throw them are too.
impl Relayed for RagdollShove {}

/// On a server's link: what its client is not sent ([`crate::server::sight`]).
#[derive(Component, Default, Debug)]
pub struct Unseen {
    /// Bodies and projectiles.
    pub entities: EntityHashSet,
    /// Whose bodies are among them.
    pub players: HashSet<PlayerId>,
    /// The cells its client sees, with the [`CellBake::generation`] they are of; `None` while it
    /// is sent everything.
    pub seen: Option<(u64, CellSet)>,
}

impl Unseen {
    fn hides_anything(&self) -> bool {
        !self.entities.is_empty() || self.seen.is_some()
    }
}

/// One link's [`Unseen`] with the cells it is of.
pub struct Sight<'a> {
    pub unseen: &'a Unseen,
    pub cells: Option<(u64, &'a Cells)>,
}

impl Sight<'_> {
    /// Whether the client sees any cell the box touches. True whenever that cannot be told.
    pub fn sees_box(&self, center: Vec3, half: Vec3) -> bool {
        match (&self.unseen.seen, self.cells) {
            (Some((of, seen)), Some((generation, cells))) if *of == generation => seen.meets(&cells.in_box(center, half + Vec3::splat(SIGHT_MARGIN))),
            _ => true,
        }
    }
}

/// Meters round an effect's box, for the client's body moving between the tick its sight was
/// worked out and the tick the effect is sent.
const SIGHT_MARGIN: f32 = 1.0;

struct Hiding<'a> {
    hidden: &'a EntityHashSet,
    hid: bool,
}

impl EntityMapper for Hiding<'_> {
    fn get_mapped(&mut self, source: Entity) -> Entity {
        match self.hidden.contains(&source) {
            true => {
                self.hid = true;
                Entity::PLACEHOLDER
            }
            false => source,
        }
    }

    fn set_mapped(&mut self, _source: Entity, _target: Entity) {}
}

/// The server's entities as this machine knows them, or knew them as the event arrived
/// (`earlier`). An unknown one is `Entity::PLACEHOLDER`, never the server's own number, which may
/// name an unrelated local entity.
pub struct ServerEntities<'a> {
    pub known: &'a EntityHashMap<Entity>,
    pub earlier: &'a [(Entity, Entity)],
    pub found: Vec<(Entity, Entity)>,
    pub missed: bool,
}

impl<'a> ServerEntities<'a> {
    pub fn new(known: &'a EntityHashMap<Entity>) -> Self {
        Self { known, earlier: &[], found: Vec::new(), missed: false }
    }
}

impl EntityMapper for ServerEntities<'_> {
    fn get_mapped(&mut self, source: Entity) -> Entity {
        if source == Entity::PLACEHOLDER {
            return source;
        }
        let earlier = self.earlier.iter().find(|(server, _)| *server == source).map(|(_, ours)| *ours);
        match earlier.or_else(|| self.known.get(&source).copied()) {
            Some(ours) => {
                self.found.push((source, ours));
                ours
            }
            None => {
                self.missed = true;
                Entity::PLACEHOLDER
            }
        }
    }

    fn set_mapped(&mut self, _source: Entity, _target: Entity) {}
}

struct Waiting<E> {
    stamped: Stamped<E>,
    /// Real seconds.
    arrived: f32,
    /// False: its entities are still the server's, and `found` holds those known on arrival.
    mapped: bool,
    found: Vec<(Entity, Entity)>,
}

/// Events received and waiting for the replication they follow, oldest first.
#[derive(Resource)]
pub struct Held<E>(Vec<Waiting<E>>);

impl<E> Default for Held<E> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<E: Relayed> Held<E> {
    /// Keeps an event, its entities mapped now if this machine knows them all.
    fn arrive(&mut self, stamped: Stamped<E>, now: f32, known: &EntityHashMap<Entity>) {
        let mut mapped = stamped.event.clone();
        let mut entities = ServerEntities::new(known);
        mapped.map(&mut entities);
        let waiting = match entities.missed {
            true => Waiting { stamped, arrived: now, mapped: false, found: entities.found },
            false => Waiting { stamped: Stamped { tick: stamped.tick, event: mapped }, arrived: now, mapped: true, found: Vec::new() },
        };
        self.0.push(waiting);
    }

    /// Takes, in arrival order, every event replication has caught up with or that has waited
    /// [`HOLD_LIMIT`], mapping what was not mapped on arrival, and leaves the rest. One whose entity
    /// is still unknown waits for the limit, since a mutation for a later tick can be applied before
    /// the update that spawns it.
    fn take_due<'a>(&'a mut self, applied: Option<Tick>, now: f32, known: &'a EntityHashMap<Entity>) -> impl Iterator<Item = E> + 'a {
        let all_known = move |waiting: &Waiting<E>| {
            waiting.mapped || {
                let mut entities = ServerEntities { earlier: &waiting.found, ..ServerEntities::new(known) };
                waiting.stamped.event.clone().map(&mut entities);
                !entities.missed
            }
        };
        self.0
            .extract_if(.., move |waiting| {
                (applied.is_some_and(|applied| applied >= waiting.stamped.tick) && all_known(waiting)) || now - waiting.arrived >= HOLD_LIMIT
            })
            .map(move |waiting| {
                let mut event = waiting.stamped.event;
                if !waiting.mapped {
                    event.map(&mut ServerEntities { earlier: &waiting.found, ..ServerEntities::new(known) });
                }
                event
            })
    }
}

/// The newest server tick whose replication this client has applied: updates (spawns, despawns,
/// inserts) or mutations, which replicon applies only after the updates they follow.
pub(crate) fn applied_tick(checkpoints: &ReplicationCheckpointMap, updates: Option<&ServerUpdateTick>, mutations: Option<&ServerMutateTicks>) -> Option<Tick> {
    [updates.map(|tick| **tick), mutations.map(ServerMutateTicks::last_tick)]
        .into_iter()
        .flatten()
        .filter_map(|tick| checkpoints.get(tick))
        .max()
}

pub struct NetEventsPlugin;

impl Plugin for NetEventsPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::channels::ensure(app);
        relay::<DamageDealt>(app);
        relay::<Died>(app);
        relay::<Effect>(app);
        relay::<RagdollShove>(app);
    }
}

fn relay<E: Relayed>(app: &mut App) {
    app.add_message::<E>().init_resource::<Held<E>>();
    app.register_message::<Stamped<E>>().add_direction(NetworkDirection::ServerToClient);
    app.add_systems(Update, send::<E>.in_set(NetSystems::Authority));
    // `PreUpdate`: shoves are read in `FixedUpdate`, which runs before `Update`, so releasing in
    // `Update` would land a frame late. After replication is applied, which is in `Receive` too.
    app.add_systems(
        PreUpdate,
        (
            // Before replication is applied, so a body despawned in the frame is still known.
            receive::<E>.after(MessageSystems::Receive).before(ClientSystems::Receive),
            release::<E>.after(MessageSystems::Receive).after(ReplicationSystems::Receive),
        )
            .chain()
            .in_set(NetSystems::Client),
    );
    app.add_systems(PreUpdate, forget::<E>.run_if(resource_changed::<NetRole>));
}

/// Reads the same local queue the floating numbers read, so the damage layer
/// does not know there is a network and a new damage source is relayed
/// without naming itself here.
fn send<E: Relayed>(
    mut events: MessageReader<E>,
    timeline: Res<LocalTimeline>,
    server: Option<Single<&Endpoint, With<Server>>>,
    links: Query<(&RemoteId, &Unseen)>,
    bake: Option<Res<CellBake>>,
    mut sender: crate::common::net_transport::ToClients,
) -> Result {
    let Some(server) = server else {
        // A closed game; local readers have their own cursors, so no draining.
        return Ok(());
    };
    let tick = timeline.tick();
    let cells = bake.as_deref().and_then(|bake| Some((bake.generation(), bake.cells()?)));
    for event in events.read() {
        let mut told_apart = Vec::new();
        for (peer, unseen) in links.iter().filter(|(_, unseen)| unseen.hides_anything()) {
            match event.told(&Sight { unseen, cells }) {
                Told::AsIs => continue,
                Told::Instead(instead) => sender.send::<_, EventChannel>(&Stamped { tick, event: instead }, &server, &NetworkTarget::Single(peer.0))?,
                Told::Not => {}
            }
            told_apart.push(peer.0);
        }
        let rest = match told_apart.is_empty() {
            true => NetworkTarget::All,
            false => NetworkTarget::AllExcept(told_apart.into_iter().collect()),
        };
        sender.send::<_, EventChannel>(&Stamped { tick, event: event.clone() }, &server, &rest)?;
    }
    Ok(())
}

fn receive<E: Relayed>(
    mut receivers: Query<&mut MessageReceiver<Stamped<E>>>,
    mut held: ResMut<Held<E>>,
    time: Res<Time<Real>>,
    map: Option<Res<ServerEntityMap>>,
) {
    let now = time.elapsed_secs();
    let empty = EntityHashMap::default();
    let known = map.as_deref().map_or(&empty, ServerEntityMap::to_client);
    for mut receiver in &mut receivers {
        for stamped in receiver.receive() {
            held.arrive(stamped, now, known);
        }
    }
}

/// Released events go into the same local queue a server's own would, so nothing downstream asks
/// where an event came from.
fn release<E: Relayed>(
    mut held: ResMut<Held<E>>,
    time: Res<Time<Real>>,
    checkpoints: Res<ReplicationCheckpointMap>,
    updates: Option<Res<ServerUpdateTick>>,
    mutations: Option<Res<ServerMutateTicks>>,
    map: Option<Res<ServerEntityMap>>,
    mut events: MessageWriter<E>,
) {
    if held.0.is_empty() {
        return;
    }
    let applied = applied_tick(&checkpoints, updates.as_deref(), mutations.as_deref());
    let empty = EntityHashMap::default();
    let known = map.as_deref().map_or(&empty, ServerEntityMap::to_client);
    for event in held.take_due(applied, time.elapsed_secs(), known) {
        events.write(event);
    }
}

/// What was held for one server means nothing on the next.
fn forget<E: Relayed>(mut held: ResMut<Held<E>>) {
    held.0.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn died(tick: u32) -> Stamped<Died> {
        Stamped {
            tick: Tick(tick),
            event: Died {
                victim: Entity::from_raw_u32(7).unwrap(),
                victim_name: None,
                victim_id: None,
                killer: crate::common::damage::DamageSource::World,
                assist: None,
                at: Vec3::ZERO,
                cause: Default::default(),
                killer_health: None,
                rand: 0,
            },
        }
    }

    fn waiting(tick: u32, arrived: f32) -> Waiting<Died> {
        Waiting { stamped: died(tick), arrived, mapped: true, found: Vec::new() }
    }

    fn entity(n: u32) -> Entity {
        Entity::from_raw_u32(n).unwrap()
    }

    /// Fails if an event is let through before replication from its tick is applied, or held
    /// after it is.
    #[test]
    fn an_event_waits_for_the_replication_of_its_tick() {
        let known = EntityHashMap::default();
        let mut held = Held::<Died>::default();
        held.0.push(waiting(10, 0.0));
        assert_eq!(held.take_due(None, 0.0, &known).count(), 0, "released with no replication applied");
        assert_eq!(held.take_due(Some(Tick(9)), 0.1, &known).count(), 0, "released before its tick was applied");
        assert_eq!(held.take_due(Some(Tick(10)), 0.1, &known).count(), 1);
        assert!(held.0.is_empty());
    }

    /// Fails if an event from a frame that replicated nothing is held forever.
    #[test]
    fn an_event_with_nothing_to_wait_for_is_let_through() {
        let known = EntityHashMap::default();
        let mut held = Held::<Died>::default();
        held.0.push(waiting(10, 0.0));
        assert_eq!(held.take_due(Some(Tick(3)), HOLD_LIMIT - 0.01, &known).count(), 0);
        assert_eq!(held.take_due(Some(Tick(3)), HOLD_LIMIT, &known).count(), 1);
    }

    /// Fails if an entity this machine never heard of maps to the server's own number.
    #[test]
    fn an_unknown_entity_maps_to_the_placeholder() {
        let map: EntityHashMap<Entity> = [(entity(7), entity(40))].into_iter().collect();
        let mut event = died(0).event;
        event.map(&mut ServerEntities::new(&map));
        assert_eq!(event.victim, entity(40));
        let mut stranger = died(0).event;
        stranger.victim = entity(8);
        stranger.map(&mut ServerEntities::new(&map));
        assert_eq!(stranger.victim, Entity::PLACEHOLDER);
    }

    /// Fails if a client is sent the server's number for a body it is not sent.
    #[test]
    fn a_hidden_body_is_named_as_the_placeholder() {
        let unseen = Unseen { entities: [entity(7)].into_iter().collect(), ..default() };
        let sight = Sight { unseen: &unseen, cells: None };
        let Told::Instead(hidden) = died(0).event.told(&sight) else { panic!("the hidden victim was named") };
        assert_eq!(hidden.victim, Entity::PLACEHOLDER);
        let mut seen = died(0).event;
        seen.victim = entity(8);
        assert!(matches!(seen.told(&sight), Told::AsIs));
    }

    /// Fails if a body despawned between an event's arrival and its release maps to nothing.
    #[test]
    fn a_body_known_as_its_event_arrives_is_kept_after_its_despawn() {
        let before: EntityHashMap<Entity> = [(entity(7), entity(40))].into_iter().collect();
        let after = EntityHashMap::default();
        let mut held = Held::<Died>::default();
        held.arrive(died(10), 0.0, &before);
        let released: Vec<_> = held.take_due(Some(Tick(11)), 0.0, &after).collect();
        assert_eq!(released[0].victim, entity(40));
    }

    /// Fails if an entity known on arrival is forgotten by the mapping at release, or one first
    /// known at release is not found then.
    #[test]
    fn a_second_mapping_keeps_what_the_first_found() {
        let before: EntityHashMap<Entity> = [(entity(7), entity(40))].into_iter().collect();
        let after: EntityHashMap<Entity> = [(entity(8), entity(41))].into_iter().collect();
        let mut first = ServerEntities::new(&before);
        assert_eq!((first.get_mapped(entity(7)), first.get_mapped(entity(8))), (entity(40), Entity::PLACEHOLDER));
        assert!(first.missed);
        let mut second = ServerEntities { earlier: &first.found, ..ServerEntities::new(&after) };
        assert_eq!((second.get_mapped(entity(7)), second.get_mapped(entity(8))), (entity(40), entity(41)));
        assert!(!second.missed);
    }

    fn networked_app() -> App {
        let mut app = App::new();
        app.set_error_handler(bevy::ecs::error::ignore);
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin, bevy::asset::AssetPlugin::default()))
            .insert_state(crate::common::app_mode::AppMode::Editor)
            .add_plugins(crate::common::net::NetPlugin)
            .add_plugins(crate::common::net_transport::NetTransportPlugin);
        app.finish();
        app.cleanup();
        app
    }

    fn run_until(apps: &mut [&mut App], seconds: f32, done: impl Fn(&[&mut App]) -> bool) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed().as_secs_f32() < seconds {
            for app in apps.iter_mut() {
                app.update();
            }
            if done(apps) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        false
    }

    #[derive(Resource, Default)]
    struct Hits(Vec<DamageDealt>);

    /// Fails if a client that applies a killing hit's tick and the despawn after it in one frame,
    /// as a client at 20 fps does, maps the hit's target to nothing.
    #[test]
    fn a_killing_hit_names_its_body_though_the_despawn_came_in_the_same_frame() {
        use crate::common::net::NetRequest;
        use crate::common::net_transport::NetStatus;
        use crate::game::world_prop::WorldProp;
        let port = std::net::UdpSocket::bind("0.0.0.0:0").and_then(|socket| socket.local_addr()).expect("a free port").port();
        let mut host = networked_app();
        *host.world_mut().resource_mut::<NetRole>() = NetRole::Listen { port };
        let mut client = networked_app();
        client.init_resource::<Hits>().add_systems(Last, |mut hits: MessageReader<DamageDealt>, mut kept: ResMut<Hits>| kept.0.extend(hits.read().cloned()));
        assert!(run_until(&mut [&mut host], 2.0, |apps| matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Hosting { .. })));
        client.world_mut().write_message(NetRequest::Join { host: "127.0.0.1".into(), port });
        let connected = |apps: &[&mut App]| *apps[1].world().resource::<NetStatus>() == NetStatus::Connected;
        assert!(run_until(&mut [&mut host, &mut client], 10.0, connected), "never connected");

        let body = host.world_mut().spawn(WorldProp { model: "crate".into(), at: Vec3::ONE, rotation: Quat::IDENTITY, given: Default::default() }).id();
        let props = |app: &mut App| app.world_mut().query_filtered::<Entity, With<WorldProp>>().iter(app.world()).collect::<Vec<_>>();
        let arrived = |apps: &[&mut App]| {
            let world = apps[1].world();
            world.try_query::<&WorldProp>().unwrap().iter(world).next().is_some()
        };
        assert!(run_until(&mut [&mut host, &mut client], 3.0, arrived), "the body never reached the client");
        let ours = props(&mut client)[0];

        host.world_mut().write_message(DamageDealt {
            target: body,
            source: crate::common::damage::DamageSource::World,
            amount: 100,
            remaining: 0,
            point: Vec3::ONE,
            from: None,
            cause: Default::default(),
        });
        host.update();
        host.world_mut().despawn(body);
        // The host runs on while the client draws no frame, so the hit and the despawn after it
        // are waiting together when it next does.
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            host.update();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        client.update();
        assert!(props(&mut client).is_empty(), "the despawn had not arrived with the hit, so this tests nothing");
        let told = |apps: &[&mut App]| !apps[1].world().resource::<Hits>().0.is_empty();
        assert!(run_until(&mut [&mut host, &mut client], 1.0, told), "the hit never reached the client");
        assert_eq!(client.world().resource::<Hits>().0[0].target, ours);
    }

    /// Fails if a postcard round trip of a stamped event loses anything.
    #[test]
    fn a_stamped_event_survives_the_wire_encoding() {
        let stamped = died(12);
        let bytes = postcard::to_allocvec(&stamped).unwrap();
        assert_eq!(postcard::from_bytes::<Stamped<Died>>(&bytes).unwrap(), stamped);
    }
}
