//! Easing a client's own body out of a rollback's correction, in the drawing only.
//!
//! Lightyear's own correction (`add_correction_fn`) cannot be used here. It adds the error to
//! the live component in `PostUpdate`, after frame interpolation writes it, and puts the
//! simulated value back before the fixed loop. `interpolate_bodies` draws from `PhysicsBody` in
//! `AfterFixedMainLoop`, before either, so it would never see the eased value, and every system
//! from `PostUpdate` to the next fixed loop would read a drawn position as the body's.
//!
//! Instead the error is measured here, kept on [`DrawnCorrection`], and added where the body is
//! drawn: by `interpolate_bodies` to the position, and by [`Duck::corrected`] to the duck. The
//! step only ever sees the corrected truth. It decays on the `correction_policy` of Lightyear's
//! `PredictionManager`, so there is one setting for how fast.

use bevy::prelude::*;
use bevy::time::Fixed;
use lightyear::prediction::prelude::{PredictionManager, RollbackSystems};

use crate::common::net::NetSystems;
use crate::game::player::{Duck, PhysicsBody, Player, Simulated};

pub struct CorrectionPlugin;

impl Plugin for CorrectionPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        app.add_systems(
            PreUpdate,
            (
                (ease_corrections, remember_before_rollback).chain().before(RollbackSystems::Check),
                correct_after_rollback.after(RollbackSystems::EndRollback),
            )
                .in_set(NetSystems::Client),
        );
    }
}

/// A rollback that moves the drawn body further than this, meters, is a teleport, not a
/// misprediction, and is drawn where it lands.
pub const SNAP_DISTANCE: f32 = 2.0;
/// An offset smaller than this, meters or duck amount, is dropped rather than decayed forever.
const SETTLED: f32 = 1e-4;

/// Added to where a body is drawn, and decaying to nothing. Only a client's own predicted body
/// ever has one.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct DrawnCorrection {
    pub position: Vec3,
    pub duck: Duck,
    /// Seconds since the latest jump was added, for a policy with a bounded curve.
    since: f32,
}

/// The body as drawn, without its correction, just before Lightyear may roll it back.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct BeforeRollback {
    position: Vec3,
    duck: Duck,
}

impl Duck {
    /// This duck as drawn, with the correction a rollback left on the body, if any.
    pub fn corrected(self, by: Option<&DrawnCorrection>) -> Duck {
        by.map_or(self, |by| Duck { amount: self.amount + by.duck.amount, feet: self.feet + by.duck.feet })
    }
}

fn drawn(body: &PhysicsBody, player: &Player, overstep: f32) -> BeforeRollback {
    BeforeRollback { position: body.previous.lerp(body.current, overstep), duck: player.drawn_duck(overstep) }
}

/// The overstep is still last frame's in `PreUpdate`, so this is exactly what was drawn.
pub fn remember_before_rollback(
    mut commands: Commands,
    fixed: Res<Time<Fixed>>,
    mut bodies: Query<(Entity, &PhysicsBody, &Player, Option<&mut BeforeRollback>), With<Simulated>>,
) {
    let overstep = fixed.overstep_fraction();
    for (entity, body, player, before) in &mut bodies {
        let now = drawn(body, player, overstep);
        match before {
            Some(mut before) => *before = now,
            None => {
                commands.entity(entity).insert(now);
            }
        }
    }
}

/// Whatever moved the body since [`remember_before_rollback`] was a rollback, and the drawing
/// takes it back so the body is drawn where it was, then lets it go.
pub fn correct_after_rollback(
    mut commands: Commands,
    fixed: Res<Time<Fixed>>,
    mut bodies: Query<(Entity, &PhysicsBody, &Player, &BeforeRollback, Option<&mut DrawnCorrection>), With<Simulated>>,
) {
    let overstep = fixed.overstep_fraction();
    for (entity, body, player, before, correction) in &mut bodies {
        let now = drawn(body, player, overstep);
        if now == *before {
            continue;
        }
        let jump = DrawnCorrection {
            position: before.position - now.position,
            duck: Duck { amount: before.duck.amount - now.duck.amount, feet: before.duck.feet - now.duck.feet },
            since: 0.0,
        };
        match correction {
            Some(mut correction) => *correction = add(*correction, jump),
            None => {
                commands.entity(entity).insert(add(DrawnCorrection::default(), jump));
            }
        }
    }
}

fn add(to: DrawnCorrection, jump: DrawnCorrection) -> DrawnCorrection {
    let position = to.position + jump.position;
    if position.length() > SNAP_DISTANCE {
        return DrawnCorrection::default();
    }
    DrawnCorrection {
        position,
        duck: Duck { amount: to.duck.amount + jump.duck.amount, feet: to.duck.feet + jump.duck.feet },
        since: 0.0,
    }
}

pub fn ease_corrections(
    mut commands: Commands,
    time: Res<Time>,
    manager: Option<Res<PredictionManager>>,
    mut corrections: Query<(Entity, &mut DrawnCorrection)>,
) {
    let dt = time.delta();
    for (entity, mut correction) in &mut corrections {
        let keep = manager.as_ref().map_or(0.0, |manager| manager.correction_policy.lerp_ratio(correction.since, dt));
        correction.position *= keep;
        correction.duck.amount *= keep;
        correction.duck.feet *= keep;
        correction.since += dt.as_secs_f32();
        if correction.position.length() < SETTLED && correction.duck.amount.abs() < SETTLED && correction.duck.feet.abs() < SETTLED {
            commands.entity(entity).remove::<DrawnCorrection>();
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    fn world() -> (World, Entity) {
        let mut world = World::new();
        world.insert_resource(Time::<Fixed>::default());
        let body = world.spawn((PhysicsBody::at(Vec3::ZERO), Player::default(), Simulated)).id();
        world.run_system_once(remember_before_rollback).unwrap();
        world.flush();
        (world, body)
    }

    fn roll_back_to(world: &mut World, body: Entity, to: Vec3) {
        world.run_system_once(remember_before_rollback).unwrap();
        *world.get_mut::<PhysicsBody>(body).unwrap() = PhysicsBody::at(to);
        world.run_system_once(correct_after_rollback).unwrap();
        world.flush();
    }

    /// Breaks if a rollback moves the drawn body in the frame it lands, or the correction ever
    /// reaches the body the step reads.
    #[test]
    fn a_rollback_is_drawn_where_the_body_was() {
        let (mut world, body) = world();
        roll_back_to(&mut world, body, Vec3::new(0.3, 0.0, 0.0));
        let correction = world.get::<DrawnCorrection>(body).copied().expect("no correction");
        let physics = world.get::<PhysicsBody>(body).unwrap();
        assert_eq!(physics.current, Vec3::new(0.3, 0.0, 0.0), "the step's body was eased");
        assert!((physics.current + correction.position).length() < 1e-6, "drawn at {}", physics.current + correction.position);
    }

    /// Breaks if a teleport is eased across the map rather than drawn where it lands.
    #[test]
    fn a_teleport_snaps() {
        let (mut world, body) = world();
        roll_back_to(&mut world, body, Vec3::new(30.0, 0.0, 0.0));
        assert_eq!(world.get::<DrawnCorrection>(body).map(|correction| correction.position), Some(Vec3::ZERO));
    }

    /// Breaks if the correction does not decay on the manager's policy, or outlives it.
    #[test]
    fn the_correction_eases_out_and_goes() {
        let (mut world, body) = world();
        world.insert_resource(PredictionManager::default());
        roll_back_to(&mut world, body, Vec3::new(0.3, 0.0, 0.0));
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_millis(16));
        world.insert_resource(time);
        let mut last = 0.3;
        for _ in 0..10 {
            world.run_system_once(ease_corrections).unwrap();
            let now = world.get::<DrawnCorrection>(body).unwrap().position.length();
            assert!(now < last, "did not shrink: {now}");
            last = now;
        }
        for _ in 0..1000 {
            world.run_system_once(ease_corrections).unwrap();
            world.flush();
        }
        assert!(world.get::<DrawnCorrection>(body).is_none(), "never settled");
    }
}
