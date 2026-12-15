//! What the authority does to an input that came off the wire before any step reads it.
//!
//! Only bodies a remote client controls (`ControlledBy`): a bot's and the host's own inputs are
//! written by this process. A client wraps its own yaw the same way in `write_client_inputs`, so
//! the yaw it predicts with is the yaw the server steps with, bit for bit.

use bevy::prelude::*;
use lightyear::prelude::{ControlledBy, Link, Tick};
use lightyear::input::input_message::{message_start_tick, ActionStateSequence};

use crate::game::player::{Inputs, PlayerInput, PITCH_LIMIT};

type Sequence = lightyear::prelude::input::native::NativeStateSequence<PlayerInput>;

/// The inputs a client has sent for a body, by tick.
type ReceivedInputs = lightyear::prelude::input::InputBuffer<Inputs, PlayerInput>;

pub struct InputGuardPlugin;

impl Plugin for InputGuardPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        // A browser never hosts, so it never reads a remote client's input.
        #[cfg(not(target_family = "wasm"))]
        app.add_systems(
            PreUpdate,
            collect_late_inputs
                .in_set(lightyear::prelude::server::input::InputSystems::ValidateInputs)
                .in_set(crate::common::net::NetSystems::Authority),
        );
        #[cfg(not(target_family = "wasm"))]
        app.add_systems(
            FixedPreUpdate,
            sanitize_inputs
                .after(lightyear::prelude::server::input::InputSystems::UpdateActionState)
                .in_set(crate::common::net::NetSystems::Authority),
        );
    }
}

/// The last aim and movement that passed, put in place of a field that does not.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct SaneInput {
    yaw: f32,
    pitch: f32,
    movement: Vec2,
    // One entry per simulated gap, filled by the first copy of that tick to arrive.
    gaps: std::collections::VecDeque<(Tick, Option<PlayerInput>)>,
    consecutive_missing: u8,
}

// Allow 125 ms for a late edge. Beyond that, a delayed action can surprise the player.
const GRACE: i32 = 8;

impl SaneInput {
    fn receive(&mut self, end: Tick, states: &Sequence) {
        let Some((oldest, _)) = self.gaps.front() else { return };
        let start = message_start_tick(end, states.len());
        if end < *oldest || self.gaps.back().is_some_and(|(latest, _)| start > *latest) {
            return;
        }
        let mut previous = None;
        for (i, state) in states.clone().get_snapshots_from_message(crate::constants::one_tick()).enumerate() {
            previous = state.resolve(previous);
            let Some(input) = &previous else { continue };
            let tick = start + i as i32;
            if let Some((_, slot)) = self.gaps.iter_mut().find(|(at, _)| *at == tick) {
                slot.get_or_insert(input.0);
            }
        }
    }

    fn step(&mut self, now: Tick, missing: bool, input: &mut PlayerInput) {
        self.gaps.retain(|(at, _)| (1..=GRACE).contains(&(now - *at)));
        if missing {
            self.gaps.push_back((now, None));
            self.consecutive_missing = self.consecutive_missing.saturating_add(1);
            input.clear_presses();
            if self.consecutive_missing > GRACE as u8 {
                input.release_controls();
            }
        } else {
            self.consecutive_missing = 0;
        }
        // Prefer a live press. Consume at most one late snapshot per step,
        // preserving the current movement and button levels.
        if has_press(*input) {
            return;
        }
        while let Some(index) = self.gaps.iter().position(|(_, slot)| slot.is_some()) {
            let Some((at, Some(mut late))) = self.gaps.remove(index) else { continue };
            if !has_press(late) {
                continue;
            }
            late.movement = input.movement;
            late.sprint = input.sprint;
            late.crouch = input.crouch;
            late.attack_held = input.attack_held;
            late.alt_attack_held = input.alt_attack_held;
            late.hold_sights = input.hold_sights;
            if late.attack || late.alt_attack {
                late.behind = late.behind.saturating_add((now - at) as u8);
            } else {
                late.yaw = input.yaw;
                late.pitch = input.pitch;
                late.behind = input.behind;
            }
            *input = late;
            break;
        }
    }
}

fn has_press(input: PlayerInput) -> bool {
    // Keep NaN in an unvalidated level from looking like a press.
    let input = PlayerInput { movement: Vec2::ZERO, yaw: 0.0, pitch: 0.0, ..input };
    let mut levels = input;
    levels.clear_presses();
    levels != input
}

/// Inspect the redundant native sequence before Lightyear discards past ticks.
/// Only a gap observed on this body can be filled, once, by its controller.
#[cfg(not(target_family = "wasm"))]
fn collect_late_inputs(
    timeline: Option<Res<lightyear::prelude::LocalTimeline>>,
    mut links: Query<(Entity, &mut lightyear::prelude::MessageReceiver<lightyear::input::input_message::InputMessage<Sequence>>)>,
    mut bodies: Query<(&ControlledBy, &mut SaneInput)>,
) {
    use lightyear::input::input_message::InputTarget;
    let Some(now) = timeline.map(|timeline| timeline.tick()) else { return };
    for (owner, mut receiver) in &mut links {
        if !receiver.has_messages() {
            continue;
        }
        receiver.retain_messages(|message| {
            if (-GRACE..=64).contains(&(message.end_tick - now)) {
                for data in &message.inputs {
                    if let InputTarget::Entity(body) = data.target
                        && let Ok((controller, mut last)) = bodies.get_mut(body)
                        && controller.owner == owner
                    {
                        last.receive(message.end_tick, &data.states);
                    }
                }
            }
            true
        });
    }
}

/// In `FixedPreUpdate`, after Lightyear writes each `ActionState` for the tick, so every
/// reader downstream, `step_player` first, gets clean input.
pub fn sanitize_inputs(
    mut commands: Commands,
    timeline: Option<Res<lightyear::prelude::LocalTimeline>>,
    mut bodies: Query<(Entity, &mut Inputs, &ControlledBy, Option<&mut SaneInput>, Option<&ReceivedInputs>)>,
    links: Query<&Link>,
) {
    let tick = timeline.map(|timeline| timeline.tick());
    for (body, mut input, controller, last, received) in &mut bodies {
        let mut cleaned = input.0;
        let mut initial = SaneInput::default();
        let mut last = last;
        let state = last.as_deref_mut().unwrap_or(&mut initial);
        if let Some(tick) = tick {
            state.step(tick, received.and_then(|buffer| buffer.get(tick)).is_none(), &mut cleaned);
        }
        let window = links
            .get(controller.owner)
            .map_or(crate::game::remote_time::REWIND_TICKS, |link| crate::game::remote_time::rewind_window(link.stats.rtt, link.stats.jitter));
        cleaned.behind = cleaned.behind.min(window as u8);
        sanitize(&mut cleaned, state);
        if last.is_none() {
            commands.entity(body).insert(initial);
        }
        if input.0 != cleaned {
            input.0 = cleaned;
        }
    }
}

/// Into `(-π, π]`. An angle already there is left as it is, bit for bit: wrapping it anyway
/// moves it by rounding, so a body would not quite face its aim.
pub fn wrap_yaw(yaw: f32) -> f32 {
    if yaw > -std::f32::consts::PI && yaw <= std::f32::consts::PI { yaw } else { crate::common::rotation::wrap_angle(yaw) }
}

/// Non-finite aim or movement becomes the last sane value; pitch is held to the view's limit,
/// yaw wrapped to `(-π, π]`, and movement shortened to length 1 at most.
pub fn sanitize(input: &mut PlayerInput, last: &mut SaneInput) {
    if !input.yaw.is_finite() {
        input.yaw = last.yaw;
    }
    if !input.pitch.is_finite() {
        input.pitch = last.pitch;
    }
    if !input.movement.is_finite() {
        input.movement = last.movement;
    }
    input.yaw = wrap_yaw(input.yaw);
    input.pitch = input.pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT);
    input.movement = input.movement.clamp_length_max(1.0);
    last.yaw = input.yaw;
    last.pitch = input.pitch;
    last.movement = input.movement;
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;
    use lightyear::prelude::input::native::ActionState;
    use lightyear::prelude::Lifetime;

    use super::*;
    use crate::common::class::Stance;
    use crate::common::movement_rules::MovementRules;
    use crate::game::collision::CollisionWorld;
    use crate::game::player::{step_player, PhysicsBody, Player, Simulated};
    use crate::tool::room::Room;

    /// A remote body standing on the floor of a room, stepped one tick at a time with the guard
    /// in front of the step, as the authority runs them.
    fn stand() -> (World, Entity) {
        let mut world = World::new();
        let mut collision = CollisionWorld::default();
        collision.rebuild(&[Room::new(Vec3::new(-10.0, 0.0, -10.0), Vec3::new(10.0, 6.0, 10.0))]);
        world.insert_resource(collision);
        world.insert_resource(MovementRules::default());
        let mut time = Time::<()>::default();
        time.advance_by(crate::constants::one_tick());
        world.insert_resource(time);
        let owner = world.spawn_empty().id();
        let center = Vec3::Y * (Stance::Standing.half_extents().y + 0.01);
        let body = world
            .spawn((
                Player::default(),
                PhysicsBody::at(center),
                Stance::Standing,
                ActionState(PlayerInput::default()),
                Simulated,
                ControlledBy { owner, lifetime: Lifetime::default() },
            ))
            .id();
        for _ in 0..30 {
            tick(&mut world);
        }
        (world, body)
    }

    fn tick(world: &mut World) {
        world.run_system_once(sanitize_inputs).unwrap();
        world.flush();
        world.run_system_once(step_player).unwrap();
    }

    fn input(world: &mut World, body: Entity) -> Mut<'_, PlayerInput> {
        world.get_mut::<Inputs>(body).unwrap().map_unchanged(|state| &mut state.0)
    }

    /// Breaks if a NaN aim or movement reaches the step, which would put the body nowhere.
    #[test]
    fn a_nan_yaw_leaves_the_body_where_it_was() {
        let (mut world, body) = stand();
        let before = world.get::<PhysicsBody>(body).unwrap().current;
        *input(&mut world, body) = PlayerInput { yaw: f32::NAN, pitch: f32::INFINITY, movement: Vec2::new(f32::NAN, 1.0), ..default() };
        for _ in 0..10 {
            tick(&mut world);
        }
        let after = world.get::<PhysicsBody>(body).unwrap().current;
        let player = world.get::<Player>(body).unwrap();
        assert!(after.is_finite() && player.yaw.is_finite() && player.pitch.is_finite(), "{after} {player:?}");
        assert!(after.distance(before) < 1e-4, "moved from {before} to {after}");
    }

    /// Breaks if a tick with no input from the client fires the last press again.
    #[test]
    fn a_tick_whose_input_never_arrived_repeats_what_is_held_and_no_press() {
        let (mut world, body) = stand();
        let mut timeline = lightyear::prelude::LocalTimeline::default();
        timeline.apply_delta(100);
        world.insert_resource(timeline);
        let sent = PlayerInput { attack: true, jump: true, select: Some(crate::common::weapon::WeaponId::of("pistol")), sprint: true, movement: Vec2::Y, ..default() };
        let mut received = ReceivedInputs::default();
        received.set(lightyear::prelude::Tick(100), ActionState(sent));
        world.entity_mut(body).insert(received);
        *input(&mut world, body) = sent;
        world.run_system_once(sanitize_inputs).unwrap();
        assert_eq!(world.get::<Inputs>(body).unwrap().0, sent, "an input that arrived was changed");

        world.resource_mut::<lightyear::prelude::LocalTimeline>().apply_delta(1);
        world.run_system_once(sanitize_inputs).unwrap();
        let repeated = world.get::<Inputs>(body).unwrap().0;
        assert!(!repeated.attack && !repeated.jump && repeated.select.is_none(), "a press was repeated: {repeated:?}");
        assert!(repeated.sprint && repeated.movement == Vec2::Y, "what was held was let go: {repeated:?}");
    }

    #[test]
    fn redundant_late_packets_recover_only_missing_presses_once() {
        let mut last = SaneInput::default();
        let mut sent = ReceivedInputs::default();
        for t in 100..=103 {
            sent.set(Tick(t), ActionState(PlayerInput { attack: t != 102, behind: 7, ..default() }));
            last.step(Tick(t), t != 100, &mut PlayerInput::default());
        }
        // Drop the first three packets, then deliver the redundant batch twice after a stall.
        let batch = Sequence::build_from_input_buffer(&sent, 4, Tick(103)).unwrap();
        for _ in 0..2 {
            last.receive(Tick(103), &batch);
        }
        let mut recovered = Vec::new();
        for t in 104..110 {
            let mut input = PlayerInput { movement: Vec2::X, ..default() };
            last.step(Tick(t), false, &mut input);
            assert_eq!(input.movement, Vec2::X);
            if input.attack {
                recovered.push((t, input.behind));
            }
        }
        assert_eq!(recovered, [(104, 10), (105, 9)]);
    }

    #[test]
    fn expired_presses_do_not_fire_after_a_long_stall() {
        let mut last = SaneInput::default();
        let mut sent = ReceivedInputs::default();
        sent.set(Tick(100), ActionState(PlayerInput { jump: true, ..default() }));
        last.step(Tick(100), true, &mut PlayerInput::default());
        last.receive(Tick(100), &Sequence::build_from_input_buffer(&sent, 1, Tick(100)).unwrap());
        let mut input = PlayerInput::default();
        last.step(Tick(120), false, &mut input);
        assert!(!input.jump);
    }

    #[test]
    fn a_live_press_takes_priority_and_a_long_gap_releases_controls() {
        let mut last = SaneInput::default();
        let mut input = PlayerInput { movement: Vec2::Y, attack_held: true, yaw: 1.0, ..default() };
        last.step(Tick(1), true, &mut input);
        last.gaps[0].1 = Some(PlayerInput { reload: true, ..default() });
        input.jump = true;
        last.step(Tick(2), false, &mut input);
        assert!(input.jump && !input.reload);
        last.step(Tick(3), true, &mut input);
        assert!(input.reload && !input.jump && input.attack_held);
        for t in 4..=11 {
            last.step(Tick(t), true, &mut input);
        }
        assert_eq!(input, PlayerInput { yaw: 1.0, ..default() });
    }

    /// Breaks if a quick link may rewind half a second, or an unmeasured one less than the history.
    #[test]
    fn a_quick_link_may_rewind_only_as_far_as_its_lag() {
        let (mut world, body) = stand();
        input(&mut world, body).behind = 32;
        tick(&mut world);
        assert_eq!(world.get::<Inputs>(body).unwrap().0.behind, 32, "no link: the whole history");
        let owner = world.get::<ControlledBy>(body).unwrap().owner;
        let mut link = Link::default();
        link.stats.rtt = std::time::Duration::from_millis(1);
        world.entity_mut(owner).insert(link);
        tick(&mut world);
        let window = crate::game::remote_time::rewind_window(std::time::Duration::from_millis(1), std::time::Duration::ZERO);
        assert_eq!(world.get::<Inputs>(body).unwrap().0.behind as u32, window);
        assert!(window < 16, "a 1 ms link may rewind {window} ticks");
    }

    /// Breaks if a pitch past straight up reaches the body.
    #[test]
    fn a_pitch_of_ten_radians_is_clamped() {
        let (mut world, body) = stand();
        input(&mut world, body).pitch = 10.0;
        tick(&mut world);
        assert_eq!(world.get::<Player>(body).unwrap().pitch, PITCH_LIMIT);
        input(&mut world, body).pitch = -10.0;
        tick(&mut world);
        assert_eq!(world.get::<Player>(body).unwrap().pitch, -PITCH_LIMIT);
    }

    /// Breaks if yaw is not wrapped, if movement can be longer than a full stick, or if a bad
    /// field after a good one takes anything but the good one's value.
    #[test]
    fn aim_is_wrapped_and_movement_clamped() {
        let mut last = SaneInput::default();
        let mut input = PlayerInput { yaw: 3.0 * std::f32::consts::PI + 0.5, movement: Vec2::new(3.0, 4.0), ..default() };
        sanitize(&mut input, &mut last);
        assert!((input.yaw - (-std::f32::consts::PI + 0.5)).abs() < 1e-5, "{}", input.yaw);
        assert!((input.movement - Vec2::new(0.6, 0.8)).length() < 1e-6, "{}", input.movement);
        let mut bad = PlayerInput { yaw: f32::NEG_INFINITY, movement: Vec2::splat(f32::NAN), ..default() };
        sanitize(&mut bad, &mut last);
        assert_eq!((bad.yaw, bad.movement), (input.yaw, input.movement));
        let mut edge = PlayerInput { yaw: -std::f32::consts::PI, ..default() };
        sanitize(&mut edge, &mut last);
        assert_eq!(edge.yaw, std::f32::consts::PI, "-π is outside (-π, π]");
    }
}
