//! What a bot wants. Each want is scored from its own state and what its [`BotSenses`] report,
//! the highest wins, and the one it already has gets a commitment bonus a rival must beat, so it
//! does not flip between two at a threshold. The one writer of [`BotIntent::goal`]. See "Think" in
//! documentation/bot-brain.md.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use bevy::prelude::*;

use crate::common::app_mode::AppMode;
use crate::common::class::{Class, Stance};
use crate::common::game_rules::GameRules;
use crate::common::match_phase::{phase_of, MatchPhase};
use crate::common::round_settings::{Better, BotSkill};
use crate::common::damage::{Armor, Damageable, PlayerId};
use crate::common::movement_rules::MovementRules;
use crate::common::net::NetSystems;
use crate::common::weapon::{Ammo, Equipped, WeaponCatalog, WeaponId};
use crate::game::bot::{BotIntent, BotOf, BotRoute, Goal};
use crate::game::bot_sense::{sense, BotMind, BotSenses, Sense, REMEMBERS, REMEMBERS_NOISES};
use crate::game::nav::{CellId, NavGraph};
use crate::game::nav_field::Field;
use crate::game::collision::CollisionWorld;
use crate::game::match_cycle::Winners;
use crate::game::nav_rating::Rating;
use crate::game::player::{running_speed, PhysicsBody};
use crate::get;
use crate::game::world_prop::{GivesWeapon, Pickup, WorldProp};
use crate::prop::archetype::PickupKind;
use crate::prop::baked::PropCache;
use crate::tool::nav_bake::NavBake;

/// Seconds between thoughts when nothing happens.
const THINK_SECONDS: f32 = 0.25;
/// Seconds away at which a pickup, a hiding place or an ambush is worth half as much.
const TRAVEL_HALF: f32 = 5.0;
/// Added to the want a bot already has, before its temperament's stubbornness.
const COMMITMENT: f32 = 0.15;
/// Seconds a goal that could not be reached, or an ambush already held, is left alone.
const UNREACHABLE_REST: f32 = 3.0;
/// Seconds a bot whose route came back lost waits before thinking again. Every lost route is a
/// search of the whole graph, and a bot stranded where nothing leads out would search every tick.
const LOST_RETRY: f32 = 1.0;
/// Meters on a side of the squares cells are filed in, to find the ones near a bot.
const NEAR_SQUARE: f32 = 4.0;
const AMBUSH_REST: f32 = 30.0;
/// Seconds after being hurt that a bot still feels under fire.
const UNDER_FIRE: f32 = 2.0;
/// Meters around a bot that it looks for somewhere less seen, and the square meters of exposure
/// less than where it stands that make one worth going to.
const COVER_RADIUS: f32 = 10.0;
const COVER_GAIN: f32 = 20.0;
/// Meters within which two places are the same.
const SAME_PLACE: f32 = 1.0;
/// A heard noise is worth this much of a seen enemy to go and look at.
const NOISE_WORTH: f32 = 0.5;
const ROAM_SCORE: f32 = 0.1;
/// Random cells tried for somewhere to roam that is not one just given up on.
const ROAM_ROLLS: usize = 8;
/// Meters off its standoff a place to hunt from may be, at least and as a share of the standoff.
const STANDOFF_BAND: f32 = 1.5;
const STANDOFF_BAND_SHARE: f32 = 0.2;
/// Of a place to hunt from, the meters off the standoff that count against it, per meter of walk.
const STANDOFF_PER_WALK: f32 = 0.5;
/// Of a place to hunt from, the meters off the standoff that count against it, per meter its median
/// engagement range is off the standoff.
const RANGE_FIT: f32 = 0.25;
/// How much more a bot carrying only what it spawned with needs a weapon it does not carry, at
/// that weapon's nearness.
const FIRST_WEAPON: f32 = 1.0;
/// Lines tried from places to hunt from, best first, before giving up and going to the quarry;
/// a place within [`BLOCKED_NEAR`] meters of one found blocked is passed over, since a wall that
/// hides one hides its neighbors.
const STANDOFF_TRIES: usize = 24;
const BLOCKED_NEAR: f32 = 2.0;
/// Meters above a cell's floor and a quarry's feet the line between them is checked at.
const SIGHT_HEIGHT: f32 = 1.4;
/// Meters of standoff past which a held weapon is a long-range one, which a bot may camp with.
pub const LONG_RANGE: f32 = crate::game::bot_fight::FURTHEST_STANDOFF;
/// The camp places kept, the least camp value one may have, and the meters a camp's watched floor
/// is at least away.
const CAMPS: usize = 48;
const LEAST_CAMP: f32 = 0.35;
const WATCHED_FROM: f32 = 10.0;
/// Meters of median engagement range at which a cell's long sightlines count in full.
const CAMP_RANGE: f32 = 20.0;
/// With a long-range weapon in hand, the share of their worth a weapon not carried and an enemy
/// out of sight keep: it means to keep the weapon drawn and pick enemies off from afar.
const LONG_RANGE_ARMS: f32 = 0.5;
const LONG_RANGE_HUNT: f32 = 0.5;
/// Seconds a camp is left alone once held for a bot's patience.
const CAMP_REST: f32 = 20.0;
/// Meters above the floor a camp watches.
const WATCH_HEIGHT: f32 = 1.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Want {
    Health,
    Armor,
    /// A weapon not carried, or ammo for one that is.
    Arms,
    Hunt,
    Cover,
    Ambush,
    /// Somewhere that sees far and is little seen, with a long-range weapon in hand.
    Camp,
    Roam,
}

impl Want {
    pub const ALL: [Want; 8] = [Want::Health, Want::Armor, Want::Arms, Want::Hunt, Want::Cover, Want::Ambush, Want::Camp, Want::Roam];

    pub fn name(self) -> String {
        match self {
            Want::Health => get!("bot.want.health"),
            Want::Armor => get!("bot.want.armor"),
            Want::Arms => get!("bot.want.arms"),
            Want::Hunt => get!("bot.want.hunt"),
            Want::Cover => get!("bot.want.cover"),
            Want::Ambush => get!("bot.want.ambush"),
            Want::Camp => get!("bot.want.camp"),
            Want::Roam => get!("bot.want.roam"),
        }
    }
}

/// How much each want matters to a bot, rolled per seat inside its [`BotMind`].
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Drives {
    pub health: f32,
    pub armor: f32,
    pub arms: f32,
    pub hunt: f32,
    pub cover: f32,
    pub ambush: f32,
    pub camp: f32,
    pub roam: f32,
    /// Times [`COMMITMENT`].
    pub stubbornness: f32,
    /// Seconds an ambush or a camp is held with nobody coming.
    pub patience: f32,
}

impl Default for Drives {
    fn default() -> Self {
        Drives { health: 1.0, armor: 0.6, arms: 0.7, hunt: 0.8, cover: 0.9, ambush: 0.3, camp: 1.0, roam: 1.0, stubbornness: 1.0, patience: 10.0 }
    }
}

/// Each drive scaled by this, rolled once per drive.
const DRIVE_SCALE: std::ops::Range<f32> = 0.5..1.5;
const PATIENCE: std::ops::Range<f32> = 4.0..20.0;

impl Drives {
    pub fn temperament(skill: BotSkill) -> Self {
        let base = Drives::default();
        let roll = |drive: f32| drive * rand::random_range(DRIVE_SCALE);
        let lean = |drive: f32, better| drive * rand::random_range(skill.within(DRIVE_SCALE, better));
        Drives {
            health: lean(base.health, Better::Higher),
            armor: roll(base.armor),
            arms: roll(base.arms),
            hunt: roll(base.hunt),
            cover: roll(base.cover),
            ambush: roll(base.ambush),
            camp: roll(base.camp),
            roam: roll(base.roam),
            stubbornness: roll(base.stubbornness),
            patience: rand::random_range(PATIENCE),
        }
    }

    /// In the post-game a winner's hunt and a loser's cover are 1; `winner` is `None` in any other
    /// phase.
    pub fn in_the_post_game(&self, winner: Option<bool>) -> Drives {
        match winner {
            Some(true) => Drives { hunt: 1.0, ..*self },
            Some(false) => Drives { cover: 1.0, ..*self },
            None => *self,
        }
    }
}

/// A want with somewhere to go for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    pub want: Want,
    pub goal: Goal,
    pub score: f32,
}

/// What a pickup would do for this bot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Offer {
    Health,
    Armor,
    Ammo,
    /// A weapon, and how much of its ammo is missing if it is already carried.
    Weapon { carried: bool, missing: f32 },
}

/// Everything a bot's choice is made from, as fractions where it can be.
#[derive(Clone, Debug, Default)]
pub struct Situation {
    pub health: f32,
    pub armor: f32,
    /// Ammo missing across what is carried, `0.0` full.
    pub ammo_missing: f32,
    /// Pickups in stock, by their place in the bake, with the seconds to reach each.
    pub pickups: Vec<(u16, Offer, f32)>,
    /// Where enemies are believed to stand, as feet, and how fresh that is, `1.0` this tick.
    pub enemies: Vec<(Vec3, f32)>,
    /// Hurt lately, or an enemy in sight now.
    pub threatened: bool,
    /// Carrying no weapon it did not spawn with.
    pub unarmed: bool,
    /// Where to take cover, as feet: out of sight of all that sees here, else nearby and much less
    /// seen.
    pub cover: Option<Vec3>,
    /// An ambush place, as feet, the seconds to it, and how much of its hold is left.
    pub ambush: Option<(Vec3, f32, f32)>,
    /// A camp place, as feet, the seconds to it, how much of its hold is left and its camp value,
    /// while a long-range weapon is in hand.
    pub camp: Option<(Vec3, f32, f32, f32)>,
    pub roam: Option<Vec3>,
    /// A long-range weapon in hand.
    pub long_range: bool,
}

fn nearness(seconds: f32) -> f32 {
    1.0 / (1.0 + seconds.max(0.0) / TRAVEL_HALF)
}

pub fn candidates(situation: &Situation, drives: &Drives) -> Vec<Candidate> {
    let s = situation;
    let mut out = Vec::new();
    for &(index, offer, seconds) in &s.pickups {
        let (want, need) = match offer {
            Offer::Health => (Want::Health, (1.0 - s.health) * drives.health),
            // Armor once health is seen to, not instead of it.
            Offer::Armor => (Want::Armor, (1.0 - s.armor) * s.health * drives.armor),
            Offer::Ammo => (Want::Arms, s.ammo_missing * drives.arms),
            Offer::Weapon { carried: false, .. } => (
                Want::Arms,
                drives.arms * (1.0 + if s.unarmed { FIRST_WEAPON * nearness(seconds) } else { 0.0 }) * if s.long_range { LONG_RANGE_ARMS } else { 1.0 },
            ),
            Offer::Weapon { carried: true, missing } => (Want::Arms, missing * drives.arms),
        };
        if need > 0.0 {
            out.push(Candidate { want, goal: Goal::Pickup(index), score: need * nearness(seconds) });
        }
    }
    // A bot hunts as boldly as it is healthy and armed.
    let boldness = s.health * (1.0 - 0.5 * s.ammo_missing) * drives.hunt;
    for &(at, freshness) in &s.enemies {
        let unseen = if s.long_range && freshness < 1.0 { LONG_RANGE_HUNT } else { 1.0 };
        out.push(Candidate { want: Want::Hunt, goal: Goal::Place(at), score: boldness * freshness * unseen });
    }
    if let (Some(at), true) = (s.cover, s.threatened) {
        out.push(Candidate { want: Want::Cover, goal: Goal::Place(at), score: (1.0 - s.health) * drives.cover });
    }
    if let Some((at, seconds, left)) = s.ambush {
        out.push(Candidate { want: Want::Ambush, goal: Goal::Place(at), score: s.health * left * nearness(seconds) * drives.ambush });
    }
    if let Some((at, seconds, left, value)) = s.camp {
        out.push(Candidate { want: Want::Camp, goal: Goal::Place(at), score: s.health * left * value * (0.5 + 0.5 * nearness(seconds)) * drives.camp });
    }
    if let Some(at) = s.roam {
        out.push(Candidate { want: Want::Roam, goal: Goal::Place(at), score: ROAM_SCORE * drives.roam });
    }
    out
}

fn same_goal(a: Goal, b: Goal) -> bool {
    match (a, b) {
        (Goal::Pickup(a), Goal::Pickup(b)) => a == b,
        (Goal::Place(a), Goal::Place(b)) => a.distance(b) <= SAME_PLACE,
        _ => false,
    }
}

/// Every candidate, best first, the current want and goal counted with its bonus. A hunt keeps
/// its bonus as the enemy moves, since the place it goes to moves with them.
pub fn rank(candidates: &[Candidate], current: Option<(Want, Goal)>, drives: &Drives) -> Vec<Candidate> {
    let bonus = COMMITMENT * drives.stubbornness;
    let mut ranked: Vec<Candidate> = candidates
        .iter()
        .map(|candidate| {
            let kept = current.is_some_and(|(want, goal)| want == candidate.want && (want == Want::Hunt || same_goal(goal, candidate.goal)));
            Candidate { score: candidate.score + if kept { bonus } else { 0.0 }, ..*candidate }
        })
        .collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    ranked
}

/// The best of `ranked` and the best of a different want.
pub fn choose(ranked: &[Candidate]) -> (Option<Candidate>, Option<Candidate>) {
    let best = ranked.first().copied();
    let runner_up = ranked.iter().find(|other| best.is_some_and(|best| other.want != best.want)).copied();
    (best, runner_up)
}

/// A bot's train of thought: what it wants now and what it was weighed against, for `F8`.
#[derive(Component, Clone, Debug, Default)]
pub struct BotThought {
    pub chosen: Option<Candidate>,
    pub runner_up: Option<Candidate>,
    /// The best score each want had, with the commitment bonus, for the wants that had one.
    pub pulls: Vec<(Want, f32)>,
    /// Game time it thinks again at with nothing having happened. A time rather than a countdown,
    /// so a tick it does not think does not touch the component.
    next: f32,
    /// What it last thought from, so news makes it think at once.
    health: u32,
    noticed: Vec<PlayerId>,
    /// Goals it gave up on, and the game time it may want each again.
    rested: Vec<(Goal, f32)>,
    /// The ambush held, and for how many seconds.
    held: Option<(Goal, f32)>,
    roam: Option<Vec3>,
    /// Where the enemy it hunts was believed to stand, as feet: the hunt's goal is a place to see
    /// it from, so looking there and finding nothing rests this.
    quarry: Option<Vec3>,
    /// The route was done last tick, so an arrival is news once rather than for as long as it lasts.
    was_done: bool,
}

impl BotThought {
    fn rest(&mut self, goal: Goal, until: f32) {
        self.rested.retain(|(rested, _)| !same_goal(*rested, goal));
        self.rested.push((goal, until));
    }

    fn resting(&self, goal: Goal) -> bool {
        self.rested.iter().any(|(rested, _)| same_goal(*rested, goal))
    }
}

/// A point dropped onto the floor under it: a body's center, or an eye's height.
fn floor_under(graph: &NavGraph, at: Vec3) -> Option<CellId> {
    [Stance::Standing.half_extents().y, 1.6, 0.0, 2.5].into_iter().find_map(|drop| graph.cell_at(at - Vec3::Y * drop))
}

type Standing<'w, 's, 'a> = Query<'w, 's, (Entity, &'a WorldProp, &'a Pickup, Option<&'a GivesWeapon>)>;

/// Whether a prop standing at `at` is the pickup the bake knows of at `baked`.
fn stands_for(at: Vec3, baked: &crate::game::nav_field::Pickup) -> bool {
    (at - baked.feet).xz().length() <= SAME_PLACE && (at.y - baked.feet.y).abs() <= 2.0
}

/// Which standing prop each baked pickup is, matched by place, kept until the graph or the
/// pickups standing change.
#[derive(Default)]
pub struct PickupIndex {
    generation: Option<u64>,
    standing: usize,
    of: Vec<Option<Entity>>,
}

impl PickupIndex {
    fn keep(&mut self, baked: &[crate::game::nav_field::Pickup], standing: &Standing, generation: u64, moved: bool) {
        let count = standing.iter().len();
        let gone = self.of.iter().flatten().any(|entity| !standing.contains(*entity));
        if !moved && !gone && self.generation == Some(generation) && self.standing == count && self.of.len() == baked.len() {
            return;
        }
        self.of = baked.iter().map(|baked| standing.iter().find(|(_, prop, ..)| stands_for(prop.at, baked)).map(|(entity, ..)| entity)).collect();
        (self.generation, self.standing) = (Some(generation), count);
    }

    /// What the baked pickup at `index` is, if it is in stock.
    fn live(&self, index: usize, standing: &Standing, cache: Option<&PropCache>) -> Option<Live> {
        let (_, prop, pickup, gives) = standing.get((*self.of.get(index)?)?).ok()?;
        if pickup.taken {
            return None;
        }
        Some(match gives {
            Some(gives) => Live::Weapon(gives.weapon),
            None => Live::Kind(cache?.get_given(&prop.model, &prop.given)?.pickup.kind),
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Live {
    Kind(PickupKind),
    Weapon(WeaponId),
}

/// Ammo missing from one weapon, as a fraction of a full magazine and reserve.
fn missing(weapon: WeaponId, ammo: &Ammo, catalog: &WeaponCatalog) -> f32 {
    let Some(spec) = catalog.get(weapon) else { return 0.0 };
    let full = spec.magazine.clip.unwrap_or(0) + spec.magazine.reserve;
    if full == 0 {
        return 0.0;
    }
    let have = ammo.at(weapon).map_or(0, |state| state.clip + state.reserve);
    1.0 - (have as f32 / full as f32).min(1.0)
}

/// What `think` keeps about the graph until it changes: the cells the ambush rating holds, and
/// every cell filed by the square it stands in.
#[derive(Default)]
pub struct MapIndex {
    generation: Option<u64>,
    ambushes: Vec<CellId>,
    /// The best places to camp, with their camp value and the place each watches.
    camps: Vec<(CellId, f32, Vec3)>,
    squares: std::collections::HashMap<IVec2, Vec<CellId>>,
}

fn square_of(at: Vec3) -> IVec2 {
    (at.xz() / NEAR_SQUARE).floor().as_ivec2()
}

impl MapIndex {
    fn keep(&mut self, graph: &NavGraph, generation: u64) {
        if self.generation == Some(generation) {
            return;
        }
        let cells = 0..graph.cells().len() as CellId;
        self.ambushes = cells.clone().filter(|cell| Rating::Ambush.holds(graph, *cell) == Some(true)).collect();
        self.squares.clear();
        for cell in cells {
            self.squares.entry(square_of(graph.cells()[cell as usize].feet)).or_default().push(cell);
        }
        self.camps = camps(graph, self);
        self.generation = Some(generation);
    }

    /// The cells within `radius` of `at`, across the floor.
    fn near<'a>(&'a self, graph: &'a NavGraph, at: Vec3, radius: f32) -> impl Iterator<Item = CellId> + 'a {
        let (lo, hi) = (square_of(at - Vec3::splat(radius)), square_of(at + Vec3::splat(radius)));
        (lo.x..=hi.x)
            .flat_map(move |x| (lo.y..=hi.y).map(move |y| IVec2::new(x, y)))
            .filter_map(|square| self.squares.get(&square))
            .flatten()
            .copied()
            .filter(move |cell| graph.cells()[*cell as usize].feet.distance(at) <= radius)
    }
}

/// 0 to 1. `reference` is the sight of the map's most seeing places; being seen from more than half
/// of it costs up to half the value.
pub fn camp_value(graph: &NavGraph, cell: CellId, reference: f32) -> Option<f32> {
    if graph.cells()[cell as usize].hurt > 0 || Rating::Precarious.holds(graph, cell)? {
        return Some(0.0);
    }
    let sight = graph.field(cell, Field::Sight)?;
    let exposure = graph.field(cell, Field::Exposure)?;
    let range = graph.field(cell, Field::RangeMedian)?;
    let seen = ((exposure / reference.max(1.0) - 0.5) / 0.5).clamp(0.0, 1.0);
    Some((sight / reference.max(1.0)).min(1.0) * (1.0 - 0.5 * seen) * (range / CAMP_RANGE).min(1.0))
}

/// The [`CAMPS`] best camp places at or over [`LEAST_CAMP`], best first, each with the busiest
/// floor it sees from [`WATCHED_FROM`] or more away, within the sightlines' reach. Empty until the
/// sightlines are baked.
fn camps(graph: &NavGraph, index: &MapIndex) -> Vec<(CellId, f32, Vec3)> {
    let fields = graph.fields();
    if !fields.has_sight() || fields.sight.is_empty() {
        return Vec::new();
    }
    let mut sights = fields.sight.clone();
    sights.sort_by(f32::total_cmp);
    let reference = sights[(sights.len() * 95 / 100).min(sights.len() - 1)];
    let cells = graph.cells();
    let mut scored: Vec<(CellId, f32)> =
        (0..cells.len() as CellId).filter_map(|cell| Some((cell, camp_value(graph, cell, reference)?))).filter(|(_, value)| *value >= LEAST_CAMP).collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.truncate(CAMPS);
    scored
        .into_iter()
        .filter_map(|(cell, value)| {
            let feet = cells[cell as usize].feet;
            // Past its reach `could_see` is a maybe, not a yes.
            let watched = index
                .near(graph, feet, crate::game::nav_field::SIGHT_RANGE)
                .filter(|other| cells[*other as usize].feet.distance(feet) >= WATCHED_FROM && fields.sightlines.could_see(cell, *other))
                .max_by(|a, b| graph.field(*a, Field::Traffic).unwrap_or(0.0).total_cmp(&graph.field(*b, Field::Traffic).unwrap_or(0.0)))?;
            Some((cell, value, cells[watched as usize].feet + Vec3::Y * WATCH_HEIGHT))
        })
        .collect()
}

#[allow(clippy::type_complexity)]
pub fn think(
    time: Res<Time>,
    nav: Option<Res<NavBake>>,
    catalog: Option<Res<WeaponCatalog>>,
    cache: Option<Res<PropCache>>,
    rules: Option<Res<MovementRules>>,
    world: Option<Res<CollisionWorld>>,
    (phase, winners, game_rules): (Option<Res<State<MatchPhase>>>, Option<Res<Winners>>, Option<Res<GameRules>>),
    standing: Standing,
    moved: Query<(), Or<(Added<Pickup>, Changed<WorldProp>)>>,
    mut index: Local<MapIndex>,
    mut pickups_index: Local<PickupIndex>,
    mut bots: Query<
        (
            (&PhysicsBody, &Stance, &BotSenses, &BotMind, &BotRoute, Option<&PlayerId>),
            (Option<&Damageable>, Option<&Armor>, Option<&Equipped>, Option<&Ammo>, Option<&Class>),
            (&mut BotIntent, &mut BotThought),
        ),
        With<BotOf>,
    >,
) {
    let Some(nav) = nav else { return };
    let graph = nav.graph();
    if graph.cells().is_empty() {
        return;
    }
    let now = time.elapsed_secs();
    let dt = time.delta_secs();
    index.keep(graph, nav.generation());
    let baked = &graph.fields().pickups;
    pickups_index.keep(baked, &standing, nav.generation(), !moved.is_empty());
    let pickups_index = &*pickups_index;
    let cache = cache.as_deref();
    // Matched only once some bot thinks this tick.
    let mut live: Option<Vec<Option<Live>>> = None;
    let speed = running_speed(&rules.as_deref().cloned().unwrap_or_default());
    let post_game = phase_of(&phase) == Some(MatchPhase::PostGame);

    for ((body, stance, senses, mind, route, id), (health, armor, equipped, ammo, class), (mut intent, mut thought)) in &mut bots {
        // Written through only where something changes, so a tick it does not think leaves it
        // unchanged for whatever draws it.
        if thought.rested.iter().any(|(_, until)| *until <= now) {
            thought.rested.retain(|(_, until)| *until > now);
        }
        let current = thought.chosen.map(|chosen| (chosen.want, chosen.goal));
        let arrived = route.is_done() && !route.is_lost();
        if let Some((want, goal)) = current {
            if route.is_lost() {
                thought.rest(goal, now + UNREACHABLE_REST);
                // Every place to hunt it from may be as far out of reach as this one.
                if let Some(quarry) = thought.quarry.filter(|_| want == Want::Hunt) {
                    thought.rest(Goal::Place(quarry), now + UNREACHABLE_REST);
                }
            } else if arrived && matches!(want, Want::Ambush | Want::Camp) {
                let held = match thought.held {
                    Some((held, seconds)) if same_goal(held, goal) => seconds + dt,
                    _ => dt,
                };
                thought.held = Some((goal, held));
                if held >= mind.drives.patience {
                    thought.rest(goal, now + if want == Want::Camp { CAMP_REST } else { AMBUSH_REST });
                }
            } else if arrived && (want == Want::Roam || (want == Want::Hunt && !senses.known.iter().any(|known| known.in_sight))) {
                // Looked there and found nothing: not again until the memory is gone. A hunt
                // in sight of somebody has found them.
                thought.rest(goal, now + REMEMBERS);
                if let Some(quarry) = thought.quarry.filter(|_| want == Want::Hunt) {
                    thought.rest(Goal::Place(quarry), now + REMEMBERS);
                }
            }
        }

        let hp = health.map_or(u32::MAX, Damageable::health);
        let taken = matches!(intent.goal, Some(Goal::Pickup(pickup)) if pickups_index.live(pickup as usize, &standing, cache).is_none());
        let done = route.is_done();
        let done_now = done && !thought.was_done;
        let newly_noticed = senses.noticed(now, mind).any(|known| !thought.noticed.contains(&known.who));
        let news = hp < thought.health || newly_noticed || done_now || taken;
        if thought.was_done != done {
            thought.was_done = done;
        }
        if thought.health != hp {
            thought.health = hp;
        }
        if !senses.noticed(now, mind).map(|known| known.who).eq(thought.noticed.iter().copied()) {
            thought.noticed = senses.noticed(now, mind).map(|known| known.who).collect();
        }
        if !news && now < thought.next {
            continue;
        }
        let thought = thought.as_mut();
        thought.next = now
            + if route.is_lost() {
                LOST_RETRY
            } else {
                // Spread across ticks so a room of bots does not all think at once.
                THINK_SECONDS * (0.75 + 0.5 * id.map_or(0.5, |id| (id.0 % 7) as f32 / 6.0))
            };
        let live = live.get_or_insert_with(|| (0..baked.len()).map(|index| pickups_index.live(index, &standing, cache)).collect());

        let feet = body.current - Vec3::Y * stance.half_extents().y;
        let here = graph.cell_at(feet);
        let fields = graph.fields();
        let seconds_to = |index: u16| here.and_then(|cell| fields.distances.get(index as usize)?.get(cell as usize).copied()).unwrap_or(f32::INFINITY);

        let carried = equipped.map_or(&[][..], Equipped::carried);
        let catalog = catalog.as_deref();
        let ammo_missing = match (ammo, catalog) {
            (Some(ammo), Some(catalog)) if !carried.is_empty() => {
                carried.iter().map(|weapon| missing(*weapon, ammo, catalog)).sum::<f32>() / carried.len() as f32
            }
            _ => 0.0,
        };
        let unarmed = match (catalog, game_rules.as_deref()) {
            (Some(catalog), Some(rules)) => {
                let class = class.copied().unwrap_or_else(|| rules.class_for_a_bot(catalog));
                let (starting, _) = catalog.starting_equipment(class, rules.loadout.as_deref());
                carried.iter().all(|weapon| starting.carried().contains(weapon))
            }
            _ => false,
        };

        let pickups = live
            .iter()
            .enumerate()
            .filter_map(|(index, live)| {
                let offer = match (*live)? {
                    Live::Kind(PickupKind::Health) => Offer::Health,
                    Live::Kind(PickupKind::Armor) => Offer::Armor,
                    Live::Kind(PickupKind::Ammo) => Offer::Ammo,
                    Live::Kind(PickupKind::Flag) => return None,
                    Live::Weapon(weapon) => Offer::Weapon {
                        carried: carried.contains(&weapon),
                        missing: match (ammo, catalog) {
                            (Some(ammo), Some(catalog)) => missing(weapon, ammo, catalog),
                            _ => 0.0,
                        },
                    },
                };
                let index = index as u16;
                let seconds = seconds_to(index);
                (seconds.is_finite() && !thought.resting(Goal::Pickup(index))).then_some((index, offer, seconds))
            })
            .collect();

        let place_of = |at: Vec3| floor_under(graph, at).map(|cell| graph.cells()[cell as usize].feet);
        let mut enemies: Vec<(Vec3, f32)> = senses
            .noticed(now, mind)
            .filter_map(|known| Some((place_of(known.at)?, if known.in_sight { 1.0 } else { 1.0 - (now - known.last) / REMEMBERS })))
            .chain(senses.heard(now, mind).filter_map(|noise| Some((place_of(noise.at)?, NOISE_WORTH * (1.0 - (now - noise.when) / REMEMBERS_NOISES)))))
            .filter(|(at, _)| !thought.resting(Goal::Place(*at)))
            .collect();
        enemies.retain(|(_, freshness)| *freshness > 0.0);
        let crowd: Vec<Vec3> = senses.noticed(now, mind).filter_map(|known| place_of(known.at)).collect();
        if intent.crowd != crowd {
            intent.crowd = crowd;
        }
        // Only the freshest can win, since every hunt is weighed alike.
        let quarry = enemies.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1));
        let standoff = intent.standoff;
        let hunting_from = match current {
            Some((Want::Hunt, Goal::Place(at))) => Some(at),
            _ => None,
        };
        thought.quarry = quarry.map(|(at, _)| at);
        let enemies: Vec<(Vec3, f32)> = quarry
            .map(|(at, freshness)| {
                let from = standoff.and_then(|range| hunt_from(graph, &index, world.as_deref(), feet, at, range, hunting_from));
                (from.unwrap_or(at), freshness)
            })
            .into_iter()
            .collect();

        let threatened = senses.known.iter().any(|known| known.in_sight || (known.how == Sense::Hurt && now - known.last <= UNDER_FIRE));
        let exposure = |cell: CellId| graph.field(cell, Field::Exposure);
        // Only a bot under threat goes for cover, so only one looks for it. The nearest place out
        // of sight of all that sees it, else somewhere much less seen nearby.
        let cover = here.filter(|_| threatened).and_then(|here| {
            let escape = fields.escape_to(here).filter(|to| *to != here).map(|to| graph.cells()[to as usize].feet);
            if let Some(at) = escape.filter(|at| !thought.resting(Goal::Place(*at))) {
                return Some(at);
            }
            let mine = exposure(here)?;
            let (best, least) = index
                .near(graph, feet, COVER_RADIUS)
                .filter(|cell| !thought.resting(Goal::Place(graph.cells()[*cell as usize].feet)))
                .filter_map(|cell| Some((cell, exposure(cell)?)))
                .min_by(|a, b| a.1.total_cmp(&b.1))?;
            (least + COVER_GAIN <= mine).then(|| graph.cells()[best as usize].feet)
        });

        if current.is_none_or(|(want, _)| !matches!(want, Want::Ambush | Want::Camp)) {
            thought.held = None;
        }
        let left_of = |at: Vec3| match thought.held {
            Some((held, seconds)) if same_goal(held, Goal::Place(at)) => (1.0 - seconds / mind.drives.patience).max(0.0),
            _ => 1.0,
        };
        // `fight`'s standoff is the weapon in hand's, or the one it is drawing.
        let long_range = intent.standoff.is_some_and(|range| range > LONG_RANGE);
        let camp = index
            .camps
            .iter()
            .filter(|_| long_range)
            .map(|(cell, value, _)| (graph.cells()[*cell as usize].feet, *value))
            .filter(|(at, _)| !thought.resting(Goal::Place(*at)))
            .map(|(at, value)| (at, at.distance(feet) / speed, left_of(at), value))
            .max_by(|a, b| (a.3 * nearness(a.1)).total_cmp(&(b.3 * nearness(b.1))));
        let ambush = index
            .ambushes
            .iter()
            .map(|cell| graph.cells()[*cell as usize].feet)
            .filter(|at| !thought.resting(Goal::Place(*at)))
            .min_by(|a, b| a.distance_squared(feet).total_cmp(&b.distance_squared(feet)))
            .map(|at| {
                let left = match thought.held {
                    Some((held, seconds)) if same_goal(held, Goal::Place(at)) => 1.0 - seconds / mind.drives.patience,
                    _ => 1.0,
                };
                (at, at.distance(feet) / speed, left.max(0.0))
            });

        let roam_done = thought.roam.is_none_or(|at| thought.resting(Goal::Place(at)));
        if roam_done {
            let cells = graph.cells();
            let roll = || cells[rand::random_range(0..cells.len())].feet;
            thought.roam = (0..ROAM_ROLLS).map(|_| roll()).find(|at| !thought.resting(Goal::Place(*at)));
        }

        let situation = Situation {
            health: health.map_or(1.0, |health| health.health() as f32 / health.max().max(1) as f32),
            armor: armor.map_or(1.0, |armor| if armor.max() == 0 { 1.0 } else { armor.points() as f32 / armor.max() as f32 }),
            ammo_missing,
            pickups,
            enemies,
            threatened,
            unarmed,
            cover,
            ambush,
            camp,
            roam: thought.roam,
            long_range,
        };
        let winner = post_game.then(|| id.is_some_and(|id| winners.as_ref().is_some_and(|won| won.0.contains(id))));
        let drives = mind.drives.in_the_post_game(winner);
        let ranked = rank(&candidates(&situation, &drives), current, &drives);
        (thought.chosen, thought.runner_up) = choose(&ranked);
        thought.pulls = pulls(&ranked);
        let goal = thought.chosen.map(|chosen| chosen.goal);
        // A hunt's place moves a little with every sighting; replanning for each would be a search
        // a tick.
        let moved = match (intent.goal, goal) {
            (Some(old), Some(new)) => !same_goal(old, new),
            (old, new) => old != new,
        };
        if moved {
            intent.goal = goal;
        }
        let watch = thought
            .chosen
            .filter(|chosen| chosen.want == Want::Camp && route.is_done() && !route.is_lost() && !moved)
            .and_then(|chosen| match chosen.goal {
                Goal::Place(at) => index.camps.iter().find(|(cell, ..)| graph.cells()[*cell as usize].feet.distance(at) <= SAME_PLACE).map(|(.., watch)| *watch),
                Goal::Pickup(_) => None,
            });
        if intent.watch != watch {
            intent.watch = watch;
        }
    }
}

/// A place [`hunt_from`] weighs: its score, lower better, and its place in the order found.
#[derive(Clone, Copy)]
struct Ranked {
    score: f32,
    found: usize,
}

impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.score.total_cmp(&other.score).then(self.found.cmp(&other.found))
    }
}

impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Ranked {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Ranked {}

/// A place `range` meters from a quarry standing at `quarry` with a clear line to it, as feet: the
/// one `keep` names if it still is one, else the nearest to `feet` and to the range.
fn hunt_from(graph: &NavGraph, index: &MapIndex, world: Option<&CollisionWorld>, feet: Vec3, quarry: Vec3, range: f32, keep: Option<Vec3>) -> Option<Vec3> {
    let band = STANDOFF_BAND.max(range * STANDOFF_BAND_SHARE);
    let places: Vec<(Vec3, f32)> = index
        .near(graph, quarry, range + band)
        .filter_map(|cell| {
            let at = graph.cells()[cell as usize].feet;
            let off = (at.distance(quarry) - range).abs();
            let kept = keep.is_some_and(|keep| keep.distance(at) <= SAME_PLACE);
            let misfit = graph.field(cell, Field::RangeMedian).map_or(0.0, |median| (median - range).abs());
            (off <= band).then_some((at, if kept { f32::NEG_INFINITY } else { off + STANDOFF_PER_WALK * at.distance(feet) + RANGE_FIT * misfit }))
        })
        .collect();
    let Some(world) = world else { return places.iter().min_by(|a, b| a.1.total_cmp(&b.1)).map(|(at, _)| *at) };
    // Best first, equals in the order found, as a stable sort would give them. The band holds
    // thousands of cells and the first or second usually has a clear line, so they are taken off
    // a heap as needed rather than all sorted.
    let mut best_first: BinaryHeap<Reverse<Ranked>> = places.iter().enumerate().map(|(found, (_, score))| Reverse(Ranked { score: *score, found })).collect();
    let mut blocked: Vec<Vec3> = Vec::new();
    while let Some(Reverse(Ranked { found, .. })) = best_first.pop() {
        let at = places[found].0;
        if blocked.len() >= STANDOFF_TRIES {
            break;
        }
        if blocked.iter().any(|other| other.distance(at) <= BLOCKED_NEAR) {
            continue;
        }
        if world.segment_clear(at + Vec3::Y * SIGHT_HEIGHT, quarry + Vec3::Y * SIGHT_HEIGHT) {
            return Some(at);
        }
        blocked.push(at);
    }
    None
}

/// The best score each want had in `ranked`, which is best first, in [`Want::ALL`]'s order.
fn pulls(ranked: &[Candidate]) -> Vec<(Want, f32)> {
    let mut best = [None; Want::ALL.len()];
    for candidate in ranked {
        if let Some(slot) = Want::ALL.iter().position(|want| *want == candidate.want) {
            best[slot].get_or_insert(candidate.score);
        }
    }
    Want::ALL.iter().zip(best).filter_map(|(want, score)| Some((*want, score?))).collect()
}

pub struct BotThinkPlugin;

impl Plugin for BotThinkPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::game::phases::ensure(app);
        app.add_systems(FixedUpdate, think.after(sense).in_set(crate::game::phases::TickSystems::React).in_set(NetSystems::Authority).run_if(in_state(AppMode::Play)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_post_game_sets_a_winners_hunt_and_a_losers_cover() {
        let drives = Drives { hunt: 0.3, cover: 0.4, ..default() };
        assert_eq!(drives.in_the_post_game(None), drives);
        assert_eq!(drives.in_the_post_game(Some(true)), Drives { hunt: 1.0, ..drives });
        assert_eq!(drives.in_the_post_game(Some(false)), Drives { cover: 1.0, ..drives });
    }

    fn calm() -> Situation {
        Situation { health: 1.0, armor: 1.0, roam: Some(Vec3::new(9.0, 0.0, 9.0)), ..default() }
    }

    fn picked(situation: &Situation, current: Option<(Want, Goal)>) -> Candidate {
        choose(&rank(&candidates(situation, &Drives::default()), current, &Drives::default())).0.unwrap()
    }

    /// Breaks if a hurt bot does not go for health, or goes for the far pack over the near one.
    #[test]
    fn a_hurt_bot_goes_for_the_nearer_health() {
        let situation = Situation { health: 0.3, pickups: vec![(0, Offer::Health, 20.0), (1, Offer::Health, 3.0)], ..calm() };
        let chosen = picked(&situation, None);
        assert_eq!((chosen.want, chosen.goal), (Want::Health, Goal::Pickup(1)));
    }

    /// Breaks if a bot holding only its spawn weapon wants a nearby weapon no more than one armed
    /// already does, or the pull does not fall off with distance.
    #[test]
    fn a_bot_with_only_its_spawn_weapon_wants_a_near_weapon_more() {
        let weapon = |seconds: f32, unarmed: bool| {
            let situation = Situation { pickups: vec![(0, Offer::Weapon { carried: false, missing: 0.0 }, seconds)], unarmed, ..calm() };
            candidates(&situation, &Drives::default()).iter().find(|candidate| candidate.want == Want::Arms).unwrap().score
        };
        assert!(weapon(1.0, true) > weapon(1.0, false));
        assert!(weapon(1.0, true) / weapon(1.0, false) > weapon(20.0, true) / weapon(20.0, false), "the pull does not rise with nearness");
    }

    /// Breaks if the commitment bonus does not hold: a pack barely nearer than the one it is
    /// going for does not turn it round, and one much nearer does.
    #[test]
    fn it_does_not_turn_back_for_a_little_better() {
        let going = Some((Want::Health, Goal::Pickup(0)));
        let barely = Situation { health: 0.5, pickups: vec![(0, Offer::Health, 6.0), (1, Offer::Health, 5.5)], ..calm() };
        assert_eq!(picked(&barely, going).goal, Goal::Pickup(0));
        let much = Situation { health: 0.5, pickups: vec![(0, Offer::Health, 30.0), (1, Offer::Health, 1.0)], ..calm() };
        assert_eq!(picked(&much, going).goal, Goal::Pickup(1));
    }

    /// Breaks if a healthy bot that knows of an enemy does not go after it.
    #[test]
    fn a_bot_that_sees_an_enemy_hunts_it() {
        let at = Vec3::new(4.0, 0.0, -10.0);
        let situation = Situation { enemies: vec![(at, 1.0)], ..calm() };
        let chosen = picked(&situation, None);
        assert_eq!((chosen.want, chosen.goal), (Want::Hunt, Goal::Place(at)));
    }

    /// Breaks if a hunt walks onto its quarry, goes round to the far side for a place it could
    /// have had on its own, hunts from behind a wall, or swaps a place it holds for one as good.
    #[test]
    fn a_bot_hunts_from_its_standoff_with_a_clear_line() {
        use crate::common::movement_rules::MovementRules;
        use crate::common::world_surface::Volume;
        use crate::game::nav;
        use crate::tool::room::Room;
        let mut collision = CollisionWorld::default();
        // A hall with a wall across its west end but for a gap at its low-Z side.
        let faces = collision.rebuild_volumes(&[
            Volume::air(Room::new(Vec3::ZERO, Vec3::new(40.0, 3.0, 20.0))),
            Volume::solid(Room::new(Vec3::new(9.0, 0.0, 4.0), Vec3::new(10.0, 3.0, 20.0))),
        ]);
        let graph = nav::graph(&collision, &faces, &[], &MovementRules::default(), &[]);
        let mut index = MapIndex::default();
        index.keep(&graph, 0);
        let quarry = Vec3::new(22.25, 0.0, 10.25);
        let range = 10.0;

        let east = Vec3::new(24.25, 0.0, 10.25);
        let from = hunt_from(&graph, &index, Some(&collision), east, quarry, range, None).expect("nowhere to hunt from");
        assert!((from.distance(quarry) - range).abs() <= STANDOFF_BAND, "hunts from {} m off", from.distance(quarry));
        assert!(from.x > quarry.x, "went round the far side to {from}");
        assert!(collision.segment_clear(from + Vec3::Y * SIGHT_HEIGHT, quarry + Vec3::Y * SIGHT_HEIGHT));

        // From behind the wall, the nearest places at range are on its far side, with no line.
        let behind = Vec3::new(5.25, 0.0, 12.25);
        let from = hunt_from(&graph, &index, Some(&collision), behind, quarry, 14.0, None).expect("nowhere to hunt from");
        assert!(from.x > 10.0 || from.z < 4.0, "hunts from behind the wall at {from}");

        let held = hunt_from(&graph, &index, Some(&collision), east, quarry, range, None).unwrap();
        let elsewhere = Vec3::new(quarry.x, 0.0, quarry.z - range + 0.25);
        let held_on = hunt_from(&graph, &index, Some(&collision), east, quarry, range, graph.cell_at(elsewhere).map(|cell| graph.cells()[cell as usize].feet));
        assert_ne!(held_on, Some(held), "gave up the place it holds for {held}");
    }

    /// Breaks if a badly hurt bot under fire stands and fights rather than getting out of sight.
    #[test]
    fn a_badly_hurt_bot_under_fire_takes_cover() {
        let situation = Situation {
            health: 0.2,
            enemies: vec![(Vec3::new(4.0, 0.0, -10.0), 1.0)],
            threatened: true,
            cover: Some(Vec3::new(-3.0, 0.0, 2.0)),
            ..calm()
        };
        assert_eq!(picked(&situation, None).want, Want::Cover);
    }

    /// Breaks if a bot with nothing to want stands still.
    #[test]
    fn with_nothing_wanted_it_roams() {
        assert_eq!(picked(&calm(), None).want, Want::Roam);
    }

    /// Breaks if an ambush held past its patience keeps the bot there.
    #[test]
    fn an_ambush_wears_out() {
        let fresh = Situation { ambush: Some((Vec3::new(2.0, 0.0, 2.0), 1.0, 1.0)), ..calm() };
        assert_eq!(picked(&fresh, None).want, Want::Ambush);
        let worn = Situation { ambush: Some((Vec3::new(2.0, 0.0, 2.0), 0.0, 0.0)), ..calm() };
        assert_eq!(picked(&worn, None).want, Want::Roam);
    }

    /// Breaks if a good camp near at hand does not draw a bot, or one held past its patience keeps it.
    #[test]
    fn a_camp_draws_a_bot_until_it_wears_out() {
        let fresh = Situation { camp: Some((Vec3::new(2.0, 0.0, 2.0), 1.0, 1.0, 0.8)), ..calm() };
        assert_eq!(picked(&fresh, None).want, Want::Camp);
        let worn = Situation { camp: Some((Vec3::new(2.0, 0.0, 2.0), 1.0, 0.0, 0.8)), ..calm() };
        assert_eq!(picked(&worn, None).want, Want::Roam);
    }

    /// Breaks if a long-range weapon in hand does not halve the pull of weapons and unseen enemies.
    #[test]
    fn a_long_range_weapon_keeps_a_bot_at_its_camp() {
        let camp = Some((Vec3::new(2.0, 0.0, 2.0), 3.0, 1.0, 0.7));
        let tempted = Situation { camp, pickups: vec![(0, Offer::Weapon { carried: false, missing: 0.0 }, 4.0)], enemies: vec![(Vec3::new(20.0, 0.0, 0.0), 0.5)], ..calm() };
        let current = Some((Want::Camp, Goal::Place(Vec3::new(2.0, 0.0, 2.0))));
        assert_eq!(picked(&Situation { long_range: true, ..tempted.clone() }, current).want, Want::Camp);
        let score = |situation: &Situation, want| candidates(situation, &Drives::default()).iter().find(|candidate| candidate.want == want).unwrap().score;
        let long = Situation { long_range: true, ..tempted.clone() };
        for want in [Want::Arms, Want::Hunt] {
            assert!(score(&long, want) < score(&tempted, want) * 0.6, "{want:?} is as tempting with a long-range weapon in hand");
        }
        let seen = |long_range| Situation { enemies: vec![(Vec3::new(20.0, 0.0, 0.0), 1.0)], long_range, ..calm() };
        assert_eq!(score(&seen(true), Want::Hunt), score(&seen(false), Want::Hunt), "an enemy in sight is hunted less");
    }

    /// Breaks if any shipped weapon but the sniper rifle counts as long-range.
    #[test]
    fn only_a_long_range_weapon_camps() {
        let catalog = crate::common::weapon_file::default_catalog();
        for weapon in catalog.weapons() {
            let long = crate::game::bot_fight::comfortable_range(weapon, crate::game::bot_fight::Footwork::default().comfort).is_some_and(|range| range > LONG_RANGE);
            assert_eq!(long, weapon.key == "sniper_rifle", "{} long-range: {long}", weapon.key);
        }
    }

    /// Breaks if a camp is in the closet off a long hall, or watches floor within 10 m.
    #[test]
    fn camps_see_far_and_watch_floor_away_from_them() {
        use crate::common::movement_rules::MovementRules;
        use crate::common::world_surface::Volume;
        use crate::game::collision::CollisionWorld;
        use crate::game::{nav, nav_field};
        use crate::tool::room::Room;
        let mut world = CollisionWorld::default();
        let hall = Room::new(Vec3::ZERO, Vec3::new(40.0, 4.0, 8.0));
        let closet = Room::new(Vec3::new(18.0, 0.0, 8.0), Vec3::new(22.0, 4.0, 12.0));
        let faces = world.rebuild_volumes(&[Volume::air(hall.clone()), Volume::air(closet)]);
        let rules = MovementRules::default();
        let mut graph = nav::graph(&world, &faces, &[], &rules, &[]);
        graph.set_fields(nav_field::bake(&world, &graph, &[], &rules, Vec::new(), Vec::new()));
        let mut index = MapIndex::default();
        index.keep(&graph, 0);
        let found = index.camps.clone();
        assert!(!found.is_empty(), "no camp in a 40 m hall");
        for (cell, value, watch) in found {
            let feet = graph.cells()[cell as usize].feet;
            assert!(feet.z < 8.0, "a camp in the closet at {feet}, worth {value}");
            assert!(feet.distance(watch - Vec3::Y * WATCH_HEIGHT) >= WATCHED_FROM, "watches {watch} from {feet}");
        }
    }

    /// Breaks if a goal with no way to it is kept, so a stranded bot searches the whole graph
    /// every tick for it: it is rested and another chosen.
    #[test]
    fn a_goal_with_no_way_to_it_is_put_down() {
        use bevy::ecs::system::RunSystemOnce;
        use crate::common::movement_rules::MovementRules;
        use crate::common::world_surface::Volume;
        use crate::game::collision::CollisionWorld;
        use crate::game::nav;
        use crate::tool::room::Room;
        let volumes = [Volume::air(Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 4.0))), Volume::air(Room::new(Vec3::new(20.0, 0.0, 0.0), Vec3::new(24.0, 3.0, 4.0)))];
        let mut collision = CollisionWorld::default();
        let faces = collision.rebuild_volumes(&volumes);
        let graph = nav::graph(&collision, &faces, &[], &MovementRules::default(), &[]);
        let sealed = Goal::Place(graph.cells()[graph.cell_at(Vec3::new(22.25, 0.0, 2.25)).unwrap() as usize].feet);
        let feet = Vec3::new(1.25, 0.0, 1.25);

        let mut world = World::new();
        world.insert_resource(NavBake::holding(graph.clone()));
        world.init_resource::<Time>();
        let mut route = BotRoute::default();
        crate::game::bot::plan_for_test(&mut route, &graph, feet, sealed);
        assert!(route.is_lost());
        let thought = BotThought { chosen: Some(Candidate { want: Want::Roam, goal: sealed, score: ROAM_SCORE }), roam: Some(match sealed { Goal::Place(at) => at, _ => unreachable!() }), ..default() };
        let bot = world
            .spawn((
                PhysicsBody::at(crate::common::class::body_center_from_feet(feet)),
                Stance::Standing,
                BotSenses::default(),
                BotMind::default(),
                route,
                PlayerId(1),
                (BotIntent { goal: Some(sealed), ..default() }, thought, BotOf(Entity::PLACEHOLDER)),
            ))
            .id();
        world.run_system_once(think).unwrap();
        assert_ne!(world.get::<BotIntent>(bot).unwrap().goal, Some(sealed), "a goal with no way to it was kept");
        let thought = world.get::<BotThought>(bot).unwrap();
        assert!(thought.resting(sealed), "it would be chosen again at once");
        assert!(thought.next - world.resource::<Time>().elapsed_secs() >= LOST_RETRY, "a stranded bot would search the graph again within the second");
    }

    /// Breaks if filing cells by square loses any near a bot, or offers one out of reach: it finds
    /// exactly what a scan of every cell does, across square edges and at negative coordinates.
    #[test]
    fn the_cells_near_a_bot_are_the_ones_a_scan_finds() {
        use crate::common::movement_rules::MovementRules;
        use crate::common::world_surface::Volume;
        use crate::game::collision::CollisionWorld;
        use crate::game::nav;
        use crate::tool::room::Room;
        let mut collision = CollisionWorld::default();
        let faces = collision.rebuild_volumes(&[Volume::air(Room::new(Vec3::new(-14.0, 0.0, -9.0), Vec3::new(13.0, 3.0, 11.0)))]);
        let graph = nav::graph(&collision, &faces, &[], &MovementRules::default(), &[]);
        let mut index = MapIndex::default();
        index.keep(&graph, 0);
        for at in [Vec3::ZERO, Vec3::new(-7.9, 0.0, 3.99), Vec3::new(12.0, 0.0, -8.0)] {
            let mut near: Vec<CellId> = index.near(&graph, at, COVER_RADIUS).collect();
            near.sort();
            let scanned: Vec<CellId> = (0..graph.cells().len() as CellId).filter(|cell| graph.cells()[*cell as usize].feet.distance(at) <= COVER_RADIUS).collect();
            assert!(!scanned.is_empty());
            assert_eq!(near, scanned, "around {at}");
        }
    }

    /// Breaks if the runner-up is the same want as the winner, which says nothing about the choice.
    #[test]
    fn the_runner_up_is_a_different_want() {
        let situation = Situation { health: 0.4, pickups: vec![(0, Offer::Health, 2.0), (1, Offer::Health, 3.0)], ..calm() };
        let (best, runner_up) = choose(&rank(&candidates(&situation, &Drives::default()), None, &Drives::default()));
        assert_eq!(best.unwrap().want, Want::Health);
        assert_eq!(runner_up.unwrap().want, Want::Roam);
    }
}
