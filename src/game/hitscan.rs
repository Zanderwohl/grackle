//! Hitscan firing, and two debug views shown with the hitboxes: a laser out of
//! each player's eye and a line and ball down each shot's path. What a player
//! sees of a shot is its streak, in [`crate::game::streak`].
//!
//! The laser runs at frame rate from the interpolated body; the shot runs on
//! the tick from the fixed step's position, so it is reproducible across
//! machines. The two therefore start a fraction apart. Walls are handled by
//! shortening the range with [`CollisionWorld::ray_distance`] before
//! [`crate::common::hitscan::trace`] tests the bodies.

use bevy::prelude::*;
use bevy::transform::TransformSystems;

use crate::common::app_mode::AppMode;
use crate::common::class::Stance;
use crate::common::effects::Effect;
use crate::common::damage::{Cause, Damage, DamageSource, How, KillShove, PlayerId, CRIT_MULTIPLIER};
use crate::common::formula::ShotInputs;
use crate::game::shot_random::ShotRandom;
use crate::common::hitbox::Hitboxes;
use crate::common::hitscan::{trace, Hit, HitZone};
use crate::game::collision::CollisionWorld;
use crate::game::damage::DamageSystems;
use crate::game::hitbox::update_hitboxes;
use crate::game::flame_jet::nozzle;
use crate::game::held::{HeldModel, WeaponInHand};
use crate::game::player::{step_player, Duck, LocalPlayer, PhysicsBody, Player, ViewMode, Watched};
use crate::game::viewmodel::ApparentMuzzle;
use crate::game::ragdoll::{Push, RagdollShove};
use crate::common::weapon::{HitscanSpec, HitscanTrail, WeaponAction};
use crate::game::weapon::WeaponActionFired;

/// How far the debug laser reaches, in meters.
pub const LASER_RANGE: f32 = 200.0;

/// Seconds. Short enough that a stream of tracers does not read as one beam.
const TRACER_LIFETIME: f32 = 0.12;

/// Radius of the ball drawn at a hit, in meters.
pub const HIT_BALL_RADIUS: f32 = 0.1;

pub struct HitscanPlugin;

impl Plugin for HitscanPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<crate::game::shot_random::ShotRandom>();
        app
            .add_systems(
                FixedUpdate,
                fire_hitscan
                    .after(update_hitboxes)
                    .after(step_player)
                    .in_set(DamageSystems::Deal),
            )
            .add_message::<ShotPath>()
            // Ungated: a client fires nothing but has to draw every shot. After
            // the clips, so a held muzzle is where this frame's pose put it.
            .add_systems(Update, (mark_tracers.after(crate::game::held::play_the_clips), fade_tracers))
            .add_systems(
                PostUpdate,
                (
                    // The laser traces every aim against every body each frame.
                    draw_debug_laser,
                    draw_tracers,
                )
                    .run_if(|show: Res<crate::game::hitbox::ShowHitboxes>| show.0)
                    .after(TransformSystems::Propagate)
                    .run_if(crate::common::app_mode::simulating)
                    .run_if(resource_exists::<GizmoConfigStore>),
            )
            .add_systems(OnExit(AppMode::Play), clear_tracers)
            .add_systems(OnExit(AppMode::Weapon), clear_tracers)
        ;
    }
}

/// Which way the player is looking, in world space.
///
/// From yaw and pitch rather than the camera, because in third person the
/// camera is not at the eye.
pub(crate) fn aim(player: &Player) -> Dir3 {
    aim_along(player.yaw, player.pitch)
}

/// Radians, as on [`Player`].
pub(crate) fn aim_along(yaw: f32, pitch: f32) -> Dir3 {
    Dir3::new(looking_along(yaw, pitch) * Vec3::NEG_Z).unwrap_or(Dir3::NEG_Z)
}

pub(crate) fn looking(player: &Player) -> Quat {
    looking_along(player.yaw, player.pitch)
}

fn looking_along(yaw: f32, pitch: f32) -> Quat {
    Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch)
}

/// Where the eye is, given a body's center. Takes a center because the laser
/// passes the interpolated transform and the shot the fixed step's position.
pub(crate) fn eye(center: Vec3, stance: Stance, duck: Duck, standing_eye: f32) -> Vec3 {
    center + Vec3::Y * duck.eye_from_center(stance, standing_eye)
}

/// The nearest body `ray` reaches other than `shooter`, whose own boxes
/// surround the eye the ray starts at.
pub(crate) fn trace_past(
    ray: &Ray3d,
    range: f32,
    shooter: Entity,
    targets: &Query<(Entity, &Hitboxes)>,
) -> Option<Hit<Entity>> {
    trace_past_in(ray, range, shooter, targets.iter().map(|(entity, boxes)| (entity, *boxes)))
}

/// As [`trace_past`], among boxes given rather than queried: a shot checks the boxes as its
/// shooter saw them ([`crate::game::remote_time::Rewind`]).
pub(crate) fn trace_past_in(
    ray: &Ray3d,
    range: f32,
    shooter: Entity,
    targets: impl IntoIterator<Item = (Entity, Hitboxes)>,
) -> Option<Hit<Entity>> {
    trace(ray, range, targets.into_iter().filter(|(entity, _)| *entity != shooter))
}

/// `distance` is meters from the eye. A crit ignores it and the hit zone, tripling the damage at
/// [`crate::common::formula::REFERENCE_DISTANCE`].
fn damage_for(
    zone: HitZone,
    spec: &HitscanSpec,
    inputs: &ShotInputs,
    distance: f32,
    critical: bool,
    random: &mut dyn birdbrain::Random,
) -> f32 {
    if critical {
        return spec.damage.get() * CRIT_MULTIPLIER;
    }
    let multiplier = match zone {
        HitZone::Body => 1.0,
        HitZone::Head => spec.headshot_multiplier.get() as f32,
    };
    spec.damage.at_distance(inputs, distance, random).max(0.0) * multiplier
}

/// One shot per [`WeaponActionFired`] carrying a hitscan action, of one ray
/// or of a [`PelletGrid`](crate::common::weapon::PelletGrid)'s.
pub fn fire_hitscan(
    mut fired: MessageReader<WeaponActionFired>,
    world: Res<CollisionWorld>,
    shooters: Query<(&PhysicsBody, &Player, &Stance, Option<&PlayerId>)>,
    rewind: crate::game::remote_time::Rewind,
    mut random: ResMut<ShotRandom>,
    mut targets: Local<Vec<(Entity, Hitboxes)>>,
    mut damage: MessageWriter<Damage>,
    mut shoves: MessageWriter<RagdollShove>,
    mut effects: MessageWriter<Effect>,
) {
    for shot in fired.read() {
        // The action comes from the message, not the shooter's loadout, so a
        // switch in the same tick cannot change this shot.
        let WeaponAction::Hitscan(spec) = shot.action else { continue };
        let Ok((body, player, stance, id)) = shooters.get(shot.shooter) else { continue };
        let mut stream = random.stream(ShotRandom::shooter(id, shot.shooter));
        rewind.boxes_into(shot.shooter, &mut targets);

        // The step's position, not `Transform`, which is interpolated at
        // frame rate and differs per machine.
        let origin = eye(body.current, *stance, player.duck, player.eye);
        let looking = looking(player);
        let offsets = spec.pellets.map_or_else(|| vec![Vec2::ZERO], |grid| grid.offsets());
        let source = id.map_or(DamageSource::World, |id| DamageSource::Player(*id));
        // Along the aim rather than any one pellet, so a fatal blast throws a
        // body straight back whichever pellets landed.
        let kill_shove = spec.kill_shove.map(|shove| KillShove {
            velocity: looking * Vec3::NEG_Z * shove.speed.get() + Vec3::Y * shove.lift.get(),
            radius: shove.radius_m.get(),
        });

        // One `Damage` per body per shot, not per pellet, so a blast at point
        // blank is one number and one flinch.
        let mut dealt: Vec<Damage> = Vec::new();
        // Each body's share before rounding, so nine pellets at 3.5 are 32 rather than 36.
        let mut worths: Vec<f32> = Vec::new();

        for (pellet, mut offset) in offsets.into_iter().enumerate() {
            offset += shot.spread.get(pellet).copied().unwrap_or_default();
            let direction =
                Dir3::new(looking * Vec3::new(offset.x, offset.y, -1.0)).unwrap_or(Dir3::NEG_Z);
            let ray = Ray3d::new(origin, direction);
            let range = world.ray_distance(&ray, spec.range_m.get()).unwrap_or(spec.range_m.get());

            let hit = trace_past_in(&ray, range, shot.shooter, targets.iter().copied());

            // Before the `continue`: a miss still draws a tracer.
            effects.write(Effect::Tracer {
                from: ray.origin,
                to: hit.map_or(ray.origin + *ray.direction * range, |hit| hit.point),
                hit: hit.is_some(),
                by: id.copied(),
                trail: spec.trail,
            });

            let Some(hit) = hit else { continue };

            let inputs = ShotInputs { pellet: pellet as u32, ..shot.inputs };
            let distance = ray.origin.distance(hit.point);
            let worth = damage_for(hit.zone, &spec, &inputs, distance, shot.critical, &mut stream);
            // A crit pays no headshot bonus, so it takes no head.
            let headshot = hit.zone == HitZone::Head && spec.headshot_multiplier.get() > 1 && !shot.critical;
            match dealt.iter().position(|asked| asked.target == hit.target) {
                Some(index) => {
                    worths[index] += worth;
                    dealt[index].cause.headshot |= headshot;
                }
                None => {
                    worths.push(worth);
                    dealt.push(Damage {
                    target: hit.target,
                    source,
                    amount: 0,
                    point: hit.point,
                    from: Some(ray.origin),
                    kill_shove,
                    cause: Cause { critical: shot.critical, headshot, ..Cause::of(shot.weapon, How::Hitscan) },
                    });
                }
            }

            // Written for every hit, fatal or not. Scaled by what the pellet
            // was worth rather than what it took off, so a killing shot shoves
            // as hard as any other. The radius is tight so the hit bone moves
            // and the joints drag the rest.
            shoves.write(RagdollShove {
                at: hit.point,
                push: Push::Along(*ray.direction * (worth * spec.shove_per_damage.get())),
                radius: spec.shove_radius_m.get(),
            });
        }

        for (asked, worth) in dealt.iter_mut().zip(worths) {
            asked.amount = worth.round() as u32;
        }
        // Scaled down to nothing is not a hit worth a number and a flinch.
        damage.write_batch(dealt.into_iter().filter(|asked| asked.amount > 0));
    }
}

/// A shot's path as this machine draws it, starting at the shooter's barrel.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct ShotPath {
    pub from: Vec3,
    pub to: Vec3,
    pub by: Option<PlayerId>,
    pub trail: HitscanTrail,
}

/// The debug line, spawned only while the hitboxes are shown. An entity rather
/// than a gizmo call in `fire_hitscan`, because firing is on the tick and a
/// gizmo written there would be drawn for zero or one frames.
#[derive(Component)]
pub struct Tracer {
    from: Vec3,
    to: Vec3,
    hit: bool,
    remaining: f32,
}

/// A shot is drawn from the viewed body's barrel in first person, since from
/// the eye it is a dot on the crosshair; otherwise from the held model's
/// muzzle, else the eye. The start is fixed: the shot is gone before an ease
/// would show.
#[allow(clippy::type_complexity)]
pub(crate) fn mark_tracers(
    mut commands: Commands,
    mut effects: MessageReader<Effect>,
    mut paths: MessageWriter<ShotPath>,
    muzzle: Option<Res<ApparentMuzzle>>,
    view: Option<Res<ViewMode>>,
    show: Option<Res<crate::game::hitbox::ShowHitboxes>>,
    bodies: Query<(&PlayerId, &Transform, Option<(&HeldModel, &WeaponInHand)>, Has<LocalPlayer>, Has<Watched>), With<Player>>,
) {
    let show = show.is_some_and(|show| show.0);
    let barrel = muzzle.and_then(|muzzle| muzzle.0);
    let inside = view.is_some_and(|view| !view.shows_own_body());
    if effects.is_empty() {
        return;
    }
    let shooters: std::collections::HashMap<_, _> =
        bodies.iter().map(|(id, body, held, ours, watched)| (*id, (body, held, ours, watched))).collect();
    for effect in effects.read() {
        let Effect::Tracer { from, to, hit, by, trail } = *effect else { continue };
        let shooter = by.and_then(|by| shooters.get(&by).copied());
        let from = match shooter {
            Some((body, held, ours, watched)) => match barrel {
                Some(barrel) if ours || watched => barrel,
                None if (ours || watched) && inside => from,
                _ => nozzle(body, from, held, false, None),
            },
            None => from,
        };
        paths.write(ShotPath { from, to, by, trail });
        if show {
            commands.spawn((
                Tracer { from, to, hit, remaining: TRACER_LIFETIME },
                Name::new("Tracer"),
            ));
        }
    }
}

fn fade_tracers(mut commands: Commands, time: Res<Time>, mut tracers: Query<(Entity, &mut Tracer)>) {
    for (entity, mut tracer) in &mut tracers {
        tracer.remaining -= time.delta_secs();
        if tracer.remaining <= 0.0 {
            commands.entity(entity).despawn();
        }
    }
}

fn draw_tracers(mut gizmos: Gizmos, tracers: Query<&Tracer>) {
    for tracer in &tracers {
        let fade = (tracer.remaining / TRACER_LIFETIME).clamp(0.0, 1.0);
        gizmos.line(
            tracer.from,
            tracer.to,
            Color::srgba(1.0, 0.85, 0.4, fade),
        );
        if tracer.hit {
            gizmos.sphere(
                Isometry3d::from_translation(tracer.to),
                HIT_BALL_RADIUS,
                Color::srgba(1.0, 0.4, 0.2, fade),
            );
        }
    }
}

fn clear_tracers(mut commands: Commands, tracers: Query<Entity, With<Tracer>>) {
    for tracer in &tracers {
        commands.entity(tracer).despawn();
    }
}

fn draw_debug_laser(
    mut gizmos: Gizmos,
    world: Res<CollisionWorld>,
    fixed: Res<Time<Fixed>>,
    shooters: Query<(
        Entity,
        &Transform,
        &Player,
        &Stance,
        Option<&crate::game::correction::DrawnCorrection>,
        Option<&crate::game::remote_time::StateBuffer>,
    )>,
    targets: Query<(Entity, &Hitboxes)>,
) {
    let beam_color = Color::srgb(0.35, 0.8, 1.0);
    let body_color = Color::srgb(0.2, 0.95, 0.35);
    let head_color = Color::srgb(1.0, 0.15, 0.15);

    for (shooter, transform, player, stance, correction, remote) in &shooters {
        let duck = crate::game::remote_time::drawn_duck(player, fixed.overstep_fraction(), remote).corrected(correction);
        let stance = crate::game::remote_time::drawn_stance(*stance, remote);
        let ray = Ray3d::new(eye(transform.translation, stance, duck, player.eye), aim(player));

        let range = world.ray_distance(&ray, LASER_RANGE).unwrap_or(LASER_RANGE);

        let hit = trace_past(&ray, range, shooter, &targets);

        let end = match hit {
            Some(hit) => hit.point,
            None => ray.origin + *ray.direction * range,
        };
        gizmos.line(ray.origin, end, beam_color);

        if let Some(hit) = hit {
            let color = match hit.zone {
                HitZone::Body => body_color,
                HitZone::Head => head_color,
            };
            gizmos.sphere(Isometry3d::from_translation(hit.point), HIT_BALL_RADIUS, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    use crate::common::formula::Formula;
    use crate::common::class::{body_center_from_feet, TALLEST_CLASS_EYE_HEIGHT};
    use crate::common::hitbox::Box3;
    use crate::common::projectile::ProjectileSpec;

    /// A shooter at the origin looking down -Z and a hand-placed target box,
    /// so the test fails when firing changes rather than when a rig does.
    fn a_shooter_and_a_target(boxes: Hitboxes) -> (World, Entity, Entity) {
        let mut world = World::new();
        world.init_resource::<crate::game::shot_random::ShotRandom>();
        world.init_resource::<CollisionWorld>();
        world.init_resource::<Messages<WeaponActionFired>>();
        world.init_resource::<Messages<Damage>>();
        world.init_resource::<Messages<RagdollShove>>();
        world.init_resource::<Messages<Effect>>();

        let center = body_center_from_feet(Vec3::ZERO);
        let shooter = world
            .spawn((
                Player::default(),
                PlayerId(7),
                Stance::Standing,
                PhysicsBody { previous: center, current: center },
                Hitboxes::default(),
            ))
            .id();
        let target = world.spawn(boxes).id();

        (world, shooter, target)
    }

    /// Boxes `away` meters down -Z at eye height, head on top.
    fn target_boxes(away: f32) -> Hitboxes {
        let eye = TALLEST_CLASS_EYE_HEIGHT;
        Hitboxes {
            body: Box3 {
                center: Vec3::new(0.0, eye, -away),
                half_extents: Vec3::new(0.4, 0.9, 0.4),
            },
            head: Some(Box3 {
                center: Vec3::new(0.0, eye + 0.7, -away),
                half_extents: Vec3::splat(0.15),
            }),
        }
    }

    const LASER: HitscanSpec = HitscanSpec {
        range_m: Formula::of(LASER_RANGE),
        damage: Formula::of(30.0),
        headshot_multiplier: Formula::of(3),
        shove_per_damage: Formula::of(0.15),
        shove_radius_m: Formula::of(0.4), spread: Formula::of(Vec2::ZERO),
        pellets: None,
        kill_shove: None,
        trail: crate::common::weapon::HitscanTrail::Streak,
    };

    fn fire(world: &mut World, shooter: Entity) {
        fire_action(world, shooter, WeaponAction::Hitscan(LASER));
    }

    fn fire_action(world: &mut World, shooter: Entity, action: WeaponAction) {
        fire_critical(world, shooter, action, false);
    }

    fn fire_critical(world: &mut World, shooter: Entity, action: WeaponAction, critical: bool) {
        world.write_message(WeaponActionFired {
            shooter,
            button: crate::game::weapon::Button::Primary,
            action,
            weapon: None,
            critical,
            spread: Vec::new(), inputs: Default::default(),
        });
        world.run_system_once(fire_hitscan).unwrap();
    }

    fn asked_for(world: &mut World) -> Vec<Damage> {
        let messages = world.resource::<Messages<Damage>>();
        let mut cursor = messages.get_cursor();
        cursor.read(messages).copied().collect()
    }

    fn effects_of(world: &mut World) -> Vec<Effect> {
        let messages = world.resource::<Messages<Effect>>();
        let mut cursor = messages.get_cursor();
        cursor.read(messages).copied().collect()
    }

    /// Breaks if the tracer is written after the miss's early return; firing
    /// into open space then shows nothing.
    #[test]
    fn a_shot_that_hits_nothing_still_leaves_a_tracer() {
        let (mut world, shooter, target) = a_shooter_and_a_target(target_boxes(5.0));
        world.entity_mut(target).despawn();
        fire(&mut world, shooter);

        assert!(asked_for(&mut world).is_empty(), "it hit something after all");

        let effects = effects_of(&mut world);
        assert_eq!(effects.len(), 1, "{effects:?}");
        assert!(matches!(effects[0], Effect::Tracer { .. }));
    }

    /// Breaks if our shot's path starts at the eye (a dot on the crosshair in
    /// first person), if somebody else's is moved to our barrel rather than
    /// their own, or if a shot nobody fired moves at all.
    #[test]
    fn every_shot_leaves_its_own_shooters_barrel() {
        let barrel = Vec3::new(0.3, -0.2, -0.6);
        let theirs = Vec3::new(10.0, 1.0, 0.0);
        let mut world = World::new();
        world.init_resource::<crate::game::shot_random::ShotRandom>();
        world.init_resource::<Messages<Effect>>();
        world.init_resource::<Messages<ShotPath>>();
        world.insert_resource(crate::game::viewmodel::ApparentMuzzle(Some(barrel)));
        world.spawn((LocalPlayer, Player::default(), PlayerId(1), Transform::default()));
        world.spawn((
            Player::default(),
            PlayerId(2),
            Transform::from_translation(theirs),
            HeldModel::with_muzzle(Vec3::new(0.0, 0.0, -0.5)),
            WeaponInHand(Transform::default()),
        ));
        for by in [Some(PlayerId(1)), Some(PlayerId(2)), None] {
            world.write_message(Effect::Tracer { from: Vec3::ZERO, to: Vec3::NEG_Z, hit: false, by, trail: HitscanTrail::Streak });
        }

        world.run_system_once(mark_tracers).unwrap();

        let messages = world.resource::<Messages<ShotPath>>();
        let starts: Vec<Vec3> = messages.get_cursor().read(messages).map(|path| path.from).collect();
        assert_eq!(starts, vec![barrel, theirs + Vec3::new(0.0, 0.0, -0.5), Vec3::ZERO]);
    }

    /// Breaks if the debug line is spawned with the hitboxes hidden, or not with them shown.
    #[test]
    fn the_debug_line_is_only_spawned_with_the_hitboxes() {
        for shown in [false, true] {
            let mut world = World::new();
        world.init_resource::<crate::game::shot_random::ShotRandom>();
            world.init_resource::<Messages<Effect>>();
            world.init_resource::<Messages<ShotPath>>();
            world.insert_resource(crate::game::hitbox::ShowHitboxes(shown));
            world.write_message(Effect::Tracer { from: Vec3::ZERO, to: Vec3::NEG_Z, hit: false, by: None, trail: HitscanTrail::Streak });

            world.run_system_once(mark_tracers).unwrap();

            assert_eq!(world.query::<&Tracer>().iter(&world).count(), usize::from(shown));
        }
    }

    #[test]
    fn a_tracer_stops_where_the_shot_did() {
        let (mut world, shooter, _) = a_shooter_and_a_target(target_boxes(5.0));
        fire(&mut world, shooter);

        let effects = effects_of(&mut world);
        let Some(Effect::Tracer { from, to, hit, .. }) = effects.first().copied() else {
            panic!("no tracer: {effects:?}");
        };
        assert!(hit, "the shot landed but the tracer says it did not");
        assert!((to - from).length() < LASER.range_m.get(), "the tracer ran to full range");
        assert!((to.z - from.z).abs() > 1.0, "the tracer went nowhere");
    }

    #[test]
    fn a_shot_asks_for_damage_on_what_it_hit_and_says_who_fired() {
        let (mut world, shooter, target) = a_shooter_and_a_target(target_boxes(5.0));
        fire(&mut world, shooter);

        let asked = asked_for(&mut world);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0].target, target);
        assert_eq!(asked[0].source, DamageSource::Player(PlayerId(7)));
        assert_eq!(asked[0].amount, LASER.damage.get() as u32);
    }

    #[test]
    fn a_head_shot_is_worth_the_multiplier() {
        let mut boxes = target_boxes(5.0);
        // Aimed level, so only a head box at eye height is in the way.
        boxes.head.as_mut().unwrap().center.y = TALLEST_CLASS_EYE_HEIGHT;
        let (mut world, shooter, _) = a_shooter_and_a_target(boxes);

        fire(&mut world, shooter);
        let asked = asked_for(&mut world);
        assert_eq!(asked[0].amount, LASER.damage.get() as u32 * LASER.headshot_multiplier.get());
        assert!(asked[0].cause.headshot, "not recorded as a headshot");
    }

    /// Fails if a crit on the head, which pays no headshot bonus, is still
    /// recorded as a headshot and so takes the head.
    #[test]
    fn a_critical_head_hit_is_no_headshot() {
        let mut boxes = target_boxes(5.0);
        boxes.head.as_mut().unwrap().center.y = TALLEST_CLASS_EYE_HEIGHT;
        let (mut world, shooter, _) = a_shooter_and_a_target(boxes);

        fire_critical(&mut world, shooter, WeaponAction::Hitscan(LASER), true);
        assert!(!asked_for(&mut world)[0].cause.headshot);
    }

    /// Fails if the shipped sniper rifle pays a headshot bonus unscoped, and so
    /// beheads, or stops paying one scoped.
    #[test]
    fn only_the_scoped_sniper_rifle_pays_for_the_head() {
        let catalog = crate::common::weapon_file::default_catalog();
        let rifle = catalog.get(crate::common::weapon::WeaponId::of("sniper_rifle")).expect("no sniper rifle");
        let multiplier = |action: WeaponAction| match action {
            WeaponAction::Hitscan(spec) => spec.headshot_multiplier.get(),
            other => panic!("not a hitscan: {other:?}"),
        };
        assert_eq!(multiplier(rifle.primary.action), 1);
        assert!(multiplier(rifle.scoped_primary.expect("no scoped primary").action) > 1);
    }

    /// Breaks if this system answers for another weapon's action.
    #[test]
    fn a_bullet_is_only_fired_for_a_hitscan_action() {
        let (mut world, shooter, _) = a_shooter_and_a_target(target_boxes(5.0));

        fire_action(
            &mut world,
            shooter,
            WeaponAction::Projectile(ProjectileSpec::ROCKET),
        );
        assert!(asked_for(&mut world).is_empty(), "the launcher fired a bullet");
    }

    /// Breaks if a shooter without a `PlayerId` (a turret) fires nothing.
    #[test]
    fn a_shot_fired_by_nobody_is_the_worlds() {
        let (mut world, shooter, target) = a_shooter_and_a_target(target_boxes(5.0));
        world.entity_mut(shooter).remove::<PlayerId>();

        fire(&mut world, shooter);

        let asked = asked_for(&mut world);
        assert_eq!(asked.len(), 1, "a shot with no shooter id vanished");
        assert_eq!(asked[0].target, target);
        assert_eq!(asked[0].source, DamageSource::World);
    }

    #[test]
    fn a_wall_between_you_and_a_body_stops_the_shot() {
        let (mut world, shooter, _) = a_shooter_and_a_target(target_boxes(20.0));
        // The room's far wall is between shooter and target.
        world.resource_mut::<CollisionWorld>().rebuild(&[crate::tool::room::Room::new(
            Vec3::new(-5.0, 0.0, -10.0),
            Vec3::new(5.0, 4.0, 5.0),
        )]);

        fire(&mut world, shooter);
        assert!(asked_for(&mut world).is_empty());
    }

    #[test]
    fn a_shot_never_lands_on_the_body_that_fired_it() {
        let (mut world, shooter, _) = a_shooter_and_a_target(target_boxes(5.0));
        let center = body_center_from_feet(Vec3::ZERO);
        world.entity_mut(shooter).insert(Hitboxes {
            body: Box3 { center, half_extents: Vec3::new(0.4, 0.9, 0.4) },
            head: Some(Box3 { center: center + Vec3::Y * 0.7, half_extents: Vec3::splat(0.15) }),
        });

        fire(&mut world, shooter);
        let asked = asked_for(&mut world);
        assert!(asked.iter().all(|hit| hit.target != shooter), "{asked:?}");
    }

    const SHOTGUN: HitscanSpec = HitscanSpec {
        range_m: Formula::of(100.0),
        damage: Formula::of(7.0),
        headshot_multiplier: Formula::of(1),
        shove_per_damage: Formula::of(0.15),
        shove_radius_m: Formula::of(0.3), spread: Formula::of(Vec2::ZERO),
        pellets: Some(crate::common::weapon::PelletGrid { across: 3, spread: Formula::of(30.0) }),
        kill_shove: None,
        trail: crate::common::weapon::HitscanTrail::Streak,
    };

    /// Breaks if the pattern stops being a square of the stated width, or
    /// picks up any randomness.
    #[test]
    fn a_pellet_grid_is_a_square_as_wide_as_its_spread_says() {
        let grid = SHOTGUN.pellets.unwrap();
        let offsets = grid.offsets();
        assert_eq!(offsets.len(), 9);
        assert!(offsets.contains(&Vec2::ZERO), "no pellet down the aim: {offsets:?}");

        let width = |axis: fn(Vec2) -> f32| {
            let values = offsets.iter().map(|offset| axis(*offset));
            values.clone().fold(f32::MIN, f32::max) - values.fold(f32::MAX, f32::min)
        };
        assert!((width(|v| v.x) - 1.0 / 30.0).abs() < 1e-6);
        assert!((width(|v| v.y) - 1.0 / 30.0).abs() < 1e-6);
        assert_eq!(offsets, grid.offsets());
    }

    #[test]
    fn a_single_pellet_grid_is_one_bullet_down_the_aim() {
        let grid = crate::common::weapon::PelletGrid { across: 1, spread: Formula::of(30.0) };
        assert_eq!(grid.offsets(), vec![Vec2::ZERO]);
    }

    /// Breaks if each pellet becomes its own `Damage`, which would put nine
    /// numbers and nine flinches on one body for one shot.
    #[test]
    fn every_pellet_that_lands_on_one_body_is_one_damage() {
        let (mut world, shooter, target) = a_shooter_and_a_target(target_boxes(5.0));
        fire_action(&mut world, shooter, WeaponAction::Hitscan(SHOTGUN));

        let asked = asked_for(&mut world);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0].target, target);
        // At five meters the square is 17 cm wide, inside the body box.
        assert_eq!(asked[0].amount, 9 * SHOTGUN.damage.get() as u32);

        let tracers = effects_of(&mut world)
            .into_iter()
            .filter(|effect| matches!(effect, Effect::Tracer { .. }))
            .count();
        assert_eq!(tracers, 9, "one tracer per pellet");
    }

    /// Breaks if the pellets all go down the aim.
    #[test]
    fn far_enough_away_some_pellets_miss() {
        // At sixty meters the square is two meters wide; the body box is 0.8.
        let (mut world, shooter, _) = a_shooter_and_a_target(target_boxes(60.0));
        fire_action(&mut world, shooter, WeaponAction::Hitscan(SHOTGUN));

        let asked = asked_for(&mut world);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0].amount < 9 * SHOTGUN.damage.get() as u32, "every pellet landed: {asked:?}");
        assert!(asked[0].amount >= SHOTGUN.damage.get() as u32, "nothing landed: {asked:?}");
    }

    /// The shipped shotgun's curve: half again point blank, full at 5 m, half from 10 m. Settled
    /// as the loader would, since these shots skip `pull_trigger`.
    fn falling_shotgun() -> HitscanSpec {
        let mut damage = Formula::parse(
            "=7 * (if distance < 5 then lerp(1.5, 1, distance / 5) else lerp(1, 0.5, clamp((distance - 5) / 5, 0, 1)))",
        )
        .unwrap();
        damage.settle(&ShotInputs::NOMINAL, &mut crate::common::formula::halves).unwrap();
        HitscanSpec { damage, ..SHOTGUN }
    }

    /// Breaks if a hit stops reading its distance.
    #[test]
    fn damage_reads_the_distance_of_the_hit() {
        let spec = falling_shotgun();
        let at = |distance| damage_for(HitZone::Body, &spec, &ShotInputs::NOMINAL, distance, false, &mut crate::common::formula::halves);
        assert!((at(0.0) - 10.5).abs() < 1e-5);
        assert!((at(5.0) - 7.0).abs() < 1e-5);
        assert!((at(7.5) - 5.25).abs() < 1e-5);
        assert!((at(40.0) - 3.5).abs() < 1e-5);
    }

    /// Breaks if distance stops reaching the damage, or each pellet is rounded before they are
    /// added up.
    #[test]
    fn a_shot_hurts_more_close_up_and_less_far_off() {
        let (mut world, shooter, _) = a_shooter_and_a_target(target_boxes(1.0));
        fire_action(&mut world, shooter, WeaponAction::Hitscan(falling_shotgun()));
        let close = asked_for(&mut world)[0].amount;
        assert!(close > 63 && close <= 95, "{close}");

        // At twenty meters the square is 67 cm wide, still inside the body, and every pellet
        // is worth 3.5.
        let (mut world, shooter, _) = a_shooter_and_a_target(target_boxes(20.0));
        fire_action(&mut world, shooter, WeaponAction::Hitscan(falling_shotgun()));
        assert_eq!(asked_for(&mut world)[0].amount, 32);
    }

    /// Breaks if a crit stops tripling the damage at the reference distance.
    #[test]
    fn a_crit_is_three_times_the_base_at_any_distance() {
        for distance in [1.0, 20.0] {
            let (mut world, shooter, _) = a_shooter_and_a_target(target_boxes(distance));
            fire_critical(&mut world, shooter, WeaponAction::Hitscan(falling_shotgun()), true);
            let asked = asked_for(&mut world);
            assert_eq!(asked[0].amount, 3 * 9 * 7, "at {distance} m");
            assert!(asked[0].cause.critical);
        }
    }

    /// Breaks if a crit's multiplier stacks on a headshot's or gives way to it.
    #[test]
    fn a_critical_headshot_is_three_times_the_base() {
        let sharper = HitscanSpec { headshot_multiplier: Formula::of(4), ..LASER };
        let crit = |zone| damage_for(zone, &sharper, &ShotInputs::NOMINAL, 10.0, true, &mut crate::common::formula::halves);
        assert_eq!(crit(HitZone::Head), sharper.damage.get() * 3.0);
        assert_eq!(crit(HitZone::Body), sharper.damage.get() * 3.0);
    }

    /// Breaks if the pitch sign is backwards.
    #[test]
    fn pitching_up_aims_up() {
        let level = aim(&Player { pitch: 0.0, ..default() });
        let up = aim(&Player { pitch: 0.5, ..default() });

        assert!(level.y.abs() < 1e-6);
        assert!(up.y > 0.0, "looking up aimed at {up:?}");
    }

    #[test]
    fn the_beam_goes_the_way_the_body_faces() {
        let player = Player { yaw: 1.1, pitch: 0.4, ..default() };
        let facing = Quat::from_rotation_y(player.yaw) * Vec3::NEG_Z;

        let aimed = aim(&player);
        assert!(
            (aimed.xz().normalize() - facing.xz().normalize()).length() < 1e-5,
            "aimed {aimed:?} while facing {facing:?}"
        );
    }

    #[test]
    fn the_beam_starts_at_eye_height() {
        use crate::common::class::body_center_from_feet;

        let feet = Vec3::new(2.0, 3.0, -1.0);
        let origin = eye(body_center_from_feet(feet), Stance::Standing, Duck::default(), TALLEST_CLASS_EYE_HEIGHT);

        assert!((origin.y - feet.y - TALLEST_CLASS_EYE_HEIGHT).abs() < 1e-5, "at {origin:?}");
        assert!((origin.xz() - feet.xz()).length() < 1e-5);
    }
}
