//! A server with no window: the authority's `App` on the main thread, which opens its own map,
//! starts its own rounds, bakes its own nav graph and rotates maps, set up from
//! [`config`](super::config). `grackle_server`'s `main` is a call to [`run`].

use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;

use super::config::{self, DedicatedConfig};
use super::rotation::{self, Rotation};
use super::{HostedStatus, ServerSetup, ServerSocket, TickReport};
use crate::common::app_mode::AppMode;
use crate::common::host_commands::HostMap;
use crate::common::lang::{change_lang_or_fallback, default_packs, FALLBACK_LANG};
use crate::common::match_phase::{MatchNumber, MatchPhase};
use crate::common::net::Dedicated;
use crate::common::net_transport::ListenFailed;
use crate::common::settings::Settings;
use crate::editor::panels::CurrentFilePath;
use crate::tool::room::Room;

/// Seconds between status lines in the log.
const STATUS_EVERY: Duration = Duration::from_secs(300);

/// Seconds between passes that delete old logs and round files.
const PRUNE_EVERY: f32 = 3600.0;

#[derive(Resource, Clone, Copy)]
struct Kept {
    log_days: u32,
    round_days: u32,
}

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("Startup error:\n{message}");
    std::process::exit(1);
}

pub fn run() {
    crate::common::assets::start_beside_the_packs();
    let config = config::read(std::env::args_os(), |name| std::env::var(name).ok()).unwrap_or_else(|error| fail(error));
    if let Some(root) = &config.write_dir {
        crate::common::write_dir::create(root).unwrap_or_else(|error| fail(format!("write_dir {error}")));
        crate::common::write_dir::set(root.clone());
    }

    let packs = default_packs();
    let available = config::maps_in(&packs);
    let (order, map_problems) = config::rotation(&config.maps, &available);
    let first = config::first_map(config.map.as_deref(), &order, &available).unwrap_or_else(|error| fail(error));
    let blueprint = rotation::read(&first).unwrap_or_else(|error| fail(error));
    let play_as = config.class.as_deref().map(|key| {
        crate::common::class::Class::declare(key).unwrap_or_else(|| fail(format!("class: {key:?} cannot name a class")))
    });
    change_lang_or_fallback(FALLBACK_LANG, &packs);

    let (stop, stop_asked) = crossbeam_channel::unbounded();
    // SIGINT and SIGTERM, which `docker stop` sends.
    if let Err(error) = ctrlc::set_handler(move || {
        let _ = stop.send(());
    }) {
        eprintln!("Could not listen for a stop signal: {error}");
    }

    let mut listing = config.server.listing();
    listing.relayed = config.server.relayed.unwrap_or(true);
    listing.listed = listing.relayed && config.server.listed.unwrap_or(true);
    if listing.name.trim().is_empty() {
        listing.name = crate::get!("dedicated.default_name");
    }
    let setup = ServerSetup {
        port: config.port,
        map: HostMap { blueprint, opened: 0, path: Some(first.clone()) },
        start_in_play: true,
        round: config.server.round(),
        listing,
        bots: config.server.bots,
        rounds: config.rounds,
        play_as,
        record_rounds: config.record_rounds,
        live_dir: Some(config.live_dir.clone().unwrap_or_else(|| crate::common::write_dir::root().to_path_buf())),
        auth: config.auth.clone().unwrap_or_else(|| crate::common::auth::home::HomeService::load(None, false, &crate::common::assets::default_packs()).config),
    };

    crate::common::log_file::note_startup_level(config.log_level);
    let mut app = App::new();
    // Before `LogPlugin`: the log file's layer reads how many days of logs to keep.
    app.insert_resource(Settings { log_level: config.log_level, log_days: config.log_days, ..default() });
    super::headless_base(&mut app);
    app.add_plugins(bevy::log::LogPlugin {
        level: config.log_level.level(),
        custom_layer: crate::common::log_file::layer,
        filter: format!("{},lightyear_debug::input=off", bevy::log::DEFAULT_FILTER),
        ..default()
    });
    super::app::authority(&mut app, setup);
    app.init_resource::<Dedicated>()
        .insert_resource(super::commands::StopAsked(stop_asked))
        .insert_resource(Rotation::new(config.maps.clone(), packs.clone(), &first))
        .insert_resource(Kept { log_days: config.log_days, round_days: config.round_days })
        .add_systems(Startup, describe(&config, &first, order.len(), map_problems))
        .add_systems(Update, (super::commands::close_when_asked, start_playing, quit_if_the_port_will_not_bind, prune_old_files));
    rotation::plugin(&mut app);
    // Off by default, for an editor where a still moment is not a reason to bake; here the map
    // changes only when the rotation opens another.
    app.world_mut().resource_mut::<crate::tool::nav_bake::NavBake>().set_auto(true);

    // Exactly one fixed tick per update, as the hosted server's thread runs it.
    app.insert_resource(TimeUpdateStrategy::FixedTimesteps(1));
    app.finish();
    app.cleanup();

    // Kept: the tick loop stops when its stop channel closes, and this one never asks.
    let (_never_stops, stopped) = crossbeam_channel::bounded(1);
    let started = Instant::now();
    let mut last_status = started;
    let mut last = Status::default();
    let mut missed = Missed::default();
    let exit = super::run_ticks(app, stopped, |app, report| {
        missed.log_new(app, report);
        let now = Status::of(app);
        if now != last || last_status.elapsed() >= STATUS_EVERY {
            now.log(started.elapsed(), report, missed.live);
            last_status = Instant::now();
            last = now;
        }
    });
    if exit.is_some_and(|exit| exit.is_error()) {
        std::process::exit(1);
    }
}

/// Said once the log exists.
fn describe(config: &DedicatedConfig, first: &std::path::Path, maps: usize, problems: Vec<String>) -> impl FnMut() + use<> {
    let line = format!(
        "Dedicated server on port {}: {} slot(s), first map {}, {} map(s) in the rotation, writing under {}",
        config.port,
        config.server.slots,
        first.display(),
        maps,
        match crate::common::write_dir::root().as_os_str().is_empty() {
            true => "the working directory".to_owned(),
            false => crate::common::write_dir::root().display().to_string(),
        },
    );
    move || {
        info!("{line}");
        for problem in &problems {
            warn!("{problem}");
        }
    }
}

/// What the status line reports; a new line is logged when it changes.
#[derive(Default, PartialEq, Eq, Clone)]
struct Status {
    socket: ServerSocket,
    clients: usize,
    playing: bool,
    game: u32,
}

impl Status {
    fn of(app: &App) -> Self {
        let world = app.world();
        let hosted = world.get_resource::<HostedStatus>().cloned().unwrap_or_default();
        Status {
            socket: hosted.socket,
            clients: hosted.clients,
            playing: world.get_resource::<State<AppMode>>().is_some_and(|mode| *mode.get() == AppMode::Play),
            game: world.get_resource::<MatchNumber>().map_or(0, |number| number.0),
        }
    }

    fn log(&self, up: Duration, report: TickReport, missed_live: u64) {
        info!(
            "Status: up {:.1} h, {:?}, {} client(s), {}, match {}, {} tick(s), {} missed ({missed_live} live), longest {:.1} ms, {}",
            up.as_secs_f64() / 3600.0,
            self.socket,
            self.clients,
            if self.playing { "playing" } else { "not playing" },
            self.game,
            report.ticks,
            report.missed,
            report.longest.as_secs_f64() * 1000.0,
            resident_memory().map_or("memory unknown".to_owned(), |mib| format!("{mib} MiB resident")),
        );
    }
}

/// Ticks missed so far, to log each new one with what the server was doing.
#[derive(Default)]
struct Missed {
    seen: u64,
    /// Those missed while a match was live, when a late tick is one somebody playing feels.
    live: u64,
}

impl Missed {
    /// The phase and map are read after the tick that ran late, so a map change is logged under
    /// the phase and map it led to.
    fn log_new(&mut self, app: &App, report: TickReport) {
        let new = report.missed - self.seen;
        if new == 0 {
            return;
        }
        self.seen = report.missed;
        let world = app.world();
        let phase = world.get_resource::<State<MatchPhase>>().map(|phase| *phase.get());
        if phase == Some(MatchPhase::Live) {
            self.live += new;
        }
        let map = world.get_resource::<CurrentFilePath>().and_then(|file| file.path.as_deref()?.file_stem()?.to_str().map(str::to_owned));
        info!(
            "Missed {new} tick(s): tick {} took {:.1} ms, phase {}, map {}",
            report.ticks,
            report.last.as_secs_f64() * 1000.0,
            phase.map_or("none".to_owned(), |phase| format!("{phase:?}")),
            map.as_deref().unwrap_or("none"),
        );
    }
}

/// Resident memory in MiB; `None` without `/proc`.
fn resident_memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib / 1024)
}

/// As `start_in_play`: waits for rooms, since features become entities only after
/// `sync_entities`. Asks again whenever the server is not playing, so a round ended by a failed
/// map does not leave it in the editor for good.
fn start_playing(
    mode: Res<State<AppMode>>,
    quit: Option<Res<crate::game::rounds::QuitAfterRounds>>,
    history: Option<Res<crate::game::rounds::RoundHistory>>,
    mut next: ResMut<NextState<AppMode>>,
    rooms: Query<(), With<Room>>,
    mut waited: Local<u32>,
) {
    const GIVE_UP_AFTER: u32 = 8;
    if *mode.get() == AppMode::Play || !matches!(*next, NextState::Unchanged) {
        *waited = 0;
        return;
    }
    // `quit_after_enough_rounds` leaves Play on its way out.
    if let (Some(quit), Some(history)) = (quit, history)
        && quit.0.is_some_and(|rounds| history.ended() >= rounds)
    {
        return;
    }
    *waited += 1;
    if rooms.is_empty() && *waited < GIVE_UP_AFTER {
        return;
    }
    if rooms.is_empty() {
        warn!("Starting a round with no rooms; the map may be empty");
    }
    info!("Starting a round");
    next.set(AppMode::Play);
}

/// A server nobody can reach is of no use left running, and a supervisor restarts one that exits.
fn quit_if_the_port_will_not_bind(failed: Option<Res<ListenFailed>>, mut exit: MessageWriter<AppExit>, mut said: Local<bool>) {
    if let Some(failed) = failed
        && !*said
    {
        *said = true;
        error!("Could not listen: {}", failed.0);
        exit.write(AppExit::error());
    }
}

/// The log's own pruning runs at startup only, and nothing prunes round files.
fn prune_old_files(time: Res<Time<Real>>, kept: Res<Kept>, mut next: Local<f32>) {
    let now = time.elapsed_secs();
    if now < *next {
        return;
    }
    *next = now + PRUNE_EVERY;
    let (log_days, round_days) = (kept.log_days, kept.round_days);
    bevy::tasks::IoTaskPool::get()
        .spawn(async move {
            let rounds = crate::game::telemetry::prune_rounds(
                &crate::game::telemetry::rounds_root(),
                // Never under an hour, so `round_days = 0` cannot delete the file of the match under way.
                Duration::from_secs((u64::from(round_days) * 24 * 60 * 60).max(60 * 60)),
                std::time::SystemTime::now(),
            );
            for problem in crate::common::log_file::prune_older_than(log_days).into_iter().chain(rounds) {
                warn!("{problem}");
            }
        })
        .detach();
}
