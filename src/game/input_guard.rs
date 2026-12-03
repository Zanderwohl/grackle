//! What the authority does to an input that came off the wire before any step reads it.
//!
//! Only bodies a remote client controls (`ControlledBy`): a bot's and the host's own inputs are
//! written by this process. A client wraps its own yaw the same way in `write_client_inputs`, so
//! the yaw it predicts with is the yaw the server steps with, bit for bit.

use bevy::prelude::*;
use lightyear::prelude::{ControlledBy, Link};

use crate::game::player::{Inputs, PlayerInput, PITCH_LIMIT};

pub struct InputGuardPlugin;

impl Plugin for InputGuardPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        // A browser never hosts, so it never reads a remote client's input.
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
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct SaneInput {
    yaw: f32,
    pitch: f32,
    movement: Vec2,
}

/// In `FixedPreUpdate`, after Lightyear writes each `ActionState` for the tick, so every
/// reader downstream, `step_player` first, gets clean input.
pub fn sanitize_inputs(
    mut commands: Commands,
    mut bodies: Query<(Entity, &mut Inputs, &ControlledBy, Option<&mut SaneInput>)>,
    links: Query<&Link>,
) {
    for (body, mut input, controller, last) in &mut bodies {
        let mut cleaned = input.0;
        // A client cannot ask for a shot checked further back than its own lag accounts for.
        let window = links
            .get(controller.owner)
            .map_or(crate::game::remote_time::REWIND_TICKS, |link| crate::game::remote_time::rewind_window(link.stats.rtt, link.stats.jitter));
        cleaned.behind = cleaned.behind.min(window as u8);
        match last {
            Some(mut last) => sanitize(&mut cleaned, &mut last),
            None => {
                let mut last = SaneInput::default();
                sanitize(&mut cleaned, &mut last);
                commands.entity(body).insert(last);
            }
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
    *last = SaneInput { yaw: input.yaw, pitch: input.pitch, movement: input.movement };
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

    /// Breaks if a client on a quick link may still ask for its shots to be checked half a second
    /// back, or if one with no measured link is held to less than the whole history.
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
