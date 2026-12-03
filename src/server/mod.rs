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

/// The server's thread, held by the host's link entity. Dropping it stops the thread and waits
/// for it, so despawning the link is what ends a hosted server.
#[derive(Component)]
pub struct ServerThread {
    stop: Sender<()>,
    reports: Receiver<TickReport>,
    latest: TickReport,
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

    /// Whether the thread is still stepping: it ends on its own when its `App` exits.
    pub fn running(&self) -> bool {
        self.handle.as_ref().is_some_and(|handle| !handle.is_finished())
    }
}

impl Drop for ServerThread {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
        {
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

/// What the window hands a server it starts. Gathered from the window's `World` when hosting
/// starts; everything after that reaches the server as a message over the link.
#[derive(Debug, Clone)]
pub struct ServerSetup {
    pub port: u16,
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
    let handle = std::thread::Builder::new()
        .name("grackle server".into())
        .spawn(move || {
            let mut app = build(HostIo(theirs));
            // Exactly one fixed tick per update, so each update is one tick and then Lightyear's send.
            app.insert_resource(TimeUpdateStrategy::FixedTimesteps(1));
            app.finish();
            app.cleanup();
            run_ticks(app, stopped, report);
        })
        .expect("a thread for the server");
    (ServerThread { stop, reports, latest: TickReport::default(), handle: Some(handle) }, ours)
}

/// Sleeps to each tick's deadline rather than for a tick after the last one, so the rate holds
/// however long a tick took. A tick that starts more than a tick late is counted missed, and the
/// schedule restarts from now rather than running the lost ticks back to back.
fn run_ticks(mut app: App, stopped: Receiver<()>, report: Sender<TickReport>) {
    let tick = one_tick();
    let mut kept = TickReport::default();
    let mut next = Instant::now();
    loop {
        match stopped.try_recv() {
            Err(TryRecvError::Empty) => {}
            Ok(()) | Err(TryRecvError::Disconnected) => break,
        }
        let started = Instant::now();
        app.update();
        let took = started.elapsed();
        kept.ticks += 1;
        kept.last = took;
        kept.longest = kept.longest.max(took);
        if took > tick {
            debug!("Server tick {} took {:.1} ms", kept.ticks, took.as_secs_f64() * 1000.0);
            #[cfg(test)]
            eprintln!("server tick {} took {:.1} ms", kept.ticks, took.as_secs_f64() * 1000.0);
        }
        if app.should_exit().is_some() {
            let _ = report.send(kept);
            break;
        }

        next += tick;
        let now = Instant::now();
        if now < next {
            std::thread::sleep(next - now);
        } else if now - next > tick {
            kept.missed += ((now - next).as_nanos() / tick.as_nanos()) as u64;
            next = now;
        }
        let _ = report.send(kept);
    }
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
