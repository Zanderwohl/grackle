use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};



use super::*;
use crate::common::app_mode::AppMode;
use crate::common::net::NetRole;
use crate::common::net_transport::NetStatus;
use crate::game::player::{LocalPlayer, PhysicsBody, Player};
use crate::tool::room::Room;

/// Systems skipped for a missing parameter, one record per test, since tests run in parallel.
static SKIPPED: [Mutex<BTreeSet<String>>; 3] = [const { Mutex::new(BTreeSet::new()) }; 3];
const SPIKE: usize = 0;
const EVERY_SYSTEM: usize = 1;
const HARNESS: usize = 2;

fn note_skipped<const RECORD: usize>(error: bevy::ecs::error::BevyError, context: bevy::ecs::error::ErrorContext) {
    let first_line = error.to_string().lines().next().unwrap_or_default().to_owned();
    SKIPPED[RECORD].lock().unwrap().insert(format!("{} — {first_line}", context.name()));
}

fn floor() -> Room {
    Room::new(Vec3::new(-20.0, 0.0, -20.0), Vec3::new(20.0, 6.0, 20.0))
}

/// The plugins both ends share: the game headless, with the transport.
/// `skipped` records systems skipped for a missing parameter; the window and remote apps here have
/// no editor, so they pass `ignore`.
fn game_app(role: NetRole, skipped: fn(bevy::ecs::error::BevyError, bevy::ecs::error::ErrorContext)) -> App {
    game_app_in(role, skipped, floor())
}

fn game_app_in(role: NetRole, skipped: fn(bevy::ecs::error::BevyError, bevy::ecs::error::ErrorContext), room: Room) -> App {
    let mut app = App::new();
    app.set_error_handler(skipped);
    app.add_plugins((
        MinimalPlugins,
        bevy::state::app::StatesPlugin,
        bevy::input::InputPlugin,
        bevy::asset::AssetPlugin::default(),
    ))
    .add_plugins(crate::common::net::NetPlugin)
    .add_plugins(crate::common::net_transport::NetTransportPlugin)
    .add_plugins(crate::game::GamePlugin)
    .add_plugins(crate::game::net_bodies::NetBodiesPlugin)
    .insert_resource(role)
    .insert_resource(crate::common::game_rules::GameRules(crate::common::game_rules::ModeRules {
        classes: vec![crate::common::class::Class::Mercenary],
        ..default()
    }));
    app.world_mut().spawn(room);
    app
}

/// How far the server has moved any body from where it first saw it, in millimeters.
static SERVER_WALKED_MM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn measure_on_the_server(bodies: Query<(Entity, &PhysicsBody), With<Player>>, mut first: Local<bevy::platform::collections::HashMap<Entity, Vec3>>) {
    for (body, at) in &bodies {
        let from = *first.entry(body).or_insert(at.current);
        let mm = (from.distance(at.current) * 1000.0) as u32;
        SERVER_WALKED_MM.fetch_max(mm, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The spike's server has no host commands, so it starts the round itself.
fn play_at_once(mut next: ResMut<NextState<AppMode>>, mut done: Local<bool>) {
    if !std::mem::replace(&mut *done, true) {
        next.set(AppMode::Play);
    }
}

fn spike_server(setup: ServerSetup, io: HostIo) -> App {
    let mut app = game_app(NetRole::Listen { port: setup.port }, note_skipped::<SPIKE>);
    app.insert_resource(io)
        .init_resource::<HostedStatus>()
        .add_systems(Update, (link_the_host, report_hosted_status, measure_on_the_server, play_at_once));
    app
}

/// The host's window reports its server's status: `Hosting` once the server listens.
fn hosting(status: &NetStatus) -> bool {
    matches!(status, NetStatus::Hosting { .. })
}

fn free_port() -> u16 {
    std::net::UdpSocket::bind("0.0.0.0:0").and_then(|socket| socket.local_addr()).expect("a free port").port()
}

/// The spike for area E: a server app on its own thread, the window as its client over the
/// crossbeam link, and the window's body walking forward on the server's say-so.
#[test]
fn a_body_walks_on_a_server_thread() {
    let mut window = game_app(NetRole::Host { port: free_port() }, note_skipped::<SPIKE>);
    window.insert_resource(HostRecipe(spike_server));
    window.finish();
    window.cleanup();

    let frame = std::time::Duration::from_millis(50);
    let start = Instant::now();
    let mut chose = false;
    let mut walked_from: Option<Vec3> = None;
    let mut positions_seen = 0usize;
    let mut last_seen: Option<Vec3> = None;
    let mut log = Vec::new();
    while start.elapsed().as_secs_f32() < 15.0 {
        window.update();
        let world = window.world_mut();
        let status = world.resource::<NetStatus>().clone();
        let mode = *world.resource::<State<AppMode>>().get();
        if log.last().is_none_or(|(s, m)| *s != status || *m != mode) {
            log.push((status.clone(), mode));
        }
        if hosting(&status) && mode == AppMode::Play && !chose {
            world.write_message(crate::game::team_choice::ChooseTeam {
                choice: crate::game::team_choice::TeamChoice::Random,
                from: crate::game::respawn::Seat::Choosing,
            });
            chose = true;
        }
        let ours = world.query_filtered::<&PhysicsBody, (With<Player>, With<LocalPlayer>)>().iter(world).next().map(|body| body.current);
        if let Some(at) = ours {
            world.resource_mut::<ButtonInput<KeyCode>>().press(KeyCode::KeyW);
            walked_from.get_or_insert(at);
            if last_seen != Some(at) {
                positions_seen += 1;
                last_seen = Some(at);
            }
            if at.distance(walked_from.unwrap()) > 3.0 {
                break;
            }
        }
        std::thread::sleep(frame);
    }

    let bodies = {
        let world = window.world_mut();
        world.query_filtered::<Entity, With<Player>>().iter(world).count()
    };
    let report = {
        let world = window.world_mut();
        let mut thread = world.query::<&mut ServerThread>();
        thread.iter_mut(world).next().map(|mut thread| thread.report())
    };
    let skipped: Vec<String> = SKIPPED[SPIKE].lock().unwrap().iter().cloned().collect();
    eprintln!("status and mode over time: {log:?}");
    eprintln!("bodies on the window: {bodies}; distinct positions: {positions_seen}; report: {report:?}");
    eprintln!("skipped systems ({}):\n  {}", skipped.len(), skipped.join("\n  "));
    let walked = walked_from.zip(last_seen).map_or(0.0, |(from, to)| from.distance(to));
    assert!(walked > 3.0, "the body walked {walked} m");
    let on_server = SERVER_WALKED_MM.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0;
    eprintln!("the server moved it {on_server} m");
    assert!(on_server > 2.0, "the server moved the body {on_server} m");
}

/// The server app as hosting builds it, on a shipped map with bots, run through the editor, a
/// round and back: every system it schedules must find what it asks for, or the error handler
/// records it.
#[test]
fn the_server_app_runs_every_system() {
    let text = std::fs::read("assets/default/blueprints/arena.gmb").expect("the arena map");
    let mut setup = ServerSetup::for_map(free_port(), crate::common::host_commands::HostMap {
        blueprint: text,
        opened: 1,
        path: Some("assets/default/blueprints/arena.gmb".into()),
    });
    setup.bots = 3;
    setup.round.bot_only_matches = true;
    setup.round.bot_fill = true;
    setup.round.pre_game_length = 0.5;
    let (_window_half, server_half) = CrossbeamIo::new_pair();
    let mut server = app(setup, HostIo(server_half));
    server.set_error_handler(note_skipped::<EVERY_SYSTEM>);
    server.insert_resource(TimeUpdateStrategy::FixedTimesteps(1));
    server.finish();
    server.cleanup();

    let mut rooms = 0;
    let mut bodies = 0;
    for tick in 0..700 {
        if tick == 40 {
            server.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        }
        if tick == 640 {
            server.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Editor);
        }
        server.update();
        if tick == 600 {
            let world = server.world_mut();
            rooms = world.query_filtered::<Entity, With<Room>>().iter(world).count();
            bodies = world.query_filtered::<Entity, With<Player>>().iter(world).count();
            let seats = world.query_filtered::<Entity, With<crate::game::bot::BotSeat>>().iter(world).count();
            let phase = world.get_resource::<State<crate::common::match_phase::MatchPhase>>().map(|phase| format!("{:?}", phase.get()));
            let progress = world.get_resource::<crate::tool::bake_job::BakeProgress>().map(|progress| progress.iter().map(|(kind, status)| format!("{kind:?}: {:?}", status.state)).collect::<Vec<_>>());
            eprintln!("seats {seats}, phase {phase:?}, bakes {progress:?}");
            eprintln!("at tick {tick}: {rooms} room(s), {bodies} bodies, mode {:?}", world.resource::<State<AppMode>>().get());
        }
    }
    let all: Vec<String> = SKIPPED[EVERY_SYSTEM].lock().unwrap().iter().cloned().collect();
    assert!(rooms > 0, "the host's map was never opened");
    assert!(bodies > 0, "no bot was given a body");
    assert!(all.is_empty(), "systems skipped ({}):\n  {}", all.len(), all.join("\n  "));
}

/// The arena with bots, started by the window's own Play.
fn arena_server(mut setup: ServerSetup, io: HostIo) -> App {
    setup.map = crate::common::host_commands::HostMap {
        blueprint: std::fs::read("assets/default/blueprints/arena.gmb").expect("the arena map"),
        opened: 1,
        path: Some("assets/default/blueprints/arena.gmb".into()),
    };
    setup.bots = 4;
    setup.round.bot_only_matches = true;
    setup.round.bot_fill = true;
    setup.round.pre_game_length = 0.5;
    setup.play_as = Some(crate::common::class::Class::Mercenary);
    let mut server = app(setup, io);
    server.set_error_handler(note_skipped::<HARNESS>);
    server.add_systems(PostUpdate, count_changes_on_the_server);
    server
}

/// Per remote body: the server ticks of the states received, read through Lightyear's
/// replication checkpoints, and replicon ticks that had no checkpoint.
#[derive(Default, Debug)]
struct Received {
    server_ticks: BTreeSet<u32>,
    unresolved: u32,
}

static REMOTE: Mutex<Option<(std::collections::HashMap<u64, Received>, bool)>> = Mutex::new(None);

static MEASURING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn measuring() -> bool {
    MEASURING.load(std::sync::atomic::Ordering::Relaxed)
}

fn env_or(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(default)
}

/// Ticks on which the server changed each body's `PhysicsBody`, by the body's server entity bits.
static SERVER_CHANGES: Mutex<Option<std::collections::HashMap<u64, u32>>> = Mutex::new(None);

fn count_changes_on_the_server(bodies: Query<Entity, (With<Player>, Changed<PhysicsBody>)>) {
    if !measuring() {
        return;
    }
    let mut changes = SERVER_CHANGES.lock().unwrap();
    for body in &bodies {
        *changes.get_or_insert_default().entry(body.to_bits()).or_default() += 1;
    }
}

fn condition_the_link(mut links: Query<&mut Link, (With<crate::common::net_transport::NetLink>, With<lightyear::prelude::client::Client>)>, mut done: Local<bool>) {
    if *done {
        return;
    }
    for mut link in &mut links {
        link.recv.conditioner = Some(lightyear::link::LinkConditioner::new(LinkConditionerConfig {
            incoming_latency: Duration::from_millis(env_or("GRACKLE_LATENCY_MS", 20)),
            incoming_jitter: Duration::from_millis(env_or("GRACKLE_JITTER_MS", 4)),
            good_loss: env_or("GRACKLE_LOSS_PERMILLE", 10) as f32 / 1000.0,
            bad_loss: env_or("GRACKLE_LOSS_PERMILLE", 10) as f32 / 1000.0,
            good_to_bad: 0.0,
            bad_to_good: 1.0,
        }));
        *done = true;
    }
}

/// On the remote's bodies, so a mutation that arrives after a newer one is still recorded in the
/// body's history rather than discarded: the measure is what arrived, in any order.
#[derive(Component)]
struct Measured;

fn mark_bodies(mut commands: Commands, bodies: Query<Entity, Added<Player>>) {
    for body in &bodies {
        commands.entity(body).insert(Measured);
    }
}

fn count_states(
    bodies: Query<(Entity, &bevy_replicon::client::confirm_history::ConfirmHistory), With<Player>>,
    checkpoints: Res<ReplicationCheckpointMap>,
    mut last: Local<bevy::platform::collections::HashMap<Entity, bevy_replicon::shared::replicon_tick::RepliconTick>>,
) {
    let on = measuring();
    let mut remote = REMOTE.lock().unwrap();
    let (received, connected) = remote.get_or_insert_default();
    *connected |= !bodies.is_empty();
    for (body, history) in &bodies {
        let newest = history.last_tick();
        let from = last.insert(body, newest).unwrap_or(newest);
        if !on || newest == from {
            continue;
        }
        let entry = received.entry(body.to_bits()).or_default();
        // Every tick confirmed since the last frame, oldest first, within the 64 the mask holds.
        let mut tick = if newest.get() - from.get() > 63 { newest - 63 } else { from + 1 };
        loop {
            if history.contains(tick) {
                match checkpoints.get(tick) {
                    Some(server) => {
                        entry.server_ticks.insert(server.0);
                    }
                    None => entry.unresolved += 1,
                }
            }
            if tick == newest {
                break;
            }
            tick += 1;
        }
    }
}

/// Area E's measure: the host's window at 20 fps, a remote client over UDP with 20 ms each way, 4 ms
/// of jitter and 1% loss. Counts the states the remote receives per body per second, by server
/// tick, and the ticks the server thread misses while it measures. Timing, so run it alone:
/// `cargo test --lib conditioned_link -- --ignored --nocapture`.
#[test]
#[ignore]
fn conditioned_link_states_per_second() {
    let port = free_port();
    let mut window = game_app(NetRole::Host { port }, bevy::ecs::error::ignore);
    window.insert_resource(HostRecipe(arena_server));
    window.finish();
    window.cleanup();

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let remote = {
        let stop = stop.clone();
        std::thread::Builder::new()
            .name("remote client".into())
            .spawn(move || {
                // Joins once the server is listening.
                std::thread::sleep(Duration::from_secs(2));
                let mut client = game_app(NetRole::Client { host: "127.0.0.1".into(), port }, bevy::ecs::error::ignore);
                use bevy_replicon::shared::replication::receive_markers::{AppMarkerExt, MarkerConfig};
                client
                    .register_marker_with::<Measured>(MarkerConfig { need_history: true, ..default() })
                    .add_systems(Update, (condition_the_link, mark_bodies, count_states));
                client.finish();
                client.cleanup();
                let frame = Duration::from_millis(16);
                let mut next = Instant::now();
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    client.update();
                    next += frame;
                    if let Some(wait) = next.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait);
                    } else {
                        next = Instant::now();
                    }
                }
            })
            .expect("a thread for the remote client")
    };

    let frame = Duration::from_millis(50);
    let start = Instant::now();
    let mut next = Instant::now();
    let mut asked = false;
    let mut chose = false;
    let mut measured_from: Option<(Instant, TickReport)> = None;
    let mut frames = 0u32;
    let mut until = None;
    loop {
        window.update();
        let world = window.world_mut();
        let connected = hosting(world.resource::<NetStatus>());
        if connected && !asked {
            world.resource_mut::<NextState<AppMode>>().set(AppMode::Play);
            asked = true;
        }
        if connected && *world.resource::<State<AppMode>>().get() == AppMode::Play && !chose {
            world.write_message(crate::game::team_choice::ChooseTeam {
                choice: crate::game::team_choice::TeamChoice::Random,
                from: crate::game::respawn::Seat::Choosing,
            });
            chose = true;
        }
        // Back and forth, a second each way.
        let mut keys = world.resource_mut::<ButtonInput<KeyCode>>();
        keys.release_all();
        keys.press(if start.elapsed().as_secs() % 2 == 0 { KeyCode::KeyW } else { KeyCode::KeyS });

        let remote_sees = REMOTE.lock().unwrap().as_ref().is_some_and(|(_, connected)| *connected);
        if measured_from.is_none() && remote_sees && start.elapsed() > Duration::from_secs(6) {
            let report = world.query::<&mut ServerThread>().iter_mut(world).next().map(|mut thread| thread.report()).unwrap_or_default();
            measured_from = Some((Instant::now(), report));
            MEASURING.store(true, std::sync::atomic::Ordering::Relaxed);
            until = Some(Instant::now() + Duration::from_secs(10));
        }
        if measured_from.is_some() {
            frames += 1;
        }
        if until.is_some_and(|until| Instant::now() >= until) || start.elapsed() > Duration::from_secs(40) {
            break;
        }
        next += frame;
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        } else {
            next = Instant::now();
        }
    }
    MEASURING.store(false, std::sync::atomic::Ordering::Relaxed);
    let (since, before) = measured_from.expect("the remote client never saw a body");
    let seconds = since.elapsed().as_secs_f32();
    let world = window.world_mut();
    let after = world.query::<&mut ServerThread>().iter_mut(world).next().map(|mut thread| thread.report()).unwrap_or_default();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    remote.join().unwrap();

    let remote = REMOTE.lock().unwrap();
    let received = &remote.as_ref().unwrap().0;
    let missed = after.missed - before.missed;
    eprintln!("measured {seconds:.1} s; window frames {frames} ({:.1} fps)", frames as f32 / seconds);
    eprintln!("server: {} ticks ({:.1}/s), {missed} missed, longest tick {:.2} ms", after.ticks - before.ticks, (after.ticks - before.ticks) as f32 / seconds, after.longest.as_secs_f64() * 1000.0);
    let mut rates = Vec::new();
    for (body, got) in received {
        let ticks: Vec<u32> = got.server_ticks.iter().copied().collect();
        let gaps = ticks.windows(2).filter(|pair| pair[1] - pair[0] > 1).count();
        let span = ticks.last().zip(ticks.first()).map_or(0, |(last, first)| last - first + 1);
        let rate = ticks.len() as f32 / seconds;
        let first = ticks.first().copied().unwrap_or_default();
        let mut per_second = [0u32; 12];
        for pair in ticks.windows(2).filter(|pair| pair[1] - pair[0] > 1) {
            per_second[(((pair[0] - first) / 64) as usize).min(11)] += pair[1] - pair[0] - 1;
        }
        eprintln!("body {body}: missing states by second {per_second:?}");
        eprintln!("body {body}: {} states ({rate:.1}/s), server ticks spanned {span}, gaps {gaps}, unresolved {}", ticks.len(), got.unresolved);
        rates.push(rate);
    }
    for (body, changes) in SERVER_CHANGES.lock().unwrap().iter().flatten() {
        eprintln!("on the server, body {body} changed on {changes} ticks ({:.1}/s)", *changes as f32 / seconds);
    }
    let skipped: Vec<String> = SKIPPED[HARNESS].lock().unwrap().iter().cloned().collect();
    assert!(skipped.is_empty(), "the server app skipped systems:\n  {}", skipped.join("\n  "));
    assert!(!rates.is_empty(), "the remote client received no states");
    // The body the server moves every tick; each state the conditioner drops is gone for good,
    // since mutations are unreliable and the next tick's replaces it.
    let best = rates.iter().copied().fold(0.0, f32::max);
    let loss = env_or("GRACKLE_LOSS_PERMILLE", 10) as f32 / 1000.0;
    assert!(best >= 64.0 * (1.0 - 3.0 * loss) - 0.5, "the best body had {best:.1} states a second");
    assert_eq!(missed, 0, "the server thread missed ticks");
}

/// How far any path walker on the server has walked from where it was first seen, in millimeters.
static WALKER_WALKED_MM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static SERVER_HAS_A_LINE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn watch_the_walkers(
    walkers: Query<(Entity, &PhysicsBody), With<crate::game::path_walker::PathWalker>>,
    lines: Query<&crate::editor::path::PathLine>,
    mut first: Local<bevy::platform::collections::HashMap<Entity, Vec3>>,
) {
    if lines.iter().any(|line| line.0.iter().any(|run| run.len() >= 2)) {
        SERVER_HAS_A_LINE.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    for (walker, at) in &walkers {
        let from = *first.entry(walker).or_insert(at.current);
        WALKER_WALKED_MM.fetch_max((from.distance(at.current) * 1000.0) as u32, std::sync::atomic::Ordering::Relaxed);
    }
}

fn path_server(mut setup: ServerSetup, io: HostIo) -> App {
    setup.round.bots_enabled = true;
    setup.round.pre_game_length = 0.5;
    setup.play_as = Some(crate::common::class::Class::Mercenary);
    let mut server = app(setup, io);
    server.set_error_handler(bevy::ecs::error::ignore);
    server.add_systems(Update, watch_the_walkers);
    server
}

/// A path the host's window draped onto its baked rooms reaches its server, whose path walker
/// is given the line and walks it. The server bakes no rooms, so the line comes from the window.
#[test]
fn a_hosted_servers_path_walker_gets_a_line_and_walks() {
    let port = free_port();
    let mut window = game_app(NetRole::Solo, bevy::ecs::error::ignore);
    window
        .add_plugins((bevy::mesh::MeshPlugin, bevy::gizmos::GizmoPlugin))
        .init_asset::<Image>()
        .init_asset::<StandardMaterial>()
        .init_asset::<crate::common::air_lit::LitMaterial>()
        .add_plugins(crate::editor::editable::EditorStepsPlugin)
        .add_plugins(crate::tool::bakes::BakePlugin)
        .add_plugins(crate::tool::path::PathPlugin)
        .init_resource::<crate::editor::panels::CurrentFilePath>()
        .insert_resource(HostRecipe(path_server));
    window.finish();
    window.cleanup();
    for _ in 0..3 {
        window.update();
    }
    {
        let mut timeline = window.world_mut().resource_mut::<crate::editor::editable::FeatureTimeline>();
        let ends = [Vec3::new(2.0, 0.0, 8.0), Vec3::new(14.0, 0.0, 8.0)];
        let chain: Vec<(crate::editor::editable::PointRef, Vec3)> = ends.iter().map(|at| (crate::editor::editable::PointRef::absolute(at.x, at.y, at.z), *at)).collect();
        let path = crate::editor::path::EditorPath::from_chain(&chain, &[], false).expect("a path");
        let path = timeline.apply_feature(Box::new(path));
        timeline.apply_feature(Box::new(crate::editor::path_walkers::PathWalkers::new(path)));
    }
    let draped = |window: &mut App| {
        let world = window.world_mut();
        world.query::<&crate::editor::path::PathLine>().iter(world).any(|line| line.0.iter().any(|run| run.len() >= 2))
    };
    let start = Instant::now();
    while !draped(&mut window) && start.elapsed() < Duration::from_secs(10) {
        window.update();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(draped(&mut window), "the window never draped the path");

    *window.world_mut().resource_mut::<NetRole>() = NetRole::Host { port };
    let mut asked = false;
    let mut chose = false;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) && WALKER_WALKED_MM.load(std::sync::atomic::Ordering::Relaxed) < 3000 {
        window.update();
        let world = window.world_mut();
        let connected = hosting(world.resource::<NetStatus>());
        if connected && !asked {
            world.resource_mut::<NextState<AppMode>>().set(AppMode::Play);
            asked = true;
        }
        if connected && *world.resource::<State<AppMode>>().get() == AppMode::Play && !chose {
            world.write_message(crate::game::team_choice::ChooseTeam {
                choice: crate::game::team_choice::TeamChoice::Random,
                from: crate::game::respawn::Seat::Choosing,
            });
            chose = true;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    assert!(SERVER_HAS_A_LINE.load(std::sync::atomic::Ordering::Relaxed), "the server was never given the path's line");
    let walked = WALKER_WALKED_MM.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0;
    assert!(walked >= 3.0, "the server's path walker walked {walked} m");
}

/// Deletes the kept pack a test made under `assets/`, however the test ends.
struct RemoveOnDrop(std::path::PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A kept map hosted: the server mounts its lock, as the window does, and a client is sent a
/// file only the lock provides (the kept pack's pistol, which differs from every local pack's).
#[test]
fn a_hosted_kept_map_serves_the_files_its_lock_names() {
    use crate::common::pack_info::{Origin, PackInfo, KEPT, PACK_FILE};
    use crate::common::resource::ContentHash;

    let name = format!("grackle-test-kept-{}", std::process::id());
    let pack = std::path::Path::new(crate::common::assets::ASSET_ROOT).join(&name);
    let _cleanup = RemoveOnDrop(pack.clone());
    std::fs::create_dir_all(&pack).unwrap();
    // First, so no other test reads it as a pack of its own while it is being filled.
    let info = PackInfo { origin: Some(Origin { kind: KEPT.into(), server: "a test".into(), kept: "2026-01-01T00:00:00Z".into() }), ..default() };
    std::fs::write(pack.join(PACK_FILE), toml::to_string(&info).unwrap()).unwrap();

    let map_path = pack.join("blueprints/round.gmb");
    let loaded = crate::editor::save::parse(&std::fs::read_to_string("assets/default/blueprints/new.gmb").unwrap()).unwrap();
    let unlocked = crate::editor::save::to_text(&loaded.timeline, &loaded.metadata).unwrap();
    let mut requires = crate::editor::save::lock_for(&map_path, &unlocked);
    let local = crate::common::assets::Assets::default();
    let kept_pistol = [local.read_from_packs("weapons/pistol.toml").unwrap(), b"\n# Kept from a test server.\n".to_vec()].concat();
    let kept_hash = ContentHash::of(&kept_pistol);
    for required in &mut requires {
        let bytes = match required.path.as_str() {
            "weapons/pistol.toml" => {
                required.hash = kept_hash.to_string();
                required.size = kept_pistol.len() as u64;
                kept_pistol.clone()
            }
            path => local.read_from_packs(path).unwrap(),
        };
        let to = pack.join(&required.path);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, bytes).unwrap();
    }
    assert!(requires.iter().any(|required| required.path == "weapons/pistol.toml"), "the lock names no pistol");
    let text = crate::editor::save::to_text_locked(&loaded.timeline, &loaded.metadata, &requires).unwrap();
    std::fs::create_dir_all(map_path.parent().unwrap()).unwrap();
    std::fs::write(&map_path, &text).unwrap();

    let port = free_port();
    let setup = ServerSetup::for_map(port, crate::common::host_commands::HostMap { blueprint: text.into_bytes(), opened: 1, path: Some(map_path.clone()) });
    let (_window_half, server_half) = CrossbeamIo::new_pair();
    let mut server = app(setup, HostIo(server_half));
    server.set_error_handler(bevy::ecs::error::ignore);
    server.insert_resource(TimeUpdateStrategy::FixedTimesteps(1));
    server.finish();
    server.cleanup();
    for _ in 0..5 {
        server.update();
    }

    let downloads = crate::common::resource::sync::DownloadsRoot(std::env::temp_dir().join(format!("grackle-kept-client-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&downloads.0);
    let _client_downloads = RemoveOnDrop(downloads.0.clone());
    let mut client = game_app(NetRole::Client { host: "127.0.0.1".into(), port }, bevy::ecs::error::ignore);
    client.insert_resource(crate::common::resource::sync::DownloadsRoot(downloads.0.clone()));
    client.finish();
    client.cleanup();

    let store = downloads.store().unwrap();
    let start = Instant::now();
    while !store.has(kept_hash, "toml") && start.elapsed() < Duration::from_secs(20) {
        server.update();
        client.update();
        std::thread::sleep(Duration::from_millis(5));
    }
    let locked = server.world().resource::<crate::common::resource::lock::LockedMap>().0.clone();
    assert_eq!(locked.as_deref(), Some(map_path.as_path()), "the server did not mount the kept map's lock");
    assert!(store.has(kept_hash, "toml"), "the client was never sent the kept pistol");
}

/// Area F: a hall long enough to walk across at a run for the length of a measurement.
fn hall() -> Room {
    Room::new(Vec3::new(-200.0, 0.0, -20.0), Vec3::new(200.0, 6.0, 20.0))
}

/// Where the host's body is stood in the remote-time tests, and the remote's body if it has one.
const TARGET_FEET: Vec3 = Vec3::new(-12.0, 0.0, 0.0);
const SHOOTER_FEET: Vec3 = Vec3::new(0.0, 0.0, 8.0);

/// Stands each body where the remote-time tests want it, once, as it appears on the server.
fn stand_the_bodies(
    links: Query<(), With<HostLink>>,
    mut bodies: Query<(&lightyear::prelude::ControlledBy, &mut PhysicsBody), Added<Player>>,
) {
    for (owner, mut body) in &mut bodies {
        let feet = if links.contains(owner.owner) { TARGET_FEET } else { SHOOTER_FEET };
        *body = PhysicsBody::at(crate::common::class::body_center_from_feet(feet));
    }
}

/// Every damage the server asked for on the host's body: whether the point it hit lies inside the
/// body's boxes as they are now, on the tick it was fired.
static HITS_ON_THE_HOST: Mutex<Vec<bool>> = Mutex::new(Vec::new());

fn note_hits_on_the_host(
    mut damage: MessageReader<crate::common::damage::Damage>,
    links: Query<(), With<HostLink>>,
    bodies: Query<(&lightyear::prelude::ControlledBy, &crate::common::hitbox::Hitboxes)>,
) {
    for asked in damage.read() {
        let Ok((owner, boxes)) = bodies.get(asked.target) else { continue };
        if !links.contains(owner.owner) {
            continue;
        }
        let near = |hitbox: crate::common::hitbox::Box3| {
            crate::common::hitbox::Box3 { half_extents: hitbox.half_extents + Vec3::splat(0.02), ..hitbox }.contains(asked.point)
        };
        let inside = near(boxes.body) || boxes.head.is_some_and(near);
        HITS_ON_THE_HOST.lock().unwrap().push(inside);
    }
}

fn hall_server(mut setup: ServerSetup, io: HostIo) -> App {
    setup.round.bots_enabled = false;
    setup.round.pre_game_length = 0.5;
    // The Scout starts with the pistol, which is hitscan.
    setup.play_as = Some(crate::common::class::Class::Scout);
    let mut app = app(setup, io);
    app.set_error_handler(bevy::ecs::error::ignore);
    app.world_mut().spawn(hall());
    app.add_systems(PostUpdate, stand_the_bodies)
        .add_systems(
            FixedUpdate,
            note_hits_on_the_host
                .after(crate::game::damage::DamageSystems::Deal)
                .before(crate::game::damage::DamageSystems::Apply),
        );
    app
}

/// What the remote client draws of the host's body each frame, measured from `Last`.
#[derive(Default)]
struct Drawing {
    /// The drawn position, and where the old drawing (between the last two received states, by
    /// this machine's overstep) would have put it.
    frames: Vec<(Vec3, Vec3)>,
    /// The render tick's lag behind the newest tick received, in ticks.
    lags: Vec<f64>,
    /// Real seconds, the newest tick received and the render tick, per frame.
    clock: Vec<(f64, f64, f64)>,
}

static DRAWING: Mutex<Option<Drawing>> = Mutex::new(None);

fn note_the_drawing(
    real: Res<Time<Real>>,
    fixed: Res<Time<Fixed>>,
    render: Option<Res<crate::game::remote_time::RenderTick>>,
    bodies: Query<(&Transform, &PhysicsBody, Has<crate::game::remote_time::StateBuffer>), (With<Player>, Without<LocalPlayer>)>,
) {
    if !measuring() {
        return;
    }
    let mut drawing = DRAWING.lock().unwrap();
    let drawing = drawing.get_or_insert_default();
    // The host's body is the one remote body that moves.
    if let Some((transform, body, _)) = bodies.iter().filter(|(_, _, buffered)| *buffered).max_by(|a, b| a.1.current.x.total_cmp(&b.1.current.x)) {
        drawing.frames.push((transform.translation, body.previous.lerp(body.current, fixed.overstep_fraction())));
    }
    if let Some(render) = render
        && let (Some(lag), Some(at)) = (render.lag(), render.at())
    {
        drawing.lags.push(lag);
        drawing.clock.push((real.elapsed_secs_f64(), at + lag, at));
    }
}

/// Frames in which the drawn body moved against the way it went overall, by more than a millimeter.
fn backward_frames(positions: impl Iterator<Item = Vec3> + Clone) -> (usize, f32) {
    let points: Vec<Vec3> = positions.collect();
    let (Some(first), Some(last)) = (points.first(), points.last()) else { return (0, 0.0) };
    let way = (*last - *first).normalize_or_zero();
    let steps: Vec<f32> = points.windows(2).map(|pair| (pair[1] - pair[0]).dot(way)).collect();
    let backward = steps.iter().filter(|step| **step < -0.001).count();
    let worst = steps.iter().copied().fold(0.0f32, f32::min);
    (backward, worst)
}

/// Runs the host's window at 20 fps against its server thread, a remote client over UDP behind the
/// link conditioner at about 60 fps, and `each_frame` on the window's `World` and the remote's.
/// Returns once `done` says so or after `seconds`.
fn run_window_and_remote(
    recipe: fn(ServerSetup, HostIo) -> App,
    seconds: f32,
    latency_ms: u64,
    jitter_ms: u64,
    remote_setup: fn(&mut App),
    mut window_frame: impl FnMut(&mut World, f32) -> bool,
    remote_frame: fn(&mut World, f32),
) {
    let port = free_port();
    let mut window = game_app_in(NetRole::Host { port }, bevy::ecs::error::ignore, hall());
    window.insert_resource(HostRecipe(recipe));
    window.finish();
    window.cleanup();

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let start = Instant::now();
    let remote = {
        let stop = stop.clone();
        std::thread::Builder::new()
            .name("remote client".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                let mut client = game_app_in(NetRole::Client { host: "127.0.0.1".into(), port }, bevy::ecs::error::ignore, hall());
                client.add_systems(Update, move |mut links: Query<&mut Link, (With<crate::common::net_transport::NetLink>, With<lightyear::prelude::client::Client>)>, mut done: Local<bool>| {
                    for mut link in &mut links {
                        if !*done {
                            link.recv.conditioner = Some(lightyear::link::LinkConditioner::new(LinkConditionerConfig {
                                incoming_latency: Duration::from_millis(latency_ms),
                                incoming_jitter: Duration::from_millis(jitter_ms),
                                good_loss: 0.0,
                                bad_loss: 0.0,
                                good_to_bad: 0.0,
                                bad_to_good: 1.0,
                            }));
                            *done = true;
                        }
                    }
                });
                remote_setup(&mut client);
                client.finish();
                client.cleanup();
                let frame = Duration::from_millis(16);
                let mut next = Instant::now();
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    client.update();
                    remote_frame(client.world_mut(), start.elapsed().as_secs_f32());
                    next += frame;
                    if let Some(wait) = next.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait);
                    } else {
                        next = Instant::now();
                    }
                }
            })
            .expect("a thread for the remote client")
    };

    let frame = Duration::from_millis(50);
    let mut next = Instant::now();
    let mut chose = false;
    let mut asked = false;
    while start.elapsed().as_secs_f32() < seconds && !stop.load(std::sync::atomic::Ordering::Relaxed) {
        window.update();
        let world = window.world_mut();
        let connected = hosting(world.resource::<NetStatus>());
        if connected && !asked {
            world.resource_mut::<NextState<AppMode>>().set(AppMode::Play);
            asked = true;
        }
        if connected && *world.resource::<State<AppMode>>().get() == AppMode::Play && !chose {
            world.write_message(crate::game::team_choice::ChooseTeam {
                choice: crate::game::team_choice::TeamChoice::Random,
                from: crate::game::respawn::Seat::Choosing,
            });
            chose = true;
        }
        if window_frame(world, start.elapsed().as_secs_f32()) {
            break;
        }
        next += frame;
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        } else {
            next = Instant::now();
        }
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    remote.join().unwrap();
}

/// Holds `key` on the window once its body stands where [`stand_the_bodies`] put it.
fn walk_once_stood(world: &mut World, key: KeyCode) -> Option<Vec3> {
    let ours = world.query_filtered::<&PhysicsBody, With<LocalPlayer>>().iter(world).next().map(|body| body.current);
    let mut keys = world.resource_mut::<ButtonInput<KeyCode>>();
    keys.release_all();
    if ours.is_some_and(|at| at.x < TARGET_FEET.x + 30.0 && at.distance(crate::common::class::body_center_from_feet(TARGET_FEET)) < 40.0) {
        keys.press(key);
    }
    ours
}

/// Area F's interpolation test: the host's body walks at a constant run, and the remote client,
/// 20 ms away with 8 ms of jitter (so states arrive late, early and out of order), never draws it
/// moving backward. Also reports the old drawing's count and the render tick's lag.
#[test]
fn a_remote_body_walking_is_never_drawn_moving_backward() {
    fn remote_setup(client: &mut App) {
        client.add_systems(Last, note_the_drawing);
    }
    fn remote_frame(_: &mut World, _: f32) {}
    let mut walking_since: Option<Instant> = None;
    run_window_and_remote(
        hall_server,
        30.0,
        env_or("GRACKLE_LATENCY_MS", 20),
        env_or("GRACKLE_JITTER_MS", 8),
        remote_setup,
        |world, _| {
            // Strafes right: the hall runs along x.
            let at = walk_once_stood(world, KeyCode::KeyD);
            if at.is_some_and(|at| at.x > TARGET_FEET.x + 3.0) {
                let since = *walking_since.get_or_insert_with(Instant::now);
                MEASURING.store(since.elapsed() < Duration::from_secs(4), std::sync::atomic::Ordering::Relaxed);
                return since.elapsed() > Duration::from_secs(4);
            }
            false
        },
        remote_frame,
    );
    MEASURING.store(false, std::sync::atomic::Ordering::Relaxed);
    let drawing = DRAWING.lock().unwrap().take().unwrap_or_default();
    let (backward, worst) = backward_frames(drawing.frames.iter().map(|(drawn, _)| *drawn));
    let (old_backward, old_worst) = backward_frames(drawing.frames.iter().map(|(_, old)| *old));
    let travelled = drawing.frames.first().zip(drawing.frames.last()).map_or(0.0, |(first, last)| first.0.distance(last.0));
    let mean_lag = drawing.lags.iter().sum::<f64>() / drawing.lags.len().max(1) as f64;
    let worst_lag = drawing.lags.iter().copied().fold(f64::MIN, f64::max);
    let least_lag = drawing.lags.iter().copied().fold(f64::MAX, f64::min);
    eprintln!("remote frames measured {}, travelled {travelled:.2} m", drawing.frames.len());
    if let (Some(first), Some(last)) = (drawing.clock.first(), drawing.clock.last()) {
        let seconds = last.0 - first.0;
        eprintln!("over {seconds:.2} s the newest tick ran {:.1}/s and the render tick {:.1}/s", (last.1 - first.1) / seconds, (last.2 - first.2) / seconds);
    }
    eprintln!("drawn moving backward: {backward} frames (worst {:.1} mm); the old drawing: {old_backward} (worst {:.1} mm)", worst * 1000.0, old_worst * 1000.0);
    eprintln!("render tick behind the newest received: mean {mean_lag:.2} ticks, worst {worst_lag:.2}, least {least_lag:.2}");
    assert!(drawing.frames.len() > 100 && travelled > 5.0, "the remote saw too little: {} frames, {travelled} m", drawing.frames.len());
    assert_eq!(backward, 0, "the remote drew the body moving backward");
}

fn join_random_team(client: &mut App) {
    client.add_systems(Update, |mut chose: Local<bool>, status: Res<NetStatus>, mode: Res<State<AppMode>>, mut choose: MessageWriter<crate::game::team_choice::ChooseTeam>| {
        if !*chose && *status == NetStatus::Connected && *mode.get() == AppMode::Play {
            choose.write(crate::game::team_choice::ChooseTeam {
                choice: crate::game::team_choice::TeamChoice::Random,
                from: crate::game::respawn::Seat::Choosing,
            });
            *chose = true;
        }
    });
}

fn condition_uplink(app: &mut App, latency_ms: u64, jitter_ms: u64) {
    app.add_systems(Update, move |mut links: Query<&mut Link, (With<lightyear::prelude::server::ClientOf>, Without<HostLink>)>| {
        for mut link in &mut links {
            if link.recv.conditioner.is_none() {
                link.recv.conditioner = Some(lightyear::link::LinkConditioner::new(LinkConditionerConfig {
                    incoming_latency: Duration::from_millis(latency_ms),
                    incoming_jitter: Duration::from_millis(jitter_ms),
                    ..default()
                }));
            }
        }
    });
}

/// Drop one uplink datagram and delay the rest of the burst. The next redundant
/// packet must recover the middle press exactly once, alongside two live ones.
#[test]
fn a_stalled_uplink_delivers_each_reload_once() {
    use crate::game::player::{InputLatch, Inputs, PlayerInput};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    static STALL_UNTIL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static DROPPED: AtomicBool = AtomicBool::new(false);
    static SENT: AtomicUsize = AtomicUsize::new(0);
    static APPLIED: AtomicUsize = AtomicUsize::new(0);
    static RECOVERED: AtomicUsize = AtomicUsize::new(0);
    static START: Mutex<Option<Instant>> = Mutex::new(None);

    fn server_with_stall(setup: ServerSetup, io: HostIo) -> App {
        let mut app = hall_server(setup, io);
        condition_uplink(&mut app, 20, 2);
        app.add_systems(
            PreUpdate,
            (|mut links: Query<&mut Link, (With<lightyear::prelude::server::ClientOf>, Without<HostLink>)>,
              timeline: Res<LocalTimeline>,
              mut delayed: Local<Vec<lightyear::link::RecvPayload>>| {
                for mut link in &mut links {
                    if timeline.tick().0 < STALL_UNTIL.load(SeqCst) {
                        if !DROPPED.load(SeqCst) && link.recv.pop().is_some() {
                            DROPPED.store(true, SeqCst);
                        }
                        delayed.extend(link.recv.drain());
                    } else if !delayed.is_empty() {
                        delayed.extend(link.recv.drain());
                        for packet in delayed.drain(..) {
                            link.recv.push_raw(packet);
                        }
                    }
                }
            })
            .after(lightyear::link::LinkReceiveSystems::ApplyConditioner)
            .in_set(lightyear::link::LinkSystems::Receive),
        );
        app.add_systems(
            FixedPreUpdate,
            (|timeline: Res<LocalTimeline>,
              bodies: Query<(&Inputs, &lightyear::prelude::input::native::NativeBuffer<PlayerInput>, &ControlledBy)>,
              hosts: Query<(), With<HostLink>>| {
                for (input, buffer, controller) in &bodies {
                    if input.0.reload && !hosts.contains(controller.owner) {
                        APPLIED.fetch_add(1, SeqCst);
                        if !buffer.get(timeline.tick()).is_some_and(|state| state.0.reload) {
                            RECOVERED.fetch_add(1, SeqCst);
                        }
                    }
                }
            })
            .after(crate::game::input_guard::sanitize_inputs),
        );
        app
    }
    fn remote_frame(world: &mut World, _: f32) {
        if world.query_filtered::<(), With<LocalPlayer>>().iter(world).next().is_none() {
            return;
        }
        let elapsed = START.lock().unwrap().get_or_insert_with(Instant::now).elapsed();
        let n = SENT.load(SeqCst);
        if n < 3 && elapsed >= Duration::from_secs(2 + n as u64) {
            world.resource_mut::<InputLatch>().0.reload = true;
            SENT.fetch_add(1, SeqCst);
        }
    }

    run_window_and_remote(
        server_with_stall,
        25.0,
        20,
        2,
        |client| {
            join_random_team(client);
            // The client's lead varies with measured jitter. Release the burst two
            // ticks past the actual middle input instead of guessing its deadline.
            client.add_systems(
                FixedPreUpdate,
                (|timeline: Res<LocalTimeline>, body: Query<&Inputs, With<LocalPlayer>>| {
                    if SENT.load(SeqCst) == 2 && body.iter().any(|input| input.0.reload) {
                        STALL_UNTIL.store(timeline.tick().0 + 2, SeqCst);
                    }
                })
                .after(crate::game::player::write_client_inputs)
                .in_set(crate::common::net::NetSystems::NotReplayed),
            );
        },
        |_, _| START.lock().unwrap().is_some_and(|start| start.elapsed() >= Duration::from_secs(5)),
        remote_frame,
    );
    assert!(DROPPED.load(SeqCst));
    assert_eq!(SENT.load(SeqCst), 3);
    assert_eq!(APPLIED.load(SeqCst), SENT.load(SeqCst));
    assert!(RECOVERED.load(SeqCst) >= 1, "no press arrived after its tick");
}

/// Area F's lag compensation test: the host's body strafes across the remote client's view, the
/// remote, receiving everything 100 ms late, shoots the pistol at where it draws the body, and the
/// server registers hits at points the body's boxes have already left.
#[test]
fn a_shot_hits_the_body_as_its_shooter_saw_it() {
    fn lagged_server(setup: ServerSetup, io: HostIo) -> App {
        let mut app = hall_server(setup, io);
        condition_uplink(&mut app, 100, 5);
        app
    }
    fn remote_frame(world: &mut World, _: f32) {
        let Some(eye) = world
            .query_filtered::<(&PhysicsBody, &Player), With<LocalPlayer>>()
            .iter(world)
            .next()
            .map(|(body, player)| body.current + Vec3::Y * player.duck.eye_from_center(crate::common::class::Stance::Standing, player.eye))
        else {
            return;
        };
        let target = world
            .query_filtered::<(&Transform, &crate::game::remote_time::StateBuffer), (With<Player>, Without<LocalPlayer>)>()
            .iter(world)
            .next()
            .map(|(transform, _)| transform.translation);
        // As messages: `InputPlugin` clears a press set straight on `ButtonInput` before the
        // keymap reads it.
        let pressed = world.resource::<ButtonInput<MouseButton>>().pressed(MouseButton::Left);
        let click = |world: &mut World, state: bevy::input::ButtonState| {
            world.write_message(bevy::input::mouse::MouseButtonInput { button: MouseButton::Left, state, window: Entity::PLACEHOLDER });
        };
        if pressed {
            click(world, bevy::input::ButtonState::Released);
        }
        let Some(target) = target.filter(|target| target.x.abs() < 4.0) else { return };
        // The chest, between the eye and the target's center.
        let to = target + Vec3::Y * 0.3 - eye;
        let yaw = (-to.x).atan2(-to.z);
        let pitch = to.y.atan2(Vec2::new(to.x, to.z).length());
        // A semi-automatic pistol fires on each press.
        if !pressed {
            click(world, bevy::input::ButtonState::Pressed);
        }
        let mut latch = world.resource_mut::<crate::game::player::InputLatch>();
        latch.0.yaw = yaw;
        latch.0.pitch = pitch;
    }
    HITS_ON_THE_HOST.lock().unwrap().clear();
    let mut walking_since: Option<Instant> = None;
    run_window_and_remote(
        lagged_server,
        30.0,
        100,
        5,
        join_random_team,
        |world, _| {
            // Not before the remote has a body to shoot from.
            let bodies = world.query_filtered::<(), With<Player>>().iter(world).count();
            let at = match bodies >= 2 {
                true => walk_once_stood(world, KeyCode::KeyD),
                false => {
                    world.resource_mut::<ButtonInput<KeyCode>>().release_all();
                    None
                }
            };
            if at.is_some_and(|at| at.x > TARGET_FEET.x + 1.0) {
                let since = *walking_since.get_or_insert_with(Instant::now);
                return since.elapsed() > Duration::from_secs(5);
            }
            false
        },
        remote_frame,
    );
    let hits = HITS_ON_THE_HOST.lock().unwrap().clone();
    let outside = hits.iter().filter(|inside| !**inside).count();
    eprintln!("hits on the host's body: {}, of which {outside} at points its boxes had left", hits.len());
    assert!(!hits.is_empty(), "no shot hit the host's body");
    assert!(outside > 0, "every hit was inside the boxes as they stand now, so nothing was rewound");
}

/// Set once the test asks the walled hall's server to take its wall down.
static WALL_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The hall with a wall across it between the two bodies, and cells baked for it at once, since a
/// hosted server reads its window's and this window bakes none.
fn walled_hall_server(setup: ServerSetup, io: HostIo) -> App {
    fn bake_the_cells(volumes: crate::tool::room::MapVolumes, mut bake: ResMut<crate::tool::cell_bake::CellBake>) {
        if bake.cells().is_none() {
            *bake = crate::tool::cell_bake::CellBake::standing_for_tests(&volumes.volumes());
        }
    }
    fn take_the_wall_down(mut commands: Commands, walls: Query<Entity, With<crate::tool::room::Block>>) {
        if WALL_DOWN.load(std::sync::atomic::Ordering::Relaxed) {
            walls.iter().for_each(|wall| commands.entity(wall).despawn());
        }
    }
    let mut app = hall_server(setup, io);
    // After the hall, which has no place either, so the hall does not cut it back out.
    let after_the_hall = crate::tool::room::VolumeOrder(vec![u32::MAX, 1]);
    app.world_mut().spawn((crate::tool::room::Block(Room::new(Vec3::new(-7.0, 0.0, -20.0), Vec3::new(-5.0, 6.0, 20.0))), after_the_hall));
    app.add_systems(Update, (bake_the_cells, take_the_wall_down));
    app
}

/// The remote's bodies, and whether every one carries its class, which is sent once.
static REMOTE_BODIES: Mutex<(usize, bool)> = Mutex::new((0, false));

/// Breaks if a remote client is sent the host's body through a wall, if the host's window is not
/// sent the remote's, or if the host's body does not come back whole once the wall is gone.
#[test]
fn a_client_is_not_sent_a_body_behind_a_wall_and_the_host_is() {
    fn remote_setup(client: &mut App) {
        client.add_systems(Update, |mut chose: Local<bool>, status: Res<NetStatus>, mode: Res<State<AppMode>>, mut choose: MessageWriter<crate::game::team_choice::ChooseTeam>| {
            if !*chose && *status == NetStatus::Connected && *mode.get() == AppMode::Play {
                choose.write(crate::game::team_choice::ChooseTeam {
                    choice: crate::game::team_choice::TeamChoice::Random,
                    from: crate::game::respawn::Seat::Choosing,
                });
                *chose = true;
            }
        });
    }
    fn remote_frame(world: &mut World, _: f32) {
        let bodies: Vec<bool> = world.query_filtered::<Has<crate::common::class::Class>, With<Player>>().iter(world).collect();
        let ours = world.query_filtered::<(), With<LocalPlayer>>().iter(world).count();
        *REMOTE_BODIES.lock().unwrap() = (if ours == 1 { bodies.len() } else { 0 }, bodies.iter().all(|has| *has));
    }
    WALL_DOWN.store(false, std::sync::atomic::Ordering::Relaxed);
    *REMOTE_BODIES.lock().unwrap() = (0, false);
    let mut hidden_since: Option<Instant> = None;
    let mut window_saw_both = false;
    let mut back = false;
    run_window_and_remote(
        walled_hall_server,
        40.0,
        20,
        0,
        remote_setup,
        |world, _| {
            world.resource_mut::<ButtonInput<KeyCode>>().release_all();
            let (remote, whole) = *REMOTE_BODIES.lock().unwrap();
            let window = world.query_filtered::<(), With<Player>>().iter(world).count();
            match hidden_since {
                None if remote == 1 => hidden_since = Some(Instant::now()),
                Some(_) if remote != 1 && !WALL_DOWN.load(std::sync::atomic::Ordering::Relaxed) => hidden_since = None,
                _ => {}
            }
            let Some(since) = hidden_since else { return false };
            if since.elapsed() < Duration::from_secs(3) {
                window_saw_both |= window == 2;
                return false;
            }
            WALL_DOWN.store(true, std::sync::atomic::Ordering::Relaxed);
            back = remote == 2 && whole;
            back
        },
        remote_frame,
    );
    WALL_DOWN.store(false, std::sync::atomic::Ordering::Relaxed);
    assert!(hidden_since.is_some_and(|since| since.elapsed() > Duration::from_secs(3)), "the remote was never left with its own body alone for 3 s");
    assert!(window_saw_both, "the host's window was not sent the remote's body");
    assert!(back, "the host's body did not come back to the remote, with its class, once the wall was down");
}

/// What the remote client's prediction cost it while it moved.
#[derive(Default, Clone, Copy, Debug)]
struct Prediction {
    frames: u32,
    first_rollbacks: Option<(u32, u32)>,
    rollbacks: u32,
    rollback_ticks: u32,
    largest_correction: f32,
    travelled_from: Option<Vec3>,
    travelled: f32,
}

static PREDICTION: Mutex<Option<Prediction>> = Mutex::new(None);
/// Its own flag: the tests run at once, and `MEASURING` is the drawing tests'.
static PREDICTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn note_the_prediction(
    metrics: Option<Res<lightyear::prediction::diagnostics::PredictionMetrics>>,
    ours: Query<(&PhysicsBody, Option<&crate::game::correction::DrawnCorrection>), With<LocalPlayer>>,
) {
    let (Some(metrics), Ok((body, correction))) = (metrics, ours.single()) else { return };
    if !PREDICTING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut noted = PREDICTION.lock().unwrap();
    let noted = noted.get_or_insert_default();
    let (first, first_ticks) = *noted.first_rollbacks.get_or_insert((metrics.rollbacks, metrics.rollback_ticks));
    noted.frames += 1;
    noted.rollbacks = metrics.rollbacks - first;
    noted.rollback_ticks = metrics.rollback_ticks - first_ticks;
    noted.largest_correction = noted.largest_correction.max(correction.map_or(0.0, |correction| correction.position.length()));
    noted.travelled = body.current.distance(*noted.travelled_from.get_or_insert(body.current));
}

/// Area D end to end: a remote client 50 ms away with 5 ms of jitter runs, turns the mouse, hops
/// and crouches for five seconds. Nothing touches it, so the server never disagrees with its
/// prediction, and every rollback counted here is one the tolerances or the input path caused.
#[test]
fn a_predicted_client_moving_alone_is_not_rolled_back() {
    fn remote_setup(client: &mut App) {
        client.add_systems(Last, note_the_prediction);
        client.add_systems(Update, |mut chose: Local<bool>, status: Res<NetStatus>, mode: Res<State<AppMode>>, mut choose: MessageWriter<crate::game::team_choice::ChooseTeam>| {
            if !*chose && *status == NetStatus::Connected && *mode.get() == AppMode::Play {
                choose.write(crate::game::team_choice::ChooseTeam {
                    choice: crate::game::team_choice::TeamChoice::Random,
                    from: crate::game::respawn::Seat::Choosing,
                });
                *chose = true;
            }
        });
    }
    static STARTED: Mutex<Option<Instant>> = Mutex::new(None);
    fn remote_frame(world: &mut World, _: f32) {
        let stood = world.query_filtered::<(), With<LocalPlayer>>().iter(world).next().is_some();
        let mut keys = world.resource_mut::<ButtonInput<KeyCode>>();
        keys.release_all();
        if !stood {
            return;
        }
        let since = STARTED.lock().unwrap().get_or_insert_with(Instant::now).elapsed().as_secs_f32();
        // Three seconds for the hand-over and its correction to settle, five measured.
        PREDICTING.store((3.0..8.0).contains(&since), std::sync::atomic::Ordering::Relaxed);
        if since > 8.0 {
            return;
        }
        // Along the hall, which runs along x.
        keys.press(KeyCode::KeyD);
        if since.fract() < 0.3 {
            keys.press(KeyCode::Space);
        }
        if (since * 0.5).fract() > 0.7 {
            keys.press(KeyCode::ControlLeft);
        }
        let mut latch = world.resource_mut::<crate::game::player::InputLatch>();
        latch.0.yaw = (since * 3.0).sin() * 0.4;
        latch.0.pitch = (since * 2.0).cos() * 0.5;
    }
    *PREDICTION.lock().unwrap() = None;
    *STARTED.lock().unwrap() = None;
    run_window_and_remote(
        hall_server,
        40.0,
        env_or("GRACKLE_LATENCY_MS", 50),
        env_or("GRACKLE_JITTER_MS", 5),
        remote_setup,
        |world, _| {
            world.resource_mut::<ButtonInput<KeyCode>>().release_all();
            STARTED.lock().unwrap().is_some_and(|started| started.elapsed() > Duration::from_secs_f32(8.5))
        },
        remote_frame,
    );
    PREDICTING.store(false, std::sync::atomic::Ordering::Relaxed);
    let noted = PREDICTION.lock().unwrap().take().unwrap_or_default();
    eprintln!(
        "predicted frames {}, travelled {:.1} m, rollbacks {} over {} ticks, largest drawn correction {:.1} mm",
        noted.frames,
        noted.travelled,
        noted.rollbacks,
        noted.rollback_ticks,
        noted.largest_correction * 1000.0
    );
    assert!(noted.frames > 100 && noted.travelled > 5.0, "the remote moved too little to measure: {noted:?}");
    assert_eq!(noted.rollbacks, 0, "the server disagreed with a prediction nothing interfered with");
}

/// The updates the slow server below has run, which stop once it is told to stop.
static SLOW_UPDATES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Breaks if dropping the thread waits for a long warm-up update, or the thread runs its whole
/// warm-up after being told to stop.
#[test]
fn dropping_a_busy_server_thread_does_not_wait_for_it() {
    let (thread, _window_half) = start(|io| {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).insert_resource(io).add_systems(Update, || {
            SLOW_UPDATES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(500));
        });
        app
    });
    // Inside the first warm-up update.
    let start = Instant::now();
    while SLOW_UPDATES.load(std::sync::atomic::Ordering::Relaxed) == 0 && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let dropping = Instant::now();
    drop(thread);
    let took = dropping.elapsed();
    assert!(took < Duration::from_millis(100), "dropping the thread took {took:?}");
    std::thread::sleep(Duration::from_millis(1500));
    let updates = SLOW_UPDATES.load(std::sync::atomic::Ordering::Relaxed);
    assert!(updates <= 2, "the thread ran {updates} updates after it was told to stop");
}

/// A server for the transport tests: two slots, no bots.
fn two_slot_server(mut setup: ServerSetup, io: HostIo) -> App {
    setup.round.slots = 2;
    setup.round.bots_enabled = false;
    let mut app = app(setup, io);
    app.set_error_handler(bevy::ecs::error::ignore);
    app
}

/// Breaks if the host's link takes the remote player's slot on a two-slot server, or a window frame
/// longer than netcode's 3 s timeout drops the host's link.
#[test]
fn a_two_slot_server_takes_a_remote_player_and_keeps_its_host_through_a_stall() {
    let port = free_port();
    let mut window = game_app(NetRole::Host { port }, bevy::ecs::error::ignore);
    window.insert_resource(HostRecipe(two_slot_server));
    window.finish();
    window.cleanup();
    let start = Instant::now();
    while !hosting(window.world().resource::<NetStatus>()) && start.elapsed() < Duration::from_secs(20) {
        window.update();
        std::thread::sleep(Duration::from_millis(16));
    }
    assert!(hosting(window.world().resource::<NetStatus>()), "the window never reported hosting: {:?}", window.world().resource::<NetStatus>());

    let mut client = game_app(NetRole::Client { host: "127.0.0.1".into(), port }, bevy::ecs::error::ignore);
    client.finish();
    client.cleanup();
    let start = Instant::now();
    let joined = |window: &App, client: &App| {
        *client.world().resource::<NetStatus>() == NetStatus::Connected
            && *window.world().resource::<NetStatus>() == NetStatus::Hosting { clients: 1 }
    };
    while !joined(&window, &client) && start.elapsed() < Duration::from_secs(20) {
        window.update();
        client.update();
        std::thread::sleep(Duration::from_millis(16));
    }
    assert_eq!(*client.world().resource::<NetStatus>(), NetStatus::Connected, "the remote player was not let in");
    assert_eq!(*window.world().resource::<NetStatus>(), NetStatus::Hosting { clients: 1 });

    // The window stalls for 4 s while the remote client goes on.
    let stall = Instant::now();
    while stall.elapsed() < Duration::from_secs(4) {
        client.update();
        std::thread::sleep(Duration::from_millis(16));
    }
    for _ in 0..30 {
        window.update();
        client.update();
        std::thread::sleep(Duration::from_millis(16));
    }
    assert_eq!(*window.world().resource::<NetStatus>(), NetStatus::Hosting { clients: 1 }, "the host's link did not outlive the stall");
    assert_eq!(*client.world().resource::<NetStatus>(), NetStatus::Connected, "the server closed on the remote player");
}

static SERVER_BAKED_NAV: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SERVER_NAV_CELLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn watch_the_servers_nav(nav: Res<crate::tool::nav_bake::NavBake>) {
    if nav.is_baking() {
        SERVER_BAKED_NAV.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    SERVER_NAV_CELLS.store(nav.graph().cells().len(), std::sync::atomic::Ordering::Relaxed);
}

fn nav_server(setup: ServerSetup, io: HostIo) -> App {
    let mut app = app(setup, io);
    app.set_error_handler(bevy::ecs::error::ignore);
    app.add_systems(Update, watch_the_servers_nav);
    app
}

/// Breaks if a hosted server bakes a nav graph, or misses the one its window writes after the round
/// started.
#[test]
fn a_hosted_server_reads_its_nav_graph_from_the_windows_cache() {
    let port = free_port();
    // The window opens `new.gmb` at startup, and its server opens what the window holds.
    let mut window = App::new();
    window.set_error_handler(bevy::ecs::error::ignore);
    window
        .add_plugins((
            MinimalPlugins,
            bevy::state::app::StatesPlugin,
            bevy::input::InputPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::mesh::MeshPlugin,
            bevy::gizmos::GizmoPlugin,
        ))
        .init_asset::<Image>()
        .init_asset::<StandardMaterial>()
        .init_asset::<crate::common::air_lit::LitMaterial>()
        .add_plugins(crate::common::net::NetPlugin)
        .add_plugins(crate::common::net_transport::NetTransportPlugin)
        .add_plugins(crate::game::GamePlugin)
        .add_plugins(crate::game::net_bodies::NetBodiesPlugin)
        .add_plugins(crate::editor::editable::EditorStepsPlugin)
        .add_plugins(crate::tool::bakes::BakePlugin)
        .add_plugins(crate::tool::nav_bake::NavBakePlugin)
        .init_resource::<crate::editor::panels::CurrentFilePath>()
        .insert_resource(NetRole::Solo)
        .insert_resource(HostRecipe(nav_server));
    window.finish();
    window.cleanup();
    for _ in 0..3 {
        window.update();
    }
    *window.world_mut().resource_mut::<NetRole>() = NetRole::Host { port };

    let start = Instant::now();
    let mut asked_to_play = false;
    let mut asked_to_bake = false;
    while start.elapsed() < Duration::from_secs(60) && SERVER_NAV_CELLS.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        window.update();
        let world = window.world_mut();
        if hosting(world.resource::<NetStatus>()) && !asked_to_play {
            world.resource_mut::<NextState<AppMode>>().set(AppMode::Play);
            asked_to_play = true;
        }
        // Once the server plays, so its round starts with nothing in the cache.
        if asked_to_play && !asked_to_bake && *world.resource::<State<AppMode>>().get() == AppMode::Play {
            world.write_message(crate::tool::nav_bake::BakeNav);
            asked_to_bake = true;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    assert!(asked_to_bake, "the window never followed its server into Play");
    assert!(SERVER_NAV_CELLS.load(std::sync::atomic::Ordering::Relaxed) > 0, "the server never read the window's nav graph");
    assert!(!SERVER_BAKED_NAV.load(std::sync::atomic::Ordering::Relaxed), "the server baked a nav graph or sightlines");
}

/// Prints every pair of Grackle systems whose order is undecided and whose access conflicts.
#[test]
#[ignore]
fn report_ambiguities() {
    use bevy::ecs::schedule::ScheduleLabel;
    use bevy::ecs::schedule::{LogLevel, ScheduleBuildSettings};
    let text = std::fs::read("assets/default/blueprints/arena.gmb").expect("the arena map");
    let setup = ServerSetup::for_map(free_port(), crate::common::host_commands::HostMap {
        blueprint: text,
        opened: 1,
        path: Some("assets/default/blueprints/arena.gmb".into()),
    });
    let (_window_half, server_half) = CrossbeamIo::new_pair();
    let mut server = app(setup, HostIo(server_half));
    server.finish();
    server.cleanup();
    let labels: Vec<bevy::ecs::schedule::InternedScheduleLabel> = vec![
        PreUpdate.intern(), FixedPreUpdate.intern(), FixedUpdate.intern(), FixedPostUpdate.intern(),
        RunFixedMainLoop.intern(), Update.intern(), PostUpdate.intern(), Last.intern(),
    ];
    let world = server.world_mut();
    for label in labels {
        let mut schedules = world.remove_resource::<Schedules>().unwrap();
        let ignored = schedules.ignored_scheduling_ambiguities.clone();
        if let Some(schedule) = schedules.get_mut(label) {
            schedule.set_build_settings(ScheduleBuildSettings {
                ambiguity_detection: LogLevel::Error,
                use_shortnames: false,
                ..default()
            });
            let graph = schedule.graph_mut();
            graph.initialize(world);
            let text = match graph.build_schedule(world, &ignored) {
                Ok(_) => String::new(),
                Err(error) => error.to_string(graph, world),
            };
            let mut ours = 0;
            let mut lines = text.lines().peekable();
            while let Some(line) = lines.next() {
                let line = line.trim();
                if let Some(rest) = line.strip_prefix("-- ") {
                    let on = lines.peek().map(|l| l.trim().to_owned()).unwrap_or_default();
                    if rest.matches("grackle::").count() >= 2 {
                        ours += 1;
                        println!("AMB {label:?} | {rest} | {on}");
                    }
                }
            }
            println!("TOTAL {label:?} {ours}");
        }
        world.insert_resource(schedules);
    }
}
