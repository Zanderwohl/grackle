//! Giving every client the server's map, so a predicting client collides with
//! the same walls; when they differ the client rubber-bands silently.
//!
//! The map travels as the blueprint a `.gmb` holds, settings included, written compact
//! ([`save::to_wire_text`]) rather than pretty, not baked geometry, and always the whole map: a delta protocol would be a second description of
//! a map. Cost is kept down by comparing bytes with the last send and by [`RESEND_INTERVAL`], and
//! a client rebuilds only the features whose text differs, so a settings change rebuilds nothing.
//! See CLAUDE.md, "The map every client is standing in".

use bevy::prelude::*;
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::channels::ControlChannel;
use crate::common::net::NetRole;
use crate::editor::editable::FeatureTimeline;
use crate::editor::map_metadata::MapMetadata;
use crate::editor::panels::CurrentFilePath;
use crate::editor::save::{self, SavedMetadata};
use crate::tool::room::CalculateRoomGeometry;

/// Seconds between sends, at least. Dragging edits every frame and adopting
/// rebuilds every feature entity and re-bakes, so this caps a client at four
/// rebuilds a second.
const RESEND_INTERVAL: f32 = 0.25;

/// The blueprint's RON text as bytes, since [`Feature`](crate::editor::editable::Feature) is an
/// internally tagged typetag trait object that postcard cannot carry typed.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct MapSnapshot {
    pub blueprint: Vec<u8>,
    /// The server's [`FeatureTimeline::adoptions`]: a new count is another map, which a client takes
    /// whole, as opening it, rather than as an edit.
    pub opened: u64,
    /// The server's file's stem, which names a map with no display name; a client has no file.
    pub file: Option<String>,
}

/// On a client, the stem of the file the server's map came from.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct ServerMapFile(pub Option<String>);

fn stem(file: Option<&CurrentFilePath>) -> Option<String> {
    Some(file?.path.as_ref()?.file_stem()?.to_string_lossy().into_owned())
}

pub struct MapSyncPlugin;

impl Plugin for MapSyncPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::channels::ensure(app);

        app.register_message::<MapSnapshot>()
            .add_direction(NetworkDirection::ServerToClient);

        app.init_resource::<LastMapSent>()
            .init_resource::<ServerMapFile>()
            .add_systems(
                Update,
                (
                    (send_map_to_new_clients, broadcast_map_changes).before(crate::common::match_state::AnnounceMode),
                    forget_the_servers_file.in_set(crate::common::net::NetSystems::Authority),
                    adopt_the_servers_map.run_if(crate::common::net::takes_the_servers_files),
                ),
            );
    }
}

/// Bytes rather than a dirty flag: selecting a feature marks the timeline
/// changed, and the metadata panel marks the settings changed every frame it is open.
#[derive(Resource, Default)]
struct LastMapSent {
    blueprint: Vec<u8>,
    file: Option<String>,
    /// The settings as last encoded, so an open panel does not make every frame a change.
    metadata: Option<SavedMetadata>,
    since: f32,
    /// The map changed since the last look at the bytes. Latched rather
    /// than read off `is_changed` at send time, because this system runs every
    /// frame and a change made inside the resend window has aged out of
    /// `is_changed` by the time the window closes — the last frame of a drag
    /// would never be sent.
    pending: bool,
}

/// The one encoder for both the join snapshot and the broadcast.
fn encode(timeline: &FeatureTimeline, metadata: &MapMetadata) -> Option<Vec<u8>> {
    match save::to_wire_text(timeline, metadata) {
        Ok(text) => Some(text.into_bytes()),
        Err(error) => {
            error!("Could not encode the map to send: {error}");
            None
        }
    }
}

fn decode(bytes: &[u8]) -> Result<save::LoadedBlueprint, String> {
    save::parse(std::str::from_utf8(bytes).map_err(|e| e.to_string())?)
}

fn broadcast_map_changes(
    time: Res<Time>,
    mode: Option<Res<State<crate::common::app_mode::AppMode>>>,
    timeline: Res<FeatureTimeline>,
    metadata: Res<MapMetadata>,
    file: Option<Res<CurrentFilePath>>,
    server: Option<Single<&Endpoint, With<Server>>>,
    mut last: ResMut<LastMapSent>,
    mut sender: crate::common::net_transport::ToClients,
) -> Result {
    let Some(server) = server else { return Ok(()) };

    let settings_changed = metadata.is_changed() && !last.metadata.as_ref().is_some_and(|sent| sent.matches(&metadata));
    let file_changed = file.as_ref().is_some_and(|file| file.is_changed());
    last.pending |= timeline.is_changed() || settings_changed || file_changed;
    last.since += time.delta_secs();
    // A round is not started on a map clients may not have yet.
    if last.since < RESEND_INTERVAL && !mode.is_some_and(|mode| mode.is_changed()) {
        return Ok(());
    }
    // Pre-filter only; the byte comparison decides.
    if !last.pending {
        return Ok(());
    }
    last.pending = false;

    let Some(blueprint) = encode(&timeline, &metadata) else { return Ok(()) };
    let file = stem(file.as_deref());
    last.metadata = Some(SavedMetadata::of(&metadata));
    if blueprint == last.blueprint && file == last.file {
        return Ok(());
    }

    last.since = 0.0;
    last.blueprint = blueprint.clone();
    last.file = file.clone();
    debug!("Map changed; sending {} bytes to everyone", blueprint.len());
    sender.send::<_, ControlChannel>(&MapSnapshot { blueprint, opened: timeline.adoptions(), file }, &server, &NetworkTarget::All)?;
    Ok(())
}

/// On connect rather than on entering Play, because clients are in the editor
/// between rounds too.
fn send_map_to_new_clients(
    timeline: Res<FeatureTimeline>,
    metadata: Res<MapMetadata>,
    file: Option<Res<CurrentFilePath>>,
    joined: Query<Entity, (With<ClientOf>, Added<crate::common::auth::join::Admitted>)>,
    mut sender: crate::common::net_transport::ToClients,
) -> Result {
    if joined.is_empty() {
        return Ok(());
    }

    let Some(blueprint) = encode(&timeline, &metadata) else { return Ok(()) };
    let message = MapSnapshot { blueprint, opened: timeline.adoptions(), file: stem(file.as_deref()) };
    for client in &joined {
        info!("Sending the map ({} bytes) to a new client", message.blueprint.len());
        sender.send_to_entities::<_, ControlChannel>(&message, core::iter::once(client))?;
    }
    Ok(())
}

fn forget_the_servers_file(mut file: ResMut<ServerMapFile>) {
    file.set_if_neq(ServerMapFile(None));
}

/// In the client set rather than gated on having a receiver: a listen server has
/// one too, and adopting its own map would despawn what it is replicating.
fn adopt_the_servers_map(
    role: Res<NetRole>,
    mut receivers: Query<&mut MessageReceiver<MapSnapshot>>,
    mut timeline: ResMut<FeatureTimeline>,
    mut metadata: ResMut<MapMetadata>,
    mut file: ResMut<ServerMapFile>,
    mut bake: MessageWriter<CalculateRoomGeometry>,
    // Adopting is a visible rebuild, so an identical map is skipped.
    mut last: Local<Vec<u8>>,
    // The server's `adoptions`, as last received.
    mut opened: Local<Option<u64>>,
) {
    // A new connection is told its map afresh, even one identical to the last server's.
    if role.is_changed() {
        last.clear();
        *opened = None;
    }

    for mut receiver in &mut receivers {
        for message in receiver.receive() {
            let another_map = *opened != Some(message.opened);
            *opened = Some(message.opened);
            file.set_if_neq(ServerMapFile(message.file));
            if message.blueprint == *last {
                continue;
            }
            *last = message.blueprint.clone();
            let incoming = match decode(&message.blueprint) {
                Ok(incoming) => incoming,
                Err(error) => {
                    error!("The server's map would not decode: {error}");
                    continue;
                }
            };
            let features = incoming.timeline.feature_order().len();
            match another_map {
                true => info!("Adopting the server's map: {features} feature(s)"),
                false => debug!("Adopting the server's changed map: {features} feature(s)"),
            }

            if !SavedMetadata::of(&incoming.metadata).matches(&metadata) {
                *metadata = incoming.metadata;
            }
            // No history: a client must not undo the server's map. Another map is opened, as on
            // the server, so what was kept for the old one is evicted.
            let rooms_touched = if another_map {
                timeline.adopt(incoming.timeline);
                true
            } else {
                timeline.adopt_changes(incoming.timeline)
            };
            // Read a frame later, after `sync_entities` has given the features
            // entities; a bake this frame would bake nothing. This covers a map
            // arriving mid-round; `BakeSystems::All` covers one arriving as Play
            // starts, so joining bakes twice. Only when rooms changed: with
            // auto-bake off this bakes every room.
            if rooms_touched {
                bake.write(CalculateRoomGeometry);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::editable::PointRef;
    use crate::editor::editor_room::EditorRoom;

    fn room(at: f32) -> Box<EditorRoom> {
        Box::new(EditorRoom::from_point_refs(PointRef::absolute(at, 0.0, at), PointRef::absolute(at + 2.0, 3.0, at + 2.0)))
    }

    /// Fails if a snapshot cannot cross the wire, which Lightyear encodes with postcard.
    #[test]
    fn a_snapshot_survives_the_wire_encoding() {
        let mut timeline = FeatureTimeline::default();
        timeline.apply_feature(room(0.0));
        let sent = MapSnapshot { blueprint: encode(&timeline, &MapMetadata::default()).unwrap(), opened: 2, file: Some("harvest".into()) };
        let bytes = postcard::to_allocvec(&sent).expect("the snapshot would not encode");
        let received: MapSnapshot = postcard::from_bytes(&bytes).expect("the snapshot would not decode");
        assert_eq!(received, sent);
    }

    /// Fails if selecting a feature changes the encoded bytes, which would
    /// broadcast the map on every click.
    #[test]
    fn only_an_edit_changes_the_bytes() {
        let metadata = MapMetadata::default();
        let mut timeline = FeatureTimeline::default();
        let id = timeline.apply_feature(room(0.0));
        let before = encode(&timeline, &metadata).expect("the map would not encode");

        timeline.select(Some(id));
        assert_eq!(
            encode(&timeline, &metadata).as_deref(),
            Some(before.as_slice()),
            "selecting a feature would have re-sent the whole map"
        );

        timeline.apply_feature(room(10.0));
        assert_ne!(
            encode(&timeline, &metadata).as_deref(),
            Some(before.as_slice()),
            "an edit did not change what would be sent"
        );
    }

    /// Fails if a feature or a setting does not survive the wire encoding; a missing `typetag`
    /// registration shows up here rather than at compile time.
    #[test]
    fn a_map_survives_the_round_trip() {
        let mut server = FeatureTimeline::default();
        server.apply_feature(room(-4.0));
        server.apply_feature(room(6.0));
        let mut metadata = MapMetadata::default();
        metadata.display_name = Some("Harvest".into());
        metadata.movement.gravity = 9.81;
        metadata.music = vec!["music/Pump/Pump.mp3".into()];
        metadata.postcards[1] = Some(crate::editor::map_metadata::PostcardChoice::SpectatorCamera {
            feature: crate::editor::editable::FeatureId::from_raw(3),
            copy: None,
        });

        let bytes = encode(&server, &metadata).expect("the map would not encode");
        let pretty = save::to_text(&server, &metadata).unwrap();
        assert!(!std::str::from_utf8(&bytes).unwrap().contains('\n'), "the map is sent pretty-printed");
        assert!(bytes.len() < pretty.len(), "the wire text is no smaller than the file's");
        let incoming = decode(&bytes).expect("the map would not decode");

        assert_eq!(incoming.timeline.feature_order(), server.feature_order());
        assert_eq!(incoming.timeline.id_counter(), server.id_counter());
        assert!(SavedMetadata::of(&incoming.metadata).matches(&metadata), "the settings changed on the way");
    }

    /// A settings change resends the map's text, so adopting it must rebuild no feature.
    #[test]
    fn a_settings_change_rebuilds_nothing() {
        let mut client = FeatureTimeline::default();
        let mut server = FeatureTimeline::default();
        server.apply_feature(room(0.0));
        let mut metadata = MapMetadata::default();
        client.adopt(decode(&encode(&server, &metadata).unwrap()).unwrap().timeline);
        metadata.movement.gravity = 3.0;
        let incoming = decode(&encode(&server, &metadata).unwrap()).unwrap();
        assert!(!client.adopt_changes(incoming.timeline), "a gravity change rebuilt rooms");
    }

    /// Fails if adopting leaves the old map's entities standing, which looks
    /// like a working sync with collision built from both maps.
    #[test]
    fn adopting_a_map_takes_the_old_one_down() {
        let mut app = App::new();
        app.init_resource::<FeatureTimeline>();
        app.add_systems(Update, FeatureTimeline::sync_entities);

        app.world_mut()
            .resource_mut::<FeatureTimeline>()
            .apply_feature(Box::new(EditorRoom::from_point_refs(
                PointRef::absolute(-1.0, 0.0, -1.0),
                PointRef::absolute(1.0, 1.0, 1.0),
            )));
        app.update();

        let before: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<crate::tool::room::Room>>()
            .iter(app.world())
            .collect();
        assert_eq!(before.len(), 1, "the first map never reached the world");

        let mut theirs = FeatureTimeline::default();
        theirs.apply_feature(Box::new(EditorRoom::from_point_refs(
            PointRef::absolute(10.0, 0.0, 10.0),
            PointRef::absolute(14.0, 3.0, 14.0),
        )));
        theirs.apply_feature(Box::new(EditorRoom::from_point_refs(
            PointRef::absolute(20.0, 0.0, 20.0),
            PointRef::absolute(24.0, 3.0, 24.0),
        )));
        app.world_mut().resource_mut::<FeatureTimeline>().adopt(theirs);
        app.update();

        let after: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<crate::tool::room::Room>>()
            .iter(app.world())
            .collect();
        assert_eq!(after.len(), 2, "the adopted map did not reach the world");
        assert!(
            !after.iter().any(|entity| before.contains(entity)),
            "the old map's rooms are still standing in the world"
        );
    }

    /// A client handed the map again after one edit keeps every room the edit
    /// did not touch; rebuilding them all flickers the whole map.
    #[test]
    fn adopting_a_newer_copy_rebuilds_only_what_changed() {
        let mut app = App::new();
        app.init_resource::<FeatureTimeline>();
        app.add_systems(Update, FeatureTimeline::sync_entities);

        let room = |at: f32| {
            Box::new(EditorRoom::from_point_refs(
                PointRef::absolute(at, 0.0, at),
                PointRef::absolute(at + 2.0, 3.0, at + 2.0),
            ))
        };
        let mut server = FeatureTimeline::default();
        server.apply_feature(room(0.0));
        server.apply_feature(room(10.0));
        let copy = |server: &FeatureTimeline| decode(&encode(server, &MapMetadata::default()).unwrap()).unwrap().timeline;
        app.world_mut().resource_mut::<FeatureTimeline>().adopt_changes(copy(&server));
        app.update();
        let rooms = |app: &mut App| -> Vec<Entity> {
            app.world_mut().query_filtered::<Entity, With<crate::tool::room::Room>>().iter(app.world()).collect()
        };
        let before = rooms(&mut app);
        assert_eq!(before.len(), 2);

        let moved = server.feature_order()[1];
        server.delete_feature(moved);
        server.apply_feature(room(20.0));
        app.world_mut().resource_mut::<FeatureTimeline>().adopt_changes(copy(&server));
        app.update();
        let after = rooms(&mut app);
        assert_eq!(after.len(), 2);
        assert_eq!(after.iter().filter(|entity| before.contains(entity)).count(), 1, "the untouched room was rebuilt");
    }

    /// Fails if a feature's server-side entity crosses the wire;
    /// `sync_entities` would skip it and the map would never appear.
    #[test]
    fn a_decoded_feature_has_no_entity_yet() {
        let mut server = FeatureTimeline::default();
        let id = server.apply_feature(Box::new(EditorRoom::from_point_refs(
            PointRef::absolute(0.0, 0.0, 0.0),
            PointRef::absolute(1.0, 1.0, 1.0),
        )));
        server
            .features_mut()
            .get_mut(&id)
            .unwrap()
            .object_mut()
            .set_entity(Some(Entity::from_raw_u32(41).unwrap()));

        let incoming = decode(&encode(&server, &MapMetadata::default()).unwrap()).unwrap();

        assert!(
            incoming.timeline.get_feature(&id).unwrap().object().entity().is_none(),
            "the server's entity id came across; the client would never spawn the feature"
        );
    }
}
