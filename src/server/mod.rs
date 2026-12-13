//! The hosted authority: a second, headless `App` with its own `World`, stepped one tick at a
//! time on a thread of its own, so the host's frame rate, vsync or a stalled egui frame never
//! delays a client's state. The host's window is a client of it over Lightyear's in-process
//! crossbeam link. Native only: a browser never hosts. See area E of
//! `documentation/netcode-rework.md`.

#![cfg(not(target_arch = "wasm32"))]

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use lightyear::crossbeam::CrossbeamIo;
use lightyear::prelude::server::Started;
use lightyear::prelude::*;

use crate::common::net_transport::NetLink;
use crate::constants::one_tick;

/// How the tick thread has kept time so far.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TickReport {
    pub ticks: u64,
    /// Ticks that started more than a whole tick late, so a client saw a gap.
    pub missed: u64,
    /// The longest a single tick took to run, `App::update` alone.
    pub longest: Duration,
    /// The latest tick's run time.
    pub last: Duration,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ServerSocket {
    #[default]
    Binding,
    Listening,
    /// The port would not bind, with the operating system's reason.
    Failed(String),
}

/// For the host's menu bar, sent to the window when it changes.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct HostedStatus {
    pub socket: ServerSocket,
    /// Remote clients connected, the host's own link not counted.
    pub clients: usize,
}

/// The server's thread, on the host's link entity. Dropping it stops the thread but joins it only
/// if it has ended, so the window never waits on a long update.
#[derive(Component)]
pub struct ServerThread {
    stop: Sender<()>,
    reports: Receiver<TickReport>,
    latest: TickReport,
    statuses: Receiver<HostedStatus>,
    status: HostedStatus,
    handle: Option<JoinHandle<()>>,
}

impl ServerThread {
    /// The latest report the thread sent; reports arrive every tick and only the newest is kept.
    pub fn report(&mut self) -> TickReport {
        while let Ok(report) = self.reports.try_recv() {
            self.latest = report;
        }
        self.latest
    }

    pub fn status(&mut self) -> &HostedStatus {
        while let Ok(status) = self.statuses.try_recv() {
            self.status = status;
        }
        &self.status
    }

    /// Whether the thread is still stepping: it ends on its own when its `App` exits.
    pub fn running(&self) -> bool {
        self.handle.as_ref().is_some_and(|handle| !handle.is_finished())
    }
}

impl Drop for ServerThread {
    fn drop(&mut self) {
        let _ = self.stop.try_send(());
        let Some(handle) = self.handle.take() else { return };
        // The window has already waited `HOSTED_CLOSING_SECONDS` for a close it asked for.
        if !handle.is_finished() {
            warn!("The server thread is still running; leaving it to stop on its own");
            return;
        }
        if handle.join().is_err() {
            error!("The server thread panicked");
        }
    }
}

/// The server's half of the in-process link, given to its `App` when it is built and spawned as a
/// client of its server once that server has started ([`link_the_host`]).
#[derive(Resource)]
pub struct HostIo(pub CrossbeamIo);

/// On the server's link entity for the host's window, so a host-only message is believed from
/// this link and no other.
#[derive(Component)]
pub struct HostLink;

mod app;
mod commands;
pub mod config;
pub mod dedicated;
mod rotation;
pub mod sight;
pub use app::{app, headless_base};

/// What the window hands a server it starts. Gathered from the window's `World` when hosting
/// starts; everything after that reaches the server as a message over the link.
#[derive(Debug, Clone)]
pub struct ServerSetup {
    pub port: u16,
    pub map: crate::common::host_commands::HostMap,
    /// `--play`: the server plays each next round of `rounds` itself. The first is asked for by
    /// the window, after its bakes.
    pub start_in_play: bool,
    pub round: crate::common::round_settings::RoundSettings,
    pub listing: crate::common::round_settings::ServerListing,
    pub bots: u32,
    pub rounds: Option<u32>,
    pub play_as: Option<crate::common::class::Class>,
    pub record_rounds: bool,
    /// Where the operators and bans are kept ([`crate::common::live_config`]); `None` keeps none.
    pub live_dir: Option<std::path::PathBuf>,
    /// Which join tickets it accepts.
    pub auth: auth_token::AuthConfig,
}

impl ServerSetup {
    /// A server for `map` with every other setting at its default, for tests.
    pub fn for_map(port: u16, map: crate::common::host_commands::HostMap) -> Self {
        Self {
            port,
            map,
            start_in_play: false,
            round: default(),
            listing: default(),
            bots: 0,
            rounds: None,
            play_as: None,
            record_rounds: false,
            live_dir: None,
            auth: auth_token::AuthConfig::Inactive,
        }
    }
}

/// What the window holds that a server it starts is built from.
#[derive(bevy::ecs::system::SystemParam)]
pub struct GatherSetup<'w> {
    timeline: Option<Res<'w, crate::editor::editable::FeatureTimeline>>,
    metadata: Option<Res<'w, crate::editor::map_metadata::MapMetadata>>,
    file: Option<Res<'w, crate::editor::panels::CurrentFilePath>>,
    round: Option<Res<'w, crate::common::round_settings::RoundSettings>>,
    listing: Option<Res<'w, crate::common::round_settings::ServerListing>>,
    player: Option<Res<'w, crate::common::player_settings::PlayerSettings>>,
    bots: Option<Res<'w, crate::common::round_settings::BotsAtStartup>>,
    start: Option<Res<'w, crate::common::app_mode::StartInPlay>>,
    rounds: Option<Res<'w, crate::game::rounds::QuitAfterRounds>>,
    play_as: Option<Res<'w, crate::common::game_rules::PlayAs>>,
    record: Option<Res<'w, crate::game::telemetry::RecordRounds>>,
    keep_lists: Option<Res<'w, crate::common::live_config::KeepLiveLists>>,
    home: Option<Res<'w, crate::common::auth::home::HomeService>>,
}

impl GatherSetup<'_> {
    pub fn setup(&self, port: u16) -> Result<ServerSetup, String> {
        let blueprint = match (self.timeline.as_deref(), self.metadata.as_deref()) {
            (Some(timeline), Some(metadata)) => crate::editor::save::to_text(timeline, metadata)?.into_bytes(),
            _ => Vec::new(),
        };
        let mut listing = self.listing.as_deref().cloned().unwrap_or_default();
        if listing.name.trim().is_empty() {
            listing.name = self.player.as_deref().map(|player| player.name.trim().to_owned()).unwrap_or_default();
        }
        Ok(ServerSetup {
            port,
            map: crate::common::host_commands::HostMap {
                blueprint,
                opened: self.timeline.as_deref().map_or(0, |timeline| timeline.adoptions()),
                path: self.file.as_deref().and_then(|file| file.path.clone()),
            },
            start_in_play: self.start.as_deref().is_some_and(|start| start.0),
            round: self.round.as_deref().copied().unwrap_or_default(),
            listing,
            bots: self.bots.as_deref().map_or(0, |bots| bots.0),
            rounds: self.rounds.as_deref().and_then(|rounds| rounds.0),
            play_as: self.play_as.as_deref().and_then(|play_as| play_as.0),
            record_rounds: self.record.is_some(),
            live_dir: self.keep_lists.is_some().then(|| crate::common::write_dir::root().to_path_buf()),
            // The window's home service, which is inactive under `--offline`.
            auth: self.home.as_deref().map_or(auth_token::AuthConfig::Inactive, |home| home.config.clone()),
        })
    }
}

/// Builds the server's `App`. A function pointer, so it can be copied onto the thread; tests put
/// their own here.
#[derive(Resource, Clone, Copy)]
pub struct HostRecipe(pub fn(ServerSetup, HostIo) -> App);

/// Starts a server thread from `build`, which runs on the new thread since an `App` is not
/// `Send`. The returned link half goes on the window's client entity.
pub fn start(build: impl FnOnce(HostIo) -> App + Send + 'static) -> (ServerThread, CrossbeamIo) {
    let (ours, theirs) = CrossbeamIo::new_pair();
    let (stop, stopped) = crossbeam_channel::bounded(1);
    let (report, reports) = crossbeam_channel::unbounded();
    let (status, statuses) = crossbeam_channel::unbounded();
    let handle = std::thread::Builder::new()
        .name("grackle server".into())
        .spawn(move || {
            if stopped.try_recv().is_ok() {
                return;
            }
            let mut app = build(HostIo(theirs));
            // Exactly one fixed tick per update, so each update is one tick and then Lightyear's send.
            app.insert_resource(TimeUpdateStrategy::FixedTimesteps(1));
            app.finish();
            app.cleanup();
            let mut sent = None;
            run_ticks(app, stopped, |app, kept| {
                let now = app.world().get_resource::<HostedStatus>().cloned().unwrap_or_default();
                if sent.as_ref() != Some(&now) {
                    let _ = status.send(now.clone());
                    sent = Some(now);
                }
                let _ = report.send(kept);
            });
        })
        .expect("a thread for the server");
    let thread = ServerThread {
        stop,
        reports,
        latest: TickReport::default(),
        statuses,
        status: HostedStatus::default(),
        handle: Some(handle),
    };
    (thread, ours)
}

/// Ticks run straight through before the thread keeps time; see [`run_ticks`].
const WARM_UP_TICKS: u32 = 4;

/// Sleeps to each tick's deadline rather than for a tick after the last one, so the rate holds
/// however long a tick took. A tick that starts more than a tick late is counted missed, and the
/// schedule restarts from now rather than running the lost ticks back to back.
/// `each` is called after every tick. Returns the app's exit, or `None` when it was stopped.
fn run_ticks(mut app: App, stopped: Receiver<()>, mut each: impl FnMut(&App, TickReport)) -> Option<AppExit> {
    let tick = one_tick();
    let mut kept = TickReport::default();
    let asked_to_stop = || !matches!(stopped.try_recv(), Err(TryRecvError::Empty));
    // The first updates load the packs and open the map, which takes far longer than a tick and
    // with nobody connected yet; they are run before time is kept.
    for _ in 0..WARM_UP_TICKS {
        if asked_to_stop() {
            return None;
        }
        app.update();
        each(&app, kept);
        if let Some(exit) = app.should_exit() {
            return Some(exit);
        }
    }
    let mut next = Instant::now();
    loop {
        if asked_to_stop() {
            return None;
        }
        let started = Instant::now();
        app.update();
        let took = started.elapsed();
        kept.ticks += 1;
        kept.last = took;
        kept.longest = kept.longest.max(took);
        if took > tick {
            debug!("Server tick {} took {:.1} ms", kept.ticks, took.as_secs_f64() * 1000.0);
        }
        if let Some(exit) = app.should_exit() {
            each(&app, kept);
            return Some(exit);
        }

        next += tick;
        let now = Instant::now();
        let late = now.saturating_duration_since(next);
        if late > tick {
            kept.missed += (late.as_nanos() / tick.as_nanos()) as u64;
            next = now;
        }
        each(&app, kept);
        let now = Instant::now();
        if now < next {
            std::thread::sleep(next - now);
        }
    }
}

pub fn report_hosted_status(
    mut status: ResMut<HostedStatus>,
    failed: Option<Res<crate::common::net_transport::ListenFailed>>,
    servers: Query<Has<Linked>, (With<NetLink>, With<Started>)>,
    clients: Query<(), (With<lightyear::prelude::server::ClientOf>, With<Connected>, Without<HostLink>)>,
) {
    let socket = match failed {
        Some(failed) => ServerSocket::Failed(failed.0.clone()),
        None if servers.iter().any(|linked| linked) => ServerSocket::Listening,
        None => ServerSocket::Binding,
    };
    let now = HostedStatus { socket, clients: clients.iter().count() };
    status.set_if_neq(now);
}

/// Spawns the host's window as a client of the server once the server has started.
pub fn link_the_host(
    mut commands: Commands,
    io: Option<Res<HostIo>>,
    servers: Query<Entity, (With<NetLink>, With<Started>)>,
) {
    let Some(io) = io else { return };
    let Ok(server) = servers.single() else { return };
    let link = commands
        .spawn((LinkOf { endpoint: server }, io.0.clone(), HostLink, Name::from("Host's window")))
        .id();
    commands.trigger(LinkStart { entity: link });
    commands.remove_resource::<HostIo>();
}

#[cfg(test)]
mod tests;
