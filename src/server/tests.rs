use std::collections::BTreeSet;
use std::sync::Mutex;


use super::*;
use crate::common::app_mode::{AppMode, StartInPlay};
use crate::common::net::NetRole;
use crate::common::net_transport::NetStatus;
use crate::game::player::{LocalPlayer, PhysicsBody, Player};
use crate::tool::room::Room;

/// Systems skipped for a missing parameter, by app, so the spike can say what the server app lacks.
static SKIPPED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn note_skipped(error: bevy::ecs::error::BevyError, context: bevy::ecs::error::ErrorContext) {
    let thread = std::thread::current().name().unwrap_or("?").to_owned();
    let side = if thread == "grackle server" { "server" } else { "window" };
    let first_line = error.to_string().lines().next().unwrap_or_default().to_owned();
    SKIPPED.lock().unwrap().insert(format!("{side}: {} — {first_line}", context.name()));
}

fn floor() -> Room {
    Room::new(Vec3::new(-20.0, 0.0, -20.0), Vec3::new(20.0, 6.0, 20.0))
}

/// The plugins both ends share: the game headless, with the transport.
fn game_app(role: NetRole) -> App {
    let mut app = App::new();
    app.set_error_handler(note_skipped);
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

fn spike_server(setup: ServerSetup, io: HostIo) -> App {
    let mut app = game_app(NetRole::Listen { port: setup.port });
    app.insert_resource(StartInPlay(true))
        .insert_resource(io)
        .add_systems(Update, (link_the_host, measure_on_the_server));
    app
}

fn free_port() -> u16 {
    std::net::UdpSocket::bind("0.0.0.0:0").and_then(|socket| socket.local_addr()).expect("a free port").port()
}

/// The spike for area E: a server app on its own thread, the window as its client over the
/// crossbeam link, and the window's body walking forward on the server's say-so.
#[test]
fn a_body_walks_on_a_server_thread() {
    let mut window = game_app(NetRole::Host { port: free_port() });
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
    let skipped: Vec<String> = SKIPPED.lock().unwrap().iter().cloned().collect();
    eprintln!("status and mode over time: {log:?}");
    eprintln!("bodies on the window: {bodies}; distinct positions: {positions_seen}; report: {report:?}");
    eprintln!("skipped systems ({}):\n  {}", skipped.len(), skipped.join("\n  "));
    let walked = walked_from.zip(last_seen).map_or(0.0, |(from, to)| from.distance(to));
    assert!(walked > 3.0, "the body walked {walked} m");
    let on_server = SERVER_WALKED_MM.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0;
    eprintln!("the server moved it {on_server} m");
    assert!(on_server > 2.5, "the server moved the body {on_server} m");
}
