//! What the server's `App` is made of.

use bevy::prelude::*;

use super::{HostIo, ServerSetup};
use crate::common::app_mode::StartInPlay;
use crate::common::net::NetRole;

/// The server app: the game's simulation with no window, renderer, egui or audio, as `Listen` on
/// `setup.port`.
pub fn app(setup: ServerSetup, io: HostIo) -> App {
    let mut app = App::new();
    headless_base(&mut app);
    app.insert_resource(io);
    authority(&mut app, setup);
    app
}

/// The authority on `setup`, onto an app that has [`headless_base`].
pub fn authority(app: &mut App, setup: ServerSetup) {
    app.insert_resource(NetRole::Listen { port: setup.port })
        .insert_resource(StartInPlay(setup.start_in_play))
        .insert_resource(setup.round)
        .insert_resource(setup.listing.clone())
        .insert_resource(crate::common::round_settings::BotsAtStartup(setup.bots))
        .insert_resource(crate::game::rounds::QuitAfterRounds(setup.rounds))
        .insert_resource(crate::common::game_rules::PlayAs(setup.play_as));
    if setup.record_rounds {
        app.init_resource::<crate::game::telemetry::RecordRounds>();
    }
    let key = match &setup.live_dir {
        Some(dir) => crate::common::auth::server_key::ServerKey::in_folder(dir).unwrap_or_else(|error| {
            // Players can still join; tickets fetched for this run's key stop working when it ends.
            error!("Could not read or write the server key, so this run makes its own: {error}");
            crate::common::auth::server_key::ServerKey::fresh()
        }),
        None => crate::common::auth::server_key::ServerKey::fresh(),
    };
    match setup.auth.url() {
        Some(url) => info!("Accepting sign-ins from {url}"),
        None => info!("Auth is inactive: players' names are believed"),
    }
    app.insert_resource(key).insert_resource(crate::common::auth::join::ServerAuth::new(setup.auth));
    if let Some(dir) = setup.live_dir {
        app.insert_resource(crate::common::live_config::LiveConfig { dir })
            .add_systems(Startup, create_the_live_files);
    }
    app.add_plugins(crate::common::relay_native::HostRelayPlugin);
    simulation(app);
    app.insert_resource(super::commands::OpeningMap(Some(setup.map)));
}

fn create_the_live_files(live: Res<crate::common::live_config::LiveConfig>) {
    if let Err(error) = live.create_missing() {
        warn!("Could not create the operator and ban lists: {error}");
    }
}

/// What every headless app needs before the game: time, states, input resources nothing presses,
/// and assets with the types the simulation makes (prop meshes for colliders, clips for the
/// head box) registered without a renderer.
pub fn headless_base(app: &mut App) {
    app.add_plugins((
        MinimalPlugins,
        bevy::state::app::StatesPlugin,
        bevy::input::InputPlugin,
        bevy::asset::AssetPlugin::default(),
        bevy::mesh::MeshPlugin,
        // Debug views are drawn as gizmos by systems the simulation's plugins add; nothing draws
        // them here.
        bevy::gizmos::GizmoPlugin,
    ));
    app.init_asset::<Image>()
        .init_asset::<StandardMaterial>()
        .init_asset::<crate::common::air_lit::LitMaterial>()
        .init_asset::<crate::common::skeleton::clip::Clip>();
}

/// The authority's plugins, both in the server app and in tests that stand one up.
pub fn simulation(app: &mut App) {
    app.add_plugins(crate::common::net::NetPlugin)
        .add_plugins(crate::common::net_transport::NetTransportPlugin)
        .add_plugins(crate::editor::editable::EditorStepsPlugin)
        .add_plugins(crate::game::GamePlugin)
        .add_plugins(crate::game::skeleton::SkeletonPlugin)
        .add_plugins(crate::game::world_prop::WorldPropPlugin)
        .add_plugins(crate::game::match_cycle::MatchCyclePlugin)
        .add_plugins((
            crate::game::net_bodies::NetBodiesPlugin,
            crate::game::bot::BotPlugin,
            crate::game::path_walker::PathWalkerPlugin,
            crate::game::creep::CreepPlugin,
            crate::game::bot_sense::BotSensePlugin,
            crate::game::bot_think::BotThinkPlugin,
            crate::game::bot_fight::BotFightPlugin,
        ))
        .add_plugins(crate::common::lan_discovery::LanDiscoveryPlugin)
        .add_plugins(super::sight::SightPlugin)
        // The nav graph and its sightlines, read from `cache/nav/`; baked in the background only
        // when the window's bake has not written them. No room meshes: collision is built from
        // the rooms themselves.
        .init_resource::<crate::tool::bake_job::BakeProgress>()
        .add_message::<crate::tool::room::CalculateRoomGeometry>()
        .configure_sets(OnEnter(crate::common::app_mode::AppMode::Play), crate::tool::bakes::BakeSystems::All)
        .add_plugins(crate::tool::nav_bake::NavBakePlugin)
        .add_plugins(crate::tool::animation_grid::AnimationGridPlugin)
        .insert_resource(crate::game::respawn::NobodyHere)
        .init_resource::<crate::editor::panels::CurrentFilePath>()
        .init_resource::<super::HostedStatus>()
        .add_systems(Update, (super::link_the_host, super::report_hosted_status));
    super::commands::server_side(app);
}
