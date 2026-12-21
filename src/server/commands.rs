//! The server's half of [`crate::common::host_commands`]: what the host's window asks, believed
//! from the [`HostLink`] alone.

use bevy::prelude::*;
use lightyear::prelude::*;

use super::HostLink;
use crate::common::app_mode::AppMode;
use crate::common::host_commands::{mode_asked, HostBakes, HostCommand, HostMap, HostPostcards};
use crate::common::net::NetRequest;
use crate::editor::editable::FeatureTimeline;
use crate::editor::map_metadata::MapMetadata;
use crate::editor::panels::CurrentFilePath;
use crate::editor::save::SavedMetadata;
use crate::tool::room::CalculateRoomGeometry;

/// The map the server opens with, applied as the first [`HostMap`] once the timeline exists.
#[derive(Resource, Default)]
pub struct OpeningMap(pub Option<HostMap>);

/// [`HostMap::opened`] of the map the server holds: a new count is another map, opened afresh.
#[derive(Resource, Default)]
struct OpenedCount(Option<u64>);

/// The host's draped path lines, by path feature; laid on the server's path entities as they
/// stand, since a map change rebuilds them.
#[derive(Resource, Default)]
struct HostPathLines(Vec<(crate::editor::editable::FeatureId, Vec<Vec<Vec3>>)>);

/// The host asked the server to close: it exits once its clients have been told.
#[derive(Resource, Default)]
pub struct Closing(bool);

pub fn server_side(app: &mut App) {
    app.init_resource::<OpeningMap>()
        .init_resource::<Closing>()
        .init_resource::<OpenedCount>()
        .init_resource::<HostBakes>()
        .init_resource::<HostPathLines>()
        .add_systems(
            Update,
            (open_the_map, take_the_hosts_map, take_the_hosts_commands, take_the_hosts_postcards, lay_the_hosts_paths).chain(),
        );
}

fn open_the_map(
    mut opening: ResMut<OpeningMap>,
    mut opened: ResMut<OpenedCount>,
    mut timeline: ResMut<FeatureTimeline>,
    mut metadata: ResMut<MapMetadata>,
    mut file: ResMut<CurrentFilePath>,
    mut bake: MessageWriter<CalculateRoomGeometry>,
) {
    if let Some(map) = opening.0.take() {
        opened.0 = Some(map.opened);
        apply(&map, true, &mut timeline, &mut metadata, &mut file, &mut bake);
    }
}

fn take_the_hosts_map(
    mut links: Query<&mut MessageReceiver<HostMap>, With<HostLink>>,
    mut timeline: ResMut<FeatureTimeline>,
    mut metadata: ResMut<MapMetadata>,
    mut file: ResMut<CurrentFilePath>,
    mut bake: MessageWriter<CalculateRoomGeometry>,
    mut opened: ResMut<OpenedCount>,
) {
    for mut receiver in &mut links {
        for map in receiver.receive() {
            // The map opened with is sent again on connecting, and is not another.
            let another = opened.0 != Some(map.opened);
            opened.0 = Some(map.opened);
            apply(&map, another, &mut timeline, &mut metadata, &mut file, &mut bake);
        }
    }
}

/// `another` is a map opened afresh, which evicts what was kept for the last; otherwise only the
/// features whose text differs are rebuilt.
pub(super) fn apply(
    map: &HostMap,
    another: bool,
    timeline: &mut FeatureTimeline,
    metadata: &mut MapMetadata,
    file: &mut CurrentFilePath,
    bake: &mut MessageWriter<CalculateRoomGeometry>,
) {
    if map.blueprint.is_empty() {
        return;
    }
    let incoming = match std::str::from_utf8(&map.blueprint).map_err(|error| error.to_string()).and_then(crate::editor::save::parse) {
        Ok(incoming) => incoming,
        Err(error) => {
            error!("The map would not read: {error}");
            return;
        }
    };
    if file.path != map.path {
        file.path = map.path.clone();
    }
    if !SavedMetadata::of(&incoming.metadata).matches(metadata) {
        *metadata = incoming.metadata;
    }
    let rooms_touched = if another {
        info!("Opening a map: {} feature(s)", incoming.timeline.feature_order().len());
        timeline.adopt(incoming.timeline);
        true
    } else {
        timeline.adopt_changes(incoming.timeline)
    };
    if rooms_touched {
        bake.write(CalculateRoomGeometry);
    }
}

#[allow(clippy::too_many_arguments)]
fn take_the_hosts_commands(
    mut commands: Commands,
    mut links: Query<&mut MessageReceiver<HostCommand>, With<HostLink>>,
    mode: Res<State<AppMode>>,
    mut next: ResMut<NextState<AppMode>>,
    mut bakes: ResMut<HostBakes>,
    mut paths: ResMut<HostPathLines>,
    mut closing: ResMut<Closing>,
    mut requests: MessageWriter<NetRequest>,
    mut exit: MessageWriter<AppExit>,
    mut look: MessageWriter<crate::tool::nav_bake::LookInTheCache>,
) {
    // Only the frame's last mode request counts, so `EndRound` then `Play` keeps the round going.
    let mut wanted = None;
    for mut receiver in &mut links {
        for command in receiver.receive() {
            if let Some(asked) = mode_asked(&command) {
                wanted = Some(asked);
                continue;
            }
            match command {
                HostCommand::Play | HostCommand::EndRound => {}
                HostCommand::RoundSettings(round) => commands.insert_resource(round),
                HostCommand::Listing(listing) => commands.queue(move |world: &mut World| {
                    if world.get_resource::<crate::common::round_settings::ServerListing>()
                        .is_some_and(|old| old.relayed != listing.relayed || old.listed != listing.listed) {
                        world.remove_resource::<crate::common::relay_native::LiveListing>();
                    }
                    world.insert_resource(listing);
                }),
                HostCommand::Lightmap(hash) => bakes.lightmap = hash,
                HostCommand::Cells(hash) => bakes.cells = hash,
                HostCommand::PathLines(lines) => paths.0 = lines,
                HostCommand::BakesLanded => {
                    look.write(crate::tool::nav_bake::LookInTheCache);
                }
                HostCommand::Close => {
                    if !closing.0 {
                        info!("The host asks the server to close");
                        close(&mut closing, &mut requests, &mut exit);
                    }
                }
            }
        }
    }
    if let Some(wanted) = wanted
        && wanted != *mode.get()
    {
        info!("The host asks for {}", wanted.name());
        next.set(wanted);
    }
}

/// Tells the clients and exits. The exit is kept back until the clients are told
/// (`close_the_server_before_quitting`).
fn close(closing: &mut Closing, requests: &mut MessageWriter<NetRequest>, exit: &mut MessageWriter<AppExit>) {
    closing.0 = true;
    requests.write(NetRequest::GoSolo);
    exit.write(AppExit::Success);
}

/// A dedicated server's stop signal (SIGTERM, Ctrl+C): the sender is the signal handler's.
#[derive(Resource)]
pub struct StopAsked(pub crossbeam_channel::Receiver<()>);

/// Closes as a host's `Close` does. A second signal while closing exits at once.
pub fn close_when_asked(
    asked: Res<StopAsked>,
    mut closing: ResMut<Closing>,
    mut requests: MessageWriter<NetRequest>,
    mut exit: MessageWriter<AppExit>,
    mut commands: Commands,
) {
    if asked.0.try_recv().is_err() {
        return;
    }
    if closing.0 {
        warn!("Asked to stop again; exiting without waiting for the clients");
        commands.queue(|world: &mut World| {
            crate::common::log_file::close(world);
            std::process::exit(1);
        });
        return;
    }
    info!("Asked to stop; closing the server");
    close(&mut closing, &mut requests, &mut exit);
}

fn take_the_hosts_postcards(
    mut links: Query<&mut MessageReceiver<HostPostcards>, With<HostLink>>,
    files: Option<ResMut<crate::common::postcard_sync::PostcardFiles>>,
) {
    let Some(mut files) = files else { return };
    for mut receiver in &mut links {
        for postcards in receiver.receive() {
            debug!("The host sent {} postcard(s)", postcards.pngs.len());
            files.pngs = postcards.pngs;
            files.generation += 1;
        }
    }
}

/// `drape_paths` drapes a changed curve onto the server's unbaked rooms; this puts the host's line
/// back.
fn lay_the_hosts_paths(
    mut commands: Commands,
    paths: Res<HostPathLines>,
    timeline: Res<FeatureTimeline>,
    lines: Query<&crate::editor::path::PathLine>,
    relaid: Query<(), Changed<crate::editor::path::PathLine>>,
) {
    if !paths.is_changed() && !timeline.is_changed() && relaid.is_empty() {
        return;
    }
    for (id, line) in &paths.0 {
        let Some(entity) = timeline.get_feature(id).and_then(|feature| feature.object().entity()) else { continue };
        if lines.get(entity).is_ok_and(|laid| laid.0 == *line) {
            continue;
        }
        if let Ok(mut entity) = commands.get_entity(entity) {
            entity.insert(crate::editor::path::PathLine(line.clone()));
        }
    }
}
