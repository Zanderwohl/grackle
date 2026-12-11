//! What a weapon is, as data. The systems live in [`crate::game::weapon`].
//!
//! These values cross the wire, so a server can ship its own weapons. Nothing
//! here reads a file: a client is told its catalog by the server.
//!
//! An action is what one button does; a weapon is a pair of them. A new weapon
//! is a row in a data file; a new kind of weapon is a [`WeaponAction`] variant
//! and a system that answers for it.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use strum_macros::EnumIter;

use crate::common::class::Class;
use crate::common::field::Radians;
use crate::common::formula::Formula;
use crate::common::flame::FlameSpec;
use crate::common::projectile::ProjectileSpec;

/// A stable FNV-1a hash of the id string, not an index into the catalog,
/// so machines with differently ordered files agree on it.
///
/// Written out rather than taken from a std hasher, whose output may change
/// between releases; this number is on the wire.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Reflect, Serialize, Deserialize,
)]
pub struct WeaponId(pub u32);

impl WeaponId {
    pub const fn of(name: &str) -> Self {
        let bytes = name.as_bytes();
        let mut hash: u32 = 0x811c_9dc5;
        let mut i = 0;
        while i < bytes.len() {
            hash ^= bytes[i] as u32;
            hash = hash.wrapping_mul(0x0100_0193);
            i += 1;
        }
        Self(hash)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Default)]
pub struct HitscanSpec {
    #[serde(rename = "range")]
    #[reflect(@Unit::Meters)]
    pub range_m: Formula<f32>,
    /// Per pellet, reading `distance`: meters from the eye to the hit.
    pub damage: Formula<f32>,
    pub headshot_multiplier: Formula<u32>,
    /// Meters per second of corpse shove, per point of damage.
    #[reflect(@Unit::MetersPerSecondPerDamage)]
    pub shove_per_damage: Formula<f32>,
    #[serde(rename = "shove_radius")]
    #[reflect(@Unit::Meters)]
    pub shove_radius_m: Formula<f32>,
    /// Added to each pellet's direction, in meters across per meter ahead; resolved per pellet,
    /// so `=random_circle(0.05)` scatters them.
    #[serde(default, skip_serializing_if = "Formula::is_default")]
    #[reflect(@Unit::Ratio)]
    pub spread: Formula<Vec2>,
    /// `None` is one bullet down the aim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pellets: Option<PelletGrid>,
    /// Thrown at the body only by the shot that kills it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_shove: Option<KillShoveSpec>,
    /// How the shot is drawn. Required in the file, so every hitscan weapon says.
    pub trail: HitscanTrail,
}

/// Drawing only: a [`crate::game::streak`] flown down each pellet's path, or a
/// [`crate::game::beam`] standing over the whole of it in the shooter's color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Reflect, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[reflect(Default)]
pub enum HitscanTrail {
    #[default]
    Streak,
    Beam,
}

/// What the weapon editor starts a new one from.
impl Default for HitscanSpec {
    fn default() -> Self {
        Self {
            range_m: Formula::of(100.0),
            damage: Formula::of(10.0),
            headshot_multiplier: Formula::of(1),
            shove_per_damage: Formula::of(0.15),
            shove_radius_m: Formula::of(0.3),
            spread: Formula::default(),
            pellets: None,
            kill_shove: None,
            trail: HitscanTrail::Streak,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Default)]
pub struct KillShoveSpec {
    /// Meters per second along the aim, at the hit.
    #[reflect(@Unit::MetersPerSecond)]
    pub speed: Formula<f32>,
    /// Up on top of `speed`, in meters per second, so the body leaves the floor
    /// rather than sliding along it.
    #[serde(default)]
    #[reflect(@Unit::MetersPerSecond)]
    pub lift: Formula<f32>,
    /// Wide enough to take in most of the body, so it goes as one.
    #[serde(rename = "radius")]
    #[reflect(@Unit::Meters)]
    pub radius_m: Formula<f32>,
}

/// What the weapon editor starts a new one from.
impl Default for KillShoveSpec {
    fn default() -> Self {
        Self { speed: Formula::of(10.0), lift: Formula::of(3.0), radius_m: Formula::of(1.2) }
    }
}

/// A square of pellets, the same every shot: an RNG spread cannot be
/// reconciled, and a fixed pattern is one a player can learn.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Default)]
pub struct PelletGrid {
    /// Pellets along each side, so 3 is nine.
    pub across: u32,
    /// Meters traveled per meter of pattern width, corner pellet to corner
    /// pellet: 30 is a square one meter wide at thirty meters.
    #[reflect(@Unit::Ratio)]
    pub spread: Formula<f32>,
}

/// What the weapon editor starts a new one from.
impl Default for PelletGrid {
    fn default() -> Self {
        Self { across: 3, spread: Formula::of(30.0) }
    }
}

impl PelletGrid {
    /// Each pellet's offset from the aim, in meters across per meter ahead.
    pub fn offsets(&self) -> Vec<Vec2> {
        let across = self.across.max(1);
        let width = if across > 1 && self.spread.get() > 0.0 { 1.0 / self.spread.get() } else { 0.0 };
        let step = if across > 1 { width / (across - 1) as f32 } else { 0.0 };
        let start = -width / 2.0;
        (0..across)
            .flat_map(|row| {
                (0..across).map(move |column| {
                    Vec2::new(start + column as f32 * step, start + row as f32 * step)
                })
            })
            .collect()
    }
}

/// A cone from the eye that shoves, reflects and extinguishes, each part optional.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Default)]
pub struct AirblastSpec {
    /// Meters from the eye.
    #[reflect(@Unit::Meters)]
    pub range: Formula<f32>,
    /// Half-angle, radians.
    #[reflect(@Unit::Radians)]
    pub spread: Formula<Radians>,
    /// Meters per second given to a body it may hurt, along the aim.
    #[serde(default)]
    #[reflect(@Unit::MetersPerSecond)]
    pub push: Formula<f32>,
    /// Meters per second up on top of `push`, so a body on the floor leaves it.
    #[serde(default)]
    #[reflect(@Unit::MetersPerSecond)]
    pub lift: Formula<f32>,
    /// Whether a projectile somebody hostile fired is turned back along the aim and becomes
    /// the airblaster's.
    #[serde(default)]
    pub reflect: bool,
    /// Times its speed, a reflected projectile leaves at.
    #[serde(default = "one")]
    #[reflect(@Unit::Times)]
    pub reflect_speed: Formula<f32>,
    /// Whether a burning teammate in the cone is put out.
    #[serde(default)]
    pub extinguish: bool,
}

/// What the weapon editor starts a new one from.
impl Default for AirblastSpec {
    fn default() -> Self {
        Self {
            range: Formula::of(5.0),
            spread: Formula::of(Radians(0.5)),
            push: Formula::of(9.0),
            lift: Formula::of(4.0),
            reflect: true,
            reflect_speed: Formula::of(1.0),
            extinguish: true,
        }
    }
}

/// See [`crate::game::melee`].
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Default)]
pub struct MeleeSpec {
    /// Meters from the eye.
    #[reflect(@Unit::Meters)]
    pub range: Formula<f32>,
    pub damage: Formula<u32>,
    /// Meters across the swing at full range, so a hit need not be dead on the crosshair.
    #[serde(default = "MeleeSpec::default_width")]
    #[reflect(@Unit::Meters)]
    pub width: Formula<f32>,
    /// Meters per second of corpse shove, per point of damage.
    #[serde(default = "MeleeSpec::default_shove")]
    #[reflect(@Unit::MetersPerSecondPerDamage)]
    pub shove_per_damage: Formula<f32>,
    /// Thrown at the body, away from the swing, only by the hit that kills it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_shove: Option<KillShoveSpec>,
}

impl MeleeSpec {
    fn default_width() -> Formula<f32> {
        Formula::of(0.6)
    }

    fn default_shove() -> Formula<f32> {
        Formula::of(0.1)
    }
}

/// What the weapon editor starts a new one from.
impl Default for MeleeSpec {
    fn default() -> Self {
        Self { range: Formula::of(2.0), damage: Formula::of(35), width: Self::default_width(), shove_per_damage: Self::default_shove(), kill_shove: None }
    }
}

fn one() -> Formula<f32> {
    Formula::of(1.0)
}

/// Stub.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Default)]
pub struct HealBeamSpec {
    #[reflect(@Unit::Meters)]
    pub range: f32,
    pub heal_per_second: u32,
}

/// What the weapon editor starts a new one from.
impl Default for HealBeamSpec {
    fn default() -> Self {
        Self { range: 8.0, heal_per_second: 24 }
    }
}

/// Stub.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Default)]
pub struct InvulnSpec {
    #[reflect(@Unit::Seconds)]
    pub duration: f32,
    #[reflect(@Unit::Seconds)]
    pub cooldown: f32,
}

/// What the weapon editor starts a new one from.
impl Default for InvulnSpec {
    fn default() -> Self {
        Self { duration: 8.0, cooldown: 0.0 }
    }
}

/// One press up, one down; see [`crate::game::sights`].
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Default)]
pub struct ScopeSpec {
    /// Vertical, once the sights are up.
    #[reflect(@Unit::Radians)]
    pub fov: f32,
    /// Times the mouse's speed, once the sights are up.
    #[reflect(@Unit::Times)]
    pub look_speed: f32,
    #[reflect(@Unit::Seconds)]
    pub raise: f32,
    #[reflect(@Unit::Seconds)]
    pub lower: f32,
    /// Seconds after a sighted shot that the weapon comes down, to be up again
    /// as the cooldown ends. Drawing only: [`crate::game::sights::Rechamber`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[reflect(@Unit::Seconds)]
    pub rechamber: Option<f32>,
    /// Puts a dot everybody sees where the scoped primary's ray ends, while
    /// sighted: [`crate::game::laser_dot`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub laser_dot: bool,
}

/// What the weapon editor starts a new one from.
impl Default for ScopeSpec {
    fn default() -> Self {
        Self { fov: 30f32.to_radians(), look_speed: 0.5, raise: 0.2, lower: 0.2, rechamber: None, laser_dot: false }
    }
}

/// Barrels that must spin up before the weapon fires, as a minigun's: see
/// [`crate::game::spin`]. Holding the primary spins them and fires once they reach `fires_at`;
/// a [`WeaponAction::Spin`] button spins them without firing.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Default)]
pub struct RevSpec {
    /// From still to full speed.
    #[reflect(@Unit::Seconds)]
    pub up: f32,
    /// From full speed to still.
    #[reflect(@Unit::Seconds)]
    pub down: f32,
    /// Share of the usual move speed while the barrels turn at all, as TF2's heavy walks.
    #[serde(default = "RevSpec::full_walk")]
    #[reflect(@Unit::Fraction)]
    pub walk: f32,
    /// Share of full speed from which the primary fires. Firing early, before `revved` starts
    /// counting, is what lets a spread that narrows with `revved` cost anything.
    #[serde(default = "RevSpec::default_fires_at")]
    #[reflect(@Unit::Fraction)]
    pub fires_at: f32,
}

impl RevSpec {
    fn full_walk() -> f32 {
        1.0
    }

    fn default_fires_at() -> f32 {
        0.2
    }

    /// What [`crate::game::player::step`] multiplies the move speed by.
    pub fn slowed(&self, speed: f32) -> f32 {
        if speed > 0.0 { self.walk.clamp(0.0, 1.0) } else { 1.0 }
    }
}

/// What the weapon editor starts a new one from.
impl Default for RevSpec {
    fn default() -> Self {
        Self { up: 0.9, down: 0.5, walk: 0.5, fires_at: Self::default_fires_at() }
    }
}

/// What a number in a weapon's spec is measured in, stated on the field with
/// `#[reflect(@Unit::...)]` so the weapon editor shows and steps it right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Reflect)]
pub enum Unit {
    Meters,
    Seconds,
    MetersPerSecond,
    /// Stored in radians, shown in degrees.
    Radians,
    RadiansPerSecond,
    /// A share of something lost per second.
    PerSecond,
    /// A multiplier.
    Times,
    /// A share, 0 to 1.
    Fraction,
    /// One to this many, as a pellet pattern's distance to its width.
    Ratio,
    MetersPerSecondPerDamage,
}

/// What one mouse button does.
///
/// The stubs round-trip through the data files but have no behavior yet.
/// They log rather than panic, so a listen server does not drop everybody
/// because somebody right-clicked.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WeaponAction {
    Hitscan(HitscanSpec),
    Projectile(ProjectileSpec),
    Flame(FlameSpec),
    Airblast(AirblastSpec),
    Melee(MeleeSpec),
    HealBeam(HealBeamSpec),
    Invulnerable(InvulnSpec),
    Scope(ScopeSpec),
    /// Spins the weapon's [`RevSpec`] barrels while the button is down, firing nothing.
    Spin,
    /// A variant rather than `Option<WeaponAction>`: a weapon with no
    /// secondary is an ordinary weapon, not one with something missing.
    None,
}

impl WeaponAction {
    /// Only used to decide whether to log.
    pub fn is_implemented(&self) -> bool {
        matches!(
            self,
            WeaponAction::Hitscan(_)
                | WeaponAction::Projectile(_)
                | WeaponAction::Flame(_)
                | WeaponAction::Airblast(_)
                | WeaponAction::Melee(_)
                | WeaponAction::Scope(_)
                | WeaponAction::Spin
                | WeaponAction::None
        )
    }

    /// Whether a press writes a [`crate::game::weapon::WeaponActionFired`]: not for nothing, a
    /// scope or a spin, which predicted systems answer on every machine.
    pub fn fires(&self) -> bool {
        !matches!(self, WeaponAction::None | WeaponAction::Scope(_) | WeaponAction::Spin)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cadence {
    /// A shot per press. `interval`, in seconds, is the least time between
    /// two, so clicking fast cannot outrun the weapon; a press inside it is
    /// dropped, as one while drawing is.
    Semi {
        #[serde(default)]
        #[reflect(@Unit::Seconds)]
        interval: Formula<f32>,
    },
    /// Shots while held, `interval` seconds apart.
    Automatic {
        #[reflect(@Unit::Seconds)]
        interval: Formula<f32>,
    },
}

impl Cadence {
    pub fn interval(self) -> f32 {
        match self {
            Cadence::Semi { interval } | Cadence::Automatic { interval } => interval.get(),
        }
    }
}

/// On the button rather than the weapon: a flamethrower's puff and airblast
/// cost different amounts, and a scope toggle costs nothing.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cost {
    Free,
    /// Out of the clip, or out of the reserve if the weapon has no clip.
    Ammo { rounds: u32 },
    /// `0.0`–`1.0` of the weapon's meter.
    Charge {
        #[reflect(@Unit::Fraction)]
        fraction: f32,
    },
}

/// An action mounted on a button. The cadence lives here, not in the spec,
/// because a cooldown is a fact about a button.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
pub struct Mounted {
    pub action: WeaponAction,
    pub cadence: Cadence,
    pub cost: Cost,
}

impl Mounted {
    pub const EMPTY: Self = Self {
        action: WeaponAction::None,
        cadence: Cadence::Semi { interval: Formula::of(0.0) },
        cost: Cost::Free,
    };
}

/// `clip: None` is a weapon with no magazine (the minigun) that draws each
/// shot from the reserve and never reloads, rather than a clip the size of the
/// reserve.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, Serialize, Deserialize)]
pub struct Magazine {
    #[serde(default)]
    pub clip: Option<u32>,
    /// Rounds carried beyond what is loaded.
    pub reserve: u32,
    /// Seconds.
    #[reflect(@Unit::Seconds)]
    pub reload: f32,
    /// One round at a time and interruptible (a shotgun), or the whole clip at
    /// once.
    #[serde(default)]
    pub reload_one_at_a_time: bool,
    /// Seconds for the first round of a reload, where it differs from the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[reflect(@Unit::Seconds)]
    pub first_reload: Option<f32>,
}

impl Magazine {
    pub const BOTTOMLESS: Self = Self {
        clip: None,
        reserve: 0,
        reload: 0.0,
        reload_one_at_a_time: false,
        first_reload: None,
    };
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Weapon {
    pub id: WeaponId,
    /// What `weapons/{key}.toml` calls it, which is what a map names it by; `id` is
    /// its hash.
    #[serde(default)]
    pub key: String,
    /// A lang key, not display text.
    pub name_key: String,
    /// A prop name under a pack's `props/`, without the extension. A name
    /// rather than geometry so the catalog stays small on the wire; each
    /// machine builds the model from its own pack. `None` is unmodeled, kept
    /// distinct from a name that fails to load.
    #[serde(default)]
    pub model: Option<String>,
    /// An icon under a pack's `icons/`, without the extension, standing for
    /// this weapon in the kill feed. `None` draws the skull.
    #[serde(default)]
    pub icon: Option<String>,
    /// The digit that selects it, `1..=BUCKETS`. Weapons may share one.
    pub bucket: u8,
    /// Seconds after being drawn before it may fire.
    pub deploy: f32,
    pub primary: Mounted,
    pub secondary: Mounted,
    /// Fired by the primary while the sights are up.
    #[serde(default)]
    pub scoped_primary: Option<Mounted>,
    pub magazine: Magazine,
    pub rev: Option<RevSpec>,
}

impl Weapon {
    #[cfg(test)]
    pub fn bare(name: &str, model: Option<&str>) -> Weapon {
        Weapon {
            key: String::new(),
            id: WeaponId::of(name),
            name_key: format!("weapon.names.{name}"),
            model: model.map(str::to_owned),
            icon: None,
            bucket: 1,
            deploy: 0.0,
            primary: Mounted::EMPTY,
            secondary: Mounted::EMPTY,
            scoped_primary: None,
            magazine: Magazine::BOTTOMLESS,
            rev: None,
        }
    }

    /// Whether any button draws rounds.
    pub fn uses_ammo(&self) -> bool {
        [Some(self.primary), Some(self.secondary), self.scoped_primary]
            .into_iter()
            .flatten()
            .any(|mounted| matches!(mounted.cost, Cost::Ammo { .. }))
    }

    pub fn scope(&self) -> Option<ScopeSpec> {
        [self.primary, self.secondary].into_iter().find_map(|mounted| match mounted.action {
            WeaponAction::Scope(scope) => Some(scope),
            _ => None,
        })
    }
}

/// A bucket is the weapon's; a [`Slot`] is a place in a class's loadout.
pub const BUCKETS: u8 = 9;

/// The places a class's loadout names; no bound on what a body carries.
pub const SLOTS: usize = 6;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, EnumIter, Reflect,
    Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    #[default]
    Primary,
    Secondary,
    Melee,
    Utility,
    Gadget,
    Special,
}

impl Slot {
    pub const ALL: [Slot; SLOTS] = [
        Slot::Primary,
        Slot::Secondary,
        Slot::Melee,
        Slot::Utility,
        Slot::Gadget,
        Slot::Special,
    ];

    pub fn name(self) -> String {
        match self {
            Slot::Primary => crate::get!("weapon.slots.primary"),
            Slot::Secondary => crate::get!("weapon.slots.secondary"),
            Slot::Melee => crate::get!("weapon.slots.melee"),
            Slot::Utility => crate::get!("weapon.slots.utility"),
            Slot::Gadget => crate::get!("weapon.slots.gadget"),
            Slot::Special => crate::get!("weapon.slots.special"),
        }
    }
}

/// What a body carries, by id. The list and what is held are one component
/// because replication does not promise to deliver two in one packet.
#[derive(Component, Clone, Debug, Default, PartialEq, Reflect, Serialize, Deserialize)]
pub struct Equipped {
    /// The class's starting weapons in loadout-slot order, then pickups in
    /// the order they were taken. Never reordered and never holding one id
    /// twice.
    carried: Vec<WeaponId>,
    /// Always one of `carried`, or nothing.
    held: Option<WeaponId>,
}

impl Equipped {
    /// Holding the first, with any repeat dropped.
    pub fn carrying(weapons: impl IntoIterator<Item = WeaponId>) -> Self {
        let mut equipped = Self::default();
        for weapon in weapons {
            equipped.add(weapon);
        }
        equipped.held = equipped.carried.first().copied();
        equipped
    }

    pub fn carried(&self) -> &[WeaponId] {
        &self.carried
    }

    pub fn held(&self) -> Option<WeaponId> {
        self.held
    }

    pub fn carries(&self, weapon: WeaponId) -> bool {
        self.carried.contains(&weapon)
    }

    /// One not carried is ignored. Idempotent, so a replayed tick reaches the
    /// same loadout.
    pub fn select(&mut self, weapon: WeaponId) {
        if self.carries(weapon) {
            self.held = Some(weapon);
        }
    }

    /// Returns whether it was new.
    pub fn add(&mut self, weapon: WeaponId) -> bool {
        if self.carries(weapon) {
            return false;
        }
        self.carried.push(weapon);
        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Reflect, Serialize, Deserialize)]
pub struct AmmoState {
    pub clip: u32,
    pub reserve: u32,
    /// Seconds left, counting down, so the default is a weapon that is ready.
    pub reloading: f32,
    /// `0.0`–`1.0`, for [`Cost::Charge`].
    pub charge: f32,
}

/// Separate from [`Equipped`] because ammo changes every shot and a switch is
/// rare, and replication is change-detected per component. Keyed by weapon,
/// not by position in `Equipped::carried`, because the two arrive in
/// different packets.
#[derive(Component, Clone, Debug, Default, PartialEq, Reflect, Serialize, Deserialize)]
pub struct Ammo {
    pub weapons: Vec<(WeaponId, AmmoState)>,
}

impl Ammo {
    /// `None` until a client's `Ammo` catches up with a pickup: draw blank.
    pub fn at(&self, weapon: WeaponId) -> Option<&AmmoState> {
        self.weapons.iter().find(|(id, _)| *id == weapon).map(|(_, state)| state)
    }

    /// Makes an empty entry if there is none.
    pub fn at_mut(&mut self, weapon: WeaponId) -> &mut AmmoState {
        let index = match self.weapons.iter().position(|(id, _)| *id == weapon) {
            Some(index) => index,
            None => {
                self.weapons.push((weapon, AmmoState::default()));
                self.weapons.len() - 1
            }
        };
        &mut self.weapons[index].1
    }

    /// A weapon with no entry yet counts as loaded, so it is drawn as modeled.
    pub fn loaded(&self, weapon: &Weapon) -> bool {
        self.at(weapon.id).is_none_or(|state| match weapon.magazine.clip {
            Some(_) => state.clip > 0,
            None => state.reserve > 0,
        })
    }

    pub fn full(magazine: &Magazine) -> AmmoState {
        AmmoState {
            clip: magazine.clip.unwrap_or(0),
            reserve: magazine.reserve,
            reloading: 0.0,
            charge: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlotChoices {
    pub permitted: Vec<WeaponId>,
    /// Validated at load to be one of `permitted`. `None` starts the slot
    /// empty, while a mode's loadout may still fill it.
    pub default: Option<WeaponId>,
}

/// A list rather than a `HashMap`, whose iteration order would make equal
/// values encode differently on the wire. Only slots the class uses appear.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Loadout {
    pub slots: Vec<(Slot, SlotChoices)>,
    /// A prop under a pack's `props/`, worn on the head. A class's rather than
    /// a player's until there are items to own one by.
    #[serde(default)]
    pub hat: Option<String>,
    /// A fresh body's health; `None` is [`DEFAULT_HEALTH`](crate::common::damage::DEFAULT_HEALTH).
    #[serde(default)]
    pub health: Option<u32>,
    /// The most armor a body holds; `None` is [`DEFAULT_MAX_ARMOR`](crate::common::damage::DEFAULT_MAX_ARMOR).
    #[serde(default)]
    pub armor: Option<u32>,
    /// The taunt, by its key in `taunts.toml`, a class's portrait plays in the class picker while
    /// the pointer is over it; `None` is [`DEFAULT_PICKER_TAUNT`].
    #[serde(default)]
    pub picker_taunt: Option<String>,
}

pub const DEFAULT_PICKER_TAUNT: &str = "wave";

impl Loadout {
    pub fn at(&self, slot: Slot) -> Option<&SlotChoices> {
        self.slots.iter().find(|(at, _)| *at == slot).map(|(_, choices)| choices)
    }

    /// Replaces, so a later pack can retool a class.
    pub fn set(&mut self, slot: Slot, choices: SlotChoices) {
        match self.slots.iter_mut().find(|(at, _)| *at == slot) {
            Some(entry) => entry.1 = choices,
            None => self.slots.push((slot, choices)),
        }
    }
}

/// The authority reads it from disk; a client's is replaced wholesale by the
/// server's.
///
/// Lists rather than maps, so two reads of the same files compare equal and walk in load order.
/// `get` is asked many times per bot per tick, so an id finds its place through `index`.
#[derive(Resource, Clone, Debug, Default)]
pub struct WeaponCatalog {
    weapons: Vec<Weapon>,
    /// Each id's place in `weapons`. Only `insert` adds a weapon, so it cannot fall out of step.
    index: bevy::platform::collections::HashMap<WeaponId, usize>,
    pub loadouts: Vec<(Class, Loadout)>,
}

impl PartialEq for WeaponCatalog {
    fn eq(&self, other: &WeaponCatalog) -> bool {
        self.weapons == other.weapons && self.loadouts == other.loadouts
    }
}

impl WeaponCatalog {
    pub fn get(&self, id: WeaponId) -> Option<&Weapon> {
        self.index.get(&id).map(|&at| &self.weapons[at])
    }

    /// In load order.
    pub fn weapons(&self) -> &[Weapon] {
        &self.weapons
    }

    /// Replaces a weapon of the same id, so a later pack can retune one.
    pub fn insert(&mut self, weapon: Weapon) {
        match self.index.get(&weapon.id) {
            Some(&at) => self.weapons[at] = weapon,
            None => {
                self.index.insert(weapon.id, self.weapons.len());
                self.weapons.push(weapon);
            }
        }
    }

    pub fn loadout(&self, class: Class) -> Option<&Loadout> {
        self.loadouts.iter().find(|(for_class, _)| *for_class == class).map(|(_, l)| l)
    }

    /// A fresh body's.
    pub fn health_of(&self, class: Class) -> u32 {
        self.loadout(class).and_then(|loadout| loadout.health).unwrap_or(crate::common::damage::DEFAULT_HEALTH)
    }

    pub fn set_loadout(&mut self, class: Class, loadout: Loadout) {
        match self.loadouts.iter_mut().find(|(for_class, _)| *for_class == class) {
            Some(entry) => entry.1 = loadout,
            None => self.loadouts.push((class, loadout)),
        }
    }

    /// Resolve on every call; never cache. The ids and the catalog arrive on
    /// different channels.
    pub fn held_by(&self, equipped: &Equipped) -> Option<&Weapon> {
        self.get(equipped.held()?)
    }

    /// Returned together so a body cannot hold a weapon with no ammo entry.
    /// Anything missing gives empty hands rather than a panic.
    ///
    /// `only` is a mode's loadout: each slot gets the first of those weapons
    /// the class permits there, else nothing. `None` is the class's defaults.
    pub fn starting_equipment(&self, class: Class, only: Option<&[WeaponId]>) -> (Equipped, Ammo) {
        let Some(loadout) = self.loadout(class) else {
            return default();
        };

        self.carrying(Slot::ALL.into_iter().filter_map(|slot| {
            let choices = loadout.at(slot)?;
            match only {
                None => choices.default,
                Some(only) => only.iter().copied().find(|id| choices.permitted.contains(id)),
            }
        }))
    }

    /// A fresh body carrying `weapons`, each full, holding the first. One the catalog lacks is
    /// left out.
    pub fn carrying(&self, weapons: impl IntoIterator<Item = WeaponId>) -> (Equipped, Ammo) {
        let mut equipped = Equipped::default();
        let mut ammo = Ammo::default();
        for weapon in weapons.into_iter().filter_map(|id| self.get(id)) {
            if equipped.add(weapon.id) {
                *ammo.at_mut(weapon.id) = Ammo::full(&weapon.magazine);
            }
        }
        // The first carried rather than the primary's: a class with an empty
        // primary would spawn holding nothing.
        equipped.held = equipped.carried.first().copied();
        (equipped, ammo)
    }
}

