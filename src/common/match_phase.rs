//! Where a match is in its cycle, and the messages that tell clients. The authority decides, in
//! `crate::game::match_cycle`. See [documentation/match-cycle.md](../../documentation/match-cycle.md).

use bevy::prelude::*;
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::app_mode::AppMode;
use crate::common::channels::{ControlChannel, StatusChannel};

/// Without the cycle's plugin it never exists, and a round is live throughout ([`live`]).
#[derive(SubStates, Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[source(AppMode = AppMode::Play)]
pub enum MatchPhase {
    #[default]
    PreGame,
    Live,
    PostGame,
    /// No bodies; map editing will go here.
    BetweenRounds,
}

/// The round counts. True with no cycle, as in the game's tests.
pub fn live(phase: Option<Res<State<MatchPhase>>>) -> bool {
    phase.is_none_or(|phase| *phase.get() == MatchPhase::Live)
}

pub fn phase_of(phase: &Option<Res<State<MatchPhase>>>) -> Option<MatchPhase> {
    phase.as_ref().map(|phase| *phase.get())
}

/// Counts matches since the process started. Entering `PreGame` makes a new one, so a restart
/// in place differs from the server restating the phase only by this.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MatchNumber(pub u32);

/// Seconds left in the pre-game or between rounds.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct Countdown {
    /// The phase counted down, so a client entering one does not show the last count of the one
    /// before. `None` before any count.
    pub phase: Option<MatchPhase>,
    /// `None` while the pre-game waits for players.
    pub left: Option<f32>,
}

impl Countdown {
    /// The count for `phase`, if one has been made since it began.
    pub fn of(&self, phase: MatchPhase) -> Option<Option<f32>> {
        (self.phase == Some(phase)).then_some(self.left)
    }
}

/// Real seconds since this machine entered the pre-game or the time between rounds, for the
/// camera cycle.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct ShotClock(pub f32);

pub fn shows_the_cameras(phase: Option<MatchPhase>) -> bool {
    matches!(phase, Some(MatchPhase::PreGame | MatchPhase::BetweenRounds))
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct PhaseStatement {
    pub phase: MatchPhase,
    pub number: u32,
    /// The authority's pick for the post-game, so a client names the same winners; empty otherwise.
    pub winners: Vec<crate::common::damage::PlayerId>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct CountdownMessage {
    pub phase: MatchPhase,
    pub left: Option<f32>,
}

/// The last phase the server stated, which a client in Play follows.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerPhase(pub Option<PhaseStatement>);

/// The messages, on both ends; the state is `MatchCyclePlugin`'s.
pub struct MatchPhaseSyncPlugin;

impl Plugin for MatchPhaseSyncPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::channels::ensure(app);
        app.register_message::<PhaseStatement>().add_direction(NetworkDirection::ServerToClient);
        app.register_message::<CountdownMessage>().add_direction(NetworkDirection::ServerToClient);
        app.init_resource::<ServerPhase>()
            .init_resource::<Countdown>()
            .init_resource::<MatchNumber>()
            .add_systems(
                Update,
                (
                    // After the mode on the same ordered channel: a client drops a phase it hears while it
                    // believes the server is not playing, and the phase is only restated on a change.
                    (announce_the_phase, tell_new_clients_the_phase, send_the_countdown)
                        .after(crate::common::match_state::AnnounceMode)
                        .in_set(crate::common::net::NetSystems::Authority),
                    hear_the_server.after(crate::common::match_state::FollowTheServer),
                ),
            );
    }
}

fn statement(phase: &Option<Res<State<MatchPhase>>>, number: &MatchNumber, winners: Option<&crate::game::match_cycle::Winners>) -> Option<PhaseStatement> {
    let winners = |phase| match phase {
        MatchPhase::PostGame => winners.map(|winners| winners.0.clone()).unwrap_or_default(),
        _ => Vec::new(),
    };
    phase_of(phase).map(|phase| PhaseStatement { phase, number: number.0, winners: winners(phase) })
}

/// On a change of phase or number; nothing outside Play, where the phase does not exist.
fn announce_the_phase(
    phase: Option<Res<State<MatchPhase>>>,
    number: Res<MatchNumber>,
    winners: Option<Res<crate::game::match_cycle::Winners>>,
    server: Option<Single<&Endpoint, With<Server>>>,
    mut sent: Local<Option<PhaseStatement>>,
    mut sender: crate::common::net_transport::ToClients,
) -> Result {
    let now = statement(&phase, &number, winners.as_deref());
    if now == *sent {
        return Ok(());
    }
    sent.clone_from(&now);
    let (Some(now), Some(server)) = (now, server) else { return Ok(()) };
    sender.send::<_, ControlChannel>(&now, &server, &NetworkTarget::All)
}

fn tell_new_clients_the_phase(
    phase: Option<Res<State<MatchPhase>>>,
    number: Res<MatchNumber>,
    winners: Option<Res<crate::game::match_cycle::Winners>>,
    joined: Query<Entity, (With<ClientOf>, Added<crate::common::auth::join::Admitted>)>,
    mut sender: crate::common::net_transport::ToClients,
) -> Result {
    let Some(now) = statement(&phase, &number, winners.as_deref()) else { return Ok(()) };
    for client in &joined {
        sender.send_to_entities::<_, ControlChannel>(&now, core::iter::once(client))?;
    }
    Ok(())
}

/// Real seconds after which an unchanged count is sent again: its channel is unreliable, so a lost
/// message would otherwise stand until the shown number next changes.
const COUNTDOWN_REPEAT: f32 = 1.0;

/// What a client shows of a count: whole seconds, as the banner rounds them.
fn shown(countdown: &CountdownMessage) -> (MatchPhase, Option<i32>) {
    (countdown.phase, countdown.left.map(|left| left.round() as i32))
}

fn send_the_countdown(
    time: Res<Time<Real>>,
    phase: Option<Res<State<MatchPhase>>>,
    countdown: Res<Countdown>,
    server: Option<Single<&Endpoint, With<Server>>>,
    joined: Query<Entity, (With<ClientOf>, Added<crate::common::auth::join::Admitted>)>,
    mut last: Local<Option<((MatchPhase, Option<i32>), f32)>>,
    mut sender: crate::common::net_transport::ToClients,
) -> Result {
    let Some(server) = server else { return Ok(()) };
    let (true, Some(phase)) = (shows_the_cameras(phase_of(&phase)), countdown.phase) else {
        *last = None;
        return Ok(());
    };
    let message = CountdownMessage { phase, left: countdown.left };
    let now = time.elapsed_secs();
    let due = last.is_none_or(|(sent, at)| sent != shown(&message) || now - at >= COUNTDOWN_REPEAT);
    if due {
        *last = Some((shown(&message), now));
        return sender.send::<_, StatusChannel>(&message, &server, &NetworkTarget::All);
    }
    for client in &joined {
        sender.send_to_entities::<_, StatusChannel>(&message, core::iter::once(client))?;
    }
    Ok(())
}

/// After this frame's mode messages. A client forgets the phase while the server's last mode is not
/// Play; the server states a phase only in Play, so with Play last, the latest statement is current.
fn hear_the_server(
    role: Option<Res<crate::common::net::NetRole>>,
    server_mode: Option<Res<crate::common::match_state::ServerMode>>,
    mut phases: Query<&mut MessageReceiver<PhaseStatement>>,
    mut countdowns: Query<&mut MessageReceiver<CountdownMessage>>,
    mut server_phase: ResMut<ServerPhase>,
    mut countdown: ResMut<Countdown>,
) {
    let statements = phases.iter_mut().flat_map(|mut receiver| receiver.receive().collect::<Vec<_>>());
    let counts = countdowns.iter_mut().flat_map(|mut receiver| receiver.receive().collect::<Vec<_>>());
    let client = role.is_some_and(|role| !role.is_authority());
    let server_plays = server_mode.is_some_and(|mode| mode.0 == Some(AppMode::Play));
    hear(client && !server_plays, statements, counts, &mut server_phase, &mut countdown);
}

fn hear(
    forget: bool,
    statements: impl Iterator<Item = PhaseStatement>,
    counts: impl Iterator<Item = CountdownMessage>,
    server_phase: &mut ResMut<ServerPhase>,
    countdown: &mut ResMut<Countdown>,
) {
    if forget {
        statements.for_each(drop);
        counts.for_each(drop);
        if server_phase.0.is_some() {
            server_phase.0 = None;
        }
        countdown.set_if_neq(Countdown::default());
        return;
    }
    if let Some(statement) = statements.last() {
        server_phase.0 = Some(statement);
    }
    if let Some(message) = counts.last() {
        countdown.set_if_neq(Countdown { phase: Some(message.phase), left: message.left });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Postcard refuses an internally tagged enum; the phase must survive the wire's encoding.
    #[test]
    fn a_statement_survives_the_wire_encoding() {
        let sent = PhaseStatement { phase: MatchPhase::PostGame, number: 7, winners: vec![crate::common::damage::PlayerId(3)] };
        let bytes = postcard::to_allocvec(&sent).unwrap();
        assert_eq!(postcard::from_bytes::<PhaseStatement>(&bytes).unwrap(), sent);
        let sent = CountdownMessage { phase: MatchPhase::BetweenRounds, left: Some(3.5) };
        let bytes = postcard::to_allocvec(&sent).unwrap();
        assert_eq!(postcard::from_bytes::<CountdownMessage>(&bytes).unwrap(), sent);
    }
}
