//! Pulling a trigger, switching a slot, and paying for the shot. What a weapon
//! is lives in [`crate::common::weapon`].
//!
//! [`pull_trigger`] is the only reader of what a body holds, the only place
//! ammo is spent, and writes the action by value in [`WeaponActionFired`], so
//! a switch in the same tick cannot change a shot and firing systems need no
//! loadout access.
//!
//! These systems mutate state inside `FixedUpdate`, which the rest of the
//! fixed loop must not. It is safe only because the plugin is authority-only
//! and rollback replays only a client's own movement.

use bevy::prelude::*;

use bevy::platform::collections::HashSet;

use crate::common::damage::PlayerId;
use crate::common::formula::{has_expressions, settle_all, ShotInputs};
use crate::common::net::NetSystems;
use crate::game::shot_random::ShotRandom;
use crate::game::spin::Spin;
use crate::common::weapon::{
    Ammo, Cadence, Cost, Equipped, Magazine, Mounted, WeaponAction, WeaponCatalog, WeaponId,
};
use crate::game::condition::Condition;
use crate::game::damage::{DamagePlugin, DamageSystems};
use crate::game::explosion::ExplosionPlugin;
use crate::game::airblast::AirblastPlugin;
use crate::game::flame::FlamePlugin;
use crate::game::hitscan::HitscanPlugin;
use crate::game::player::{Inputs, Player};
use crate::game::projectile::ProjectilePlugin;

/// Which half of the weapon went off: a selection picks the weapon, a button
/// picks which of its two actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Button {
    Primary,
    Secondary,
}

impl Button {
    pub const BOTH: [Button; 2] = [Button::Primary, Button::Secondary];

    fn index(self) -> usize {
        self as usize
    }

    pub(crate) fn of(self, weapon: &crate::common::weapon::Weapon) -> Mounted {
        match self {
            Button::Primary => weapon.primary,
            Button::Secondary => weapon.secondary,
        }
    }
}

/// A body's weapon did something, on this tick. Each weapon system answers for
/// the actions it knows.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct WeaponActionFired {
    pub shooter: Entity,
    pub button: Button,
    pub action: WeaponAction,
    /// What it was fired from; `None` for a shot no weapon fired.
    pub weapon: Option<WeaponId>,
    /// A critical hit, if the action is a hitscan or a projectile; see [`Condition::crit_boosted`].
    pub critical: bool,
    /// A hitscan's spread for each pellet, in meters across per meter ahead; empty for none.
    pub spread: Vec<Vec2>,
    /// What the shot's formulas read, for damage worked out again at each hit's distance.
    pub inputs: ShotInputs,
}

/// Seconds until each button may fire again.
///
/// One clock per button, or an alt-fire's cooldown eats the primary's stream.
/// Not reset by a switch, so quick-switching past a cooldown is not free.
///
/// Counts down so the default, zero, may fire at once. Floors at zero, which
/// quantizes the rate to whole ticks: carrying the remainder would let an idle
/// weapon fire on several consecutive ticks.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Trigger {
    ready_in: [f32; 2],
    /// Seconds until the weapon just drawn may fire or reload.
    deploying: f32,
    /// Seconds since either button was last pressed or held, or a weapon
    /// drawn, for [`AutoReload`].
    idle: f32,
    /// Each button's run of shots while it stays down, for [`ShotInputs::firing`] and
    /// [`ShotInputs::shot`].
    bursts: [Burst; 2],
}

#[derive(Clone, Copy, Debug, Default)]
struct Burst {
    /// Seconds since its first shot.
    firing: f32,
    shots: u32,
}

/// Seconds without firing before [`AutoReload`] tops a short clip up.
pub const AUTO_RELOAD_AFTER: f32 = 1.0;

/// Whether this body reloads a short clip unasked once it has not fired for
/// [`AUTO_RELOAD_AFTER`]. The player's choice, copied onto the body by the
/// authority from their settings; an empty clip reloads either way.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoReload(pub bool);

impl Default for AutoReload {
    fn default() -> Self {
        Self(true)
    }
}

impl Trigger {
    fn tick(&mut self, dt: f32) {
        for remaining in &mut self.ready_in {
            *remaining = (*remaining - dt).max(0.0);
        }
        self.idle += dt;
    }

    fn ready(&self, button: Button) -> bool {
        self.ready_in[button.index()] <= 0.0
    }

    fn arm(&mut self, button: Button, interval: f32) {
        self.ready_in[button.index()] = interval;
    }

    pub fn deployed(&self) -> bool {
        self.deploying <= 0.0
    }

    /// Whether the primary would fire now, ammo aside.
    pub fn primary_ready(&self) -> bool {
        self.deployed() && self.ready(Button::Primary)
    }
}

pub struct WeaponPlugin;

impl Plugin for WeaponPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        app
            // Damage plus the two things that read it.
            .add_plugins((DamagePlugin, ExplosionPlugin))
            .add_plugins((HitscanPlugin, ProjectilePlugin, FlamePlugin, AirblastPlugin, crate::game::melee::MeleePlugin))
            .add_message::<WeaponActionFired>()
            .init_resource::<ShotRandom>()
            // Before every weapon and its damage. Switch, then reload, then
            // fire, so a reload finishing this tick feeds this tick's shot.
            .add_systems(
                FixedUpdate,
                (select_weapons, reload_weapons, pull_trigger)
                    .chain()
                    // After the move, so a shot leaves from where this tick put the body: the
                    // order the nav bake's rocket jumps are worked out in.
                    .after(crate::game::player::step_player)
                    .before(DamageSystems::Deal)
                    .run_if(crate::common::app_mode::simulating)
                    .in_set(NetSystems::Authority),
            )
            // Predicted, so not authority-gated.
            .add_systems(
                FixedUpdate,
                crate::game::spin::spin_the_barrels
                    .after(select_weapons)
                    .after(crate::game::player::step_player)
                    .before(pull_trigger)
                    .run_if(crate::common::app_mode::simulating),
            )
            // Drawing, on every machine.
            .add_systems(Update, crate::game::spin::turn_the_barrels)
            .add_systems(
                FixedUpdate,
                crate::game::sights::work_the_sights
                    .after(select_weapons)
                    .after(crate::game::player::step_player)
                    .before(pull_trigger)
                    .run_if(crate::common::app_mode::simulating),
            )
            .add_systems(
                FixedUpdate,
                crate::game::laser_dot::aim_the_laser_dots
                    .after(crate::game::sights::work_the_sights)
                    .after(crate::game::hitbox::update_hitboxes)
                    .run_if(crate::common::app_mode::simulating)
                    .in_set(NetSystems::Authority),
            )
            .add_systems(
                Update,
                note_unimplemented_actions.run_if(crate::common::app_mode::simulating),
            );
    }
}

/// Fire every body's held weapon where its cadence asks and it can pay.
/// Reads both the latched press and the held state in one place, so a press
/// that was also a hold is one shot, not two.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub fn pull_trigger(
    time: Res<Time<Fixed>>,
    catalog: Res<WeaponCatalog>,
    mut random: ResMut<ShotRandom>,
    mut shooters: Query<
        (
            Entity,
            &Equipped,
            &mut Ammo,
            &mut Trigger,
            &Inputs,
            &Condition,
            Option<&crate::game::sights::Sights>,
            Option<&Spin>,
            Option<&PlayerId>,
        ),
        With<Player>,
    >,
    mut fired: MessageWriter<WeaponActionFired>,
    mut warned: Local<HashSet<(WeaponId, String)>>,
) {
    let dt = time.delta_secs();

    for (shooter, equipped, mut ammo, mut trigger, input, condition, sights, spin, id) in &mut shooters {
        trigger.tick(dt);
        // A press that fires nothing — empty, drawing, humiliated — still
        // means the player wants to shoot rather than reload.
        if input.attack || input.attack_held || input.alt_attack || input.alt_attack_held {
            trigger.idle = 0.0;
        }
        // Dropped, not queued: a click while drawing is not a shot after it.
        if !condition.may_fire() || !trigger.deployed() {
            // So a weapon drawn with the button down starts its own burst.
            trigger.bursts = default();
            continue;
        }

        let Some(weapon) = catalog.held_by(equipped) else { continue };
        let held = weapon.id;

        // A copy, written back only on change: `Ammo` is replicated and a `Mut`
        // deref marks it changed, which would send it 64 times a second.
        let mut state = ammo.at(held).copied().unwrap_or_default();

        for button in Button::BOTH {
            // Read, never taken: the edge was consumed in `write_client_inputs`
            // and rollback may read this input again.
            let (pressed, down) = match button {
                Button::Primary => (input.attack, input.attack_held),
                Button::Secondary => (input.alt_attack, input.alt_attack_held),
            };

            let burst = &mut trigger.bursts[button.index()];
            if pressed || down {
                if burst.shots > 0 {
                    burst.firing += dt;
                }
            } else {
                *burst = Burst::default();
            }

            let mounted = sights.map_or_else(|| button.of(weapon), |sights| sights.mounted(weapon, button));
            // `work_the_sights` and `spin_the_barrels` answer these, on a client too.
            if !mounted.action.fires() {
                continue;
            }
            let spin = spin.copied().unwrap_or_default();
            if button == Button::Primary && !spin.lets_fire(weapon) {
                continue;
            }

            let asked = trigger.ready(button)
                && match mounted.cadence {
                    Cadence::Semi { .. } => pressed,
                    // `pressed` too: a tap released between ticks was never
                    // held on a tick that ran.
                    Cadence::Automatic { .. } => down || pressed,
                };
            if !asked {
                continue;
            }

            // Unpaid: no message and no cooldown, so an empty weapon is silent
            // and instantly ready. `reload_weapons` starts reloads, not this.
            if !spend(&mut state, &weapon.magazine, mounted.cost) {
                continue;
            }
            // A shot ends a reload, TF2-style: firing with a round left is
            // choosing to fire rather than to reload. Here rather than in
            // `reload_weapons` because this is the one place a shot happens.
            state.reloading = 0.0;

            let burst = trigger.bursts[button.index()];
            let inputs = ShotInputs { firing: burst.firing, shot: burst.shots, ..spin.inputs(weapon) };
            let mut stream = random.stream(ShotRandom::shooter(id, shooter));
            let (resolved, spread) = resolve(mounted, &inputs, &mut stream).unwrap_or_else(|(field, why)| {
                if warned.insert((held, field.clone())) {
                    warn!("{}'s {field} does not resolve on a shot ({why:?}); firing it as loaded", weapon.key);
                }
                (without_spread(mounted), Vec::new())
            });
            trigger.bursts[button.index()].shots += 1;
            let interval = resolved.cadence.interval();
            // An expression may give a negative or NaN interval, which would fire every tick.
            trigger.arm(button, if interval >= 0.0 { interval } else { mounted.cadence.interval().max(0.0) });

            fired.write(WeaponActionFired {
                shooter,
                button,
                action: resolved.action,
                weapon: Some(held),
                critical: condition.crit_boosted,
                spread,
                inputs,
            });
        }

        if ammo.at(held) != Some(&state) {
            *ammo.at_mut(held) = state;
        }
    }
}

/// A projectile's nominal spread is one fixed offset (every draw at its middle), so a shot that
/// could not resolve its own flies straight.
fn without_spread(mut mounted: Mounted) -> Mounted {
    if let WeaponAction::Projectile(spec) = &mut mounted.action {
        spec.spread = default();
    }
    mounted
}

/// `mounted` with every formula worked out for this shot, and a hitscan's spread per pellet.
/// The draws are taken in field order, then pellet by pellet.
fn resolve(
    mut mounted: Mounted,
    inputs: &ShotInputs,
    random: &mut dyn birdbrain::Random,
) -> Result<(Mounted, Vec<Vec2>), (String, crate::common::field::FieldError)> {
    if has_expressions(&mut mounted) {
        settle_all(&mut mounted, inputs, random)?;
    }
    let WeaponAction::Hitscan(spec) = mounted.action else { return Ok((mounted, Vec::new())) };
    if spec.spread.is_default() {
        return Ok((mounted, Vec::new()));
    }
    let pellets = spec.pellets.map_or(1, |grid| grid.across.max(1) * grid.across.max(1));
    let spread = (0..pellets)
        .map(|pellet| spec.spread.resolve(&ShotInputs { pellet, ..*inputs }, random))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|why| ("action.Hitscan.spread".to_owned(), why))?;
    Ok((mounted, spread))
}

/// Take what a pull costs, or return false. A weapon with no clip spends its
/// reserve directly.
pub(crate) fn spend(
    state: &mut crate::common::weapon::AmmoState,
    magazine: &Magazine,
    cost: Cost,
) -> bool {
    match cost {
        Cost::Free => true,
        Cost::Ammo { rounds } => match magazine.clip {
            Some(_) => {
                if state.clip < rounds {
                    return false;
                }
                state.clip -= rounds;
                true
            }
            None => {
                if state.reserve < rounds {
                    return false;
                }
                state.reserve -= rounds;
                true
            }
        },
        Cost::Charge { fraction } => {
            if state.charge < fraction {
                return false;
            }
            state.charge -= fraction;
            true
        }
    }
}

/// Start a reload unless there is no clip, the clip is full, or the reserve is
/// empty, so `reloading > 0` always means one that can finish.
/// `first` is a reload starting rather than going round again for the next round.
fn begin_reload(state: &mut crate::common::weapon::AmmoState, magazine: &Magazine, first: bool) {
    let Some(size) = magazine.clip else { return };
    if state.reloading > 0.0 || state.clip >= size || state.reserve == 0 {
        return;
    }
    state.reloading = if first { magazine.first_reload.unwrap_or(magazine.reload) } else { magazine.reload };
}

/// Start reloads, run them down, and move the rounds across. The only thing
/// that starts a reload. An empty clip reloads unasked; a short one only
/// after [`AUTO_RELOAD_AFTER`] without firing, and only for a body whose
/// [`AutoReload`] is on — never mid-fight, or the magazine size would mean
/// nothing.
#[allow(clippy::type_complexity)]
pub fn reload_weapons(
    time: Res<Time<Fixed>>,
    catalog: Res<WeaponCatalog>,
    mut carriers: Query<(&Equipped, &mut Ammo, &Trigger, &Inputs, Option<&AutoReload>, Option<&Condition>), With<Player>>,
) {
    let dt = time.delta_secs();

    for (equipped, mut ammo, trigger, input, auto, condition) in &mut carriers {
        // A taunt hides the reload's clips, so a reload neither starts nor runs on under one.
        if !trigger.deployed() || condition.is_some_and(|condition| !condition.may_switch_weapons()) {
            continue;
        }
        let Some(weapon) = catalog.held_by(equipped) else { continue };
        let held = weapon.id;
        let Some(size) = weapon.magazine.clip else { continue };

        let mut state = ammo.at(held).copied().unwrap_or_default();

        let unasked = auto.is_some_and(|auto| auto.0) && trigger.idle >= AUTO_RELOAD_AFTER;
        if input.reload || state.clip == 0 || unasked {
            begin_reload(&mut state, &weapon.magazine, true);
        }

        if state.reloading > 0.0 {
            state.reloading = (state.reloading - dt).max(0.0);

            if state.reloading <= 0.0 {
                // Clamped to the reserve too, or the `u32` subtraction below
                // wraps.
                let wanted = if weapon.magazine.reload_one_at_a_time {
                    1
                } else {
                    size.saturating_sub(state.clip)
                };
                let moved = wanted.min(state.reserve);
                state.clip += moved;
                state.reserve -= moved;

                // `reload_one_at_a_time` goes round again until full.
                if weapon.magazine.reload_one_at_a_time {
                    begin_reload(&mut state, &weapon.magazine, false);
                }
            }
        }

        if ammo.at(held) != Some(&state) {
            *ammo.at_mut(held) = state;
        }
    }
}

/// Act on a switch made since the last step.
pub fn select_weapons(
    time: Res<Time<Fixed>>,
    catalog: Res<WeaponCatalog>,
    mut carriers: Query<(&mut Equipped, &mut Ammo, &mut Trigger, &Inputs, Option<&Condition>), With<Player>>,
) {
    let dt = time.delta_secs();

    for (mut equipped, mut ammo, mut trigger, input, condition) in &mut carriers {
        trigger.deploying = (trigger.deploying - dt).max(0.0);

        let Some(weapon) = input.select else { continue };
        if condition.is_some_and(|condition| !condition.may_switch_weapons()) {
            continue;
        }
        if equipped.held() == Some(weapon) || !equipped.carries(weapon) {
            continue;
        }

        // Guarded above rather than written blindly: `Equipped` is
        // replicated, so a write is a packet. Idempotence also lets a replayed
        // tick read the same input and reach the same loadout.
        draw(weapon, &mut equipped, &mut ammo, &mut trigger, &catalog);
    }
}

/// Take up `weapon` and wait out its deploy. One not carried is ignored.
pub fn draw(weapon: WeaponId, equipped: &mut Equipped, ammo: &mut Ammo, trigger: &mut Trigger, catalog: &WeaponCatalog) {
    if !equipped.carries(weapon) {
        return;
    }
    // A reload does not continue in a holster.
    if let Some(was) = equipped.held()
        && ammo.at(was).is_some_and(|state| state.reloading > 0.0)
    {
        ammo.at_mut(was).reloading = 0.0;
    }
    equipped.select(weapon);
    trigger.idle = 0.0;
    // A weapon nobody can name yet draws instantly rather than never.
    trigger.deploying = catalog.held_by(equipped).map_or(0.0, |weapon| weapon.deploy);
}

/// Log, at most once a second, that a button's action is not implemented.
/// Silence reads as jammed, and a `todo!()` would drop a listen server.
fn note_unimplemented_actions(
    time: Res<Time>,
    mut fired: MessageReader<WeaponActionFired>,
    mut quiet_until: Local<f32>,
) {
    const SAY_EVERY: f32 = 1.0;

    let now = time.elapsed_secs();
    for shot in fired.read() {
        if shot.action.is_implemented() || now < *quiet_until {
            continue;
        }
        *quiet_until = now + SAY_EVERY;
        info!("{:?} is not implemented yet; the button did nothing", shot.action);
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    use crate::common::formula::Formula;
    use crate::common::weapon::Slot;
    use crate::common::weapon::{HitscanSpec, Magazine, Weapon, WeaponId};
    use crate::common::weapon_file::default_catalog;

    /// Bevy's default 64 Hz.

    const LASER: HitscanSpec = HitscanSpec {
        range_m: Formula::of(100.0),
        damage: Formula::of(30.0),
        headshot_multiplier: Formula::of(3),
        shove_per_damage: Formula::of(0.15),
        shove_radius_m: Formula::of(0.4), spread: Formula::of(Vec2::ZERO),
        pellets: None,
        kill_shove: None,
        trail: crate::common::weapon::HitscanTrail::Streak,
    };

    fn a_world(catalog: WeaponCatalog) -> World {
        let mut world = World::new();
        world.init_resource::<Messages<WeaponActionFired>>();
        world.insert_resource(catalog);
        world.insert_resource(crate::game::shot_random::ShotRandom::with_secret(1));

        let mut fixed = Time::<Fixed>::default();
        fixed.advance_by(crate::constants::one_tick());
        world.insert_resource(fixed);
        world
    }

    /// One weapon, in the Mercenary's primary slot.
    fn one_weapon(weapon: Weapon) -> WeaponCatalog {
        let id = weapon.id;
        let mut catalog = WeaponCatalog::default();
        catalog.insert(weapon);

        let mut loadout = crate::common::weapon::Loadout::default();
        loadout.set(
            Slot::Primary,
            crate::common::weapon::SlotChoices { permitted: vec![id], default: Some(id) },
        );
        catalog.set_loadout(crate::common::class::Class::Mercenary, loadout);
        catalog
    }

    fn weapon(primary: Mounted, secondary: Mounted, magazine: Magazine) -> Weapon {
        Weapon {
            key: String::new(),
            id: WeaponId::of("test"),
            name_key: "weapon.names.test".into(),
            model: None,
            icon: None,
            bucket: 1,
            deploy: 0.0,
            primary,
            secondary,
            scoped_primary: None,
            magazine,
            rev: None,
        }
    }

    fn semi(action: WeaponAction, rounds: u32) -> Mounted {
        Mounted { action, cadence: Cadence::Semi { interval: Formula::of(0.0) }, cost: Cost::Ammo { rounds } }
    }

    fn auto(action: WeaponAction, interval: f32, rounds: u32) -> Mounted {
        Mounted {
            action,
            cadence: Cadence::Automatic { interval: Formula::of(interval) },
            cost: Cost::Ammo { rounds },
        }
    }

    fn a_shooter(world: &mut World) -> Entity {
        let catalog = world.resource::<WeaponCatalog>().clone();
        let (equipped, ammo) =
            catalog.starting_equipment(crate::common::class::Class::Mercenary, None);
        world.spawn((Player::default(), equipped, ammo, Trigger::default())).id()
    }

    fn input(world: &mut World, body: Entity) -> Mut<'_, Inputs> {
        world.get_mut::<Inputs>(body).expect("body has no input")
    }

    /// Of what the body is holding.
    fn ammo(world: &World, body: Entity) -> crate::common::weapon::AmmoState {
        let held = world.get::<Equipped>(body).and_then(Equipped::held).expect("holding nothing");
        *world.get::<Ammo>(body).expect("body has no ammo").at(held).expect("no ammo for it")
    }

    fn second(world: &World, body: Entity) -> WeaponId {
        world.get::<Equipped>(body).expect("carries nothing").carried()[1]
    }

    fn shots(world: &mut World) -> Vec<WeaponActionFired> {
        let messages = world.resource::<Messages<WeaponActionFired>>();
        let mut cursor = messages.get_cursor();
        cursor.read(messages).cloned().collect()
    }

    fn step(world: &mut World) {
        world.resource_mut::<Messages<WeaponActionFired>>().clear();
        world.run_system_once(reload_weapons).unwrap();
        world.run_system_once(pull_trigger).unwrap();
    }

    /// Holding a semi-automatic button after the press fires once.
    #[test]
    fn a_press_is_announced_once() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine { clip: Some(12), reserve: 12, reload: 1.0, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).attack = true;
        input(&mut world, shooter).attack_held = true;

        step(&mut world);
        let fired = shots(&mut world);
        assert_eq!(fired.len(), 1, "{fired:?}");
        assert_eq!(fired[0].shooter, shooter);
        assert_eq!(fired[0].button, Button::Primary);

        // Next tick: still held, no fresh press.
        input(&mut world, shooter).attack = false;
        step(&mut world);
        assert!(shots(&mut world).is_empty(), "holding the button fired a second time");
    }

    /// Fires one of four, then waits; returns the tick, counted from the shot,
    /// that a reload started on, if one did within two seconds.
    fn idle_until_a_reload(auto: bool, keep_pressing: bool) -> Option<usize> {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine { clip: Some(4), reserve: 8, reload: 1.0, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);
        world.entity_mut(shooter).insert(AutoReload(auto));
        input(&mut world, shooter).attack = true;
        step(&mut world);
        input(&mut world, shooter).attack = false;
        (1..=2 * crate::constants::TICK_HZ as usize).find(|_| {
            // Held after the shot: a semi weapon fires nothing more, and the
            // player is still not idle.
            input(&mut world, shooter).attack_held = keep_pressing;
            step(&mut world);
            ammo(&world, shooter).reloading > 0.0
        })
    }

    #[test]
    fn a_short_clip_reloads_itself_after_a_second_without_firing() {
        let one_second = crate::constants::TICK_HZ as usize;
        let ticks = idle_until_a_reload(true, false).expect("never reloaded");
        assert!((one_second..=one_second + 1).contains(&ticks), "reloaded on tick {ticks}");
        assert_eq!(idle_until_a_reload(false, false), None, "reloaded with auto-reload off");
        assert_eq!(idle_until_a_reload(true, true), None, "reloaded while the trigger was held");
    }

    /// Firing with a round in the clip cancels the reload under way, and the
    /// rounds it had not yet moved stay in the reserve.
    #[test]
    fn a_shot_interrupts_a_reload() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine { clip: Some(4), reserve: 8, reload: 1.0, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).attack = true;
        step(&mut world);
        input(&mut world, shooter).attack = false;
        input(&mut world, shooter).reload = true;
        step(&mut world);
        input(&mut world, shooter).reload = false;
        assert!(ammo(&world, shooter).reloading > 0.0, "the reload never started");

        input(&mut world, shooter).attack = true;
        step(&mut world);
        assert_eq!(shots(&mut world).len(), 1, "the shot did not go off");
        let state = ammo(&world, shooter);
        assert_eq!(state.reloading, 0.0, "the reload carried on after the shot");
        assert_eq!((state.clip, state.reserve), (2, 8), "rounds moved for a reload that was canceled");
    }

    /// Breaks if a crit-boosted body's shots stop being marked critical, or another's are.
    #[test]
    fn a_crit_boosted_body_fires_crits() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine { clip: Some(12), reserve: 12, reload: 1.0, reload_one_at_a_time: false, first_reload: None },
        )));
        let plain = a_shooter(&mut world);
        let boosted = a_shooter(&mut world);
        world.get_mut::<Condition>(boosted).unwrap().crit_boosted = true;
        input(&mut world, plain).attack = true;
        input(&mut world, boosted).attack = true;
        step(&mut world);
        let fired = shots(&mut world);
        assert_eq!(fired.len(), 2, "{fired:?}");
        for shot in fired {
            assert_eq!(shot.critical, shot.shooter == boosted, "{shot:?}");
        }
    }

    /// A humiliated body's press goes nowhere, and costs nothing.
    #[test]
    fn a_humiliated_body_does_not_fire() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine { clip: Some(12), reserve: 12, reload: 1.0, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);
        *world.get_mut::<Condition>(shooter).unwrap() = Condition::HUMILIATED;
        input(&mut world, shooter).attack = true;

        step(&mut world);
        assert!(shots(&mut world).is_empty(), "a humiliated body fired");
        assert_eq!(ammo(&world, shooter).clip, 12, "a refused shot was paid for");
    }

    /// An automatic weapon fires on its own interval while held, not per tick.
    #[test]
    fn an_automatic_weapon_fires_on_its_interval_while_held() {
        let mut world = a_world(one_weapon(weapon(
            auto(WeaponAction::Hitscan(LASER), 0.1, 0),
            Mounted::EMPTY,
            Magazine::BOTTOMLESS,
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).attack_held = true;

        let mut fired = 0;
        for _ in 0..64 {
            step(&mut world);
            fired += shots(&mut world).len();
        }

        // A tenth of a second rounds up to seven 64 Hz ticks, so the count
        // depends on where the second is cut.
        assert!((9..=11).contains(&fired), "a second of holding it down fired {fired} times");
    }

    /// Fails if a hitscan's spread is not drawn per pellet from the shooter's stream, or does not
    /// narrow as the barrels stay at speed.
    #[test]
    fn a_spread_is_drawn_per_pellet_and_narrows_at_speed() {
        let spec = HitscanSpec {
            spread: Formula::parse("=random_circle(lerp(0.05, 0, clamp(revved, 0, 1)))").unwrap(),
            pellets: Some(crate::common::weapon::PelletGrid { across: 2, spread: Formula::of(30.0) }),
            ..LASER
        };
        let mounted = semi(WeaponAction::Hitscan(spec), 1);
        let mut random = ShotRandom::with_secret(5);
        let mut stream = random.stream(1);
        let (_, wide) = resolve(mounted, &ShotInputs::default(), &mut stream).unwrap();
        assert_eq!(wide.len(), 4);
        assert!(wide.iter().all(|offset| offset.length() <= 0.05), "{wide:?}");
        assert_ne!(wide[0], wide[1], "every pellet drew the same offset");
        let (_, narrow) = resolve(mounted, &ShotInputs { revved: 1.0, ..default() }, &mut stream).unwrap();
        assert!(narrow.iter().all(|offset| *offset == Vec2::ZERO), "{narrow:?}");
    }

    /// It stops when the button comes up.
    #[test]
    fn an_automatic_weapon_stops_when_the_trigger_is_released() {
        let mut world = a_world(one_weapon(weapon(
            auto(WeaponAction::Hitscan(LASER), 0.1, 0),
            Mounted::EMPTY,
            Magazine::BOTTOMLESS,
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).attack_held = false;

        for _ in 0..64 {
            step(&mut world);
            assert!(shots(&mut world).is_empty(), "it fired with nobody holding it");
        }
    }

    /// A tap released between two ticks still fires an automatic weapon.
    #[test]
    fn a_tap_too_short_to_be_held_still_fires_an_automatic_weapon() {
        let mut world = a_world(one_weapon(weapon(
            auto(WeaponAction::Hitscan(LASER), 0.1, 0),
            Mounted::EMPTY,
            Magazine::BOTTOMLESS,
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).attack = true;

        step(&mut world);
        assert_eq!(shots(&mut world).len(), 1);
    }

    /// Input lives on the body: one body firing does not fire the others.
    #[test]
    fn one_body_firing_does_not_fire_the_others() {
        let mut world = a_world(default_catalog());
        let shooting = a_shooter(&mut world);
        let idle = a_shooter(&mut world);
        input(&mut world, shooting).attack = true;

        step(&mut world);

        let fired = shots(&mut world);
        assert_eq!(fired.len(), 1, "{fired:?}");
        assert_eq!(fired[0].shooter, shooting);
        assert!(!input(&mut world, idle).attack, "the idle body's latch was taken too");
    }

    /// A replayed tick reading the same switch reaches the same loadout.
    #[test]
    fn acting_on_a_switch_twice_is_the_same_as_once() {
        let mut world = a_world(default_catalog());
        let body = a_shooter(&mut world);
        let next = second(&world, body);
        input(&mut world, body).select = Some(next);

        world.run_system_once(select_weapons).unwrap();
        world.run_system_once(select_weapons).unwrap();

        assert_eq!(world.get::<Equipped>(body).unwrap().held(), Some(next));
        assert_eq!(
            input(&mut world, body).select,
            Some(next),
            "the tick's input was emptied by the system that read it"
        );
    }

    /// Auto-reload would refill the clip unseen partway through a taunt.
    #[test]
    fn a_taunting_body_does_not_reload() {
        let mut world = a_world(default_catalog());
        let body = a_shooter(&mut world);
        world.entity_mut(body).insert(Condition {
            taunt: Some(crate::common::taunt::TauntId::of("wave")),
            ..default()
        });
        let held = world.get::<Equipped>(body).unwrap().held().unwrap();
        world.get_mut::<Ammo>(body).unwrap().at_mut(held).clip = 0;
        input(&mut world, body).reload = true;

        world.run_system_once(reload_weapons).unwrap();
        assert_eq!(ammo(&world, body).reloading, 0.0, "a reload started mid-taunt");

        world.get_mut::<Condition>(body).unwrap().taunt = None;
        world.run_system_once(reload_weapons).unwrap();
        assert!(ammo(&world, body).reloading > 0.0, "the empty clip did not reload once the taunt ended");
    }

    /// A taunt may be the held weapon's own, so it keeps the weapon until it ends.
    #[test]
    fn a_taunting_body_does_not_switch_weapons() {
        let mut world = a_world(default_catalog());
        let body = a_shooter(&mut world);
        let held = world.get::<Equipped>(body).unwrap().held();
        let next = second(&world, body);
        world.entity_mut(body).insert(Condition {
            taunt: Some(crate::common::taunt::TauntId::of("wave")),
            ..default()
        });
        input(&mut world, body).select = Some(next);

        world.run_system_once(select_weapons).unwrap();
        assert_eq!(world.get::<Equipped>(body).unwrap().held(), held, "switched mid-taunt");

        world.get_mut::<Condition>(body).unwrap().taunt = None;
        world.run_system_once(select_weapons).unwrap();
        assert_eq!(world.get::<Equipped>(body).unwrap().held(), Some(next));
    }

    #[test]
    fn selecting_a_weapon_not_carried_changes_nothing() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine::BOTTOMLESS,
        )));
        let body = a_shooter(&mut world);
        let held = world.get::<Equipped>(body).unwrap().held();
        assert_eq!(held, Some(WeaponId::of("test")));

        input(&mut world, body).select = Some(WeaponId::of("nothing"));
        world.run_system_once(select_weapons).unwrap();

        assert_eq!(world.get::<Equipped>(body).unwrap().held(), held, "a weapon not carried was drawn");
    }

    /// One shared clock would let the alt-fire's cooldown eat the primary's.
    #[test]
    fn each_button_has_its_own_cooldown() {
        let mut world = a_world(one_weapon(weapon(
            auto(WeaponAction::Hitscan(LASER), 0.1, 0),
            auto(WeaponAction::Flame(crate::common::flame::FlameSpec::FLAMETHROWER), 0.5, 0),
            Magazine::BOTTOMLESS,
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).attack_held = true;
        input(&mut world, shooter).alt_attack_held = true;

        let (mut primary, mut secondary) = (0, 0);
        for _ in 0..64 {
            step(&mut world);
            for shot in shots(&mut world) {
                match shot.button {
                    Button::Primary => primary += 1,
                    Button::Secondary => secondary += 1,
                }
            }
        }

        assert!((9..=11).contains(&primary), "the primary fired {primary} times in a second");
        assert!((1..=3).contains(&secondary), "the secondary fired {secondary} times in a second");
    }

    /// The message carries the action fired, not what is held when it is read.
    #[test]
    fn the_action_that_was_fired_is_the_one_the_message_carries() {
        let catalog = default_catalog();
        let mut world = a_world(catalog.clone());
        let shooter = a_shooter(&mut world);
        let held = catalog.held_by(world.get::<Equipped>(shooter).unwrap()).unwrap().primary.action;
        input(&mut world, shooter).attack = true;

        step(&mut world);
        let fired = shots(&mut world);
        assert_eq!(fired.len(), 1, "{fired:?}");

        let next = second(&world, shooter);
        world.get_mut::<Equipped>(shooter).unwrap().select(next);

        assert_eq!(fired[0].action, held, "the shot changed when the weapon did");
    }

    /// A button with `WeaponAction::None` writes nothing.
    #[test]
    fn an_unbound_button_fires_nothing() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 0),
            Mounted::EMPTY,
            Magazine::BOTTOMLESS,
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).alt_attack = true;
        input(&mut world, shooter).alt_attack_held = true;

        step(&mut world);
        assert!(shots(&mut world).is_empty(), "an unbound button fired");
    }

    /// An empty weapon writes nothing and arms no cooldown.
    #[test]
    fn an_empty_weapon_fires_nothing_and_arms_nothing() {
        let mut world = a_world(one_weapon(weapon(
            auto(WeaponAction::Hitscan(LASER), 0.1, 1),
            Mounted::EMPTY,
            // One shot, then nothing ever.
            Magazine { clip: Some(1), reserve: 0, reload: 1.0, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).attack_held = true;

        step(&mut world);
        assert_eq!(shots(&mut world).len(), 1, "the one round it had did not fire");

        // Let the first shot's cooldown run out first.
        for _ in 0..16 {
            step(&mut world);
            assert!(shots(&mut world).is_empty(), "it fired a round it did not have");
        }
        assert!(
            world.get::<Trigger>(shooter).unwrap().ready(Button::Primary),
            "an empty weapon armed its cooldown"
        );
    }

    /// No clip: a shot comes straight out of the reserve.
    #[test]
    fn a_weapon_with_no_clip_spends_its_reserve() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine { clip: None, reserve: 10, reload: 0.0, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).attack = true;

        step(&mut world);

        let state = ammo(&world, shooter);
        assert_eq!(state.reserve, 9, "a clipless weapon did not spend its reserve");
        assert_eq!(state.clip, 0, "a clipless weapon loaded a clip it does not have");
    }

    /// No clip: it never reloads.
    #[test]
    fn a_weapon_with_no_clip_never_reloads() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine { clip: None, reserve: 10, reload: 0.0, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).reload = true;

        for _ in 0..8 {
            step(&mut world);
        }

        let state = ammo(&world, shooter);
        assert_eq!(state.reserve, 10);
        assert_eq!(state.clip, 0);
        assert_eq!(state.reloading, 0.0, "a weapon with no clip started a reload");
    }

    /// A free action works on an empty gun.
    #[test]
    fn a_free_action_costs_nothing() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted {
                action: WeaponAction::Airblast(crate::common::weapon::AirblastSpec::default()),
                cadence: Cadence::Semi { interval: Formula::of(0.0) },
                cost: Cost::Free,
            },
            Magazine { clip: Some(0), reserve: 0, reload: 1.0, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).attack = true;
        input(&mut world, shooter).alt_attack = true;

        step(&mut world);

        let fired = shots(&mut world);
        assert_eq!(fired.len(), 1, "{fired:?}");
        assert_eq!(fired[0].button, Button::Secondary, "the empty primary fired");
    }

    /// A reload moves rounds from the reserve into the clip.
    #[test]
    fn a_reload_moves_rounds_from_the_reserve_to_the_clip() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine { clip: Some(4), reserve: 8, reload: 0.1, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);

        for _ in 0..2 {
            input(&mut world, shooter).attack = true;
            step(&mut world);
            input(&mut world, shooter).attack = false;
        }
        assert_eq!(ammo(&world, shooter).clip, 2);

        input(&mut world, shooter).reload = true;
        step(&mut world);
        input(&mut world, shooter).reload = false;
        for _ in 0..8 {
            step(&mut world);
        }

        let state = ammo(&world, shooter);
        assert_eq!(state.clip, 4, "the clip did not fill");
        assert_eq!(state.reserve, 6, "the reserve did not pay for it");
    }

    #[test]
    fn a_reload_cannot_take_more_than_the_reserve_holds() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine { clip: Some(4), reserve: 1, reload: 0.1, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);

        for _ in 0..4 {
            input(&mut world, shooter).attack = true;
            step(&mut world);
            input(&mut world, shooter).attack = false;
        }

        // Empty, so a reload starts by itself.
        for _ in 0..16 {
            step(&mut world);
        }

        let state = ammo(&world, shooter);
        assert_eq!(state.clip, 1, "the clip took more than the reserve had");
        assert_eq!(state.reserve, 0);
    }

    /// An empty clip reloads without a keypress.
    #[test]
    fn an_empty_clip_reloads_without_being_asked() {
        let mut world = a_world(one_weapon(weapon(
            semi(WeaponAction::Hitscan(LASER), 1),
            Mounted::EMPTY,
            Magazine { clip: Some(1), reserve: 4, reload: 0.1, reload_one_at_a_time: false, first_reload: None },
        )));
        let shooter = a_shooter(&mut world);

        // The round it had, then a click on an empty clip.
        input(&mut world, shooter).attack = true;
        step(&mut world);
        step(&mut world);

        assert!(
            ammo(&world, shooter).reloading > 0.0,
            "an empty weapon sat there rather than reloading"
        );
    }

    /// Switching weapons cancels a reload.
    #[test]
    fn switching_weapons_cancels_a_reload() {
        let mut world = a_world(default_catalog());
        let shooter = a_shooter(&mut world);
        let held = world.get::<Equipped>(shooter).unwrap().held().unwrap();

        world.get_mut::<Ammo>(shooter).unwrap().at_mut(held).reloading = 5.0;

        input(&mut world, shooter).select = Some(second(&world, shooter));
        world.run_system_once(select_weapons).unwrap();

        assert_eq!(
            world.get::<Ammo>(shooter).unwrap().at(held).unwrap().reloading,
            0.0,
            "the holstered weapon went on reloading"
        );
    }

    /// Clicking every tick fires once per interval, not once per click.
    #[test]
    fn a_semi_weapon_cannot_be_clicked_faster_than_its_interval() {
        let half_a_second = Mounted {
            action: WeaponAction::Hitscan(LASER),
            cadence: Cadence::Semi { interval: Formula::of(0.5) },
            cost: Cost::Free,
        };
        let mut world = a_world(one_weapon(weapon(half_a_second, Mounted::EMPTY, Magazine::BOTTOMLESS)));
        let shooter = a_shooter(&mut world);

        let mut fired = 0;
        for _ in 0..crate::constants::TICK_HZ as usize {
            input(&mut world, shooter).attack = true;
            step(&mut world);
            fired += shots(&mut world).len();
        }
        assert_eq!(fired, 2, "a second of clicking fired {fired} times");
    }

    #[test]
    fn a_fresh_body_has_its_classs_health_and_armor_cap() {
        let catalog = crate::common::weapon_file::default_catalog();
        let class = crate::common::class::Class::Mercenary;
        let expected = catalog.loadout(class).and_then(|loadout| loadout.health).expect("no health in loadouts.toml");
        let cap = catalog.loadout(class).and_then(|loadout| loadout.armor).expect("no armor in loadouts.toml");

        let mut world = World::new();
        world.run_system_once(move |mut commands: Commands| {
            crate::game::player::spawn_player(
                &mut commands,
                crate::game::player::Spawn { feet: Vec3::ZERO, yaw: 0.0, side: None },
                &crate::game::respawn::Identity { id: crate::common::damage::PlayerId(1), seat: crate::game::respawn::Seat::Playing(None), color: 0, class: None },
                crate::common::player_color::PlayerColor::nth(0.0, 0),
                crate::common::class::Class::Mercenary,
                &crate::common::game_rules::ModeRules::default(),
                &catalog,
                default(),
            );
        }).unwrap();
        let health = world.query::<&crate::common::damage::Damageable>().single(&world).unwrap();
        assert_eq!(health.max(), expected);
        assert_eq!(health.health(), expected);
        let armor = world.query::<&crate::common::damage::Armor>().single(&world).unwrap();
        assert_eq!((armor.points(), armor.max()), (0, cap));
    }

    /// A weapon just drawn fires once its deploy has run out, and not before.
    #[test]
    fn a_weapon_just_drawn_waits_out_its_deploy() {
        const DEPLOY: f32 = 0.25;
        let free = Mounted {
            action: WeaponAction::Hitscan(LASER),
            cadence: Cadence::Semi { interval: Formula::of(0.0) },
            cost: Cost::Free,
        };
        let mut catalog = one_weapon(weapon(free, Mounted::EMPTY, Magazine::BOTTOMLESS));
        let drawn = Weapon {
            key: String::new(),
            id: WeaponId::of("drawn"),
            deploy: DEPLOY,
            ..weapon(free, Mounted::EMPTY, Magazine::BOTTOMLESS)
        };
        let id = drawn.id;
        catalog.insert(drawn);
        let mut loadout = catalog.loadout(crate::common::class::Class::Mercenary).unwrap().clone();
        loadout.set(
            Slot::Secondary,
            crate::common::weapon::SlotChoices { permitted: vec![id], default: Some(id) },
        );
        catalog.set_loadout(crate::common::class::Class::Mercenary, loadout);

        let mut world = a_world(catalog);
        let shooter = a_shooter(&mut world);
        input(&mut world, shooter).select = Some(id);

        let mut ticks = 0;
        loop {
            ticks += 1;
            assert!(ticks < 64, "the drawn weapon never fired");
            world.run_system_once(select_weapons).unwrap();
            input(&mut world, shooter).attack = true;
            step(&mut world);
            if !shots(&mut world).is_empty() {
                break;
            }
        }

        let expected = (DEPLOY / crate::constants::one_tick().as_secs_f32()).round() as i32;
        assert!(
            (expected..=expected + 1).contains(&ticks),
            "fired on tick {ticks}, deploy is {expected} ticks"
        );
    }

    /// Breaks if the first round of a reload stops taking its own time, or every round after it
    /// does too.
    #[test]
    fn only_the_first_round_of_a_reload_takes_the_first_reload() {
        let magazine = Magazine { clip: Some(4), reserve: 8, reload: 0.8, reload_one_at_a_time: true, first_reload: Some(0.92) };
        let mut state = crate::common::weapon::AmmoState { clip: 0, reserve: 8, ..default() };
        begin_reload(&mut state, &magazine, true);
        assert_eq!(state.reloading, 0.92);
        state.reloading = 0.0;
        begin_reload(&mut state, &magazine, false);
        assert_eq!(state.reloading, 0.8);
    }
}
