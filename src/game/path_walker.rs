//! Bots a [`PathWalkers`](crate::editor::path_walkers::PathWalkers) feature sends down its path,
//! which run it at full speed and die at its end. A walker has no senses, so `think` and `fight`
//! skip it, and [`walk_paths`] is the only writer of its [`BotIntent`].
//!
//! The path is cut into points a meter apart and the walker is routed to each in turn, since a
//! straight line between a curve's nodes leaves the curve. See `documentation/paths.md`.

use bevy::prelude::*;
use rand::seq::SliceRandom;

use crate::common::app_mode::AppMode;
use crate::common::class::{body_center_from_feet, Class, Stance};
use crate::common::damage::{Cause, Damage, DamageSource, Damageable, How, NextPlayerId};
use crate::common::game_rules::GameRules;
use crate::common::match_phase::live;
use crate::common::movement_rules::MovementRules;
use crate::common::net::NetSystems;
use crate::common::player_color::lowest_free;
use crate::common::weapon::WeaponCatalog;
use crate::editor::editable::FeatureTimeline;
use crate::editor::path::{samples, PathCurve, PathLine};
use crate::editor::path_walkers::{ClassOrder, WalkerDispatch};
use crate::game::bot::{aim_at, feet_of, steer_bots, BotIntent, BotOf, BotRoute, BotStride, Goal};
use crate::game::collision::CollisionWorld;
use crate::game::condition::Condition;
use crate::game::nav::{NavGraph, TICK};
use crate::game::player::{spawn_player, step, Mover, PhysicsBody, Player, PlayerInput, Spawn, STEP_HEIGHT, WALKABLE};
use crate::game::respawn::{HueStart, Identity, OurIdentity, Seat};
use crate::tool::nav_bake::NavBake;

/// Meters between the points a walker is routed to, along the path.
const POINT_SPACING: f32 = 1.0;
/// Meters across the floor within which a point counts as reached.
const REACHED: f32 = 0.1;
/// Meters across the floor within which a point the walker has gone past counts as reached. A
/// point's cell can be half a cell behind it, and turning back for it at a run circles it.
const PASSED_WITHIN: f32 = 2.0 * POINT_SPACING;
/// Meters up or down within which a point can count as reached or passed, so a point on a bridge
/// is not passed by a walker under it.
const LEVEL_WITHIN: f32 = 1.5;
/// Enough to kill any class.
const END_DAMAGE: u32 = 1000;
/// Meters along the path within which a hole or a block is something to leap rather than a place
/// the path goes through. A sprinting jump carries about 4.9 m.
const MOST_ACROSS: f32 = 6.0;
/// Meters short of a block's face a walker's run at it starts from, at least: its box reaches
/// 0.4 m ahead of its feet.
const BACK_FROM_A_BLOCK: f32 = 0.5;
/// Meters ahead of itself along the line across an obstacle a walker steers for.
const AIM_AHEAD: f32 = 1.5;
/// Meters back along the path a walker that fell looks for a point on the floor it fell to.
const FELL_WITHIN: f32 = 8.0;
/// Ticks a leap may take to land, worked out ahead of taking it.
const LONGEST_FLIGHT: usize = 96;
/// Meters past the far edge a jump over a hole lands, if one can.
const CLEAR_OF_THE_EDGE: f32 = 0.3;
/// Half a body's width: its box still stands on an edge its middle is this far off.
const BODY_REACH: f32 = 0.4;
/// Meters off the line across an obstacle within which a run at it starts, and a jump lands.
const IN_LINE: f32 = 0.5;
/// Ticks a walker tries running on before it jumps, when a jump now does not land.
const RUN_UPS: [usize; 5] = [2, 5, 9, 14, 20];
/// Ticks between looking that far ahead, which is many jumps flown.
const LOOK_AHEAD_EVERY: u32 = 8;
const LONGEST_RUN_UP: f32 = 1.5;
/// Meters a body is raised to ask whether it fits where its feet are on the floor.
const CLEAR_OF_THE_FLOOR: f32 = 0.05;
/// Meters from the start of a run-up within which a walker eases off, and the least of its speed.
const EASE_IN: f32 = 1.5;
const SLOWEST: f32 = 0.15;
/// Ticks before its last chance at which a hole is jumped.
const SPARE_TICKS: usize = 2;
/// Ticks a walker looks for a jump over an obstacle before it is routed round instead.
const MOST_LOOKING: u32 = 192;
/// Meters ahead of its box where a walker looks for floor, to jump on the tick before it runs out:
/// about a tick at a sprint.
const EDGE_AHEAD: f32 = 0.15;

/// Holds a walker's [`Identity`], so it has a name and a standing. Despawned with its body.
#[derive(Component, Clone, Copy, Debug)]
pub struct PathWalkerSeat {
    /// The [`WalkerDispatch`] that sent it.
    pub dispatch: Entity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Obstacle {
    /// The floor falls away under the path and comes back.
    Hole,
    /// The path goes up onto a block, or through one.
    Block,
}

/// A path as a walker takes it: points about a meter apart, with none inside an obstacle.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Course {
    points: Vec<Vec3>,
    /// What lies between the point before and the one at this index, by rising index.
    leaps: Vec<(usize, Obstacle)>,
}

impl Course {
    /// `curve` is the path as drawn and `line` as laid on the floor: where the line lies well
    /// under the curve, the path was drawn over a hole rather than down into it.
    pub fn lay(curve: Option<&PathCurve>, line: &PathLine, world: Option<&CollisionWorld>) -> Course {
        let mut course = Course::default();
        for (index, line) in line.0.iter().enumerate() {
            let drawn = curve.and_then(|curve| curve.0.get(index)).map(|run| samples(run)).filter(|drawn| drawn.len() == line.len());
            let drawn = drawn.as_deref().unwrap_or(line);
            let (mut start, mut at) = (0, 0);
            while at + 1 < line.len() {
                let Some((to, obstacle)) = obstacle_after(drawn, line, at, world) else {
                    at += 1;
                    continue;
                };
                let mut from = at;
                while obstacle == Obstacle::Block && from > start && line[from].xz().distance(line[at + 1].xz()) < BACK_FROM_A_BLOCK {
                    from -= 1;
                }
                course.points.extend(every_meter(&line[start..=from]));
                course.leaps.push((course.points.len(), obstacle));
                (start, at) = (to, to);
            }
            course.points.extend(every_meter(&line[start.min(line.len())..]));
        }
        course
    }

    /// `points` with nothing to leap between them.
    #[cfg(test)]
    pub fn of(points: Vec<Vec3>) -> Course {
        Course { points, leaps: Vec::new() }
    }

    pub fn points(&self) -> &[Vec3] {
        &self.points
    }

    /// The last point before `index` on the floor `feet` are on and near them, with an obstacle
    /// between, which is how the path got up from there.
    fn back_at(&self, index: usize, feet: Vec3) -> Option<usize> {
        let back = (1..index).rev().find(|&at| (self.points[at].y - feet.y).abs() <= STEP_HEIGHT)?;
        let climbs = self.leaps.iter().any(|(to, _)| (back + 1..=index).contains(to));
        (climbs && self.points[back].xz().distance(feet.xz()) <= FELL_WITHIN).then_some(back)
    }

    fn crossing(&self, index: usize) -> Option<Crossing> {
        let obstacle = self.leap_to(index)?;
        let (from, to) = (self.points[index.checked_sub(1)?], self.points[index]);
        Some(Crossing { obstacle, from, to, along: (to - from).xz().normalize_or_zero() })
    }

    fn leap_to(&self, index: usize) -> Option<Obstacle> {
        self.leaps.iter().find(|(to, _)| *to == index).map(|(_, obstacle)| *obstacle)
    }
}

/// What starts between samples `at` and `at + 1`, and the first sample past it, or on top of a
/// block the path goes up onto.
fn obstacle_after(drawn: &[Vec3], line: &[Vec3], at: usize, world: Option<&CollisionWorld>) -> Option<(usize, Obstacle)> {
    let near = |to: &usize| line[*to].xz().distance(line[at].xz()) <= MOST_ACROSS;
    let over = |index: usize| drawn[index].y - line[index].y > STEP_HEIGHT;
    if !over(at) && over(at + 1) {
        let to = (at + 2..line.len()).take_while(near).find(|&index| !over(index));
        if let Some(to) = to {
            let floor = line[at + 1..to].iter().map(|point| point.y).fold(f32::INFINITY, f32::min);
            if floor < line[at].y.min(line[to].y) - STEP_HEIGHT {
                return Some((to, Obstacle::Hole));
            }
        }
    }
    if line[at + 1].y - line[at].y > STEP_HEIGHT {
        return Some((at + 1, Obstacle::Block));
    }
    let world = world?;
    let (ahead, length) = Dir3::new_and_length((line[at + 1] - line[at]).with_y(0.0)).ok()?;
    let ray = Ray3d::new(line[at] + Vec3::Y * (STEP_HEIGHT + 0.1), ahead);
    if world.ray_clear(&ray, length) {
        return None;
    }
    let stands = |feet: Vec3| world.fits(body_center_from_feet(feet), Stance::Standing.half_extents());
    let to = (at + 1..line.len()).take_while(near).find(|&index| stands(line[index]))?;
    Some((to, Obstacle::Block))
}

#[derive(Clone, Copy, Debug)]
struct Flight {
    crouched: bool,
}

#[derive(Component, Clone, Debug)]
pub struct PathWalker {
    course: Course,
    /// Past the last point once it has been sent its end.
    next: usize,
    /// A point no route reached, walked to straight. Without it the goal would be set again and
    /// the same lost route replanned every other tick.
    straight_to: Option<usize>,
    /// The far side of an obstacle no jump from here gets over, routed to instead.
    round: Option<usize>,
    /// Ticks spent at an obstacle without finding a jump.
    looking: u32,
    /// Ticks left of a run-up found to end in a jump that lands.
    run_up: u32,
    /// The jump of its own it has yet to land from.
    flight: Option<Flight>,
}

#[derive(Component, Clone, Debug, Default)]
pub(crate) struct Dispatched {
    pub(crate) until_next: f32,
    /// Walkers sent, for [`ClassOrder::All`].
    sent: usize,
    /// Classes still to send this time round, for [`ClassOrder::Shuffle`].
    deck: Vec<Class>,
}

impl PathWalker {
    pub fn new(course: Course) -> Self {
        PathWalker { course, next: 1, straight_to: None, round: None, looking: 0, run_up: 0, flight: None }
    }

    /// In the air from a jump over an obstacle.
    pub fn is_jumping(&self) -> bool {
        self.flight.is_some()
    }

    pub fn is_done(&self) -> bool {
        self.next >= self.course.points.len()
    }

    pub fn points(&self) -> &[Vec3] {
        &self.course.points
    }

    /// Meters from `at` to the nearest of its points, across the floor, counting only points
    /// within `LEVEL_WITHIN` of its height.
    pub fn off_the_path(&self, at: Vec3) -> f32 {
        self.nearest(at, 0).map_or(f32::INFINITY, |(_, distance)| distance)
    }

    fn nearest(&self, at: Vec3, from: usize) -> Option<(usize, f32)> {
        self.course
            .points
            .iter()
            .enumerate()
            .skip(from)
            .filter(|(_, point)| (point.y - at.y).abs() <= LEVEL_WITHIN)
            .map(|(index, point)| (index, point.xz().distance(at.xz())))
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Goes on from the point nearest `feet`, at most one behind where it was, so a chase that ran
    /// ahead is not walked again.
    pub fn rejoin(&mut self, feet: Vec3) {
        if let Some((index, _)) = self.nearest(feet, self.next.saturating_sub(1).max(1)) {
            self.next = index;
            self.straight_to = None;
            self.round = None;
            self.looking = 0;
        }
    }
}

impl Dispatched {
    pub(crate) fn next_class(&mut self, order: ClassOrder) -> Option<Class> {
        let classes = Class::known();
        let class = match order {
            ClassOrder::All => classes.get(self.sent % classes.len().max(1)).copied(),
            ClassOrder::Shuffle => {
                if self.deck.is_empty() {
                    self.deck = classes;
                    self.deck.shuffle(&mut rand::rng());
                }
                self.deck.pop()
            }
            ClassOrder::Only(class) => Some(class),
        };
        self.sent += 1;
        class
    }
}

/// Spaced across the floor, ignoring height; the end is always included.
pub(crate) fn every_meter(run: &[Vec3]) -> Vec<Vec3> {
    let mut points: Vec<Vec3> = run.first().copied().into_iter().collect();
    let mut since = 0.0;
    for pair in run.windows(2) {
        let step = (pair[1] - pair[0]).xz().length();
        let mut along = POINT_SPACING - since;
        while along <= step {
            points.push(pair[0].lerp(pair[1], along / step));
            along += POINT_SPACING;
        }
        since = (since + step) % POINT_SPACING;
    }
    if let Some(end) = run.last()
        && points.last().is_none_or(|last| last.xz().distance(end.xz()) > 1e-3)
    {
        points.push(*end);
    }
    points
}

#[allow(clippy::too_many_arguments)]
fn dispatch_walkers(
    mut commands: Commands,
    time: Res<Time>,
    features: Res<FeatureTimeline>,
    lines: Query<(&PathLine, Option<&PathCurve>, Option<&crate::editor::path::PathLay>)>,
    world: Option<Res<CollisionWorld>>,
    mut dispatches: Query<(Entity, &WalkerDispatch, Option<&mut Dispatched>)>,
    seats: Query<&PathWalkerSeat>,
    identities: Query<&Identity>,
    (mut ids, hue_start, rules, catalog, us): (ResMut<NextPlayerId>, Option<Res<HueStart>>, Res<GameRules>, Res<WeaponCatalog>, Option<Res<OurIdentity>>),
) {
    let mut hues: Vec<usize> = identities.iter().chain(us.as_deref().map(|us| &us.0)).map(|who| who.color).collect();
    for (dispatch, settings, state) in &mut dispatches {
        let Some(mut state) = state else {
            commands.entity(dispatch).insert(Dispatched::default());
            continue;
        };
        state.until_next -= time.delta_secs();
        let walking = seats.iter().filter(|seat| seat.dispatch == dispatch).count();
        if state.until_next > 0.0 || walking >= settings.most as usize {
            continue;
        }
        let line = features.get_feature(&settings.path).and_then(|path| path.object().entity()).and_then(|path| lines.get(path).ok());
        // A floating path runs through the air, where nobody can walk.
        let Some((line, curve, _)) = line.filter(|(_, _, lay)| crate::editor::path::PathLay::followed(*lay)) else { continue };
        let course = Course::lay(curve, line, world.as_deref());
        let points = course.points();
        if points.len() < 2 {
            continue;
        }
        let Some(class) = state.next_class(settings.order) else { continue };
        state.until_next = settings.every;

        let color = lowest_free(hues.iter().copied());
        hues.push(color);
        let who = Identity { id: ids.allocate(), seat: Seat::Playing(None), color, class: Some(class) };
        let seat = commands.spawn((PathWalkerSeat { dispatch }, who, Name::new("Path walker seat"))).id();
        let spawn = Spawn { feet: points[0], yaw: aim_at(points[0], points[1]).0, side: None };
        let start = hue_start.as_deref().copied().unwrap_or(HueStart(0.0));
        let body = spawn_player(&mut commands, spawn, &who, who.color(&start), class, &rules.0, &catalog, default());
        commands.entity(body).insert((
            BotOf(seat),
            BotIntent::default(),
            BotRoute::default(),
            BotStride::default(),
            PathWalker::new(course),
            Name::new("Path walker"),
        ));
    }
}

/// The map a walker jumps about in.
#[derive(Clone, Copy)]
pub struct Ground<'a> {
    pub world: &'a CollisionWorld,
    pub rules: &'a MovementRules,
}

impl Ground<'_> {
    /// Where `mover`, running at `aim` and jumping after `wait` ticks, lands over the obstacle or
    /// on top of it, in meters past `to`. `None` if it lands anywhere else. Run through the same
    /// step as the body.
    fn lands(&self, mut mover: Mover, crossing: &Crossing, wait: usize, crouch: bool) -> Option<f32> {
        let Crossing { from, to, along, .. } = *crossing;
        let floor = from.y.min(to.y) - STEP_HEIGHT;
        for tick in 0..wait + LONGEST_FLIGHT {
            let feet = feet_of(&mover.body, mover.stance);
            if tick <= wait && !mover.player.on_ground() || feet.y < floor {
                return None;
            }
            let input = PlayerInput { movement: Vec2::Y, sprint: true, jump: tick == wait, crouch: crouch && tick > wait, yaw: aim_at(feet, crossing.aim(feet)).0, ..default() };
            step(&mut mover, Vec3::ZERO, &input, &Condition::default(), None, self.world, self.rules, 1.0, TICK);
            if tick > wait && mover.player.on_ground() {
                let feet = feet_of(&mover.body, mover.stance);
                let past = (feet - to).xz().dot(along);
                let on_top = crossing.obstacle == Obstacle::Block && feet.y > from.y + STEP_HEIGHT;
                let over = past > -BODY_REACH && (feet.y - to.y).abs() <= STEP_HEIGHT;
                return (crossing.aside(feet) <= IN_LINE && (on_top || over)).then_some(past);
            }
        }
        None
    }

    /// A block is jumped at as soon as a jump gets onto it, and a hole as soon as a jump lands
    /// clear of its far edge, so the walker lands short enough to stop on a narrow far side. With
    /// no such jump, it goes as near the edge as still gets over. `look_ahead` also tries running
    /// on first.
    fn jump(&self, mover: &Mover, crossing: &Crossing, look_ahead: bool) -> Jump {
        for crouched in [false, true] {
            let Some(past) = self.lands(mover.clone(), crossing, 0, crouched) else { continue };
            let wait = crossing.obstacle == Obstacle::Hole && past < CLEAR_OF_THE_EDGE && self.lands(mover.clone(), crossing, SPARE_TICKS, crouched).is_some();
            return if wait { Jump::After(SPARE_TICKS as u32) } else { Jump::Now { crouched } };
        }
        let later = || RUN_UPS.into_iter().find(|&wait| [false, true].into_iter().any(|crouched| self.lands(mover.clone(), crossing, wait, crouched).is_some()));
        match later().filter(|_| look_ahead) {
            Some(wait) => Jump::After(wait as u32),
            None => Jump::None,
        }
    }

    /// Where a run at `crossing` starts from: as far back from its near side as there is floor
    /// in line, up to [`LONGEST_RUN_UP`].
    fn run_up(&self, crossing: &Crossing) -> Vec3 {
        const STEPS: usize = 8;
        let half = Stance::Standing.half_extents();
        let back = Vec3::new(crossing.along.x, 0.0, crossing.along.y) * -LONGEST_RUN_UP / STEPS as f32;
        (1..=STEPS)
            .map(|step| crossing.from + back * step as f32)
            .take_while(|feet| {
                let center = body_center_from_feet(*feet + Vec3::Y * CLEAR_OF_THE_FLOOR);
                self.world.fits(center, half) && self.world.ground(center, half, STEP_HEIGHT, WALKABLE).is_some()
            })
            .last()
            .unwrap_or(crossing.from)
    }
}

enum Jump {
    Now { crouched: bool },
    /// Running on for this many ticks first.
    After(u32),
    None,
}

/// The way over an obstacle, from the last floor before it to the first past it.
#[derive(Clone, Copy)]
struct Crossing {
    obstacle: Obstacle,
    from: Vec3,
    to: Vec3,
    /// From `from` to `to`, across the floor, as a unit vector.
    along: Vec2,
}

impl Crossing {
    /// What a walker at `feet` runs at: on the line, a little ahead, so it comes onto the line
    /// rather than cutting across to the far side.
    fn aim(&self, feet: Vec3) -> Vec3 {
        let ahead = (feet - self.from).xz().dot(self.along) + AIM_AHEAD;
        self.to.with_y(feet.y) + Vec3::new(self.along.x, 0.0, self.along.y) * (ahead - (self.to - self.from).xz().length())
    }

    /// Meters off the line from `from` to `to`.
    fn aside(&self, at: Vec3) -> f32 {
        (at - self.from).xz().perp_dot(self.along).abs()
    }
}

/// What a walker on its path is after this tick: where to go, look and press, with every
/// field `fight` writes left at its default. `None` once it is past its last point.
pub fn march(walker: &mut PathWalker, graph: Option<&NavGraph>, ground: Option<Ground>, physics: &PhysicsBody, stance: Stance, player: &Player, route: &BotRoute) -> Option<BotIntent> {
    // With bots off no graph is baked, and an empty one has no point on it to walk to.
    let graph = graph.filter(|graph| !graph.cells().is_empty());
    let feet = feet_of(physics, stance);
    let straight_at = |at: Vec3| BotIntent { look_at: Some(at + Vec3::Y * player.eye), advance: 1.0, sprint: true, rush: true, ..default() };
    let routed_to = |at: Vec3| BotIntent { goal: Some(Goal::Place(at)), sprint: true, rush: true, ..default() };
    if !player.on_ground()
        && let Some(flight) = walker.flight
        && let Some(crossing) = walker.course.crossing(walker.next)
    {
        return Some(BotIntent { crouch: flight.crouched, ..straight_at(crossing.aim(feet)) });
    }
    walker.flight = None;
    // Fallen off a block it had got onto, it takes the way up again.
    if player.on_ground()
        && let Some(crossing) = walker.course.crossing(walker.next)
        && feet.y < crossing.from.y - STEP_HEIGHT
        && let Some(back) = walker.course.back_at(walker.next - 1, feet)
    {
        walker.next = back;
        walker.looking = 0;
        walker.straight_to = None;
        walker.round = None;
    }
    let points = &walker.course.points;
    let before = walker.next;
    // Over an obstacle, however far past it landed.
    if player.on_ground()
        && let Some(crossing) = walker.course.crossing(walker.next)
        && (feet - crossing.from).xz().dot(crossing.along) > (crossing.to - crossing.from).xz().length() / 2.0
        && (feet.y - crossing.to.y).abs() <= STEP_HEIGHT
    {
        walker.next += 1;
    }
    // A route ends on the goal's cell, which may be farther than `REACHED` from the point. In
    // the air the cell under the feet may already be the goal's.
    while let Some(target) = points.get(walker.next).copied() {
        let routed = player.on_ground() && route.planned_goal() == Some(Goal::Place(target)) && route.is_done() && !route.is_lost();
        let away = (feet - target).xz();
        let along = (target - points[walker.next - 1]).xz();
        let level = (feet.y - target.y).abs() <= LEVEL_WITHIN;
        let passed = level && away.dot(along) >= 0.0 && away.length() <= PASSED_WITHIN;
        if !(level && away.length() <= REACHED) && !routed && !passed {
            break;
        }
        walker.next += 1;
    }
    // The last stretch before an obstacle is its run-up.
    if let Some(crossing) = walker.course.crossing(walker.next + 1)
        && (feet - crossing.from).xz().length() <= PASSED_WITHIN
        && (feet.y - crossing.from.y).abs() <= STEP_HEIGHT
        && crossing.aside(feet) <= IN_LINE
    {
        walker.next += 1;
    }
    // Not past an obstacle: its near side is where the jump is made from.
    if let Some(graph) = graph
        && walker.course.leap_to(walker.next).is_none()
    {
        let obstacle = walker.course.leaps.iter().map(|(to, _)| *to).find(|to| *to > walker.next);
        let standing = (walker.next..obstacle.unwrap_or(points.len())).find(|&index| graph.cell_at(points[index]).is_some());
        walker.next = standing.or(obstacle).unwrap_or(walker.next);
    }
    if walker.next != before {
        walker.looking = 0;
    }
    let target = points.get(walker.next).copied()?;
    if route.planned_goal() == Some(Goal::Place(target)) && route.is_lost() {
        walker.straight_to = Some(walker.next);
    }
    let on_the_graph = graph.is_some_and(|graph| graph.cell_at(feet).is_some());
    let crossing = walker.course.crossing(walker.next);
    if let (Some(crossing), Some(ground)) = (crossing, ground)
        && walker.round != Some(walker.next)
    {
        let from = crossing.from;
        // On top of the block it runs on along the path and off the far side.
        if crossing.obstacle == Obstacle::Block && feet.y > from.y + STEP_HEIGHT {
            walker.looking += 1;
            if walker.looking > MOST_LOOKING {
                walker.round = Some(walker.next);
            }
            return Some(straight_at(crossing.aim(feet)));
        }
        // Down the hole, it is routed on.
        if (feet.y - from.y).abs() <= STEP_HEIGHT {
            if (feet - from).xz().length() > PASSED_WITHIN {
                // Knocked away from the edge, it goes back to it rather than straight across.
                let lost = route.planned_goal() == Some(Goal::Place(from)) && route.is_lost();
                return Some(if on_the_graph && !lost { routed_to(from) } else { straight_at(from) });
            }
            let run = straight_at(crossing.aim(feet));
            if !player.on_ground() {
                return Some(run);
            }
            let mover = Mover { player: player.clone(), body: *physics, stance };
            walker.run_up = walker.run_up.saturating_sub(1);
            let look_ahead = walker.run_up == 0 && walker.looking.is_multiple_of(LOOK_AHEAD_EVERY);
            match ground.jump(&mover, &crossing, look_ahead) {
                Jump::Now { crouched } => {
                    walker.flight = Some(Flight { crouched });
                    walker.run_up = 0;
                    return Some(BotIntent { jump: true, ..run });
                }
                Jump::After(ticks) => {
                    walker.run_up = ticks;
                    return Some(run);
                }
                Jump::None if walker.run_up > 0 => return Some(run),
                Jump::None => {}
            }
            walker.looking += 1;
            if walker.looking <= MOST_LOOKING {
                let start = ground.run_up(&crossing);
                let advance = ((start - feet).xz().length() / EASE_IN).clamp(SLOWEST, 1.0);
                return Some(BotIntent { advance, ..straight_at(start) });
            }
            walker.round = Some(walker.next);
        }
    }
    let obstacle = crossing.map(|crossing| crossing.obstacle);
    Some(if on_the_graph && walker.straight_to != Some(walker.next) {
        routed_to(target)
    } else {
        // No way round, so the edge is jumped from for what that is worth.
        let jump = obstacle == Some(Obstacle::Hole) && player.on_ground() && ground.is_some_and(|ground| at_an_edge(ground.world, physics, stance, target - feet));
        BotIntent { jump, ..straight_at(target) }
    })
}

/// Whether the floor runs out [`EDGE_AHEAD`] along `toward`.
fn at_an_edge(world: &CollisionWorld, physics: &PhysicsBody, stance: Stance, toward: Vec3) -> bool {
    let ahead = toward.with_y(0.0).normalize_or_zero() * EDGE_AHEAD;
    world.ground(physics.current + ahead, stance.half_extents(), STEP_HEIGHT, WALKABLE).is_none()
}

pub fn end_of_the_path(body: Entity, physics: &PhysicsBody) -> Damage {
    Damage { target: body, source: DamageSource::World, amount: END_DAMAGE, point: physics.current, from: None, kill_shove: None, cause: Cause::of(None, How::Other) }
}

#[allow(clippy::type_complexity)]
fn walk_paths(
    nav: Option<Res<NavBake>>,
    world: Option<Res<CollisionWorld>>,
    rules: Res<MovementRules>,
    mut walkers: Query<(Entity, &mut PathWalker, &PhysicsBody, &Stance, &Player, &BotRoute, &Damageable, &mut BotIntent), Without<crate::game::creep::Creep>>,
    mut damage: MessageWriter<Damage>,
) {
    let ground = world.as_deref().map(|world| Ground { world, rules: &rules });
    for (body, mut walker, physics, stance, player, route, health, mut intent) in &mut walkers {
        // Mid-leap there is no cell underfoot, and any new intent would replan and cut it off.
        if !health.is_alive() || walker.is_done() || route.is_leaping() {
            continue;
        }
        let Some(wanted) = march(&mut walker, nav.as_deref().map(NavBake::graph), ground, physics, *stance, player, route) else {
            damage.write(end_of_the_path(body, physics));
            continue;
        };
        if *intent != wanted {
            *intent = wanted;
        }
    }
}

/// Also when the dispatch that sent it is gone.
fn retire_walkers(mut commands: Commands, seats: Query<(Entity, &PathWalkerSeat)>, bodies: Query<&BotOf>, dispatches: Query<(), With<WalkerDispatch>>) {
    for (seat, of) in &seats {
        if !dispatches.contains(of.dispatch) || !bodies.iter().any(|body| body.0 == seat) {
            commands.entity(seat).despawn();
        }
    }
}

fn clear_walkers(mut commands: Commands, seats: Query<Entity, With<PathWalkerSeat>>, dispatched: Query<Entity, With<Dispatched>>) {
    for seat in &seats {
        commands.entity(seat).despawn();
    }
    for dispatch in &dispatched {
        commands.entity(dispatch).remove::<Dispatched>();
    }
}

pub struct PathWalkerPlugin;

impl Plugin for PathWalkerPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        app.init_resource::<NextPlayerId>()
            .init_resource::<MovementRules>()
            .add_systems(
                Update,
                (dispatch_walkers.run_if(live), retire_walkers).in_set(NetSystems::Authority).run_if(in_state(AppMode::Play)),
            )
            // Before the route it sets is followed, so a walker at a point is sent on in the same
            // tick rather than standing for one.
            .add_systems(FixedPreUpdate, walk_paths.before(steer_bots).in_set(NetSystems::Authority).run_if(in_state(AppMode::Play)))
            .add_systems(OnEnter(AppMode::Play), clear_walkers)
            .add_systems(OnExit(AppMode::Play), clear_walkers);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::trigger::{TriggerEffect, TriggerVolume};
    use crate::common::world_surface::Volume;
    use crate::editor::editable::FeatureTrait;
    use crate::editor::path::drape;
    use crate::game::collision::PropShape;
    use crate::tool::room::Room;

    /// Breaks if the points are not a meter apart along the path, or miss its end.
    #[test]
    fn a_path_is_cut_into_points_a_meter_apart_ending_at_its_end() {
        let run = [Vec3::ZERO, Vec3::new(2.5, 0.0, 0.0), Vec3::new(2.5, 1.0, 1.0)];
        let points = every_meter(&run);
        assert_eq!(points.len(), 5, "{points:?}");
        assert!(points[2].distance(Vec3::new(2.0, 0.0, 0.0)) < 1e-5);
        assert!(points[3].distance(Vec3::new(2.5, 0.5, 0.5)) < 1e-5, "a meter on, round the corner: {}", points[3]);
        assert_eq!(*points.last().unwrap(), Vec3::new(2.5, 1.0, 1.0));
    }

    /// Breaks if a walker is not steered at full speed, or is sent its end other than once.
    #[test]
    fn a_walker_runs_to_each_point_and_takes_its_end_at_the_last() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Messages<Damage>>();
        world.init_resource::<MovementRules>();
        let stance = Stance::Standing;
        let body_at = |feet: Vec3| PhysicsBody::at(feet + Vec3::Y * stance.half_extents().y);
        let points = vec![Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0)];
        let walker = world
            .spawn((PathWalker::new(Course::of(points)), body_at(Vec3::ZERO), stance, Player::default(), BotRoute::default(), Damageable::with_health(125), BotIntent::default()))
            .id();
        world.run_system_once(walk_paths).unwrap();
        let intent = world.get::<BotIntent>(walker).unwrap().clone();
        assert!(intent.rush && intent.sprint && intent.advance == 1.0, "{intent:?}");
        assert_eq!(intent.look_at.map(|at| at.xz()), Some(Vec2::new(1.0, 0.0)), "with no nav graph it looks at its next point");
        assert!(world.resource::<Messages<Damage>>().is_empty());

        *world.get_mut::<PhysicsBody>(walker).unwrap() = body_at(Vec3::new(1.05, 0.0, 0.0));
        world.run_system_once(walk_paths).unwrap();
        assert_eq!(world.get::<BotIntent>(walker).unwrap().look_at.map(|at| at.xz()), Some(Vec2::new(2.0, 0.0)), "it did not move on");
        *world.get_mut::<PhysicsBody>(walker).unwrap() = body_at(Vec3::new(2.05, 0.0, 0.0));
        world.run_system_once(walk_paths).unwrap();
        world.run_system_once(walk_paths).unwrap();
        let mut reader = world.resource::<Messages<Damage>>().get_cursor();
        let sent: Vec<u32> = reader.read(world.resource::<Messages<Damage>>()).map(|damage| damage.amount).collect();
        assert_eq!(sent, vec![END_DAMAGE], "the end was sent other than once");
    }

    /// Breaks if a walker on an empty nav graph skips points.
    #[test]
    fn a_walker_with_no_graph_under_it_walks_straight_and_skips_nothing() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Messages<Damage>>();
        world.init_resource::<MovementRules>();
        world.insert_resource(NavBake::holding(crate::game::nav::NavGraph::default()));
        let stance = Stance::Standing;
        let points = vec![Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0)];
        let mut lost = BotRoute::default();
        crate::game::bot::plan_for_test(&mut lost, &crate::game::nav::NavGraph::default(), Vec3::ZERO, Goal::Place(points[1]));
        let walker = world
            .spawn((
                PathWalker::new(Course::of(points)),
                PhysicsBody::at(Vec3::Y * stance.half_extents().y),
                stance,
                Player::default(),
                lost,
                Damageable::with_health(125),
                BotIntent::default(),
            ))
            .id();
        for _ in 0..4 {
            world.run_system_once(walk_paths).unwrap();
        }
        assert_eq!(world.get::<PathWalker>(walker).unwrap().next, 1);
        assert_eq!(world.get::<BotIntent>(walker).unwrap().look_at.map(|at| at.xz()), Some(Vec2::new(1.0, 0.0)));
        assert!(world.resource::<Messages<Damage>>().is_empty());
    }

    /// A map and a path across it, for a walker to be run along.
    struct Run {
        build: Box<dyn Fn() -> CollisionWorld>,
        graph: NavGraph,
        kills: Vec<TriggerVolume>,
        rules: MovementRules,
        course: Course,
    }

    struct Walked {
        /// Its feet each tick.
        feet: Vec<Vec3>,
        finished: bool,
    }

    impl Walked {
        fn lowest(&self) -> f32 {
            self.feet.iter().map(|feet| feet.y).fold(f32::INFINITY, f32::min)
        }

        fn highest(&self) -> f32 {
            self.feet.iter().map(|feet| feet.y).fold(f32::NEG_INFINITY, f32::max)
        }
    }

    impl Run {
        /// An 8 by 5 by 20 m room with `extra` in it, and a path drawn through `drawn`.
        fn in_a_room(extra: Volume, kills: Vec<TriggerVolume>, drawn: &[Vec3]) -> Run {
            let volumes = vec![Volume::air(Room::new(Vec3::ZERO, Vec3::new(8.0, 5.0, 20.0))), extra];
            let build = move || {
                let mut collision = CollisionWorld::default();
                let faces = collision.rebuild_volumes(&volumes);
                (collision, faces)
            };
            let (collision, faces) = build();
            let rules = MovementRules::default();
            let line = PathLine(vec![drape(drawn, faces.iter())]);
            let course = Course::lay(Some(&PathCurve(vec![drawn.to_vec()])), &line, Some(&collision));
            let graph = crate::game::nav::graph(&collision, &faces, &kills, &rules, &drawn[..1]);
            Run { build: Box::new(move || build().0), graph, kills, rules, course }
        }

        fn walk(&self, seconds: f32) -> Walked {
            self.walk_from(self.course.points()[0], seconds)
        }

        fn walk_from(&self, start: Vec3, seconds: f32) -> Walked {
            use crate::game::player::Inputs;
            use bevy::ecs::system::RunSystemOnce;
            let collision = (self.build)();
            let mut world = World::new();
            world.init_resource::<Messages<Damage>>();
            world.init_resource::<Time>();
            world.insert_resource(self.rules.clone());
            world.insert_resource(NavBake::holding(self.graph.clone()));
            world.insert_resource((self.build)());
            let points = self.course.points();
            let walker = world
                .spawn((
                    BotOf(Entity::PLACEHOLDER),
                    PathWalker::new(self.course.clone()),
                    PhysicsBody::at(body_center_from_feet(start)),
                    Stance::Standing,
                    Player { ground: Some(Vec3::Y), yaw: aim_at(points[0], points[1]).0, ..default() },
                    BotRoute::default(),
                    Damageable::with_health(125),
                    BotIntent::default(),
                    BotStride::default(),
                    Inputs::default(),
                ))
                .id();
            let mut walked = Walked { feet: Vec::new(), finished: false };
            for _ in 0..(seconds / TICK) as usize {
                world.resource_mut::<Time>().advance_by(std::time::Duration::from_secs_f32(TICK));
                world.run_system_once(walk_paths).unwrap();
                if !world.resource::<Messages<Damage>>().is_empty() {
                    walked.finished = true;
                    break;
                }
                world.run_system_once(steer_bots).unwrap();
                let input = world.get::<Inputs>(walker).unwrap().0.clone();
                let mut mover = Mover { player: world.get::<Player>(walker).unwrap().clone(), body: *world.get::<PhysicsBody>(walker).unwrap(), stance: *world.get::<Stance>(walker).unwrap() };
                step(&mut mover, Vec3::ZERO, &input, &Condition::default(), None, &collision, &self.rules, 1.0, TICK);
                let feet = feet_of(&mover.body, mover.stance);
                walked.feet.push(feet);
                let killed = self.kills.iter().any(|kill| kill.overlaps(mover.body.current, mover.stance.half_extents()));
                world.entity_mut(walker).insert((mover.player, mover.body, mover.stance));
                if killed {
                    break;
                }
            }
            walked
        }
    }

    const START: Vec3 = Vec3::new(4.0, 0.0, 1.0);
    const END: Vec3 = Vec3::new(4.0, 0.0, 18.0);

    /// Breaks if a walker goes down a hole its path was drawn across, whether or not the hole has a
    /// floor to stand on or kills, or there is a way round.
    #[test]
    fn a_walker_jumps_every_hole_its_path_is_drawn_across() {
        for (x, shape) in [((3.0, 5.0), "with floor beside it"), ((0.0, 8.0), "wall to wall")] {
            for across in [1.0, 2.0, 3.0, 4.0] {
                for depth in [1.0, 2.0, 6.0] {
                    for kill in [false, true] {
                        let (low, high) = (Vec3::new(x.0, -depth, 8.0), Vec3::new(x.1, 0.0, 8.0 + across));
                        let kills = if kill { vec![TriggerVolume { min: low, max: high.with_y(0.5 - depth), effect: TriggerEffect::Kill }] } else { vec![] };
                        let walked = Run::in_a_room(Volume::air(Room::new(low, high)), kills, &[START, END]).walk(6.0);
                        let label = format!("{across} m across, {depth} m deep, {shape}, kill {kill}");
                        assert!(walked.finished, "{label}: ended at {:?}", walked.feet.last());
                        assert!(walked.lowest() > -0.2, "{label}: went down to {}", walked.lowest());
                        assert!(walked.highest() > 0.5, "{label}: never jumped");
                    }
                }
            }
        }
    }

    /// Breaks if a path with a point down in a hole is jumped over rather than followed down.
    #[test]
    fn a_path_drawn_down_into_a_hole_is_followed_down() {
        let hole = Volume::air(Room::new(Vec3::new(3.0, -2.0, 8.0), Vec3::new(5.0, 0.0, 12.0)));
        let drawn = [START, Vec3::new(4.0, 0.0, 7.9), Vec3::new(4.0, -2.0, 8.2), Vec3::new(4.0, -2.0, 11.0)];
        let walked = Run::in_a_room(hole, vec![], &drawn).walk(6.0);
        assert!(walked.finished && walked.lowest() < -1.9, "lowest {} of {:?}", walked.lowest(), walked.feet.last());
    }

    /// Breaks if a walker goes round, or stops at, a block a jump gets onto, whether its path was
    /// drawn over the top or through the block.
    #[test]
    fn a_walker_jumps_onto_every_block_a_player_could() {
        for (x, shape) in [((3.0, 5.0), "with floor beside it"), ((0.0, 8.0), "wall to wall")] {
            for height in [0.6, 0.8, 1.0, 1.2, 1.4] {
                for deep in [0.5, 3.0] {
                    for over in [false, true] {
                        let block = Volume::solid(Room::new(Vec3::new(x.0, 0.0, 8.0), Vec3::new(x.1, height, 8.0 + deep)));
                        let top = [START, Vec3::new(4.0, 0.0, 7.8), Vec3::new(4.0, height, 8.1), Vec3::new(4.0, height, 7.9 + deep), Vec3::new(4.0, 0.0, 8.2 + deep), END];
                        let walked = Run::in_a_room(block, vec![], if over { &top } else { &[START, END] }).walk(6.0);
                        let label = format!("{height} m high, {deep} m deep, {shape}, drawn over it {over}");
                        assert!(walked.finished, "{label}: ended at {:?}", walked.feet.last());
                        assert!(walked.highest() >= height, "{label}: went round it");
                    }
                }
            }
        }
    }

    /// Breaks if a walker stands at a block too tall to jump rather than going round it.
    #[test]
    fn a_walker_goes_round_a_block_too_tall_to_jump() {
        let block = Volume::solid(Room::new(Vec3::new(3.0, 0.0, 8.0), Vec3::new(5.0, 3.0, 11.0)));
        let walked = Run::in_a_room(block, vec![], &[START, END]).walk(8.0);
        assert!(walked.finished, "ended at {:?}", walked.feet.last());
    }

    /// Breaks if a walker knocked back from a hole runs straight across rather than to its edge.
    #[test]
    fn a_walker_away_from_a_hole_goes_back_to_its_edge() {
        use bevy::ecs::system::RunSystemOnce;
        let run = Run::in_a_room(Volume::air(Room::new(Vec3::new(3.0, -6.0, 8.0), Vec3::new(5.0, 0.0, 10.0))), vec![], &[START, END]);
        let (to, _) = run.course.leaps[0];
        let edge = run.course.points()[to - 1];
        let mut world = World::new();
        world.init_resource::<Messages<Damage>>();
        world.init_resource::<MovementRules>();
        world.insert_resource(NavBake::holding(run.graph.clone()));
        world.insert_resource((run.build)());
        let walker = world
            .spawn((
                PathWalker { next: to, ..PathWalker::new(run.course.clone()) },
                PhysicsBody::at(body_center_from_feet(Vec3::new(1.0, 0.0, 4.0))),
                Stance::Standing,
                Player { ground: Some(Vec3::Y), ..default() },
                BotRoute::default(),
                Damageable::with_health(125),
                BotIntent::default(),
            ))
            .id();
        world.run_system_once(walk_paths).unwrap();
        let intent = world.get::<BotIntent>(walker).unwrap();
        assert_eq!(intent.goal, Some(Goal::Place(edge)), "{intent:?}");
        assert!(!intent.jump);
    }

    /// Breaks if a walker does not get to the end of the demo map's path, or goes down a pit it
    /// crosses: its ramps, blocks and gaps are laid out to try walkers.
    #[test]
    fn a_walker_finishes_the_demo_maps_path() {
        use crate::editor::path::EditorPath;
        let loaded = crate::editor::save::load(std::path::Path::new(crate::common::file_menu::DEMO_SCENE.path)).unwrap();
        let mut timeline = loaded.timeline;
        timeline.resolve_all();
        let objects: Vec<_> = timeline.active_features().map(|(_, feature)| feature.object()).collect();
        let volumes: Vec<_> = objects.iter().flat_map(|object| object.volumes()).collect();
        let stairs: Vec<_> = objects.iter().filter_map(|object| object.stairs()).collect();
        let inside = |object: &dyn FeatureTrait| serde_json::to_value(object).unwrap().as_object().unwrap().values().next().unwrap().clone();
        let mut kills = Vec::new();
        for object in objects.iter().filter(|object| object.type_key() == "trigger") {
            let effect: TriggerEffect = serde_json::from_value(inside(*object)["effect"].clone()).unwrap();
            let (min, max) = object.drag_handle_bounds().unwrap();
            if effect == TriggerEffect::Kill {
                kills.push(TriggerVolume { min, max, effect });
            }
        }
        assert!(!kills.is_empty(), "the demo map has no pit");
        let path = objects.iter().find(|object| object.type_key() == "path").expect("the demo map has no path");
        let mut path: EditorPath = serde_json::from_value(inside(*path)).unwrap();
        path.resolve_references(&default());
        let spawns: Vec<Vec3> = objects.iter().filter(|object| object.type_key() == "spawn_point").map(|object| object.get_point("").unwrap()).collect();

        // One stands on the path. A box about the size of the barrel's own colliders.
        let half = Vec3::new(0.42, 0.49, 0.42);
        let barrels: Vec<PropShape> = objects
            .iter()
            .filter(|object| object.type_key() == "prop" && inside(**object)["model"] == "barrel")
            .map(|object| PropShape::turned_box(object.get_point("").unwrap() + Vec3::Y * half.y, half, Quat::IDENTITY))
            .collect();
        assert!(!barrels.is_empty());

        let build = move || {
            let mut collision = CollisionWorld::default();
            let faces = collision.rebuild_map(&volumes, &stairs);
            collision.props = barrels.clone();
            collision.shots = barrels.clone();
            (collision, faces)
        };
        let (collision, faces) = build();
        let curve = PathCurve(path.curve().to_vec());
        let line = PathLine(curve.0.iter().map(|run| drape(run, faces.iter())).collect());
        let course = Course::lay(Some(&curve), &line, Some(&collision));
        let graph = crate::game::nav::graph(&collision, &faces, &kills, &loaded.metadata.movement, &spawns);
        let run = Run { build: Box::new(move || build().0), graph, kills, rules: loaded.metadata.movement, course };
        // Started a little apart, since every jump hangs on where the one before landed.
        for (x, z) in [(0.0, 0.0), (0.07, 0.03), (-0.05, 0.08), (0.2, 0.1), (-0.2, -0.1), (0.13, -0.22), (-0.11, 0.17), (0.02, 0.29), (0.31, -0.05), (-0.29, 0.21)] {
            let start = run.course.points()[0] + Vec3::new(x, 0.0, z);
            let walked = run.walk_from(start, 20.0);
            assert!(walked.finished, "from {start}: ended at {:?}", walked.feet.last());
            assert!(walked.lowest() > -2.2, "from {start}: fell to {}", walked.lowest());
        }
    }

    /// Breaks if a walker on a map with an empty nav graph, as when bots are off, skips ahead to
    /// the first obstacle rather than following its path.
    #[test]
    fn an_empty_graph_is_no_graph() {
        let points = vec![Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.0, 0.0, 2.0), Vec3::new(0.0, 0.0, 4.0)];
        let mut walker = PathWalker::new(Course { points, leaps: vec![(3, Obstacle::Hole)] });
        let stance = Stance::Standing;
        let physics = PhysicsBody::at(body_center_from_feet(Vec3::ZERO));
        let player = Player { ground: Some(Vec3::Y), ..default() };
        let empty = NavGraph::reachable(Vec::new(), Vec::new(), &[]);
        march(&mut walker, Some(&empty), None, &physics, stance, &player, &BotRoute::default()).unwrap();
        assert_eq!(walker.next, 1);
    }

    /// Breaks if a walker passes a point on a level over its head.
    #[test]
    fn a_point_overhead_is_not_passed() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Messages<Damage>>();
        world.init_resource::<MovementRules>();
        let stance = Stance::Standing;
        let points = vec![Vec3::ZERO, Vec3::new(1.0, 3.0, 0.0), Vec3::new(2.0, 3.0, 0.0)];
        let walker = world
            .spawn((
                PathWalker::new(Course::of(points)),
                PhysicsBody::at(Vec3::new(1.5, stance.half_extents().y, 0.0)),
                stance,
                Player::default(),
                BotRoute::default(),
                Damageable::with_health(125),
                BotIntent::default(),
            ))
            .id();
        world.run_system_once(walk_paths).unwrap();
        assert_eq!(world.get::<PathWalker>(walker).unwrap().next, 1, "passed a point 3 m over its head");
    }

    /// Breaks if All skips a class or Shuffle sends one twice before every class has gone.
    #[test]
    fn all_goes_in_order_and_shuffle_sends_each_class_once_a_round() {
        let classes = Class::known();
        let mut all = Dispatched::default();
        let sent: Vec<Class> = (0..classes.len() * 2).filter_map(|_| all.next_class(ClassOrder::All)).collect();
        assert_eq!(sent[..classes.len()], classes[..]);
        assert_eq!(sent[classes.len()..], classes[..]);

        let mut shuffled = Dispatched::default();
        let mut first: Vec<Class> = (0..classes.len()).filter_map(|_| shuffled.next_class(ClassOrder::Shuffle)).collect();
        first.sort_by_key(|class| class.as_str());
        let mut expected = classes.clone();
        expected.sort_by_key(|class| class.as_str());
        assert_eq!(first, expected);
    }
}
