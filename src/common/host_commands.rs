//! What the host's window tells the server app it runs: the map it edits, when a round starts and
//! ends, the Server tab's settings, what it baked, and to close. Sent over the crossbeam link as
//! client-to-server messages, and believed only from that link (`crate::server::HostLink`). The
//! messages are registered on every build, wasm included, since the protocol is hashed into the
//! handshake; only a native host sends them.

use std::path::PathBuf;

use bevy::prelude::*;
use lightyear::prelude::client::Client;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::app_mode::AppMode;
use crate::common::channels::{BulkChannel, ControlChannel};
use crate::common::match_state::ServerMode;
use crate::common::net::NetRole;
use crate::common::round_settings::{RoundSettings, ServerListing};
use crate::editor::editable::FeatureTimeline;
use crate::editor::map_metadata::MapMetadata;
use crate::editor::panels::CurrentFilePath;

/// The map as the host's editor holds it: the blueprint's text, [`FeatureTimeline::adoptions`]
/// (a new count is another map, opened afresh) and the file it was opened from, which names the
/// map's rounds and caches.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Resource)]
pub struct HostMap {
    pub blueprint: Vec<u8>,
    pub opened: u64,
    pub path: Option<PathBuf>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum HostCommand {
    /// Start a round. Sent after any map change, on the same ordered channel.
    Play,
    /// End the round, back to the map editor for everybody.
    EndRound,
    RoundSettings(RoundSettings),
    /// The name is never blank: a blank name is the host's player name, filled in by the window.
    Listing(ServerListing),
    /// The sun bake's hash, whose `cache/lightmap/{hash}.bin` the server serves to its clients.
    Lightmap(Option<u64>),
    /// The cell bake's hash, whose `cache/cells/{hash}.bin` the server serves to its clients.
    Cells(Option<u64>),
    /// Every path feature's line as the window draped it onto its baked rooms, which the server
    /// does not bake. Sent on each change, so always before the `Play` that needs it.
    PathLines(Vec<(crate::editor::editable::FeatureId, Vec<Vec<Vec3>>)>),
    /// The window wrote a bake to `cache/`, so the server reads its nav graph again.
    BakesLanded,
    /// Close the server: tell its clients and end the thread.
    Close,
}

/// The printed postcards, as PNGs in slot order. The host's window prints them, since it takes
/// the pictures; the server lists them in its manifest.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct HostPostcards {
    pub pngs: Vec<Vec<u8>>,
}

/// On the server app: the bakes' hashes the host last sent, which resource sync serves in place of
/// bakes of its own.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq)]
pub struct HostBakes {
    pub lightmap: Option<u64>,
    pub cells: Option<u64>,
}

pub struct HostCommandsPlugin;

impl Plugin for HostCommandsPlugin {
    fn build(&self, app: &mut App) {
        crate::common::channels::ensure(app);
        app.register_message::<HostMap>().add_direction(NetworkDirection::ClientToServer);
        app.register_message::<HostCommand>().add_direction(NetworkDirection::ClientToServer);
        app.register_message::<HostPostcards>().add_direction(NetworkDirection::ClientToServer);
        app.init_resource::<SentToServer>().add_systems(
            Update,
            (send_what_changed, ask_the_server_for_the_mode)
                .chain()
                .run_if(is_the_hosts_window)
                // Before the mode is followed, so a request and the answer to an older one do not
                // cross in one frame.
                .before(crate::common::match_state::AnnounceMode),
        );
        // In `PreUpdate`, beside round prep's hold, so a request is taken before `StateTransition`.
        app.add_systems(
            PreUpdate,
            take_mode_requests
                .run_if(is_the_hosts_window)
                .after(crate::tool::round_prep::hold_the_round_for_its_bakes),
        );
    }
}

pub fn is_the_hosts_window(role: Option<Res<NetRole>>) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    return role.is_some_and(|role| matches!(*role, NetRole::Host { .. }));
    #[cfg(target_arch = "wasm32")]
    {
        let _ = role;
        false
    }
}

/// Seconds between two map sends while the map is being edited, as `map_sync` resends to clients.
const RESEND_INTERVAL: f32 = 0.25;

/// What was last sent, so only a change is sent again. Cleared on each new connection.
#[derive(Resource, Default)]
struct SentToServer {
    connected: bool,
    map: Option<HostMap>,
    /// The map changed since it was last sent.
    map_changed: bool,
    since: f32,
    round: Option<RoundSettings>,
    listing: Option<ServerListing>,
    lightmap: Option<Option<u64>>,
    cells: Option<Option<u64>>,
    paths: Option<Vec<(crate::editor::editable::FeatureId, Vec<Vec<Vec3>>)>>,
    postcards: Option<u64>,
    /// [`crate::tool::nav_bake::NavBake::written`] when last told.
    nav_written: Option<u64>,
    /// A mode asked for and not yet answered.
    asked: Option<AppMode>,
}

/// The window's own mode requests, taken before they apply: a pending Play or map editor that the
/// server has not stated is asked of the server instead. Round prep's hold runs first, so a round
/// asked for with its bakes behind is held until they land and then asked for here.
fn take_mode_requests(
    mut next: ResMut<NextState<AppMode>>,
    server: Res<ServerMode>,
    current: Res<State<AppMode>>,
    mut sent: ResMut<SentToServer>,
) {
    let NextState::Pending(wanted) = *next else { return };
    let wanted_play = wanted == AppMode::Play;
    let server_plays = server.0 == Some(AppMode::Play);
    let is_request = (wanted_play && !server_plays) || (*current.get() == AppMode::Play && !wanted_play && server_plays);
    if is_request {
        next.reset();
        sent.asked = Some(if wanted_play { AppMode::Play } else { AppMode::Editor });
    }
}

#[allow(clippy::too_many_arguments)]
fn send_what_changed(
    time: Res<Time<Real>>,
    mode: Res<State<AppMode>>,
    timeline: Option<Res<FeatureTimeline>>,
    metadata: Option<Res<MapMetadata>>,
    file: Option<Res<CurrentFilePath>>,
    round: Option<Res<RoundSettings>>,
    listing: Option<Res<ServerListing>>,
    player: Option<Res<crate::common::player_settings::PlayerSettings>>,
    (sun, cells): (Option<Res<crate::tool::sun_bake::SunBake>>, Option<Res<crate::tool::cell_bake::CellBake>>),
    postcards: Option<Res<crate::common::postcard_sync::PostcardFiles>>,
    nav: Option<Res<crate::tool::nav_bake::NavBake>>,
    (lines, relaid): (Query<&crate::editor::path::PathLine>, Query<(), Changed<crate::editor::path::PathLine>>),
    mut sent: ResMut<SentToServer>,
    mut links: Query<
        (&mut MessageSender<HostMap>, &mut MessageSender<HostCommand>, &mut MessageSender<HostPostcards>),
        (With<Client>, With<Connected>, With<crate::common::net_transport::NetLink>),
    >,
) {
    let Ok((mut maps, mut commands, mut cards)) = links.single_mut() else {
        sent.connected = false;
        return;
    };
    if !sent.connected {
        // A mode asked for before the link was up is still asked for.
        *sent = SentToServer { connected: true, asked: sent.asked, ..default() };
    }
    sent.since += time.delta_secs();

    if timeline.as_ref().is_some_and(|timeline| timeline.is_changed())
        || metadata.as_ref().is_some_and(|metadata| metadata.is_changed())
        || file.as_ref().is_some_and(|file| file.is_changed())
    {
        sent.map_changed = true;
    }
    // The map never changes in a round, so it is only sent from the editor.
    if *mode.get() != AppMode::Play
        && let (Some(timeline), Some(metadata)) = (timeline.as_deref(), metadata.as_deref())
        && (sent.map.is_none()
            || sent.asked.is_some()
            || (sent.since >= RESEND_INTERVAL && sent.map_changed))
    {
        sent.map_changed = false;
        // Also when nothing differs: the panels mark the metadata changed every frame, which
        // would otherwise encode the map every frame once the interval had passed.
        let asked_for = sent.map.is_none() || sent.asked.is_some();
        if !asked_for {
            sent.since = 0.0;
        }
        match crate::editor::save::to_text(timeline, metadata) {
            Ok(text) => {
                let map = HostMap {
                    blueprint: text.into_bytes(),
                    opened: timeline.adoptions(),
                    path: file.as_deref().and_then(|file| file.path.clone()),
                };
                if sent.map.as_ref() != Some(&map) {
                    debug!("Sending the map to our server: {} bytes", map.blueprint.len());
                    maps.send::<ControlChannel>(map.clone());
                    sent.map = Some(map);
                    sent.since = 0.0;
                }
            }
            Err(error) => error!("Could not encode the map for our server: {error}"),
        }
    }
    if let Some(round) = round.as_deref().copied()
        && sent.round != Some(round)
    {
        commands.send::<ControlChannel>(HostCommand::RoundSettings(round));
        sent.round = Some(round);
    }
    let listing_moved = listing.as_ref().is_some_and(|listing| listing.is_changed())
        || player.as_ref().is_some_and(|player| player.is_changed())
        || sent.listing.is_none();
    if let Some(listing) = listing.as_deref().filter(|_| listing_moved) {
        let mut listing = listing.clone();
        if listing.name.trim().is_empty() {
            listing.name = player.as_deref().map(|player| player.name.trim().to_owned()).unwrap_or_default();
        }
        if sent.listing.as_ref() != Some(&listing) {
            commands.send::<ControlChannel>(HostCommand::Listing(listing.clone()));
            sent.listing = Some(listing);
        }
    }
    let lightmap = sun.as_deref().and_then(|sun| sun.baked_hash());
    if sent.lightmap != Some(lightmap) {
        commands.send::<ControlChannel>(HostCommand::Lightmap(lightmap));
        sent.lightmap = Some(lightmap);
    }
    let cells = cells.as_deref().and_then(|cells| cells.baked_hash());
    if sent.cells != Some(cells) {
        commands.send::<ControlChannel>(HostCommand::Cells(cells));
        sent.cells = Some(cells);
    }
    let paths_moved = timeline.as_ref().is_some_and(|timeline| timeline.is_changed()) || !relaid.is_empty() || sent.paths.is_none();
    if let Some(timeline) = timeline.as_deref().filter(|_| paths_moved) {
        let paths = draped_paths(timeline, &lines);
        if sent.paths.as_ref() != Some(&paths) {
            debug!("Sending our server {} path line(s)", paths.len());
            commands.send::<ControlChannel>(HostCommand::PathLines(paths.clone()));
            sent.paths = Some(paths);
        }
    }
    if let Some(postcards) = postcards.as_deref()
        && sent.postcards != Some(postcards.generation)
    {
        cards.send::<BulkChannel>(HostPostcards { pngs: postcards.pngs.clone() });
        sent.postcards = Some(postcards.generation);
    }
    if let Some(nav) = nav.as_deref()
        && sent.nav_written != Some(nav.written())
    {
        commands.send::<ControlChannel>(HostCommand::BakesLanded);
        sent.nav_written = Some(nav.written());
    }
}

/// Each feature's `PathLine`, in timeline order.
pub fn draped_paths(
    timeline: &FeatureTimeline,
    lines: &Query<&crate::editor::path::PathLine>,
) -> Vec<(crate::editor::editable::FeatureId, Vec<Vec<Vec3>>)> {
    timeline
        .feature_order()
        .iter()
        .filter_map(|id| {
            let entity = timeline.get_feature(id)?.object().entity()?;
            lines.get(entity).ok().map(|line| (*id, line.0.clone()))
        })
        .collect()
}

/// Sends a mode request, after the map it is for.
fn ask_the_server_for_the_mode(
    mut sent: ResMut<SentToServer>,
    mut links: Query<&mut MessageSender<HostCommand>, (With<Client>, With<Connected>, With<crate::common::net_transport::NetLink>)>,
) {
    let Ok(mut commands) = links.single_mut() else { return };
    let Some(asked) = sent.asked.take() else { return };
    info!("Asking our server for {}", asked.name());
    commands.send::<ControlChannel>(if asked == AppMode::Play { HostCommand::Play } else { HostCommand::EndRound });
}

/// Sends [`HostCommand::Close`] on the host's link, as closing begins.
pub fn ask_to_close(sender: &mut MessageSender<HostCommand>) {
    sender.send::<ControlChannel>(HostCommand::Close);
}

/// For the server's half: the host's mode request, as the server's `AppMode` it asks for.
pub fn mode_asked(command: &HostCommand) -> Option<AppMode> {
    match command {
        HostCommand::Play => Some(AppMode::Play),
        HostCommand::EndRound => Some(AppMode::Editor),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails if a host command cannot cross the wire, which Lightyear encodes with postcard.
    #[test]
    fn host_commands_survive_the_wire_encoding() {
        for command in [
            HostCommand::Play,
            HostCommand::RoundSettings(RoundSettings::default()),
            HostCommand::Listing(ServerListing { name: "Host".into(), ..default() }),
            HostCommand::Lightmap(Some(7)),
            HostCommand::Cells(Some(8)),
            HostCommand::PathLines(vec![]),
            HostCommand::BakesLanded,
            HostCommand::Close,
        ] {
            let bytes = postcard::to_allocvec(&command).unwrap();
            assert_eq!(postcard::from_bytes::<HostCommand>(&bytes).unwrap(), command);
        }
        let map = HostMap { blueprint: b"(features: [])".to_vec(), opened: 3, path: Some("assets/user/blueprints/a.gmb".into()) };
        assert_eq!(postcard::from_bytes::<HostMap>(&postcard::to_allocvec(&map).unwrap()).unwrap(), map);
    }
}
