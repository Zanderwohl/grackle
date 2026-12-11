//! Bots a [`PathWalkers`](crate::editor::path_walkers::PathWalkers) feature sends down its path,
//! which run it at full speed and die at its end. A walker has no senses, so `think` and `fight`
//! skip it, and [`walk_paths`] is the only writer of its [`BotIntent`].
//!
//! The path is cut into points a meter apart and the walker is routed to each in turn, since a
//! straight line between a curve's nodes leaves the curve. See `documentation/paths.md`.

use bevy::prelude::*;
use rand::seq::SliceRandom;

use crate::common::app_mode::AppMode;
use crate::common::class::{Class, Stance};
use crate::common::damage::{Cause, Damage, DamageSource, Damageable, How, NextPlayerId};
use crate::common::game_rules::GameRules;
use crate::common::match_phase::live;
use crate::common::net::NetSystems;
use crate::common::player_color::lowest_free;
use crate::common::weapon::WeaponCatalog;
use crate::editor::editable::FeatureTimeline;
use crate::editor::path::PathLine;
use crate::editor::path_walkers::{ClassOrder, WalkerDispatch};
use crate::game::bot::{aim_at, feet_of, steer_bots, BotIntent, BotOf, BotRoute, BotStride, Goal};
use crate::game::collision::CollisionWorld;
use crate::game::player::{spawn_player, PhysicsBody, Player, Spawn, STEP_HEIGHT, WALKABLE};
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
/// Meters across and up a gap within which it is jumped. A sprinting jump carries about 4.9 m back
/// to its own height and rises 1.2 m.
const JUMP_ACROSS: f32 = 3.5;
const JUMP_UP: f32 = 0.6;
/// Meters ahead of its box where a walker looks for floor, to jump on the tick before it runs out:
/// about a tick at a sprint.
const EDGE_AHEAD: f32 = 0.15;

/// Holds a walker's [`Identity`], so it has a name and a standing. Despawned with its body.
#[derive(Component, Clone, Copy, Debug)]
pub struct PathWalkerSeat {
    /// The [`WalkerDispatch`] that sent it.
    pub dispatch: Entity,
}

#[derive(Component, Clone, Debug)]
pub struct PathWalker {
    points: Vec<Vec3>,
    /// Past the last point once it has been sent its end.
    next: usize,
    /// A point no route reached, walked to straight. Without it the goal would be set again and
    /// the same lost route replanned every other tick.
    straight_to: Option<usize>,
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
    pub fn new(points: Vec<Vec3>) -> Self {
        PathWalker { points, next: 1, straight_to: None }
    }

    pub fn is_done(&self) -> bool {
        self.next >= self.points.len()
    }

    pub fn points(&self) -> &[Vec3] {
        &self.points
    }

    /// Meters from `at` to the nearest of its points, across the floor, counting only points
    /// within `LEVEL_WITHIN` of its height.
    pub fn off_the_path(&self, at: Vec3) -> f32 {
        self.nearest(at, 0).map_or(f32::INFINITY, |(_, distance)| distance)
    }

    fn nearest(&self, at: Vec3, from: usize) -> Option<(usize, f32)> {
        self.points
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
    lines: Query<&PathLine>,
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
        let Some(line) = line else { continue };
        let points: Vec<Vec3> = line.0.iter().flat_map(|run| every_meter(run)).collect();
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
            PathWalker::new(points),
            Name::new("Path walker"),
        ));
    }
}

/// The near edge of a gap before `points[next]`: the last point before it with a nav cell, if the
/// points between have none and one is more than a step below both sides. Points with no cell
/// that do not drop away, as inside a wall, are walked round.
fn gap_from(graph: &crate::game::nav::NavGraph, points: &[Vec3], next: usize) -> Option<Vec3> {
    let before = &points[..next];
    let takeoff = before.iter().rposition(|point| graph.cell_at(*point).is_some())?;
    let floor = before[takeoff].y.min(points[next].y) - STEP_HEIGHT;
    before[takeoff + 1..].iter().any(|point| point.y < floor).then_some(before[takeoff])
}

/// What a walker on its path is after this tick: where to go, look and press, with every
/// field `fight` writes left at its default. `None` once it is past its last point.
pub fn march(walker: &mut PathWalker, graph: Option<&crate::game::nav::NavGraph>, world: Option<&CollisionWorld>, physics: &PhysicsBody, stance: Stance, player: &Player, route: &BotRoute) -> Option<BotIntent> {
    let feet = feet_of(physics, stance);
    // A route ends on the goal's cell, which may be farther than `REACHED` from the point. In
    // the air the cell under the feet may already be the goal's.
    while let Some(target) = walker.points.get(walker.next).copied() {
        let routed = player.on_ground() && route.planned_goal() == Some(Goal::Place(target)) && route.is_done() && !route.is_lost();
        let away = (feet - target).xz();
        let along = (target - walker.points[walker.next - 1]).xz();
        let level = (feet.y - target.y).abs() <= LEVEL_WITHIN;
        let passed = level && away.dot(along) >= 0.0 && away.length() <= PASSED_WITHIN;
        if !(level && away.length() <= REACHED) && !routed && !passed {
            break;
        }
        walker.next += 1;
    }
    if let Some(graph) = graph
        && let Some(standing) = (walker.next..walker.points.len()).find(|&index| graph.cell_at(walker.points[index]).is_some())
    {
        walker.next = standing;
    }
    let target = walker.points.get(walker.next).copied()?;
    if route.planned_goal() == Some(Goal::Place(target)) && route.is_lost() {
        walker.straight_to = Some(walker.next);
    }
    let on_the_graph = graph.is_some_and(|graph| graph.cell_at(feet).is_some());
    let takeoff = graph.and_then(|graph| gap_from(graph, &walker.points, walker.next));
    let jumpable = takeoff.filter(|from| (target - *from).xz().length() <= JUMP_ACROSS && target.y - from.y <= JUMP_UP);
    // Knocked away from the edge, it is routed back to it rather than sent straight across.
    let at_the_edge = jumpable.is_some_and(|from| !player.on_ground() || ((feet - from).xz().length() <= PASSED_WITHIN && (feet.y - from.y).abs() <= STEP_HEIGHT));
    Some(if let Some(from) = jumpable.filter(|_| !at_the_edge) {
        if on_the_graph && !(route.planned_goal() == Some(Goal::Place(from)) && route.is_lost()) {
            BotIntent { goal: Some(Goal::Place(from)), sprint: true, rush: true, ..default() }
        } else {
            BotIntent { look_at: Some(from + Vec3::Y * player.eye), advance: 1.0, sprint: true, rush: true, ..default() }
        }
    } else if jumpable.is_some() {
        let ahead = (target - feet).xz().normalize_or_zero() * EDGE_AHEAD;
        let edge = world.is_some_and(|world| world.ground(physics.current + Vec3::new(ahead.x, 0.0, ahead.y), stance.half_extents(), STEP_HEIGHT, WALKABLE).is_none());
        BotIntent { look_at: Some(target + Vec3::Y * player.eye), advance: 1.0, sprint: true, rush: true, jump: edge && player.on_ground(), ..default() }
    } else if on_the_graph && walker.straight_to != Some(walker.next) {
        BotIntent { goal: Some(Goal::Place(target)), sprint: true, rush: true, ..default() }
    } else {
        BotIntent { look_at: Some(target + Vec3::Y * player.eye), advance: 1.0, sprint: true, rush: true, ..default() }
    })
}

pub fn end_of_the_path(body: Entity, physics: &PhysicsBody) -> Damage {
    Damage { target: body, source: DamageSource::World, amount: END_DAMAGE, point: physics.current, from: None, kill_shove: None, cause: Cause::of(None, How::Other) }
}

#[allow(clippy::type_complexity)]
fn walk_paths(
    nav: Option<Res<NavBake>>,
    world: Option<Res<CollisionWorld>>,
    mut walkers: Query<(Entity, &mut PathWalker, &PhysicsBody, &Stance, &Player, &BotRoute, &Damageable, &mut BotIntent), Without<crate::game::creep::Creep>>,
    mut damage: MessageWriter<Damage>,
) {
    for (body, mut walker, physics, stance, player, route, health, mut intent) in &mut walkers {
        // Mid-leap there is no cell underfoot, and any new intent would replan and cut it off.
        if !health.is_alive() || walker.is_done() || route.is_leaping() {
            continue;
        }
        let Some(wanted) = march(&mut walker, nav.as_deref().map(NavBake::graph), world.as_deref(), physics, *stance, player, route) else {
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
        let stance = Stance::Standing;
        let body_at = |feet: Vec3| PhysicsBody::at(feet + Vec3::Y * stance.half_extents().y);
        let points = vec![Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0)];
        let walker = world
            .spawn((PathWalker { points, next: 1, straight_to: None }, body_at(Vec3::ZERO), stance, Player::default(), BotRoute::default(), Damageable::with_health(125), BotIntent::default()))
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
        world.insert_resource(NavBake::holding(crate::game::nav::NavGraph::default()));
        let stance = Stance::Standing;
        let points = vec![Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0)];
        let mut lost = BotRoute::default();
        crate::game::bot::plan_for_test(&mut lost, &crate::game::nav::NavGraph::default(), Vec3::ZERO, Goal::Place(points[1]));
        let walker = world
            .spawn((
                PathWalker { points, next: 1, straight_to: None },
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

    /// Breaks if a walker whose path crosses a pit falls in: the points draped onto the pit's floor
    /// have no cell under them, and the way round is near enough that the bake keeps no leap across.
    #[test]
    fn a_walker_gets_over_a_pit_its_path_crosses() {
        use crate::common::trigger::{TriggerEffect, TriggerVolume};
        use crate::common::world_surface::Volume;
        use crate::game::player::{step, Inputs, Mover};
        use crate::tool::room::Room;
        use bevy::ecs::system::RunSystemOnce;
        use std::time::Duration;

        let volumes = [Volume::air(Room::new(Vec3::ZERO, Vec3::new(4.0, 4.0, 16.0))), Volume::air(Room::new(Vec3::new(1.0, -6.0, 6.0), Vec3::new(3.0, 0.0, 8.0)))];
        let pit = TriggerVolume { min: Vec3::new(1.0, -6.0, 6.0), max: Vec3::new(3.0, -5.0, 8.0), effect: TriggerEffect::Kill };
        let rules = crate::common::movement_rules::MovementRules::default();
        let build = || {
            let mut collision = CollisionWorld::default();
            let faces = collision.rebuild_volumes(&volumes);
            (collision, faces)
        };
        let (collision, faces) = build();
        let start = Vec3::new(2.0, 0.0, 1.0);
        let graph = crate::game::nav::graph(&collision, &faces, &[pit], &rules, &[start]);
        let points = every_meter(&crate::editor::path::drape(&[start, Vec3::new(2.0, 0.0, 14.0)], faces.iter()));
        assert!(points.iter().any(|point| point.y < -5.0), "no point is draped onto the pit's floor: {points:?}");

        let mut world = World::new();
        world.init_resource::<Messages<Damage>>();
        world.init_resource::<Time>();
        world.insert_resource(NavBake::holding(graph));
        world.insert_resource(build().0);
        let stance = Stance::Standing;
        let walker = world
            .spawn((
                BotOf(Entity::PLACEHOLDER),
                PathWalker { points: points.clone(), next: 1, straight_to: None },
                PhysicsBody::at(crate::common::class::body_center_from_feet(start)),
                stance,
                Player { ground: Some(Vec3::Y), yaw: aim_at(points[0], points[1]).0, ..default() },
                BotRoute::default(),
                Damageable::with_health(125),
                BotIntent::default(),
                BotStride::default(),
                Inputs::default(),
            ))
            .id();
        let dt = crate::game::nav::TICK;
        for _ in 0..(10.0 / dt) as usize {
            world.resource_mut::<Time>().advance_by(Duration::from_secs_f32(dt));
            world.run_system_once(steer_bots).unwrap();
            let input = world.get::<Inputs>(walker).unwrap().0.clone();
            let mut mover = Mover { player: world.get::<Player>(walker).unwrap().clone(), body: *world.get::<PhysicsBody>(walker).unwrap(), stance: *world.get::<Stance>(walker).unwrap() };
            step(&mut mover, Vec3::ZERO, &input, &crate::game::condition::Condition::default(), None, &collision, &rules, 1.0, dt);
            *world.get_mut::<Player>(walker).unwrap() = mover.player.clone();
            *world.get_mut::<PhysicsBody>(walker).unwrap() = mover.body;
            *world.get_mut::<Stance>(walker).unwrap() = mover.stance;
            let feet = feet_of(&mover.body, mover.stance);
            assert!(feet.y > -1.0, "the walker fell into the pit at {feet}");
            world.run_system_once(walk_paths).unwrap();
            if !world.resource::<Messages<Damage>>().is_empty() {
                assert!(feet.z > 8.0, "the walker was sent its end at {feet}");
                return;
            }
        }
        panic!("the walker never reached its end; it is at {}", feet_of(world.get::<PhysicsBody>(walker).unwrap(), *world.get::<Stance>(walker).unwrap()));
    }

    /// Breaks if points with no cell that do not drop away, as in a wall, count as a gap to
    /// jump, or a pit's do not.
    #[test]
    fn only_points_that_drop_away_are_a_gap() {
        use crate::common::world_surface::Volume;
        use crate::tool::room::Room;
        let mut collision = CollisionWorld::default();
        let faces = collision.rebuild_volumes(&[Volume::air(Room::new(Vec3::ZERO, Vec3::new(4.0, 4.0, 16.0)))]);
        let graph = crate::game::nav::graph(&collision, &faces, &[], &crate::common::movement_rules::MovementRules::default(), &[Vec3::new(2.0, 0.0, 1.0)]);
        let across = |middle: Vec3| vec![Vec3::new(2.0, 0.0, 5.0), middle, Vec3::new(2.0, 0.0, 7.0)];
        assert!(graph.cell_at(Vec3::new(-1.0, 0.0, 6.0)).is_none(), "the point in the wall has a cell");
        assert_eq!(gap_from(&graph, &across(Vec3::new(-1.0, 0.0, 6.0)), 2), None, "a point in a wall is a gap");
        assert_eq!(gap_from(&graph, &across(Vec3::new(2.0, -6.0, 6.0)), 2), Some(Vec3::new(2.0, 0.0, 5.0)), "a point down a pit is no gap");
    }

    /// Breaks if a walker far from a gap's edge runs straight at the far side rather than going
    /// back to the edge.
    #[test]
    fn a_walker_away_from_a_gap_goes_back_to_its_edge() {
        use crate::common::world_surface::Volume;
        use crate::tool::room::Room;
        use bevy::ecs::system::RunSystemOnce;
        let mut collision = CollisionWorld::default();
        let faces = collision.rebuild_volumes(&[Volume::air(Room::new(Vec3::ZERO, Vec3::new(4.0, 4.0, 16.0)))]);
        let graph = crate::game::nav::graph(&collision, &faces, &[], &crate::common::movement_rules::MovementRules::default(), &[Vec3::new(2.0, 0.0, 1.0)]);
        let takeoff = Vec3::new(2.0, 0.0, 5.0);
        let points = vec![Vec3::new(2.0, 0.0, 4.0), takeoff, Vec3::new(2.0, -6.0, 6.0), Vec3::new(2.0, 0.0, 7.0)];
        let mut world = World::new();
        world.init_resource::<Messages<Damage>>();
        world.insert_resource(NavBake::holding(graph));
        world.insert_resource(collision);
        let stance = Stance::Standing;
        let walker = world
            .spawn((
                PathWalker { points, next: 3, straight_to: None },
                PhysicsBody::at(crate::common::class::body_center_from_feet(Vec3::new(2.0, 0.0, 1.0))),
                stance,
                Player { ground: Some(Vec3::Y), ..default() },
                BotRoute::default(),
                Damageable::with_health(125),
                BotIntent::default(),
            ))
            .id();
        world.run_system_once(walk_paths).unwrap();
        let intent = world.get::<BotIntent>(walker).unwrap();
        assert_eq!(intent.goal, Some(Goal::Place(takeoff)), "{intent:?}");
        assert!(!intent.jump);
    }

    /// Breaks if a walker passes a point on a level over its head.
    #[test]
    fn a_point_overhead_is_not_passed() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Messages<Damage>>();
        let stance = Stance::Standing;
        let points = vec![Vec3::ZERO, Vec3::new(1.0, 3.0, 0.0), Vec3::new(2.0, 3.0, 0.0)];
        let walker = world
            .spawn((
                PathWalker { points, next: 1, straight_to: None },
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
