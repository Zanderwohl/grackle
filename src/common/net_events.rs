//! Relaying events to clients, as against replicating state.
//!
//! Two hits of thirty and one of sixty leave the same health, so damage
//! records, deaths, effects and shoves travel as messages. On a client they
//! are feedback only, since `DamageSystems` does not run there: a lost record
//! costs a floating number, never agreement on who is alive.
//!
//! **An event never lands before the state it follows.** Each is stamped with the server tick it
//! was sent on, which is the tick that frame's replication carries, and a client holds it until it
//! has applied replication from that tick or later. Only then are its entities mapped, so a death
//! naming a body spawned in the same tick finds that body. Replicon's own server events would give
//! this ordering, but Lightyear 0.31 bridges only replicon's three replication channels.

use bevy::ecs::entity::hash_map::EntityHashMap;
use bevy::ecs::entity::{EntityMapper, MapEntities};
use bevy::prelude::*;
use bevy_replicon::client::ServerUpdateTick;
use bevy_replicon::shared::server_entity_map::ServerEntityMap;
use lightyear::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::common::channels::EventChannel;
use crate::common::damage::{DamageDealt, Died};
use crate::common::effects::Effect;
use crate::common::net::{NetRole, NetSystems};
use crate::game::ragdoll::RagdollShove;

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
}

impl Relayed for DamageDealt {
    fn map(&mut self, entities: &mut ServerEntities) {
        self.map_entities(entities);
    }
}

impl Relayed for Died {
    fn map(&mut self, entities: &mut ServerEntities) {
        self.map_entities(entities);
    }
}

/// Pure geometry: nothing to map, and drawable after its subject is gone.
impl Relayed for Effect {}
impl Relayed for RagdollShove {}

/// The server's entities as this machine knows them. One it never heard of, or has despawned, is
/// `Entity::PLACEHOLDER`, never the server's own number, which may name an unrelated local entity.
pub struct ServerEntities<'a>(pub &'a EntityHashMap<Entity>);

impl EntityMapper for ServerEntities<'_> {
    fn get_mapped(&mut self, source: Entity) -> Entity {
        self.0.get(&source).copied().unwrap_or(Entity::PLACEHOLDER)
    }

    fn set_mapped(&mut self, _source: Entity, _target: Entity) {}
}

/// Events received and waiting for the replication they follow, oldest first, each with the real
/// time it arrived.
#[derive(Resource)]
pub struct Held<E>(Vec<(Stamped<E>, f32)>);

impl<E> Default for Held<E> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<E: Relayed> Held<E> {
    /// Takes, in arrival order, every event replication has caught up with or that has waited
    /// [`HOLD_LIMIT`], and leaves the rest.
    fn take_due(&mut self, applied: Option<Tick>, now: f32) -> Vec<E> {
        let mut due = Vec::new();
        self.0.retain(|(stamped, arrived)| {
            let ready = applied.is_some_and(|applied| applied >= stamped.tick) || now - arrived >= HOLD_LIMIT;
            if ready {
                due.push(stamped.event.clone());
            }
            !ready
        });
        due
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
        (receive::<E>, release::<E>).chain().after(MessageSystems::Receive).after(ReplicationSystems::Receive).in_set(NetSystems::Client),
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
    mut sender: crate::common::net_transport::ToClients,
) -> Result {
    let Some(server) = server else {
        // A closed game; local readers have their own cursors, so no draining.
        return Ok(());
    };
    let tick = timeline.tick();
    for event in events.read() {
        sender.send::<_, EventChannel>(&Stamped { tick, event: event.clone() }, &server, &NetworkTarget::All)?;
    }
    Ok(())
}

fn receive<E: Relayed>(mut receivers: Query<&mut MessageReceiver<Stamped<E>>>, mut held: ResMut<Held<E>>, time: Res<Time<Real>>) {
    let now = time.elapsed_secs();
    for mut receiver in &mut receivers {
        held.0.extend(receiver.receive().map(|stamped| (stamped, now)));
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
    let mut entities = ServerEntities(map.as_deref().map_or(&empty, ServerEntityMap::to_client));
    for mut event in held.take_due(applied, time.elapsed_secs()) {
        event.map(&mut entities);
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

    /// Fails if an event is let through before replication from its tick is applied, or held
    /// after it is.
    #[test]
    fn an_event_waits_for_the_replication_of_its_tick() {
        let mut held = Held::<Died>::default();
        held.0.push((died(10), 0.0));
        assert!(held.take_due(None, 0.0).is_empty(), "released with no replication applied");
        assert!(held.take_due(Some(Tick(9)), 0.1).is_empty(), "released before its tick was applied");
        assert_eq!(held.take_due(Some(Tick(10)), 0.1).len(), 1);
        assert!(held.0.is_empty());
    }

    /// Fails if an event from a frame that replicated nothing is held forever.
    #[test]
    fn an_event_with_nothing_to_wait_for_is_let_through() {
        let mut held = Held::<Died>::default();
        held.0.push((died(10), 0.0));
        assert!(held.take_due(Some(Tick(3)), HOLD_LIMIT - 0.01).is_empty());
        assert_eq!(held.take_due(Some(Tick(3)), HOLD_LIMIT).len(), 1);
    }

    /// Fails if an entity this machine never heard of maps to the server's own number.
    #[test]
    fn an_unknown_entity_maps_to_the_placeholder() {
        let known = Entity::from_raw_u32(7).unwrap();
        let ours = Entity::from_raw_u32(40).unwrap();
        let map: EntityHashMap<Entity> = [(known, ours)].into_iter().collect();
        let mut event = died(0).event;
        event.map(&mut ServerEntities(&map));
        assert_eq!(event.victim, ours);
        let mut stranger = died(0).event;
        stranger.victim = Entity::from_raw_u32(8).unwrap();
        stranger.map(&mut ServerEntities(&map));
        assert_eq!(stranger.victim, Entity::PLACEHOLDER);
    }

    /// Fails if a postcard round trip of a stamped event loses anything.
    #[test]
    fn a_stamped_event_survives_the_wire_encoding() {
        let stamped = died(12);
        let bytes = postcard::to_allocvec(&stamped).unwrap();
        assert_eq!(postcard::from_bytes::<Stamped<Died>>(&bytes).unwrap(), stamped);
    }
}
