//! What a [`TriggerVolume`] does to a body whose movement box overlaps it.
//! Authority only, in [`DamageSystems::Deal`]: hurting writes [`Damage`] and
//! killing writes [`Kill`], and neither touches health itself. Igniting
//! writes [`Burning`], which `burn` turns into damage.

use bevy::prelude::*;
use crate::common::formula::Formula;

use crate::common::class::Stance;
use crate::common::damage::{Cause, Damage, DamageSource, How, Kill};
use crate::common::flame::{Burning, FlameSpec};
use crate::common::trigger::{TriggerEffect, TriggerVolume};
use crate::editor::trigger::TRIGGER_COLOR;
use crate::game::damage::DamageSystems;
use crate::game::condition::Condition;
use crate::game::death::Dying;
use crate::game::player::{PhysicsBody, Player};

/// Seconds between hurts, as with burning: a number a tick would be a blur.
const HURT_INTERVAL: f32 = 0.5;

pub struct TriggerPlugin;

impl Plugin for TriggerPlugin {
    fn build(&self, app: &mut App) {
        // Also `DamagePlugin`'s; here too for an app with no damage layer.
        app.add_message::<Damage>()
            .add_message::<Kill>()
            // After their commands apply, so a flamethrower's longer burn is not
            // overwritten and a relight is not removed by `burn` putting it out.
            .add_systems(
                FixedUpdate,
                act_on_bodies_in_triggers
                    .after(crate::game::flame::fire_flame)
                    .after(crate::game::flame::burn)
                    .in_set(DamageSystems::Deal),
            )
            // With the pickups' volumes on F6.
            .add_systems(
                PostUpdate,
                draw_triggers
                    .run_if(resource_exists::<GizmoConfigStore>)
                    .run_if(resource_exists::<crate::game::skeleton::ShowBones>)
                    .run_if(crate::common::app_mode::showing_the_world),
            );
    }
}

/// One index per system so each files only the roles it tests. Keep query order for
/// equal damage rates, even when a prop changes archetype without moving.
#[derive(Default)]
pub(crate) struct TriggerIndex {
    order: Vec<Entity>,
    filed: Vec<Entity>,
    grid: crate::common::grid::Grid,
    candidates: Vec<u32>,
}

impl TriggerIndex {
    pub fn update<T: Component>(&mut self, triggers: &Query<(Entity, Ref<T>)>, bounds: impl Fn(&T) -> Option<(Vec3, Vec3)>) {
        if self.order.len() == triggers.iter().len()
            && triggers.iter().zip(&self.order).all(|((entity, volume), old)| entity == *old && !volume.is_changed())
        {
            return;
        }
        self.order.clear();
        self.filed.clear();
        self.grid = crate::common::grid::Grid::build(triggers.iter().filter_map(|(entity, volume)| {
            self.order.push(entity);
            let bounds = bounds(&volume)?;
            self.filed.push(entity);
            Some(bounds)
        }));
    }

    pub fn near(&mut self, center: Vec3, half: Vec3) -> impl Iterator<Item = Entity> + Clone + '_ {
        self.candidates.clear();
        if !self.filed.is_empty() {
            self.grid.for_each_near(center - half, center + half, |index| self.candidates.push(index));
            self.candidates.sort_unstable();
        }
        let filed = &self.filed;
        self.candidates.iter().map(move |&index| filed[index as usize])
    }
}

/// Counts down whether or not the body is in a trigger, so stepping out and
/// back in does not hurt again early, and entering hurts at once.
#[derive(Component, Debug, Default)]
pub struct Scalding {
    until_next: f32,
    /// The fraction of a point not yet dealt, so a rate that does not divide
    /// by the interval still comes out right over time.
    owed: f32,
}

impl Scalding {
    /// What to deal this tick for `per_second` of exposure.
    fn tick(&mut self, dt: f32, per_second: u32) -> u32 {
        self.until_next = (self.until_next - dt).max(0.0);
        if per_second == 0 || self.until_next > 0.0 {
            return 0;
        }
        self.until_next = HURT_INTERVAL;
        self.owed += per_second as f32 * HURT_INTERVAL;
        let due = self.owed.floor();
        self.owed -= due;
        due as u32
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn act_on_bodies_in_triggers(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    triggers: Query<(Entity, Ref<TriggerVolume>)>,
    mut index: Local<TriggerIndex>,
    mut bodies: Query<(Entity, &PhysicsBody, &Stance, &Condition, Option<&mut Scalding>, Option<&mut Burning>), (With<Player>, Without<Dying>)>,
    mut damage: MessageWriter<Damage>,
    mut kills: MessageWriter<Kill>,
) {
    index.update(&triggers, |volume| Some((volume.min, volume.max)));
    let dt = time.delta_secs();
    for (body, placed, stance, condition, scalding, burning) in &mut bodies {
        if condition.noclip {
            continue;
        }
        let (center, half) = (placed.current, stance.half_extents());
        let mut per_second = 0;
        let mut killed = false;
        let mut ignite: Option<f32> = None;
        for (_, trigger) in triggers.iter_many(index.near(center, half)).flatten() {
            if !trigger.overlaps(center, half) {
                continue;
            }
            match trigger.effect {
                TriggerEffect::Hurt { per_second: rate } => per_second += rate,
                TriggerEffect::Kill => killed = true,
                TriggerEffect::Ignite { seconds } => ignite = Some(ignite.map_or(seconds, |longest| longest.max(seconds))),
            }
        }
        if killed {
            kills.write(Kill { target: body, source: DamageSource::World, point: center, how: How::Kill });
            continue;
        }
        if let Some(seconds) = ignite.and_then(crate::common::trigger::ignite_seconds) {
            ignite_for(&mut commands, body, burning, seconds);
        }
        let amount = match scalding {
            Some(mut scalding) => scalding.tick(dt, per_second),
            None if per_second > 0 => {
                let mut scalding = Scalding::default();
                let amount = scalding.tick(dt, per_second);
                commands.entity(body).insert(scalding);
                amount
            }
            None => 0,
        };
        if amount > 0 {
            damage.write(Damage { target: body, source: DamageSource::World, amount, point: center, from: None, kill_shove: None, cause: Cause::of(None, How::Trigger) });
        }
    }
}

/// A body has one afterburn: a longer one is kept, and a shorter one is
/// replaced with its tick clock kept.
fn ignite_for(commands: &mut Commands, body: Entity, burning: Option<Mut<Burning>>, seconds: f32) {
    let spec = FlameSpec { afterburn_duration_s: Formula::of(seconds), ..FlameSpec::FLAMETHROWER };
    match burning {
        Some(mut burning) if burning.remaining_s < seconds => {
            burning.relight(&spec, DamageSource::World);
            burning.weapon = None;
        }
        Some(_) => {}
        None => {
            commands.entity(body).try_insert(Burning::lit(&spec, DamageSource::World));
        }
    }
}

fn draw_triggers(show: Res<crate::game::skeleton::ShowBones>, triggers: Query<&TriggerVolume>, mut gizmos: Gizmos) {
    if !show.0 {
        return;
    }
    for trigger in &triggers {
        let size = trigger.max - trigger.min;
        gizmos.cube(Transform::from_translation(trigger.min + size / 2.0).with_scale(size), TRIGGER_COLOR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::app_mode::AppMode;
    use crate::common::damage::{Armor, DamageDealt, Damageable, Died};

    fn a_round() -> App {
        let mut app = App::new();
        app.init_resource::<crate::game::collision::CollisionWorld>();
        app.add_message::<crate::game::weapon::WeaponActionFired>();
        app.add_plugins((bevy::state::app::StatesPlugin, bevy::time::TimePlugin));
        app.init_state::<AppMode>();
        app.init_resource::<crate::common::skeleton::AnimationClock>();
        app.add_plugins((crate::game::damage::DamagePlugin, crate::game::flame::FlamePlugin, TriggerPlugin));
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        app.update();
        app
    }

    fn body_at(app: &mut App, center: Vec3) -> Entity {
        let mut armor = Armor::default();
        armor.add(50);
        app.world_mut().spawn((Player::default(), PhysicsBody::at(center), Stance::Standing, armor)).id()
    }

    fn volume(min: Vec3, effect: TriggerEffect) -> TriggerVolume {
        TriggerVolume { min, max: min + Vec3::splat(2.0), effect }
    }

    #[test]
    fn a_trigger_can_move_or_be_replaced_between_ticks() {
        let mut app = a_round();
        let there = volume(Vec3::splat(20.0), TriggerEffect::Kill);
        let here = volume(Vec3::ZERO, TriggerEffect::Kill);
        let trigger = app.world_mut().spawn(there).id();
        let first = body_at(&mut app, Vec3::ONE);
        app.world_mut().run_schedule(FixedUpdate);
        assert!(app.world().get::<Damageable>(first).unwrap().is_alive());
        app.world_mut().entity_mut(trigger).insert(here);
        app.world_mut().run_schedule(FixedUpdate);
        let died: Vec<Died> = app.world_mut().resource_mut::<Messages<Died>>().drain().collect();
        assert_eq!(died[0].victim, first);
        app.world_mut().despawn(trigger);
        app.world_mut().spawn(there);
        let second = body_at(&mut app, Vec3::splat(21.0));
        app.world_mut().run_schedule(FixedUpdate);
        let died: Vec<Died> = app.world_mut().resource_mut::<Messages<Died>>().drain().collect();
        assert_eq!(died[0].victim, second);
    }

    /// Breaks if a kill goes through `Damage`: armor would soak it.
    #[test]
    fn a_kill_trigger_kills_through_armor_and_the_map_is_credited() {
        let mut app = a_round();
        app.world_mut().spawn(volume(Vec3::ZERO, TriggerEffect::Kill));
        let inside = body_at(&mut app, Vec3::ONE);
        let outside = body_at(&mut app, Vec3::new(10.0, 1.0, 0.0));

        app.world_mut().run_schedule(FixedUpdate);

        let died: Vec<Died> = app.world_mut().resource_mut::<Messages<Died>>().drain().collect();
        assert_eq!(died.len(), 1, "{died:?}");
        assert_eq!(died[0].victim, inside);
        assert_eq!(died[0].killer, DamageSource::World);
        assert!(app.world().get::<Damageable>(outside).unwrap().is_alive());
    }

    #[test]
    fn a_kill_trigger_passes_over_a_noclipping_body() {
        let mut app = a_round();
        app.world_mut().spawn(volume(Vec3::ZERO, TriggerEffect::Kill));
        let flying = body_at(&mut app, Vec3::ONE);
        app.world_mut().get_mut::<Condition>(flying).unwrap().noclip = true;

        app.world_mut().run_schedule(FixedUpdate);

        assert!(app.world_mut().resource_mut::<Messages<Died>>().drain().next().is_none());
        assert!(app.world().get::<Damageable>(flying).unwrap().is_alive());
    }

    #[test]
    fn a_hurt_trigger_deals_its_rate_on_entering() {
        let mut app = a_round();
        app.world_mut().spawn(volume(Vec3::ZERO, TriggerEffect::Hurt { per_second: 40 }));
        let body = body_at(&mut app, Vec3::new(2.3, 1.0, 1.0));

        app.world_mut().run_schedule(FixedUpdate);

        let dealt: Vec<DamageDealt> = app.world_mut().resource_mut::<Messages<DamageDealt>>().drain().collect();
        assert_eq!(dealt.len(), 1, "{dealt:?}");
        assert_eq!((dealt[0].target, dealt[0].amount), (body, 20));
    }

    #[test]
    fn an_ignite_trigger_lights_a_body_for_its_length() {
        let mut app = a_round();
        app.world_mut().spawn(volume(Vec3::ZERO, TriggerEffect::IGNITE));
        let inside = body_at(&mut app, Vec3::ONE);
        let outside = body_at(&mut app, Vec3::new(10.0, 1.0, 0.0));

        app.world_mut().run_schedule(FixedUpdate);

        let burning = app.world().get::<Burning>(inside).expect("it did not catch fire");
        assert_eq!(burning.source, DamageSource::World);
        assert!(burning.remaining_s > 3.9 && burning.remaining_s <= 4.0, "{}", burning.remaining_s);
        assert!(app.world().get::<Burning>(outside).is_none());
    }

    /// Breaks if the trigger replaces a longer burn or resets a shorter one's tick clock.
    #[test]
    fn an_ignite_trigger_tops_up_a_shorter_burn_and_keeps_a_longer_one() {
        let mut app = a_round();
        app.world_mut().spawn(volume(Vec3::ZERO, TriggerEffect::Ignite { seconds: 4.0 }));
        let short = body_at(&mut app, Vec3::ONE);
        let long = body_at(&mut app, Vec3::ONE);
        let shooter = DamageSource::Player(crate::common::damage::PlayerId(2));
        let burn = |seconds: f32| Burning { remaining_s: seconds, until_next_s: 0.2, ..Burning::lit(&FlameSpec::FLAMETHROWER, shooter) };
        app.world_mut().entity_mut(short).insert(burn(1.0));
        app.world_mut().entity_mut(long).insert(burn(5.0));

        app.world_mut().run_schedule(FixedUpdate);

        let short = app.world().get::<Burning>(short).unwrap();
        assert!(short.remaining_s > 3.9, "{}", short.remaining_s);
        assert_eq!(short.source, DamageSource::World);
        assert!(short.until_next_s <= 0.2, "the tick clock was reset to {}", short.until_next_s);
        let long = app.world().get::<Burning>(long).unwrap();
        assert!(long.remaining_s > 4.9, "{}", long.remaining_s);
        assert_eq!(long.source, shooter);
    }

    fn tick(app: &mut App) {
        app.world_mut().resource_mut::<Time<Fixed>>().advance_by(std::time::Duration::from_secs_f64(1.0 / 64.0));
        app.world_mut().run_schedule(FixedUpdate);
    }

    /// Breaks if the burn runs out inside the trigger, does no damage, or
    /// outlasts leaving by more than its length.
    #[test]
    fn standing_in_an_ignite_trigger_keeps_burning_and_leaving_burns_out() {
        let mut app = a_round();
        app.world_mut().spawn(volume(Vec3::ZERO, TriggerEffect::IGNITE));
        let body = body_at(&mut app, Vec3::ONE);
        for _ in 0..128 {
            tick(&mut app);
        }
        let burning = app.world().get::<Burning>(body).expect("it went out inside the trigger");
        assert!(burning.remaining_s > 3.9, "{}", burning.remaining_s);
        let health = app.world().get::<crate::common::damage::Damageable>(body).unwrap();
        let armor = app.world().get::<Armor>(body).unwrap();
        assert!(armor.points() < 50 || !health.is_full(), "two seconds alight did no damage");

        app.world_mut().get_mut::<PhysicsBody>(body).unwrap().current = Vec3::new(10.0, 1.0, 0.0);
        for _ in 0..(4 * 64 + 2) {
            tick(&mut app);
        }
        assert!(app.world().get::<Burning>(body).is_none(), "still burning after leaving");
    }

    /// Breaks if `burn` putting out an afterburn on the tick the trigger
    /// relights it leaves the body unlit.
    #[test]
    fn an_afterburn_running_out_inside_the_trigger_is_lit_again_that_tick() {
        let mut app = a_round();
        app.world_mut().spawn(volume(Vec3::ZERO, TriggerEffect::IGNITE));
        let body = body_at(&mut app, Vec3::ONE);
        app.world_mut()
            .entity_mut(body)
            .insert(Burning { remaining_s: 0.01, ..Burning::lit(&FlameSpec::FLAMETHROWER, DamageSource::World) });
        tick(&mut app);
        let burning = app.world().get::<Burning>(body).expect("the relight was removed");
        assert!(burning.remaining_s > 3.9, "{}", burning.remaining_s);
    }

    #[test]
    fn an_ignite_trigger_with_no_length_still_burns() {
        let mut app = a_round();
        app.world_mut().spawn(volume(Vec3::ZERO, TriggerEffect::Ignite { seconds: 0.0 }));
        let nan = body_at(&mut app, Vec3::new(20.0, 1.0, 0.0));
        app.world_mut().spawn(volume(Vec3::new(19.0, 0.0, -1.0), TriggerEffect::Ignite { seconds: f32::NAN }));
        let body = body_at(&mut app, Vec3::ONE);
        tick(&mut app);
        assert!(app.world().get::<Burning>(body).is_some_and(|burning| burning.remaining_s > 0.0));
        assert!(app.world().get::<Burning>(nan).is_none());
    }

    #[test]
    fn entering_hurts_at_once_then_on_the_interval() {
        let mut scalding = Scalding::default();
        assert_eq!(scalding.tick(1.0 / 64.0, 20), 10);
        assert_eq!(scalding.tick(0.25, 20), 0);
        assert_eq!(scalding.tick(0.25, 20), 10);
    }

    #[test]
    fn a_rate_the_interval_does_not_divide_adds_up() {
        let mut scalding = Scalding::default();
        let dealt: u32 = (0..20).map(|_| scalding.tick(HURT_INTERVAL, 3)).sum();
        assert_eq!(dealt, 30);
    }

    #[test]
    fn stepping_out_and_back_in_does_not_hurt_early() {
        let mut scalding = Scalding::default();
        assert_eq!(scalding.tick(0.0, 10), 5);
        assert_eq!(scalding.tick(0.1, 0), 0);
        assert_eq!(scalding.tick(0.1, 10), 0);
    }
}
