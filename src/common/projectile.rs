//! What a projectile is, as numbers, and the arithmetic of moving one.
//!
//! One type covers rockets, pipe bombs and anything else thrown rather than
//! traced: they differ only in a curve, a bounce and a fuse, and two systems
//! would mean two copies of the swept move and the splash.
//!
//! No `World` here: the step is a function of `(state, spec, dt)`, so client
//! and server reach the same position. Gravity is passed in because it is a
//! map's setting, [`crate::common::movement_rules::MovementRules`].

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::formula::Formula;
use crate::common::weapon::Unit;

/// Everything that distinguishes one thrown weapon from another.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Default)]
pub struct ProjectileSpec {
    /// Meters per second.
    #[reflect(@Unit::MetersPerSecond)]
    pub initial_speed: Formula<f32>,
    /// Fraction of gravity felt: `0.0` flies flat, `1.0` arcs.
    #[reflect(@Unit::Times)]
    pub gravity_factor: Formula<f32>,
    /// Fraction of speed shed per second.
    #[reflect(@Unit::PerSecond)]
    pub air_resistance: Formula<f32>,
    /// Radians per second. Cosmetic; nothing tests against a projectile's rotation.
    #[reflect(@Unit::RadiansPerSecond)]
    pub spin_rate: Formula<f32>,
    /// Walls it may bounce off before the next one is its last. `0` makes the
    /// first contact the last.
    pub max_bounces: u32,
    /// Fraction of speed that survives a bounce.
    #[reflect(@Unit::Fraction)]
    pub restitution: Formula<f32>,
    /// Seconds of game time.
    #[reflect(@Unit::Seconds)]
    pub max_lifetime: Formula<f32>,
    /// Whether running out of bounces detonates it rather than stopping it.
    pub explodes_at_last_bounce: bool,
    /// Whether the fuse running out detonates it.
    pub explodes_at_lifetime_end: bool,
    /// Meters. Splash falls to `splash_at_edge` here and stops; shove falls to zero
    /// ([`crate::common::damage::falloff`]).
    #[reflect(@Unit::Meters)]
    pub explosion_radius: Formula<f32>,
    /// At the blast's center, and on a direct hit. `distance` is meters from the shooter to the
    /// blast; the shooter's own splash reads [`crate::common::formula::REFERENCE_DISTANCE`].
    pub damage: Formula<f32>,
    /// The share of `damage` a body at the edge of the radius takes, 0 to 1.
    #[serde(default)]
    #[reflect(@Unit::Fraction)]
    pub splash_at_edge: Formula<f32>,
    /// Speed given to a corpse at the center, in meters per second; a speed, not
    /// an impulse (see [`crate::game::ragdoll::RagdollShove`]).
    #[reflect(@Unit::MetersPerSecond)]
    pub knockback: Formula<f32>,
    /// Meters. How big it is drawn and how far off a wall it stops.
    #[reflect(@Unit::Meters)]
    pub radius: Formula<f32>,
    /// Added to the launch direction, in meters across per meter ahead. Never skipped when empty:
    /// a projectile crosses the wire with postcard, which cannot read a field left out.
    #[serde(default)]
    #[reflect(@Unit::Ratio)]
    pub spread: Formula<Vec2>,
    /// Its emitter cuts across a bounce, so a projectile that bounces should have none.
    #[serde(default)]
    pub trail: Trail,
}

/// Drawing only; see [`crate::game::rocket_trail`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Reflect, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[reflect(Default)]
pub enum Trail {
    #[default]
    None,
    Cloud,
}

/// What the weapon editor starts a new one from.
impl Default for ProjectileSpec {
    fn default() -> Self {
        Self {
            initial_speed: Formula::of(20.0),
            gravity_factor: Formula::of(0.0),
            air_resistance: Formula::of(0.0),
            spin_rate: Formula::of(0.0),
            max_bounces: 0,
            restitution: Formula::of(0.0),
            max_lifetime: Formula::of(8.0),
            explodes_at_last_bounce: true,
            explodes_at_lifetime_end: false,
            explosion_radius: Formula::of(2.8),
            damage: Formula::of(90.0),
            splash_at_edge: Formula::of(0.5),
            knockback: Formula::of(9.0),
            radius: Formula::of(0.12),
            spread: Formula::of(Vec2::ZERO),
            trail: Trail::None,
        }
    }
}

/// Test fixtures; the game reads its projectiles from `weapons/{key}.toml`.
#[cfg(test)]
impl ProjectileSpec {
    pub const ROCKET: Self = Self {
        initial_speed: Formula::of(30.0),
        gravity_factor: Formula::of(0.0),
        air_resistance: Formula::of(0.0),
        spin_rate: Formula::of(0.0),
        max_bounces: 0,
        restitution: Formula::of(0.0),
        max_lifetime: Formula::of(8.0),
        explodes_at_last_bounce: true,
        explodes_at_lifetime_end: false,
        explosion_radius: Formula::of(3.0),
        damage: Formula::of(60.0),
        splash_at_edge: Formula::of(0.0),
        knockback: Formula::of(9.0),
        radius: Formula::of(0.12),
        spread: Formula::of(Vec2::ZERO),
        trail: Trail::Cloud,
    };

    pub const RPG: Self = Self {
        gravity_factor: Formula::of(1.0),
        initial_speed: Formula::of(34.0),
        ..Self::ROCKET
    };

    pub const PIPE_BOMB: Self = Self {
        initial_speed: Formula::of(24.0),
        gravity_factor: Formula::of(1.0),
        air_resistance: Formula::of(0.1),
        spin_rate: Formula::of(12.0),
        max_bounces: 4,
        restitution: Formula::of(0.45),
        max_lifetime: Formula::of(2.3),
        explodes_at_last_bounce: true,
        explodes_at_lifetime_end: true,
        explosion_radius: Formula::of(3.4),
        damage: Formula::of(60.0),
        splash_at_edge: Formula::of(0.0),
        knockback: Formula::of(10.0),
        radius: Formula::of(0.14),
        spread: Formula::of(Vec2::ZERO),
        trail: Trail::None,
    };
}


impl ProjectileSpec {
    /// The damage at [`crate::common::formula::REFERENCE_DISTANCE`], whole.
    pub fn base_damage(&self) -> u32 {
        self.damage.get().max(0.0).round() as u32
    }
}

/// One step of flight, ignoring collisions. Returns `(velocity, displacement)`;
/// the caller must sweep the displacement against the world.
///
/// Euler at the fixed rate, for reproducibility rather than accuracy. Drag is
/// clamped so a large coefficient stops the projectile rather than reversing it.
pub fn fly(velocity: Vec3, spec: &ProjectileSpec, gravity: f32, dt: f32) -> (Vec3, Vec3) {
    let mut moved = velocity + Vec3::Y * (gravity * spec.gravity_factor.get() * dt);
    moved *= (1.0 - spec.air_resistance.get() * dt).clamp(0.0, 1.0);
    (moved, moved * dt)
}

/// Mirrors `velocity` about the face `normal` and scales by `restitution`.
/// No friction along the surface.
pub fn bounce(velocity: Vec3, normal: Vec3, restitution: f32) -> Vec3 {
    (velocity - 2.0 * velocity.dot(normal) * normal) * restitution
}

/// Why a projectile's flight ended, so detonation is decided from the spec in
/// one place ([`ProjectileSpec::detonates_on`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// Hit a body. Always detonates.
    DirectHit,
    /// Hit a wall with no bounces left.
    LastBounce,
    Fuse,
}

impl ProjectileSpec {
    pub fn detonates_on(&self, ending: Ending) -> bool {
        match ending {
            Ending::DirectHit => true,
            Ending::LastBounce => self.explodes_at_last_bounce,
            Ending::Fuse => self.explodes_at_lifetime_end,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRAVITY: f32 = -20.0;
    const DT: f32 = 1.0 / 64.0;

    #[test]
    fn a_rocket_does_not_fall_and_does_not_slow_down() {
        let mut velocity = Vec3::NEG_Z * ProjectileSpec::ROCKET.initial_speed.get();
        for _ in 0..64 {
            let (next, _) = fly(velocity, &ProjectileSpec::ROCKET, GRAVITY, DT);
            velocity = next;
        }
        assert!(velocity.y.abs() < 1e-5, "the rocket fell: {velocity}");
        assert!(
            (velocity.length() - ProjectileSpec::ROCKET.initial_speed.get()).abs() < 1e-3,
            "the rocket slowed down: {velocity}"
        );
    }

    #[test]
    fn a_pipe_bomb_falls_and_slows_down() {
        let launched = Vec3::NEG_Z * ProjectileSpec::PIPE_BOMB.initial_speed.get();
        let mut velocity = launched;
        for _ in 0..64 {
            let (next, _) = fly(velocity, &ProjectileSpec::PIPE_BOMB, GRAVITY, DT);
            velocity = next;
        }
        assert!(velocity.y < -15.0, "the pipe did not fall: {velocity}");
        assert!(velocity.z > launched.z, "the pipe did not slow down: {velocity}");
    }

    /// Drag never turns a projectile around, however large the coefficient or step.
    #[test]
    fn drag_cannot_reverse_a_projectile() {
        let spec = ProjectileSpec { air_resistance: Formula::of(1000.0), ..ProjectileSpec::PIPE_BOMB };
        let (velocity, moved) = fly(Vec3::NEG_Z * 30.0, &spec, 0.0, 1.0);
        assert_eq!(velocity, Vec3::ZERO);
        assert_eq!(moved, Vec3::ZERO);
    }

    #[test]
    fn a_bounce_mirrors_the_velocity_about_the_face() {
        let bounced = bounce(Vec3::new(0.0, -10.0, 0.0), Vec3::Y, 0.5);
        assert!((bounced - Vec3::new(0.0, 5.0, 0.0)).length() < 1e-5, "{bounced}");
    }

    #[test]
    fn a_glancing_bounce_keeps_its_sideways_motion() {
        let bounced = bounce(Vec3::new(6.0, -6.0, 0.0), Vec3::Y, 1.0);
        assert!((bounced - Vec3::new(6.0, 6.0, 0.0)).length() < 1e-5, "{bounced}");
    }

    #[test]
    fn each_weapon_goes_off_when_its_own_kind_should() {
        let rocket = ProjectileSpec::ROCKET;
        assert!(rocket.detonates_on(Ending::DirectHit));
        assert!(rocket.detonates_on(Ending::LastBounce), "a rocket must go off on the wall it hits");
        assert!(!rocket.detonates_on(Ending::Fuse), "a rocket has no fuse");

        let pipe = ProjectileSpec::PIPE_BOMB;
        assert!(pipe.detonates_on(Ending::DirectHit));
        assert!(pipe.detonates_on(Ending::Fuse), "a pipe bomb is a fuse");
    }

    #[test]
    fn the_rpg_differs_from_the_rocket_only_in_falling_and_speed() {
        let flattened = ProjectileSpec {
            gravity_factor: ProjectileSpec::ROCKET.gravity_factor,
            initial_speed: ProjectileSpec::ROCKET.initial_speed,
            ..ProjectileSpec::RPG
        };
        assert_eq!(flattened, ProjectileSpec::ROCKET);
    }
}
