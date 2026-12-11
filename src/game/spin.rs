//! A [`RevSpec`] weapon's barrels: spun up by holding the primary or a [`WeaponAction::Spin`]
//! button, and fired once they reach [`RevSpec::fires_at`] of full speed.
//!
//! [`Spin`] is predicted, as [`crate::game::sights::Sights`] is: spinning is never refused, so a
//! client works its own from its presses and its recoil guess waits for the barrels too.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::formula::ShotInputs;
use crate::common::weapon::{Equipped, Weapon, WeaponAction, WeaponCatalog, WeaponId};
use crate::game::condition::Condition;
use crate::game::player::{Inputs, Player, Simulated};
use crate::game::weapon::Button;

#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[require(BarrelTurn)]
pub struct Spin {
    /// So that a switch starts the next weapon's barrels still.
    pub weapon: Option<WeaponId>,
    /// 0 still to 1 full speed.
    pub speed: f32,
    /// Seconds at full speed, 0 below it.
    pub revved: f32,
}

impl Spin {
    /// Whether `weapon`'s primary may fire: one with no barrels always may.
    pub fn lets_fire(&self, weapon: &Weapon) -> bool {
        match weapon.rev {
            None => true,
            Some(rev) => self.weapon == Some(weapon.id) && self.speed > 0.0 && self.speed >= rev.fires_at.min(1.0),
        }
    }

    /// What a formula reads of the barrels; a weapon with none reads as up and settled, as the
    /// nominal value does.
    pub fn inputs(&self, weapon: &Weapon) -> ShotInputs {
        match weapon.rev {
            None => ShotInputs { rev: 1.0, revved: ShotInputs::NOMINAL.revved, ..default() },
            Some(_) if self.weapon == Some(weapon.id) => ShotInputs { rev: self.speed, revved: self.revved, ..default() },
            Some(_) => ShotInputs::default(),
        }
    }
}

/// Whether the body asks its barrels to turn: the primary down, as it fires as they come up,
/// or any [`WeaponAction::Spin`] button down.
fn wants_spin(weapon: &Weapon, input: &Inputs) -> bool {
    Button::BOTH.into_iter().any(|button| {
        let down = match button {
            Button::Primary => input.attack || input.attack_held,
            Button::Secondary => input.alt_attack || input.alt_attack_held,
        };
        let action = button.of(weapon).action;
        down && (matches!(action, WeaponAction::Spin) || (button == Button::Primary && action.fires()))
    })
}

/// Never takes the input: a rollback replays it.
pub fn spin_the_barrels(
    time: Res<Time<Fixed>>,
    catalog: Res<WeaponCatalog>,
    mut bodies: Query<(&Equipped, &Inputs, &mut Spin, Option<&Condition>), (With<Player>, With<Simulated>)>,
) {
    let dt = time.delta_secs();
    for (equipped, input, mut spin, condition) in &mut bodies {
        let mut next = *spin;
        if next.weapon != equipped.held() {
            next = Spin { weapon: equipped.held(), ..default() };
        }
        let weapon = catalog.held_by(equipped);
        match weapon.and_then(|weapon| Some((weapon, weapon.rev?))) {
            Some((weapon, rev)) => {
                let allowed = condition.is_none_or(|condition| condition.may_fire());
                let full = next.speed >= 1.0;
                next.speed = if allowed && wants_spin(weapon, input) {
                    step(next.speed, 1.0, dt, rev.up)
                } else {
                    step(next.speed, 0.0, dt, rev.down)
                };
                next.revved = match (full, next.speed >= 1.0) {
                    (true, true) => next.revved + dt,
                    _ => 0.0,
                };
            }
            None => next = Spin { weapon: next.weapon, ..default() },
        }
        // Replicated, so written only on change.
        if next != *spin {
            *spin = next;
        }
    }
}

/// How far a body's barrels have turned, in seconds at full speed, for the prop bones that spin
/// ([`crate::prop::rig::PropBone::spins`]). Drawing only: each machine counts its own.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct BarrelTurn(pub f32);

pub fn turn_the_barrels(time: Res<Time>, mut bodies: Query<(&Spin, &mut BarrelTurn)>) {
    let dt = time.delta_secs();
    for (spin, mut turn) in &mut bodies {
        if spin.speed > 0.0 {
            turn.0 += spin.speed * dt;
        }
    }
}

/// At a rate covering 0 to 1 in `seconds`; all the way at once for zero.
fn step(from: f32, to: f32, dt: f32, seconds: f32) -> f32 {
    if seconds <= 0.0 {
        return to;
    }
    let step = dt / seconds;
    if to > from { (from + step).min(to) } else { (from - step).max(to) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::weapon::{Mounted, RevSpec};
    use bevy::ecs::system::RunSystemOnce;

    fn minigun() -> Weapon {
        let mut weapon = Weapon::bare("minigun", None);
        weapon.rev = Some(RevSpec { up: 0.5, down: 0.25, walk: 0.5, fires_at: 0.25 });
        weapon.primary = Mounted { action: WeaponAction::Hitscan(default()), ..Mounted::EMPTY };
        weapon.secondary = Mounted { action: WeaponAction::Spin, ..Mounted::EMPTY };
        weapon
    }

    fn world() -> (World, Entity) {
        let mut world = World::new();
        let mut catalog = WeaponCatalog::default();
        let weapon = minigun();
        let id = weapon.id;
        catalog.insert(weapon);
        world.insert_resource(catalog);
        let mut time = Time::<Fixed>::from_hz(64.0);
        time.advance_by(std::time::Duration::from_secs_f64(1.0 / 64.0));
        world.insert_resource(time);
        let body = world.spawn((Player::default(), Simulated, Equipped::carrying([id]), Spin::default())).id();
        (world, body)
    }

    fn ticks(world: &mut World, body: Entity, n: usize, alt: bool) -> Spin {
        world.entity_mut(body).insert(Inputs::default());
        for _ in 0..n {
            world.get_mut::<Inputs>(body).unwrap().alt_attack_held = alt;
            world.run_system_once(spin_the_barrels).unwrap();
        }
        *world.get::<Spin>(body).unwrap()
    }

    /// Fails if the barrels reach speed sooner or later than `up`, count time at speed wrongly, or
    /// stay up once let go.
    #[test]
    fn the_barrels_take_their_time_both_ways() {
        let (mut world, body) = world();
        let weapon = minigun();
        let spin = ticks(&mut world, body, 31, true);
        assert!(spin.speed < 1.0, "{spin:?}");
        let spin = ticks(&mut world, body, 1, true);
        assert!(spin.speed >= 1.0 && spin.revved == 0.0, "{spin:?}");
        let spin = ticks(&mut world, body, 64, true);
        assert!((spin.revved - 1.0).abs() < 1e-3, "{spin:?}");
        assert!((spin.inputs(&weapon).revved - 1.0).abs() < 1e-3);
        let spin = ticks(&mut world, body, 16, false);
        assert_eq!(spin.speed, 0.0, "{spin:?}");
        assert_eq!(spin.revved, 0.0);
    }

    /// Fails if the primary waits for full speed, which leaves the spread that narrows with
    /// `revved` no shots to cost.
    #[test]
    fn the_primary_fires_partway_through_the_spin_up() {
        let (mut world, body) = world();
        let weapon = minigun();
        assert!(!Spin::default().lets_fire(&weapon));
        // 0.25 of a 0.5 s spin-up is 8 ticks at 64 Hz.
        let spin = ticks(&mut world, body, 7, true);
        assert!(!spin.lets_fire(&weapon), "{spin:?}");
        let spin = ticks(&mut world, body, 1, true);
        assert!(spin.lets_fire(&weapon) && spin.speed < 1.0 && spin.revved == 0.0, "{spin:?}");
    }

    #[test]
    fn a_weapon_without_barrels_always_fires() {
        let rifle = Weapon::bare("rifle", None);
        assert!(Spin::default().lets_fire(&rifle));
        assert_eq!(Spin::default().inputs(&rifle).rev, 1.0);
    }
}
