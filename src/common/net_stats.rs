//! What the `F3` overlay shows about the link: measured on this machine each frame, rates taken
//! over the last whole second.

use std::time::Duration;

use bevy::prelude::*;
use lightyear::prelude::client::Client;
use lightyear::prelude::*;

use crate::common::net_transport::NetLink;

#[derive(Resource, Debug, Clone, Default, PartialEq)]
pub struct NetStats {
    /// `None` with no link to a server.
    pub link: Option<LinkFigures>,
    /// The hosted server's tick thread, on the host's window.
    pub server: Option<ServerFigures>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LinkFigures {
    pub rtt: Duration,
    pub jitter: Duration,
    /// Over the last whole second.
    pub packets_per_second: f32,
    pub rollbacks_per_second: f32,
    /// The drawn correction on our own body, in meters, at its largest over the last second.
    pub correction: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ServerFigures {
    pub last: Duration,
    pub longest: Duration,
    pub ticks: u64,
    pub missed: u64,
}

pub struct NetStatsPlugin;

impl Plugin for NetStatsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<NetStats>()
            .init_resource::<Counting>()
            // Read before netcode takes the packets off the link.
            .add_systems(PreUpdate, count_packets.after(LinkSystems::Receive).before(lightyear::connection::ConnectionSystems::Receive))
            .add_systems(Last, measure);
    }
}

/// Counts toward the second under way.
#[derive(Resource, Default)]
struct Counting {
    started: f32,
    packets: u32,
    rollbacks_at_start: u32,
    correction: f32,
}

fn count_packets(links: Query<&Link, (With<NetLink>, With<Client>)>, mut counting: ResMut<Counting>) {
    for link in &links {
        counting.packets += link.recv.len() as u32;
    }
}

#[allow(clippy::too_many_arguments)]
fn measure(
    time: Res<Time<Real>>,
    links: Query<&Link, (With<NetLink>, With<Client>, With<Connected>)>,
    metrics: Option<Res<lightyear::prediction::diagnostics::PredictionMetrics>>,
    ours: Query<&crate::game::correction::DrawnCorrection, With<crate::game::player::LocalPlayer>>,
    #[cfg(not(target_arch = "wasm32"))] mut thread: Query<&mut crate::server::ServerThread, With<NetLink>>,
    mut counting: ResMut<Counting>,
    mut stats: ResMut<NetStats>,
) {
    let now = time.elapsed_secs();
    let rollbacks = metrics.as_deref().map_or(0, |metrics| metrics.rollbacks);
    for correction in &ours {
        counting.correction = counting.correction.max(correction.position.length());
    }
    let Ok(link) = links.single() else {
        if stats.link.is_some() {
            stats.link = None;
        }
        *counting = Counting { started: now, rollbacks_at_start: rollbacks, ..default() };
        return;
    };
    let mut figures = stats.link.unwrap_or_default();
    figures.rtt = link.stats.rtt;
    figures.jitter = link.stats.jitter;
    let elapsed = now - counting.started;
    if elapsed >= 1.0 {
        figures.packets_per_second = counting.packets as f32 / elapsed;
        figures.rollbacks_per_second = rollbacks.saturating_sub(counting.rollbacks_at_start) as f32 / elapsed;
        figures.correction = counting.correction;
        *counting = Counting { started: now, rollbacks_at_start: rollbacks, ..default() };
    }
    stats.link = Some(figures);

    #[cfg(not(target_arch = "wasm32"))]
    {
        stats.server = thread.single_mut().ok().map(|mut thread| {
            let report = thread.report();
            ServerFigures { last: report.last, longest: report.longest, ticks: report.ticks, missed: report.missed }
        });
    }
}
