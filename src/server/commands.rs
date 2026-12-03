//! The server's half of [`crate::common::host_commands`]: what the host's window asks, believed
//! from the [`HostLink`] alone.

use bevy::prelude::*;
use lightyear::prelude::*;

use super::HostLink;
use crate::common::app_mode::AppMode;
use crate::common::host_commands::{mode_asked, HostCommand, HostLightmap, HostMap, HostPostcards};
use crate::common::net::NetRequest;
use crate::editor::editable::FeatureTimeline;
use crate::editor::map_metadata::MapMetadata;
use crate::editor::panels::CurrentFilePath;
use crate::editor::save::SavedMetadata;
use crate::tool::room::CalculateRoomGeometry;

/// The map the server opens with, applied as the first [`HostMap`] once the timeline exists.
#[derive(Resource, Default)]
pub struct OpeningMap(pub Option<HostMap>);

/// The host's draped path lines, by path feature; laid on the server's path entities as they
/// stand, since a map change rebuilds them.
#[derive(Resource, Default)]
struct HostPathLines(Vec<(crate::editor::editable::FeatureId, Vec<Vec<Vec3>>)>);

/// The host asked the server to close: it exits once its clients have been told.
#[derive(Resource, Default)]
struct Closing(bool);

pub fn server_side(app: &mut App) {
    app.init_resource::<OpeningMap>()
        .init_resource::<Closing>()
        .init_resource::<HostLightmap>()
        .init_resource::<HostPathLines>()
        .add_systems(
            Update,
            (open_the_map, take_the_hosts_map, take_the_hosts_commands, take_the_hosts_postcards, lay_the_hosts_paths).chain(),
        );
}

fn open_the_map(
    mut opening: ResMut<OpeningMap>,
    mut timeline: ResMut<FeatureTimeline>,
    mut metadata: ResMut<MapMetadata>,
    mut file: ResMut<CurrentFilePath>,
    mut bake: MessageWriter<CalculateRoomGeometry>,
) {
    if let Some(map) = opening.0.take() {
        apply(&map, true, &mut timeline, &mut metadata, &mut file, &mut bake);
    }
}

fn take_the_hosts_map(
    mut links: Query<&mut MessageReceiver<HostMap>, With<HostLink>>,
    mut timeline: ResMut<FeatureTimeline>,
    mut metadata: ResMut<MapMetadata>,
    mut file: ResMut<CurrentFilePath>,
    mut bake: MessageWriter<CalculateRoomGeometry>,
    mut opened: Local<Option<u64>>,
) {
    for mut receiver in &mut links {
        for map in receiver.receive() {
            // The first message is the map opened with, sent again on connecting.
            let another = opened.is_some_and(|opened| opened != map.opened);
            *opened = Some(map.opened);
            apply(&map, another, &mut timeline, &mut metadata, &mut file, &mut bake);
        }
    }
}

/// `another` is a map opened afresh, which evicts what was kept for the last; otherwise only the
/// features whose text differs are rebuilt.
fn apply(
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
            error!("The host's map would not read: {error}");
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
        info!("Opening the host's map: {} feature(s)", incoming.timeline.feature_order().len());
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
    mut lightmap: ResMut<HostLightmap>,
    mut paths: ResMut<HostPathLines>,
    mut closing: ResMut<Closing>,
    mut requests: MessageWriter<NetRequest>,
    mut exit: MessageWriter<AppExit>,
) {
    for mut receiver in &mut links {
        for command in receiver.receive() {
            if let Some(wanted) = mode_asked(&command) {
                if wanted != *mode.get() {
                    info!("The host asks for {}", wanted.name());
                    next.set(wanted);
                }
                continue;
            }
            match command {
                HostCommand::Play | HostCommand::EndRound => {}
                HostCommand::RoundSettings(round) => commands.insert_resource(round),
                HostCommand::Listing(listing) => commands.insert_resource(listing),
                HostCommand::Lightmap(hash) => {
                    if lightmap.0 != hash {
                        lightmap.0 = hash;
                    }
                }
                HostCommand::PathLines(lines) => paths.0 = lines,
                HostCommand::Close => {
                    if !closing.0 {
                        info!("The host asks the server to close");
                        closing.0 = true;
                        // Held until the clients are told (`close_the_server_before_quitting`).
                        requests.write(NetRequest::GoSolo);
                        exit.write(AppExit::Success);
                    }
                }
            }
        }
    }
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

fn lay_the_hosts_paths(
    mut commands: Commands,
    paths: Res<HostPathLines>,
    timeline: Res<FeatureTimeline>,
    lines: Query<&crate::editor::path::PathLine>,
) {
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
