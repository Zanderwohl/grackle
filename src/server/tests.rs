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
    app.world_mut().spawn(floor());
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
        .add_systems(Update, (link_the_host, measure_on_the_server, play_at_once));
    app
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
        if status == NetStatus::Connected && mode == AppMode::Play && !chose {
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
    setup.round.fill_with_bots = true;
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
    setup.round.fill_with_bots = true;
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
        let connected = *world.resource::<NetStatus>() == NetStatus::Connected;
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
        let connected = *world.resource::<NetStatus>() == NetStatus::Connected;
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
