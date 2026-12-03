//! Remote time: how a client draws what the server moves, and how the server checks a shot
//! against what its shooter saw. Area F of [documentation/netcode-rework.md](../../documentation/netcode-rework.md).
//!
//! **Drawing.** A client keeps the last few states it was sent of every replicated body and
//! projectile it does not predict ([`StateBuffer`], each state stamped with its server tick) and
//! draws them at one client-wide [`RenderTick`], a little behind the newest tick it has received.
//! The render tick runs on this machine's clock and is pulled toward its target, so a late packet
//! slows it rather than stopping it, and it never runs backward, so a body moving one way is never
//! drawn moving the other. Lightyear 0.31's interpolation keeps its history on the same entity,
//! but it does so by taking over replication's write: the live `Player` and `PhysicsBody` would
//! hold delayed values, and everything else that reads them (gaits, conditions, the scoreboard's
//! names) would read the past. Here replication still writes the latest state, and only drawing
//! reads the buffer.
//!
//! **Shots.** The authority keeps every body's [`Hitboxes`] for the last [`REWIND_TICKS`] in a
//! [`HitboxHistory`]. A client sends its render tick with each input (`PlayerInput::seen`), and
//! hitscan, melee and the flame cone test against the boxes as they stood at that tick
//! ([`Rewind`]). Walls are not rewound (the map does not change in a round), nor are projectiles
//! or blasts, which the server flies.

use std::collections::VecDeque;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_replicon::client::confirm_history::ConfirmHistory;
use bevy_replicon::client::ServerUpdateTick;
use lightyear::prelude::*;

use crate::common::hitbox::Hitboxes;
use crate::common::net::NetSystems;
use crate::constants::TICK_HZ;
use crate::game::player::{Duck, Inputs, PhysicsBody, Player, Simulated};

/// Ticks the render tick trails the newest tick received: room for one late packet.
pub const RENDER_DELAY_TICKS: f64 = 2.0;

/// States kept per body; at 64 a second, a quarter second of them.
const BUFFER_LEN: usize = 16;

/// How hard the render tick is pulled toward its target: the change in its speed per tick of
/// error, and the most it may change.
const PULL_PER_TICK: f64 = 0.1;
const MOST_PULL: f64 = 0.25;

/// Further behind its target than this, the render tick jumps forward rather than catching up.
const SNAP_FORWARD_TICKS: f64 = 16.0;

/// Further ahead than this, the ticks belong to another server or a new connection: start again.
const SNAP_BACK_TICKS: f64 = 128.0;

/// 500 ms of ticks at [`TICK_HZ`]: how far back a shot may be checked. A shooter sees a body a
/// whole round trip late, plus Lightyear's input lead (four times the jitter and two ticks) and
/// the render delay: about 350 ms at 100 ms each way and 10 ms of jitter, which 200 ms missed.
pub const REWIND_TICKS: u32 = 32;

/// One received state of a body or projectile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BufferedState {
    pub tick: Tick,
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub duck: Duck,
}

impl BufferedState {
    fn of(tick: Tick, body: &PhysicsBody, player: Option<&Player>) -> Self {
        Self {
            tick,
            position: body.current,
            yaw: player.map_or(0.0, |player| player.yaw),
            pitch: player.map_or(0.0, |player| player.pitch),
            duck: player.map_or(Duck::default(), |player| player.duck),
        }
    }

    /// `t` of the way to `to`, turning the short way round.
    fn lerp(&self, to: &Self, t: f32) -> Drawn {
        Drawn {
            position: self.position.lerp(to.position, t),
            yaw: self.yaw + crate::common::rotation::wrap_angle(to.yaw - self.yaw) * t,
            pitch: self.pitch.lerp(to.pitch, t),
            duck: self.duck.lerp(to.duck, t),
        }
    }

    fn drawn(&self) -> Drawn {
        Drawn { position: self.position, yaw: self.yaw, pitch: self.pitch, duck: self.duck }
    }
}

/// Where a remote body is drawn this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drawn {
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub duck: Duck,
}

/// The states a client was sent of a body it does not predict, oldest first, and where it is
/// drawn this frame. Written only on a client: by [`record_states`] on arrival and by
/// [`sample_states`] each frame.
#[derive(Component, Clone, Debug, Default)]
pub struct StateBuffer {
    states: VecDeque<BufferedState>,
    /// The replicon tick last recorded, so a frame with nothing new for this body adds nothing.
    last: Option<bevy_replicon::shared::replicon_tick::RepliconTick>,
    drawn: Option<Drawn>,
}

impl StateBuffer {
    /// Kept in tick order whatever order states arrive in; a second state for one tick replaces
    /// the first.
    pub fn push(&mut self, state: BufferedState) {
        let at = self.states.partition_point(|kept| kept.tick < state.tick);
        match self.states.get_mut(at) {
            Some(kept) if kept.tick == state.tick => *kept = state,
            _ => self.states.insert(at, state),
        }
        while self.states.len() > BUFFER_LEN {
            self.states.pop_front();
        }
    }

    pub fn states(&self) -> impl Iterator<Item = &BufferedState> {
        self.states.iter()
    }

    /// At `tick` (fractional), between the two states either side of it, else the nearest end.
    pub fn sample(&self, tick: f64) -> Option<Drawn> {
        let after = self.states.partition_point(|state| (state.tick.0 as f64) <= tick);
        match (after.checked_sub(1).and_then(|before| self.states.get(before)), self.states.get(after)) {
            (Some(before), Some(after)) => {
                let span = (after.tick.0 - before.tick.0) as f64;
                Some(before.lerp(after, ((tick - before.tick.0 as f64) / span) as f32))
            }
            (Some(only), None) | (None, Some(only)) => Some(only.drawn()),
            (None, None) => None,
        }
    }

    /// The newest state, for drawing with no render tick yet.
    fn latest(&self) -> Option<Drawn> {
        self.states.back().map(BufferedState::drawn)
    }

    /// Where this frame draws the body: written by [`sample_states`].
    pub fn drawn(&self) -> Option<&Drawn> {
        self.drawn.as_ref()
    }
}

/// The server tick, fractional, a client draws remote bodies at: [`RENDER_DELAY_TICKS`] behind the
/// newest tick whose replication it has applied, advanced by this machine's clock.
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct RenderTick {
    at: Option<f64>,
    newest: Option<Tick>,
}

impl RenderTick {
    pub fn at(&self) -> Option<f64> {
        self.at
    }

    /// The whole tick nearest the one drawn, which a client sends with its input as `seen`.
    pub fn tick(&self) -> Option<Tick> {
        self.at.map(|at| Tick(at.round().max(0.0) as u32))
    }

    /// Ticks the drawing trails the newest state received.
    pub fn lag(&self) -> Option<f64> {
        self.at.zip(self.newest).map(|(at, newest)| newest.0 as f64 - at)
    }

    /// Run `seconds` of this machine's clock with `newest` the newest tick received. Never moves
    /// backward unless the ticks belong to another connection.
    pub fn advance(&mut self, newest: Option<Tick>, seconds: f64) {
        let Some(newest) = newest else {
            return;
        };
        self.newest = Some(newest);
        let target = newest.0 as f64 - RENDER_DELAY_TICKS;
        let at = match self.at {
            Some(at) if at - target <= SNAP_BACK_TICKS && target - at <= SNAP_FORWARD_TICKS => at,
            _ => {
                self.at = Some(target);
                return;
            }
        };
        // The error as it will stand after this frame's step, since the frame is drawn after it:
        // measured before, the drawing trails by a frame's worth of ticks less than it should.
        let step = seconds * TICK_HZ;
        let speed = 1.0 + ((target - (at + step)) * PULL_PER_TICK).clamp(-MOST_PULL, MOST_PULL);
        self.at = Some(at + step * speed);
    }
}

pub struct RemoteTimePlugin;

impl Plugin for RemoteTimePlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        app.init_resource::<RenderTick>()
            .add_systems(
                PreUpdate,
                (advance_the_render_tick, record_states)
                    .chain()
                    .after(lightyear::prelude::ReplicationSystems::Receive)
                    .in_set(NetSystems::Client),
            )
            // Ungated: only a client has buffers. Before anything that draws a body.
            .add_systems(
                RunFixedMainLoop,
                sample_states
                    .before(crate::game::player::interpolate_bodies)
                    .in_set(RunFixedMainLoopSystems::AfterFixedMainLoop),
            )
            .add_systems(
                FixedUpdate,
                record_hitboxes
                    .after(crate::game::hitbox::update_hitboxes)
                    .before(crate::game::damage::DamageSystems::Deal)
                    .in_set(NetSystems::Authority),
            );
    }
}

fn advance_the_render_tick(
    time: Res<Time>,
    checkpoints: Option<Res<ReplicationCheckpointMap>>,
    updates: Option<Res<ServerUpdateTick>>,
    mutations: Option<Res<ServerMutateTicks>>,
    mut render: ResMut<RenderTick>,
) {
    let newest = checkpoints.and_then(|checkpoints| crate::common::net_events::applied_tick(&checkpoints, updates.as_deref(), mutations.as_deref()));
    render.advance(newest, time.delta_secs_f64());
}

/// Each remote body's state, stamped with the server tick of the newest update it has had.
/// Without replicon's history marker, a mutation older than one already applied is dropped, so
/// the live components are always the newest state and a lost or late one is a gap to span.
#[allow(clippy::type_complexity)]
pub fn record_states(
    mut commands: Commands,
    checkpoints: Option<Res<ReplicationCheckpointMap>>,
    mut bodies: Query<(Entity, &PhysicsBody, Option<&Player>, &ConfirmHistory, Option<&mut StateBuffer>), Without<Simulated>>,
    predicted: Query<Entity, (With<StateBuffer>, With<Simulated>)>,
) {
    for body in &predicted {
        commands.entity(body).remove::<StateBuffer>();
    }
    let Some(checkpoints) = checkpoints else {
        return;
    };
    for (entity, body, player, history, buffer) in &mut bodies {
        let replicon = history.last_tick();
        let Some(tick) = checkpoints.get(replicon) else { continue };
        let state = BufferedState::of(tick, body, player);
        match buffer {
            Some(mut buffer) => {
                if buffer.last != Some(replicon) {
                    buffer.last = Some(replicon);
                    buffer.push(state);
                }
            }
            None => {
                let mut buffer = StateBuffer { last: Some(replicon), ..default() };
                buffer.push(state);
                buffer.drawn = Some(state.drawn());
                commands.entity(entity).insert(buffer);
            }
        }
    }
}

/// Where each buffered body is drawn this frame: at the render tick, or at its newest state
/// before there is one.
pub fn sample_states(render: Option<Res<RenderTick>>, mut buffers: Query<&mut StateBuffer>) {
    let at = render.and_then(|render| render.at());
    for mut buffer in &mut buffers {
        let drawn = match at {
            Some(at) => buffer.sample(at),
            None => buffer.latest(),
        };
        if buffer.drawn != drawn {
            buffer.drawn = drawn;
        }
    }
}

/// How far down a body is drawn: from its buffer when the server moves it, else between its last
/// two steps.
pub fn drawn_duck(player: &Player, overstep: f32, remote: Option<&StateBuffer>) -> Duck {
    remote.and_then(StateBuffer::drawn).map_or_else(|| player.drawn_duck(overstep), |drawn| drawn.duck)
}

/// Where a body is drawn looking up or down.
pub fn drawn_pitch(player: &Player, remote: Option<&StateBuffer>) -> f32 {
    remote.and_then(StateBuffer::drawn).map_or(player.pitch, |drawn| drawn.pitch)
}

/// Where a body is drawn facing.
pub fn drawn_yaw(player: &Player, remote: Option<&StateBuffer>) -> f32 {
    remote.and_then(StateBuffer::drawn).map_or(player.yaw, |drawn| drawn.yaw)
}

/// A body's boxes over the last [`REWIND_TICKS`], on the authority, oldest first.
#[derive(Component, Clone, Debug, Default)]
pub struct HitboxHistory(VecDeque<(Tick, Hitboxes)>);

impl HitboxHistory {
    pub fn record(&mut self, tick: Tick, boxes: Hitboxes) {
        if self.0.back().is_some_and(|(last, _)| *last >= tick) {
            self.0.retain(|(kept, _)| *kept < tick);
        }
        self.0.push_back((tick, boxes));
        while self.0.front().is_some_and(|(oldest, _)| tick - *oldest > REWIND_TICKS as i32) {
            self.0.pop_front();
        }
    }

    pub fn at(&self, tick: Tick) -> Option<Hitboxes> {
        self.0.iter().find(|(kept, _)| *kept == tick).map(|(_, boxes)| *boxes)
    }
}

fn record_hitboxes(
    mut commands: Commands,
    timeline: Option<Res<LocalTimeline>>,
    mut bodies: Query<(Entity, &Hitboxes, Option<&mut HitboxHistory>), With<Player>>,
) {
    let Some(tick) = timeline.map(|timeline| timeline.tick()) else { return };
    for (body, boxes, history) in &mut bodies {
        match history {
            Some(mut history) => history.record(tick, *boxes),
            None => {
                let mut history = HitboxHistory::default();
                history.record(tick, *boxes);
                commands.entity(body).insert(history);
            }
        }
    }
}

/// `seen` held to the last [`REWIND_TICKS`] before `now`.
pub fn clamp_seen(seen: Tick, now: Tick) -> Tick {
    seen.clamp(now - REWIND_TICKS, now)
}

/// Every body's boxes as a shooter saw them: at its input's `seen` where the history holds that
/// tick, else as they are now. A bot's or this machine's own `seen` is the default tick, which no
/// history holds, so it fires at the present.
#[derive(SystemParam)]
pub struct Rewind<'w, 's> {
    timeline: Option<Res<'w, LocalTimeline>>,
    inputs: Query<'w, 's, &'static Inputs>,
    targets: Query<'w, 's, (Entity, &'static Hitboxes, Option<&'static HitboxHistory>)>,
}

impl Rewind<'_, '_> {
    /// The tick `shooter`'s shot is checked at, if it is in the past.
    pub fn seen_by(&self, shooter: Entity) -> Option<Tick> {
        let now = self.timeline.as_deref()?.tick();
        let seen = self.inputs.get(shooter).ok()?.0.seen;
        (seen != Tick::default() && seen < now).then(|| clamp_seen(seen, now))
    }

    pub fn boxes(&self, shooter: Entity) -> Vec<(Entity, Hitboxes)> {
        let seen = self.seen_by(shooter);
        self.targets
            .iter()
            .map(|(entity, now, history)| {
                let then = seen.zip(history).and_then(|(seen, history)| history.at(seen));
                (entity, then.unwrap_or(*now))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(tick: u32, x: f32) -> BufferedState {
        BufferedState { tick: Tick(tick), position: Vec3::X * x, yaw: 0.0, pitch: 0.0, duck: Duck::default() }
    }

    /// Breaks if out-of-order arrivals unsort the buffer or sampling reads the wrong pair.
    #[test]
    fn a_buffer_samples_between_the_states_either_side() {
        let mut buffer = StateBuffer::default();
        for (tick, x) in [(10, 1.0), (14, 5.0), (12, 3.0)] {
            buffer.push(state(tick, x));
        }
        let ticks: Vec<u32> = buffer.states().map(|state| state.tick.0).collect();
        assert_eq!(ticks, [10, 12, 14]);
        assert_eq!(buffer.sample(11.0).unwrap().position.x, 2.0);
        assert_eq!(buffer.sample(13.5).unwrap().position.x, 4.5);
        assert_eq!(buffer.sample(5.0).unwrap().position.x, 1.0, "before the first state");
        assert_eq!(buffer.sample(20.0).unwrap().position.x, 5.0, "past the last state");
    }

    /// Breaks if yaw turns the long way round across the wrap.
    #[test]
    fn yaw_turns_the_short_way() {
        let mut buffer = StateBuffer::default();
        buffer.push(BufferedState { yaw: 3.0, ..state(0, 0.0) });
        buffer.push(BufferedState { yaw: -3.0, ..state(2, 0.0) });
        let yaw = buffer.sample(1.0).unwrap().yaw;
        assert!(yaw > 3.0, "turned through zero: {yaw}");
    }

    /// Breaks if a late packet stops or reverses the render tick, or a fast one runs it away.
    #[test]
    fn the_render_tick_slows_for_a_late_packet_and_never_runs_back() {
        let mut render = RenderTick::default();
        let frame = 1.0 / 60.0;
        let mut newest = 100u32;
        render.advance(Some(Tick(newest)), frame);
        let mut last = render.at().unwrap();
        for step in 0..600 {
            // A packet every frame or so, except a stall of 12 frames every 120.
            if step % 120 >= 12 {
                newest = (100.0 + step as f64 * frame * TICK_HZ) as u32;
            }
            render.advance(Some(Tick(newest)), frame);
            let at = render.at().unwrap();
            assert!(at > last, "the render tick stopped or ran back at step {step}: {last} to {at}");
            last = at;
        }
        let lag = render.lag().unwrap();
        assert!((0.0..6.0).contains(&lag), "the render tick drifted to {lag} ticks behind");
    }

    #[test]
    fn a_history_keeps_half_a_second() {
        let mut history = HitboxHistory::default();
        for tick in 0..60 {
            history.record(Tick(tick), Hitboxes::default());
        }
        assert!(history.at(Tick(59 - REWIND_TICKS)).is_some());
        assert!(history.at(Tick(58 - REWIND_TICKS)).is_none());
        assert_eq!(clamp_seen(Tick(2), Tick(59)), Tick(59 - REWIND_TICKS));
    }
}
