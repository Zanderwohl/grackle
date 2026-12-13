//! Bots a [`Creeps`](crate::editor::creeps::Creeps) feature sends down its path. `think` skips
//! them, having no `BotThought`; `fight` aims and shoots, and [`drive_creeps`] writes the goal.
//! See `documentation/paths.md`.

use bevy::prelude::*;

use crate::common::app_mode::AppMode;
use crate::common::class::Stance;
use crate::common::damage::{Damage, Damageable, NextPlayerId, PlayerId};
use crate::common::game_rules::GameRules;
use crate::common::match_phase::live;
use crate::common::movement_rules::MovementRules;
use crate::common::net::NetSystems;
use crate::common::player_color::lowest_free;
use crate::common::round_settings::RoundSettings;
use crate::common::team::Team;
use crate::common::weapon::{Equipped, WeaponCatalog};
use crate::editor::creeps::CreepDispatch;
use crate::editor::editable::FeatureTimeline;
use crate::editor::path::{PathCurve, PathLine};
use crate::game::bot::{aim_at, feet_of, steer_bots, BotIntent, BotOf, BotRoute, BotStride, Goal};
use crate::game::bot_fight::BotAim;
use crate::game::bot_sense::{BotMind, BotSenses};
use crate::game::collision::CollisionWorld;
use crate::game::path_walker::{end_of_the_path, march, Course, Dispatched, Ground, PathWalker};
use crate::game::player::{spawn_player, PhysicsBody, Player, Spawn};
use crate::game::respawn::{HueStart, Identity, OurIdentity, Seat};
use crate::game::world_prop::NoPickups;
use crate::tool::nav_bake::NavBake;

/// Meters across the floor a creep keeps from each comrade.
pub const SEPARATION: f32 = 1.0;
/// Meters up or down within which a comrade counts as beside it, so a creep on a bridge does not
/// push one under it.
const SEPARATION_LEVEL: f32 = 1.5;
/// How hard the push is at no distance, before it is clamped to the legs' full speed.
const SEPARATION_PUSH: f32 = 1.5;
/// Meters.
const GROUP_SPACING: f32 = 1.2;
const GROUP_ROW: usize = 3;
/// Meters past the detour limit a creep may be carried while chasing before it turns back: a
/// route to a place inside the limit can bulge out of it.
const DETOUR_SLACK: f32 = 2.0;
/// Seconds a creep leaves alone an enemy it could find no route to, unless it sees them.
const GIVE_UP_SECONDS: f32 = 5.0;

/// Holds a creep's [`Identity`], so it has a name and a standing. Despawned with its body.
#[derive(Component, Clone, Copy, Debug)]
pub struct CreepSeat {
    pub dispatch: Entity,
}

#[derive(Component, Clone, Copy, Debug)]
pub struct Creep {
    /// `None` is neutral, as on [`CreepDispatch::team`].
    pub team: Option<Team>,
    /// Meters.
    pub detour: f32,
    /// Off the path after an enemy, last tick.
    pub detouring: bool,
    /// An enemy no route reached, and until when it is left alone while out of sight.
    pub gave_up_on: Option<(PlayerId, f32)>,
}

impl Creep {
    /// Only two neutral creeps; teams are left to the damage rule.
    pub fn comrades(a: Option<&Creep>, b: Option<&Creep>) -> bool {
        matches!((a, b), (Some(a), Some(b)) if a.team.is_none() && b.team.is_none())
    }
}

/// Where a group's `index`th creep stands: rows of [`GROUP_ROW`] across the path, the first in
/// the middle, each row further back from `start` against `ahead`.
fn group_place(start: Vec3, ahead: Vec3, index: usize) -> Vec3 {
    let forward = Vec3::new(ahead.x - start.x, 0.0, ahead.z - start.z).normalize_or(Vec3::NEG_Z);
    let across = Vec3::new(-forward.z, 0.0, forward.x);
    let column = match index % GROUP_ROW {
        0 => 0.0,
        1 => 1.0,
        _ => -1.0,
    };
    let row = (index / GROUP_ROW) as f32;
    start + across * column * GROUP_SPACING - forward * row * GROUP_SPACING
}

#[allow(clippy::type_complexity)]
fn dispatch_creeps(
    mut commands: Commands,
    time: Res<Time>,
    features: Res<FeatureTimeline>,
    lines: Query<(&PathLine, Option<&PathCurve>, Option<&crate::editor::path::PathLay>)>,
    mut dispatches: Query<(Entity, &CreepDispatch, Option<&mut Dispatched>)>,
    seats: Query<&CreepSeat>,
    identities: Query<&Identity>,
    world: Option<Res<CollisionWorld>>,
    (mut ids, hue_start, rules, catalog, us, round): (ResMut<NextPlayerId>, Option<Res<HueStart>>, Res<GameRules>, Res<WeaponCatalog>, Option<Res<OurIdentity>>, Option<Res<RoundSettings>>),
) {
    let mut hues: Vec<usize> = identities.iter().chain(us.as_deref().map(|us| &us.0)).map(|who| who.color).collect();
    for (dispatch, settings, state) in &mut dispatches {
        let Some(mut state) = state else {
            commands.entity(dispatch).insert(Dispatched::default());
            continue;
        };
        state.until_next -= time.delta_secs();
        let alive = seats.iter().filter(|seat| seat.dispatch == dispatch).count();
        let room = (settings.most as usize).saturating_sub(alive);
        if state.until_next > 0.0 || room == 0 {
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
        state.until_next = settings.interval;
        let start = hue_start.as_deref().copied().unwrap_or(HueStart(0.0));
        let skill = round.as_deref().map(|round| round.bot_skill).unwrap_or_default();
        let yaw = aim_at(points[0], points[1]).0;
        for index in 0..(settings.group as usize).min(room) {
            let Some(class) = state.next_class(settings.order) else { break };
            let wanted = group_place(points[0], points[1], index);
            let fits = |feet: Vec3| world.as_deref().is_none_or(|world| world.fits(crate::common::class::body_center_from_feet(feet), Stance::Standing.half_extents()));
            let feet = if fits(wanted) { wanted } else { points[0] };

            let color = lowest_free(hues.iter().copied());
            hues.push(color);
            let who = Identity { id: ids.allocate(), seat: Seat::Playing(settings.team), color, class: Some(class) };
            let seat = commands.spawn((CreepSeat { dispatch }, who, Name::new("Creep seat"))).id();
            let spawn = Spawn { feet, yaw, side: None };
            let body = spawn_player(&mut commands, spawn, &who, who.color(&start), class, &rules.0, &catalog, default());
            // Only the table's weapon, never the class's loadout: an empty table sends it unarmed.
            let chosen = settings.weapon_for(rand::random()).filter(|weapon| catalog.get(*weapon).is_some());
            commands.entity(body).insert(catalog.carrying(chosen));
            commands.entity(body).insert((
                BotOf(seat),
                BotIntent::default(),
                BotRoute::default(),
                BotStride::default(),
                BotMind::temperament(skill),
                BotSenses::default(),
                BotAim::default(),
                PathWalker::new(course.clone()),
                Creep { team: settings.team, detour: settings.detour, detouring: false, gave_up_on: None },
                NoPickups,
                Name::new("Creep"),
            ));
        }
    }
}

/// The push away from every comrade within [`SEPARATION`], across the floor in world axes,
/// clamped to length 1. `tiebreak` is the angle to push at from a comrade on the same spot.
pub fn separation(feet: Vec3, comrades: impl IntoIterator<Item = Vec3>, tiebreak: f32) -> Vec2 {
    let mut push = Vec2::ZERO;
    for other in comrades {
        if (other.y - feet.y).abs() > SEPARATION_LEVEL {
            continue;
        }
        let away = (feet - other).xz();
        let distance = away.length();
        if distance >= SEPARATION {
            continue;
        }
        let direction = if distance > 1e-3 { away / distance } else { Vec2::from_angle(tiebreak) };
        push += direction * (1.0 - distance / SEPARATION) * SEPARATION_PUSH;
    }
    push.clamp_length_max(1.0)
}

/// Writes over `fight`'s intent only the goal and legs, and the look while marching off the nav
/// graph, where the look is what steers.
#[allow(clippy::type_complexity)]
fn drive_creeps(
    time: Res<Time>,
    nav: Option<Res<NavBake>>,
    world: Option<Res<CollisionWorld>>,
    rules: Res<MovementRules>,
    mut creeps: Query<(Entity, &mut Creep, &mut PathWalker, &PhysicsBody, &Stance, &Player, &BotRoute, &Damageable, &BotSenses, &BotMind, &mut BotIntent, Option<&Equipped>)>,
    mut damage: MessageWriter<Damage>,
) {
    let now = time.elapsed_secs();
    let graph = nav.as_deref().map(NavBake::graph);
    let ground = world.as_deref().map(|world| Ground { world, rules: &rules });
    let standing: Vec<(Entity, Option<Team>, Vec3)> = creeps
        .iter()
        .filter(|(.., health, _, _, _, _)| health.is_alive())
        .map(|(entity, creep, _, physics, stance, ..)| (entity, creep.team, feet_of(physics, *stance)))
        .collect();
    for (body, mut creep, mut walker, physics, stance, player, route, health, senses, mind, mut intent, equipped) in &mut creeps {
        if !health.is_alive() || walker.is_done() {
            continue;
        }
        let feet = feet_of(physics, *stance);
        let tiebreak = body.to_bits() as u32 as f32 * 2.399;
        let nudge = separation(feet, standing.iter().filter(|(other, team, _)| *other != body && *team == creep.team).map(|(_, _, at)| *at), tiebreak);
        // Mid-leap there is no cell underfoot, and a new goal would replan and cut it off.
        if route.is_leaping() {
            continue;
        }
        // Only the chase sets a place goal while detouring, so a lost route is the chase's.
        if creep.detouring
            && route.is_lost()
            && matches!(route.planned_goal(), Some(Goal::Place(_)))
            && let Some(aim) = aim_target(senses, now, mind, intent.goal)
        {
            creep.gave_up_on = Some((aim, now + GIVE_UP_SECONDS));
        }
        let given_up = creep.gave_up_on.filter(|(_, until)| *until > now).map(|(who, _)| who);
        let armed = equipped.is_some_and(|equipped| !equipped.carried().is_empty());
        let within_reach = walker.off_the_path(feet) <= creep.detour + DETOUR_SLACK;
        let quarry = senses
            .noticed(now, mind)
            .filter(|known| known.in_sight || Some(known.who) != given_up)
            .map(|known| (known, enemy_feet(known.at)))
            .filter(|(_, at)| walker.off_the_path(*at) <= creep.detour)
            .min_by(|a, b| feet.distance_squared(a.1).total_cmp(&feet.distance_squared(b.1)))
            .filter(|_| armed && within_reach);
        let mut wanted = intent.clone();
        wanted.nudge = nudge;
        wanted.crouch = false;
        if let Some((known, at)) = quarry {
            creep.detouring = true;
            wanted.crowd = senses.noticed(now, mind).map(|known| enemy_feet(known.at)).collect();
            // In sight, `fight` walks in or backs off to its standoff, which needs no route; with
            // no standoff for what it holds, it is routed to the enemy instead.
            let fight_closes_in = known.in_sight && intent.standoff.is_some();
            wanted.goal = (!fight_closes_in).then_some(Goal::Place(at));
            wanted.sprint = !known.in_sight;
            wanted.rush = false;
            wanted.jump = false;
        } else {
            wanted.crowd = Vec::new();
            if creep.detouring {
                creep.detouring = false;
                walker.rejoin(feet);
            }
            let Some(path) = march(&mut walker, graph, ground, physics, *stance, player, route) else {
                damage.write(end_of_the_path(body, physics));
                continue;
            };
            wanted.goal = path.goal;
            wanted.sprint = path.sprint;
            wanted.rush = path.rush;
            wanted.jump = path.jump;
            wanted.crouch = path.crouch;
            if walker.is_jumping() {
                wanted.nudge = Vec2::ZERO;
            }
            wanted.hold = false;
            if path.look_at.is_some() {
                wanted.look_at = path.look_at;
                wanted.advance = path.advance;
                wanted.strafe = 0.0;
            }
        }
        if *intent != wanted {
            *intent = wanted;
        }
    }
}

/// Where an enemy noticed at `at`, its center when seen, has its feet.
fn enemy_feet(at: Vec3) -> Vec3 {
    at - Vec3::Y * Stance::Standing.half_extents().y
}

/// The noticed enemy whose feet are nearest the chase's `goal`.
fn aim_target(senses: &BotSenses, now: f32, mind: &BotMind, goal: Option<Goal>) -> Option<PlayerId> {
    let Some(Goal::Place(place)) = goal else { return None };
    senses
        .noticed(now, mind)
        .min_by_key(|known| bevy::math::FloatOrd(enemy_feet(known.at).distance_squared(place)))
        .map(|known| known.who)
}

/// Also once its dispatch is gone.
fn retire_creeps(mut commands: Commands, seats: Query<(Entity, &CreepSeat)>, bodies: Query<&BotOf>, dispatches: Query<(), With<CreepDispatch>>) {
    for (seat, of) in &seats {
        if !dispatches.contains(of.dispatch) || !bodies.iter().any(|body| body.0 == seat) {
            commands.entity(seat).despawn();
        }
    }
}

fn clear_creeps(mut commands: Commands, seats: Query<Entity, With<CreepSeat>>, dispatched: Query<Entity, (With<Dispatched>, With<CreepDispatch>)>) {
    for seat in &seats {
        commands.entity(seat).despawn();
    }
    for dispatch in &dispatched {
        commands.entity(dispatch).remove::<Dispatched>();
    }
}

pub struct CreepPlugin;

impl Plugin for CreepPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        app.init_resource::<NextPlayerId>()
            .add_systems(Update, (dispatch_creeps.run_if(live), retire_creeps).in_set(NetSystems::Authority).run_if(in_state(AppMode::Play)))
            .add_systems(FixedPreUpdate, drive_creeps.before(steer_bots).in_set(NetSystems::Authority).run_if(in_state(AppMode::Play)))
            .add_systems(OnEnter(AppMode::Play), clear_creeps)
            .add_systems(OnExit(AppMode::Play), clear_creeps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::weapon::WeaponId;
    use crate::game::bot_sense::{Known, Sense};
    use bevy::ecs::system::RunSystemOnce;

    /// Breaks if comrades closer than [`SEPARATION`] are not pushed apart, or ones farther off or
    /// on another level are.
    #[test]
    fn comrades_inside_a_meter_are_pushed_apart() {
        let feet = Vec3::ZERO;
        let push = separation(feet, [Vec3::new(0.5, 0.0, 0.0)], 0.0);
        assert!(push.x < -0.5 && push.y.abs() < 1e-5, "{push}");
        assert_eq!(separation(feet, [Vec3::new(1.5, 0.0, 0.0)], 0.0), Vec2::ZERO);
        assert_eq!(separation(feet, [Vec3::new(0.2, 3.0, 0.0)], 0.0), Vec2::ZERO, "a comrade on the level above pushed it");
        let stacked = separation(feet, [feet], 1.0);
        assert!((stacked.length() - 1.0).abs() < 1e-5, "one on the same spot gave {stacked}");
        let crowded = separation(feet, [Vec3::new(0.1, 0.0, 0.0), Vec3::new(0.0, 0.0, 0.1)], 0.0);
        assert!(crowded.length() <= 1.0 + 1e-5);
    }

    /// Breaks if a group's places are not at least [`SEPARATION`] apart, or any stands ahead of
    /// the start.
    #[test]
    fn a_group_is_stood_up_apart_and_behind_the_start() {
        let start = Vec3::new(2.0, 0.0, 2.0);
        let ahead = Vec3::new(2.0, 0.0, 1.0);
        let places: Vec<Vec3> = (0..10).map(|index| group_place(start, ahead, index)).collect();
        assert_eq!(places[0], start);
        for (a, first) in places.iter().enumerate() {
            assert!((first - start).dot(ahead - start) <= 1e-5, "{first} is ahead of the start");
            for second in &places[a + 1..] {
                assert!(first.distance(*second) >= SEPARATION, "{first} and {second}");
            }
        }
    }

    /// Breaks if only two neutral creeps count as comrades.
    #[test]
    fn only_neutral_creeps_leave_each_other_alone() {
        let neutral = Creep { team: None, detour: 8.0, detouring: false, gave_up_on: None };
        let red = Creep { team: Some(Team::Red), ..neutral };
        assert!(Creep::comrades(Some(&neutral), Some(&neutral)));
        assert!(!Creep::comrades(Some(&neutral), Some(&red)));
        assert!(!Creep::comrades(Some(&neutral), None));
    }

    fn creep_world(enemy_at: Vec3, seen: bool) -> (World, Entity) {
        let (mut world, creep) = unarmed_creep_world(enemy_at, seen);
        world.entity_mut(creep).insert(Equipped::carrying([WeaponId::of("pistol")]));
        (world, creep)
    }

    fn unarmed_creep_world(enemy_at: Vec3, seen: bool) -> (World, Entity) {
        let mut world = World::new();
        world.init_resource::<Messages<Damage>>();
        world.init_resource::<Time>();
        world.init_resource::<MovementRules>();
        let stance = Stance::Standing;
        let points: Vec<Vec3> = (0..20).map(|step| Vec3::new(step as f32, 0.0, 0.0)).collect();
        let mut senses = BotSenses::default();
        senses.known.push(Known { who: PlayerId(9), body: Entity::PLACEHOLDER, at: enemy_at + Vec3::Y * stance.half_extents().y, how: Sense::Seen, last: 0.0, since: -10.0, in_sight: seen });
        let creep = world
            .spawn((
                Creep { team: Some(Team::Red), detour: 5.0, detouring: false, gave_up_on: None },
                PathWalker::new(Course::of(points)),
                PhysicsBody::at(crate::common::class::body_center_from_feet(Vec3::ZERO)),
                stance,
                Player::default(),
                BotRoute::default(),
                Damageable::with_health(125),
                senses,
                BotMind::default(),
                BotIntent::default(),
            ))
            .id();
        (world, creep)
    }

    /// Breaks if a creep chases an enemy out of sight within its detour limit of the path, or
    /// leaves its path for one past it.
    #[test]
    fn a_creep_detours_only_for_enemies_near_its_path() {
        let near = Vec3::new(3.0, 0.0, 4.0);
        let (mut world, creep) = creep_world(near, false);
        world.run_system_once(drive_creeps).unwrap();
        let intent = world.get::<BotIntent>(creep).unwrap();
        assert_eq!(intent.goal, Some(Goal::Place(near)), "{intent:?}");
        assert!(intent.sprint);
        assert!(world.get::<Creep>(creep).unwrap().detouring);

        let far = Vec3::new(3.0, 0.0, 12.0);
        let (mut world, creep) = creep_world(far, false);
        world.run_system_once(drive_creeps).unwrap();
        assert!(!world.get::<Creep>(creep).unwrap().detouring, "it left the path for an enemy 12 m off it");
        let intent = world.get::<BotIntent>(creep).unwrap();
        assert_eq!(intent.look_at.map(|at| at.xz()), Some(Vec2::new(1.0, 0.0)), "it did not walk on along its path");
    }

    /// Breaks if an unarmed creep leaves its path for an enemy it can do nothing to, or an armed
    /// one with no standoff stops in sight of one rather than being routed to it.
    #[test]
    fn an_unarmed_creep_keeps_to_its_path() {
        let near = Vec3::new(3.0, 0.0, 4.0);
        let (mut world, creep) = unarmed_creep_world(near, true);
        world.run_system_once(drive_creeps).unwrap();
        assert!(!world.get::<Creep>(creep).unwrap().detouring);
        assert_eq!(world.get::<BotIntent>(creep).unwrap().look_at.map(|at| at.xz()), Some(Vec2::new(1.0, 0.0)));

        let (mut world, creep) = creep_world(near, true);
        world.run_system_once(drive_creeps).unwrap();
        assert_eq!(world.get::<BotIntent>(creep).unwrap().goal, Some(Goal::Place(near)));
    }

    /// Breaks if a creep whose chase found no route keeps standing there, or does not take the
    /// enemy up again once it sees them.
    #[test]
    fn a_creep_gives_up_a_chase_no_route_reaches() {
        let near = Vec3::new(3.0, 0.0, 4.0);
        let (mut world, creep) = creep_world(near, false);
        world.run_system_once(drive_creeps).unwrap();
        let mut lost = BotRoute::default();
        crate::game::bot::plan_for_test(&mut lost, &crate::game::nav::NavGraph::default(), Vec3::ZERO, Goal::Place(near));
        assert!(lost.is_lost());
        *world.get_mut::<BotRoute>(creep).unwrap() = lost;
        world.run_system_once(drive_creeps).unwrap();
        let after = *world.get::<Creep>(creep).unwrap();
        assert!(!after.detouring, "it kept chasing an enemy no route reaches");
        assert_eq!(after.gave_up_on.map(|(who, _)| who), Some(PlayerId(9)));
        assert_eq!(world.get::<BotIntent>(creep).unwrap().look_at.map(|at| at.xz()), Some(Vec2::new(1.0, 0.0)));

        world.get_mut::<BotSenses>(creep).unwrap().known[0].in_sight = true;
        world.get_mut::<BotIntent>(creep).unwrap().standoff = Some(6.0);
        world.run_system_once(drive_creeps).unwrap();
        assert!(world.get::<Creep>(creep).unwrap().detouring, "it ignored the enemy once seen");
    }

    /// Breaks if a creep in sight of its quarry routes at it rather than leaving the distance to
    /// `fight`, or one coming back from a detour does not rejoin the path where it is.
    #[test]
    fn a_creep_holds_its_ground_in_sight_and_rejoins_where_it_left_off() {
        let (mut world, creep) = creep_world(Vec3::new(3.0, 0.0, 4.0), true);
        world.get_mut::<BotIntent>(creep).unwrap().standoff = Some(6.0);
        world.run_system_once(drive_creeps).unwrap();
        let intent = world.get::<BotIntent>(creep).unwrap();
        assert_eq!(intent.goal, None);
        assert!(!intent.sprint);

        world.get_mut::<BotSenses>(creep).unwrap().known.clear();
        *world.get_mut::<PhysicsBody>(creep).unwrap() = PhysicsBody::at(crate::common::class::body_center_from_feet(Vec3::new(9.2, 0.0, 2.5)));
        world.run_system_once(drive_creeps).unwrap();
        assert!(!world.get::<Creep>(creep).unwrap().detouring);
        let intent = world.get::<BotIntent>(creep).unwrap();
        assert_eq!(intent.look_at.map(|at| at.xz()), Some(Vec2::new(9.0, 0.0)), "it did not rejoin at the nearest point");
    }
}
