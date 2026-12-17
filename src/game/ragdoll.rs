//! What is left of a body once it stops holding itself up.
//!
//! A ragdoll is a second entity spawned in the dying body's pose, and the
//! original is reaped as usual by [`crate::game::death`]. Keeping the same
//! entity would leave a corpse with hitboxes, an id and a camera. It carries
//! the same [`Skeleton`], so [`BodyMeshPlugin`](crate::game::body_mesh) dresses
//! it, and never a
//! [`SkeletonAnimator`](crate::common::skeleton::SkeletonAnimator): the solver
//! here owns its pose.
//!
//! # How it is simulated
//!
//! Position-based dynamics over two points per bone, head and tail. No C
//! library, so it builds for wasm; every constraint is a length, offset or
//! limit the rig already states ([`crate::common::skeleton::joints`]); and it
//! is a function of `(state, dt)` only.
//!
//! Two points cannot express a twist, so each jointed bone carries its twist
//! about its own length as an angle of its own ([`Roll`]), seeded from the pose
//! it died in and held by its joint's `twist` axis as the swing is held by the
//! others. A bone's orientation is the shortest rotation from rest to where it
//! points, then that twist. The one thing the points turn is a hinge's parent
//! ([`ROLL_FOLLOWS`]). The root is the one bone with no joint, every limit is
//! stated against its frame, and no roll is ever read back into it; see
//! [`Ragdoll::root_seed`].
//!
//! The failures here are silent: a corpse that crawls, buzzes, hovers,
//! stretches or windmills an arm. [`LIMIT_RELAXATION`], [`STICK_SPEED`],
//! [`SLEEP_DRIFT`], [`Ragdoll::root_seed`] and the order in [`Ragdoll::step`]
//! each name the symptom they prevent. After changing one, run
//! `every_corpse_settles_however_it_lands`, which drops forty bodies because
//! whether one settles depends on how it lands.
//!
//! Momentum is not conserved: a [`RagdollShove`] is a speed at a point, not an
//! impulse. Mass (a bone's volume) decides how much of the body a shove drags
//! along, not how fast the bone that was hit leaves.
//!
//! # Where the force comes from
//!
//! [`RagdollShove`] names a point and a radius, not a bone: the bones inside
//! the radius are shoved and the joints drag the rest, so one message serves a
//! bullet and an explosion. [`fire_hitscan`] writes one for every hit; the
//! fatal one lands on the corpse raised earlier in the same tick.
//!
//! # Gibs
//!
//! A body killed by a projectile's direct hit is [`BlownApart`]: whichever of
//! its hips, torso and head is nearest the blast goes, with its parent and
//! children, and each piece left is a corpse of its own
//! ([`Ragdoll::blown_apart`]). The explode key loses the torso whatever is
//! nearest ([`BlownApart::Torso`]). A headshot that kills loses the head alone
//! and leaves one piece, whose neck fountains ([`BlownApart::Head`],
//! [`Ragdoll::stump`]). A piece is a `Ragdoll` over the whole rig that
//! keeps only its own bones, so the wire and the mesh cache need nothing new.
//! A splash kill leaves a whole corpse.
//!
//! A piece striking a surface faster than [`GIB_SPLAT_SPEED`] writes a
//! [`GibImpact`], which [`crate::game::decal`] turns into blood. Every machine
//! steps its own copy of each piece, so each finds its own impacts and nothing
//! is sent.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::app_mode::AppMode;
use crate::common::net::NetSystems;
use crate::common::class::ClassBuilds;
use crate::common::skeleton::rig::{humanoid, Build, PosedBone, Scratch, BONES_ON_THE_STACK};
use crate::common::damage::{falloff, PlayerId};
use crate::common::movement_rules::MovementRules;
use crate::common::skeleton::joints::{turn_to, twist_of};
use crate::common::skeleton::{Bone, Pose, Skeleton};
use crate::common::player_color::PlayerColor;
use crate::common::team::Team;
use crate::game::body_mesh::BodyTint;
use crate::game::collision::{CollisionWorld, Nearby, Touched};
use crate::game::death::{announce_the_dead, reap_the_dead, Dying};
use crate::game::player::PhysicsBody;
use crate::game::skeleton::{skeleton_root, SkeletonRoot};

/// How long a corpse lies there, in seconds of game time, so corpses do not
/// age in the editor.
///
/// Not tied to the body that left it, and it outlasts the respawn delay, so a
/// player may have two. Only the round ends it early.
pub const RAGDOLL_LIFETIME: f32 = 10.0;

/// Constraint passes per tick. PBD stiffness is this number; eight keeps a leg
/// from visibly stretching.
const SOLVER_ITERATIONS: usize = 8;

/// Fraction of speed lost per tick. Numerical damping, not air resistance, so
/// constraint corrections do not feed energy back in.
const DRAG: f32 = 0.02;

/// Fraction of a contact point's sideways speed lost per tick. Gentle, so a
/// body thrown at a floor skids; [`STICK_SPEED`] is what stops it.
const FRICTION: f32 = 0.12;

/// Below this sliding speed, in meters per second, a contact point stops.
///
/// The solver leaks a fraction of a millimeter of sideways drift every tick,
/// and kinetic friction only removes a fraction of it, so without this a
/// corpse creeps across the room and never sleeps.
const STICK_SPEED: f32 = 0.25;

/// How far a bone is moved toward what its joint allows, per pass.
///
/// A hard projection fights the distance constraints and the limb oscillates
/// forever, especially at hinges. Partway, the two settle; over
/// [`SOLVER_ITERATIONS`] passes the remaining violation is a fraction of a
/// percent.
const LIMIT_RELAXATION: f32 = 0.5;

/// See [`Ragdoll::take_back_turn`]: a share of the sum of the body's moments of inertia added to
/// each, so a turn about an axis it has little inertia about is mostly left alone.
const TURN_BACK_PADDING: f32 = 0.01;

/// Per pass, the share of a hinge's bend out of its plane taken up by turning its parent's twist
/// rather than by pushing the bone back into the plane, at a right-angle bend; less as it
/// straightens, since a straight limb says nothing about its plane. Without it a twist is never
/// turned by anything, and a knee lying across a floor it cannot fold against flails rather than
/// rolling its thigh to fold along it.
const ROLL_FOLLOWS: f32 = 0.5;

/// How far, in meters, the furthest point may drift over [`SLEEP_AFTER`]
/// before a corpse counts as settled.
///
/// A distance rather than a speed: a PBD body at rest buzzes by a few
/// millimeters a tick forever, which reads as motion when measured as speed.
const SLEEP_DRIFT: f32 = 0.02;

/// Seconds it has to stay that still before it stops being simulated. A
/// shove wakes it.
const SLEEP_AFTER: f32 = 0.5;

/// Seconds of age before which the momentum the joint limits add is kept.
///
/// While a blast's throw plays out, the limits carry the shove from the bones
/// it reached to the rest; taken back from the start, a leg under a torso blast
/// was pressed into the floor rather than thrown along it.
const LIMITS_KEEP_MOMENTUM: f32 = 0.5;

/// Seconds of age after which a corpse lying on something is damped harder and
/// judged settled more loosely, ramping in over [`DROWSY_RAMP`].
///
/// A backstop, not a cure: a crumpled body whose joint limits the floor will
/// not let it meet (a knee folded past its stop while lying on its side) can
/// flail for the whole of [`RAGDOLL_LIFETIME`], since only a hinge turns its
/// parent's roll and nothing turns the root's.
const DROWSY_AFTER: f32 = 3.0;

/// Seconds over which the drowsiness comes fully in.
const DROWSY_RAMP: f32 = 3.0;

/// Fraction of each tick's move lost fully drowsy, and of the speed read back
/// from what is left, on top of [`DRAG`].
const DROWSY_DRAG: f32 = 0.25;

/// [`SLEEP_DRIFT`] is multiplied by up to this, fully drowsy.
const DROWSY_DRIFT: f32 = 3.0;

/// Meters per second into a surface above which a piece of a body leaves
/// blood where it strikes.
pub const GIB_SPLAT_SPEED: f32 = 2.0;

/// Bounds on a bone's collision sphere radius, in meters, derived from its
/// thickness. Floored because a point with no size tunnels; capped because a
/// torso-sized sphere wedges in doorways.
const POINT_RADIUS: (f32, f32) = (0.04, 0.14);

/// Which way a shove pushes what it reaches.
///
/// A bullet pushes everything the same way; an explosion pushes each bone away
/// from it. An explosion written as `Along` slides a corpse sideways instead
/// of throwing it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Push {
    /// A fixed direction; the vector's length is the speed at the center.
    Along(Vec3),
    /// Away from the shove's point, at this speed at the center. A bone
    /// exactly at the center is left alone.
    Outward(f32),
}

/// A body being pushed about, at a point.
///
/// `push` is the speed, in meters per second, the bone at `at` is knocked to,
/// not an impulse to be divided by a mass.
#[derive(Message, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RagdollShove {
    /// World space.
    pub at: Vec3,
    /// Direction and speed at the center.
    pub push: Push,
    /// Falls off linearly to nothing at the edge.
    pub radius: f32,
}

/// A piece of a body striking a surface faster than [`GIB_SPLAT_SPEED`].
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub struct GibImpact {
    /// On the surface, world space.
    pub at: Vec3,
    /// Out of the surface.
    pub normal: Vec3,
    /// Meters per second.
    pub velocity: Vec3,
}

/// What a corpse was built from: the [`Build`] taken off the dying body's own [`Skeleton`], since
/// a `Skeleton` never crosses the wire. Read off the rig rather than a class, because not every
/// body has a class.
#[derive(Component, Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorpseBuild(pub Build);

/// So the death cam can find its own. Only a player's corpse has one; of a
/// body blown apart, only its largest piece.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorpseOf(pub PlayerId);

/// On a corpse, or every piece of one, whose body was on fire when it died.
#[derive(Component, Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiedBurning;

// Fraction of the head length from the neck to the loose hat proxy's base.
const HAT_SHIFT: f32 = 0.65;

/// A corpse.
#[derive(Component, Debug, Clone, Serialize, Deserialize)]
#[require(crate::common::net::Networked, crate::game::sun_map::FineShadowCaster)]
pub struct Ragdoll {
    // Travel with the physics seed, even when the player has already despawned.
    pub(crate) class: Option<crate::common::class::Class>,
    pub(crate) cosmetics: crate::game::hat::Cosmetics,
    pub(crate) hat_only: bool,
    /// Two per bone, in [`Skeleton::bones`] order: `2i` is bone `i`'s head and
    /// `2i + 1` its tail.
    points: Vec<Point>,
    /// Per bone, in [`Skeleton::bones`] order: its twist from its joint's rest. Unused for a bone
    /// with no joint, whose frame is [`Ragdoll::root_seed`]'s.
    roll: Vec<Roll>,
    /// The root bone's orientation at the moment of death.
    ///
    /// Two points cannot express a roll, and for the root that roll is the
    /// frame every limit is stated against. Never written after death: reading
    /// the roll off the hips each solve closes a loop (roll sets the leg
    /// limits, the limits move the legs, the legs move the hips) with gain, and
    /// over forty drops more than a third of corpses slid forever.
    ///
    /// Swung onto wherever the pelvis points instead, it has no path back in.
    /// The cost is that a roll about the pelvis's own axis after death keeps
    /// the knee plane it died with.
    root_seed: Quat,
    /// Seconds of game time.
    age: f32,
    /// How long every point has stayed within [`SLEEP_DRIFT`] of `anchor`.
    resting: f32,
    /// Where the points were when last judged to have moved.
    anchor: Vec<Vec3>,
    /// Settled, and no longer being solved.
    asleep: bool,
    /// Per bone, in [`Skeleton::bones`] order: whether this corpse has it.
    kept: Vec<bool>,
    /// The bone every kept bone hangs from: 0 for a whole body, and for a
    /// piece the one bone whose parent it lacks. `root_seed` is this bone's.
    root: usize,
    /// Where the bones a blast took were, in world space. On the first piece
    /// only, so each body bursts once.
    torn_at: Option<Vec3>,
    /// The bone whose tail a lost head hung from, on the piece that keeps it.
    #[serde(default)]
    stump: Option<usize>,
    /// The fastest strike in the last [`Ragdoll::step`], for a piece only,
    /// until [`report_gib_impacts`] takes it.
    #[serde(skip)]
    struck: Option<GibImpact>,
    /// Touching a surface at the end of the last step. A piece strikes only
    /// on arriving, so a leg landing foot, knee, then hip is one strike.
    #[serde(skip)]
    grounded: bool,
    /// Per bone, where it pointed in its own rest frame at the end of the last step, so
    /// [`Ragdoll::drive_joints`] can read how fast it turns against its parent. Empty until a step
    /// has run.
    #[serde(skip)]
    last_local: Vec<Vec3>,
}

/// The body is torn apart as it dies. Never sent, since the pieces are.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub enum BlownApart {
    /// A projectile's direct hit here, in world space: the nearest of the
    /// hips, torso and head goes.
    Nearest(Vec3),
    /// The torso goes, or the hips on a rig whose torso is its root.
    Torso,
    /// A headshot: the head goes, and what hangs from it, but not its parent,
    /// which is left to fountain ([`Ragdoll::stump`]).
    Head,
}

/// A body that has already had its corpse made.
///
/// [`raise_ragdolls`] runs just before reaping, so it should never see a body
/// twice, but that order is set elsewhere and breaking it would add a corpse a
/// tick.
#[derive(Component, Debug)]
pub struct Ragdolled;

/// What [`Ragdoll::nudge`] changes.
#[derive(Clone, Copy)]
enum Moves {
    Positions,
    Velocities,
}

/// One end of one bone, under Verlet integration.
///
/// Velocity is the gap between `at` and `previous`, so a constraint that moves
/// a point changes its velocity with nothing written.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Point {
    at: Vec3,
    previous: Vec3,
    /// Zero would pin the point. Nothing is pinned today.
    inverse_mass: f32,
    /// Half-extents of the box it collides as.
    half: Vec3,
}

/// A bone's twist about its own length from its joint's rest, radians in `-π..=π`, under Verlet
/// integration as a [`Point`] is.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct Roll {
    at: f32,
    previous: f32,
}

impl Ragdoll {
    /// Take the pose a body is standing in and let go of it.
    ///
    /// `root` is the skeleton root (the feet) in world space. `carried` is the
    /// last tick's displacement, so a corpse keeps a runner's momentum.
    pub fn from_body(skeleton: &Skeleton, pose: &Pose, root: &Transform, carried: Vec3) -> Ragdoll {
        Ragdoll::from_posed(skeleton, &skeleton.posed_bones(pose, root), carried)
    }

    /// [`Ragdoll::from_body`], torn apart by a blast at `at`: whichever of the
    /// hips, torso and head ([`deletable`]) is nearest it is lost with its
    /// parent and children, and every connected piece left is a corpse. Empty
    /// if nothing is left.
    ///
    /// Each piece keeps the whole body's masses, so a hand is as light as it
    /// was on the arm.
    pub fn blown_apart(skeleton: &Skeleton, pose: &Pose, root: &Transform, carried: Vec3, at: Vec3) -> Vec<Ragdoll> {
        Ragdoll::torn(skeleton, pose, root, carried, BlownApart::Nearest(at))
    }

    /// [`Ragdoll::blown_apart`], with the part lost chosen by `how`.
    pub fn torn(skeleton: &Skeleton, pose: &Pose, root: &Transform, carried: Vec3, how: BlownApart) -> Vec<Ragdoll> {
        Ragdoll::tear(Ragdoll::from_body(skeleton, pose, root, carried), skeleton, pose, root, how)
    }

    /// [`Ragdoll::torn`], tearing `whole`, a corpse made from the body in `pose` at `root` and
    /// perhaps [`Ragdoll::seated`] since, so that every piece is seated as the body was.
    pub fn tear(whole: Ragdoll, skeleton: &Skeleton, pose: &Pose, root: &Transform, how: BlownApart) -> Vec<Ragdoll> {
        let posed = skeleton.posed_bones(pose, root);
        let bones = skeleton.bones();
        let Some(struck) = lost_bone(skeleton, &posed, how) else {
            return Vec::new();
        };

        let mut kept = vec![true; bones.len()];
        kept[struck] = false;
        let stump = match how {
            // Parents first, so one pass takes every descendant.
            BlownApart::Head => {
                for (index, bone) in bones.iter().enumerate() {
                    if bone.parent.is_some_and(|parent| !kept[parent]) {
                        kept[index] = false;
                    }
                }
                bones[struck].parent
            }
            _ => {
                if let Some(parent) = bones[struck].parent {
                    kept[parent] = false;
                }
                for (index, bone) in bones.iter().enumerate() {
                    if bone.parent == Some(struck) {
                        kept[index] = false;
                    }
                }
                None
            }
        };

        // Parents first, so a bone's piece is its parent's unless the parent
        // is gone, in which case it starts a piece of its own.
        let mut piece = vec![usize::MAX; bones.len()];
        for (index, bone) in bones.iter().enumerate() {
            if !kept[index] {
                continue;
            }
            piece[index] = match bone.parent {
                Some(parent) if kept[parent] => piece[parent],
                _ => index,
            };
        }

        let lost: Vec<Vec3> = (0..bones.len())
            .filter(|&index| !kept[index])
            .map(|index| (posed[index].head + posed[index].tail) * 0.5)
            .collect();
        let torn_at = lost.iter().sum::<Vec3>() / lost.len() as f32;

        (0..bones.len())
            .filter(|&index| piece[index] == index)
            .enumerate()
            .map(|(nth, root)| Ragdoll {
                root_seed: posed[root].rotation,
                kept: piece.iter().map(|&of| of == root).collect(),
                root,
                torn_at: (nth == 0).then_some(torn_at),
                stump: stump.filter(|&stump| piece[stump] == root),
                ..whole.clone()
            })
            .collect()
    }

    fn from_posed(skeleton: &Skeleton, posed: &[PosedBone], carried: Vec3) -> Ragdoll {
        let mut points = Vec::with_capacity(posed.len() * 2);
        let roll = skeleton
            .bones()
            .iter()
            .zip(posed)
            .map(|(bone, at)| {
                let rest = bone.parent.map_or(Quat::IDENTITY, |parent| posed[parent].rotation) * bone.rest;
                let twist = twist_of(rest.inverse() * at.rotation);
                Roll { at: twist, previous: twist }
            })
            .collect();

        for bone in posed {
            // A bone's own volume, halved between its ends.
            let mass = (bone.thickness.x * bone.thickness.y * bone.length).max(1.0e-5) * 0.5;
            let radius = (bone.thickness.min_element() * 0.5).clamp(POINT_RADIUS.0, POINT_RADIUS.1);
            for at in [bone.head, bone.tail] {
                points.push(Point {
                    at,
                    previous: at - carried,
                    inverse_mass: 1.0 / mass,
                    half: Vec3::splat(radius),
                });
            }
        }

        // Normalized so a whole body weighs one, so the shove constants mean
        // the same for every build.
        let total: f32 = points.iter().map(|point| 1.0 / point.inverse_mass).sum();
        for point in &mut points {
            point.inverse_mass *= total;
        }

        Ragdoll {
            class: None,
            cosmetics: Default::default(),
            hat_only: false,
            roll,
            root_seed: posed[0].rotation,
            anchor: points.iter().map(|point| point.at).collect(),
            points,
            age: 0.0,
            resting: 0.0,
            asleep: false,
            kept: vec![true; posed.len()],
            root: 0,
            torn_at: None,
            stump: None,
            struck: None,
            grounded: false,
            last_local: Vec::new(),
        }
    }

    /// One tick: fall, hit things, and be pulled back into shape.
    ///
    /// Velocity is read back off where the body ended up, not written during
    /// the move. Otherwise a foot lifted out of the floor picks up an upward
    /// velocity for having been lifted.
    /// `fall` is the vertical acceleration, negative down.
    pub fn step(&mut self, skeleton: &Skeleton, world: &CollisionWorld, fall: f32, dt: f32) {
        self.age += dt;
        self.struck = None;
        if self.asleep {
            return;
        }

        let mut started = Scratch::<Vec3, POINTS_ON_THE_STACK>::new(self.points.len(), Vec3::ZERO);
        for (was, point) in started.iter_mut().zip(&self.points) {
            *was = point.at;
        }
        let mut touching = Scratch::<Touched, POINTS_ON_THE_STACK>::new(self.points.len(), Touched::default());
        let mut rolled = Scratch::<f32, BONES_ON_THE_STACK>::new(self.roll.len(), 0.0);
        for (was, roll) in rolled.iter_mut().zip(&mut self.roll) {
            *was = roll.at;
            roll.at += turn_to(roll.previous, roll.at) * (1.0 - DRAG);
        }

        let fall = Vec3::Y * fall * dt * dt;
        let kept = &self.kept;
        let striking = kept.contains(&false) && !self.grounded && dt > 0.0;
        let mut struck: Option<(f32, GibImpact)> = None;
        for (point, contact) in kept_points(kept, self.points.iter_mut().zip(touching.iter_mut())) {
            let carried = (point.at - point.previous) * (1.0 - DRAG);
            let moving = carried + fall;
            // Swept: a point thrown by an explosion can cover more than a wall's
            // thickness in a tick.
            let (moved, touched) = world.slide(point.at, point.half, moving);
            // Measured on the swept move, before the rig and the walls are
            // solved: the solve stops a point, and a stopped point struck
            // nothing.
            if striking {
                for normal in touched.iter() {
                    let speed = -moving.dot(normal) / dt;
                    if speed > GIB_SPLAT_SPEED && struck.is_none_or(|(fastest, _)| speed > fastest) {
                        let at = moved - normal * point.half.x;
                        struck = Some((speed, GibImpact { at, normal, velocity: moving / dt }));
                    }
                }
            }
            *contact = touched;
            point.at = moved;
        }
        self.struck = struck.map(|(_, impact)| impact);

        // Where each point was last known clear of the walls. Cleared here
        // once, for a point the world moved onto, so the passes need only
        // sweep from it.
        let mut clear = Scratch::<_, POINTS_ON_THE_STACK>::new(self.points.len(), (Vec3::ZERO, None));
        for ((point, contact), clear) in kept_points(kept, self.points.iter_mut().zip(touching.iter_mut()).zip(clear.iter_mut())) {
            let nearby = world.nearby(point.at, point.half);
            let out = nearby.as_ref().and_then(|area| area.resolve(world, point.at, point.half))
                .unwrap_or_else(|| world.depenetrate(point.at, point.half));
            let pushed = out - point.at;
            if pushed.length_squared() > 1.0e-12 {
                contact.add(pushed.normalize());
            }
            point.at = out;
            *clear = (out, nearby);
        }

        // The walls are solved with the rig, not before or after. Rig last,
        // and a foot is pushed back through the floor a little further each
        // tick (a swept move only stops crossings) and the corpse crawls.
        // Walls last, and nothing restores a bone's length, so it stretches.
        //
        // Walls go last within a pass so nothing ends a tick inside one. A
        // bone left slightly the wrong length does not show, because
        // [`Ragdoll::pose`] draws through forward kinematics.
        // A gib retains the full rig for drawing. During the solve, visit
        // just its own endpoints in parent order. Mass and rest distances
        // are invariant across passes.
        let mut indices = Scratch::<usize, POINTS_ON_THE_STACK>::new(self.points.len(), 0);
        let mut offsets = Scratch::<(f32, f32), BONES_ON_THE_STACK>::new(kept.len(), (0., 0.));
        let mut count = 0;
        for (i, bone) in skeleton.bones().iter().enumerate() {
            if !kept[i] {
                continue;
            }
            indices[count] = 2 * i;
            indices[count + 1] = 2 * i + 1;
            count += 2;
            if let Some(parent) = bone.parent.filter(|&p| kept[p]) {
                let from_tail = bone.head - Vec3::Y * skeleton.bones()[parent].length;
                offsets[i] = (bone.head.length(), from_tail.length());
            }
        }
        let active = &indices[..count];
        let mass = self.mass();
        let root = self.root_frame();
        let mut added = Scratch::<Vec3, POINTS_ON_THE_STACK>::new(self.points.len(), Vec3::ZERO);
        let mut frames = Scratch::<Quat, BONES_ON_THE_STACK>::new(kept.len(), Quat::IDENTITY);
        for _ in 0..SOLVER_ITERATIONS {
            self.hold_together(skeleton, active, &offsets);
            let limited = self.hold_joints(skeleton, root, &touching, active, &mut frames, &mut added);
            self.take_back_turn(&added, Moves::Positions, false, active, mass);
            // Where a limit and the distances disagree, the limits add
            // momentum every pass, the same way, and a leg skated across a
            // floor at 0.6 m/s on it. The whole piece moving back changes no
            // length or angle.
            if self.age > LIMITS_KEEP_MOMENTUM {
                self.shift(-limited / mass, active);
            }
            self.clear_walls(world, &mut touching, &mut clear, active);
        }

        self.hold_still(skeleton, world, &touching, &mut clear, &started, dt, active, &offsets);

        self.grounded = touching.iter().any(|contact| !contact.is_empty());
        let drowsy = if self.grounded { ((self.age - DROWSY_AFTER) / DROWSY_RAMP).clamp(0.0, 1.0) } else { 0.0 };
        self.settle(dt, drowsy);

        let kept = &self.kept;
        for ((point, was), contact) in kept_points(kept, self.points.iter_mut().zip(started.iter()).zip(touching.iter())) {
            // Its move as well as its speed: a solve that does not converge
            // walks a piece along a little every tick with no speed carried.
            point.at = *was + (point.at - *was) * (1.0 - drowsy * DROWSY_DRAG);
            let mut velocity = point.at - *was;
            // Into the surface and off it alike: a bounce is not wanted.
            for normal in contact.iter() {
                velocity -= normal * velocity.dot(normal);
            }
            // Friction is the only thing that takes angular momentum away, so
            // a corpse that lands spinning stops.
            if !contact.is_empty() {
                velocity *= 1.0 - FRICTION;
                if velocity.length() < STICK_SPEED * dt {
                    velocity = Vec3::ZERO;
                }
            }
            point.previous = point.at - velocity * (1.0 - drowsy * DROWSY_DRAG);
        }
        for (roll, was) in self.roll.iter_mut().zip(rolled.iter()) {
            let turned = turn_to(*was, roll.at) * (1.0 - drowsy * DROWSY_DRAG);
            roll.at = turn_to(0.0, *was + turned);
            roll.previous = roll.at - turned * (1.0 - drowsy * DROWSY_DRAG);
        }
        self.drive_joints(skeleton, drowsy, active, mass);
    }

    /// The soft stops and damping, as changes to each joint's turn relative to its parent, once a
    /// tick once the bones are where they end up. As velocities rather than moves, the damping
    /// works against the spring wherever the joint is, so a joint sprung back slows rather than
    /// carrying the spring's speed through its range. Each is a turn of the bone about its middle
    /// and the opposite turn of its parent, so no joint propels or spins the corpse.
    fn drive_joints(&mut self, skeleton: &Skeleton, drowsy: f32, active: &[usize], mass: f32) {
        let bones = skeleton.bones();
        let root = self.root_frame();
        let mut frames = Scratch::<Quat, BONES_ON_THE_STACK>::new(bones.len(), Quat::IDENTITY);
        let fresh = self.last_local.len() != bones.len();
        if fresh {
            self.last_local = vec![Vec3::Y; bones.len()];
        }
        let mut added = Scratch::<Vec3, POINTS_ON_THE_STACK>::new(self.points.len(), Vec3::ZERO);
        for (was, point) in added.iter_mut().zip(&self.points) {
            *was = point.previous;
        }
        let mut momentum = Vec3::ZERO;
        // Faded out as the corpse grows drowsy: a joint the floor will not let reach its soft stop
        // otherwise keeps rolling the body over.
        let tuning = skeleton.ragdoll();
        let spring = |depth: f32| (tuning.spring[0] + (tuning.spring[1] - tuning.spring[0]) * depth * depth) * (1.0 - drowsy);
        let damping = |depth: f32, spring: f32| {
            let past = if depth > 0.0 { tuning.spring_damping * 2.0 * spring.sqrt() } else { 0.0 };
            (tuning.damping + past).min(1.0)
        };
        for (index, bone) in bones.iter().enumerate() {
            if !self.kept[index] {
                frames[index] = loose_frame(bone, &frames[..index]);
                continue;
            }
            let (rest, world, _) = self.frame(index, bone, &frames[..index], root);
            frames[index] = world;
            if !bone.parent.is_some_and(|parent| self.kept[parent]) {
                continue;
            }
            let along = self.points[index * 2 + 1].at - self.points[index * 2].at;
            let Some(local) = (rest.inverse() * along).try_normalize() else { continue };
            let turning = if fresh { Vec3::ZERO } else { local - self.last_local[index] };
            self.last_local[index] = local;
            let constraint = &bone.constraint;
            let depth = constraint.depth(local);
            let pull = if depth > 0.0 { spring(depth) } else { 0.0 };
            let change = (constraint.nearest_soft(local) - local) * pull - turning * damping(depth, pull);
            let push = rest * change * bone.length / self.points[index * 2 + 1].inverse_mass;
            self.nudge(index * 2 + 1, push, Moves::Velocities);
            momentum += push;

            let twist = &constraint.twist;
            let roll = &mut self.roll[index];
            let depth = twist.depth(roll.at);
            let pull = if depth > 0.0 { spring(depth) } else { 0.0 };
            let turned = turn_to(roll.previous, roll.at);
            roll.previous -= turn_to(roll.at, twist.soft_clamp(roll.at)) * pull - turned * damping(depth, pull);
        }
        // A joint pushes only its child, so the push it gives the whole body is taken back off all
        // of it, or a joint pressed against the floor walks the corpse across it.
        let back = momentum / mass;
        for point in kept_points(&self.kept, self.points.iter_mut()) {
            point.previous += back;
        }
        // Lying still, the floor takes the torque a joint pressing on it gives the body, and
        // turning the body back about a level axis walked it across the floor.
        for (change, point) in added.iter_mut().zip(&self.points) {
            *change -= point.previous;
        }
        self.take_back_turn(&added, Moves::Velocities, drowsy > 0.0, active, mass);
    }

    /// Undo the turn of the whole body that `added`, a change to each point (a move or a change
    /// of speed), makes about its center of mass, by turning every point back together. Changes
    /// no length or joint angle, so it leaves what the joints did and takes away only the spin
    /// they gave the body: a joint acts on its child alone, with nothing pushing back on its
    /// parent, and pushing back on the parent directly sent short parents like the pelvis flying.
    fn take_back_turn(&mut self, added: &[Vec3], moves: Moves, upright_only: bool, active: &[usize], mass: f32) {
        let mut center = Vec3::ZERO;
        for &i in active {
            let point = &self.points[i];
            center += point.at / point.inverse_mass;
        }
        if mass <= 0.0 {
            return;
        }
        center /= mass;
        let mut turn = Vec3::ZERO;
        let mut inertia = Mat3::ZERO;
        for &i in active {
            let point = &self.points[i];
            let change = &added[i];
            let arm = point.at - center;
            let weight = 1.0 / point.inverse_mass;
            turn += arm.cross(*change) * weight;
            inertia += (Mat3::IDENTITY * arm.length_squared() - Mat3::from_cols(arm * arm.x, arm * arm.y, arm * arm.z)) * weight;
        }
        if upright_only {
            // About the vertical alone, which moves every point along a level floor, never into it.
            let about = inertia.y_axis.y;
            if about > 1.0e-9 {
                self.turn_every_point(Vec3::Y * (turn.y / about), center, moves, active);
            }
            return;
        }
        // A straight limb has almost no inertia about its length, and undoing a turn about it
        // exactly spins it like a drill; so each axis is padded by a share of the largest.
        let padding = (inertia.x_axis.x + inertia.y_axis.y + inertia.z_axis.z) * TURN_BACK_PADDING;
        let inertia = inertia + Mat3::IDENTITY * padding;
        if inertia.determinant().abs() < 1.0e-12 {
            return;
        }
        self.turn_every_point(inertia.inverse() * turn, center, moves, active);
    }

    /// Every kept point turned back by `back` (radians, or radians a tick) about `center`.
    fn turn_every_point(&mut self, back: Vec3, center: Vec3, moves: Moves, active: &[usize]) {
        for &i in active {
            let point = &mut self.points[i];
            let undo = back.cross(point.at - center);
            match moves {
                Moves::Positions => point.at -= undo,
                Moves::Velocities => point.previous += undo,
            }
        }
    }

    /// Point `index` given `push`, a momentum: as a move, or as a change of speed.
    fn nudge(&mut self, index: usize, push: Vec3, moves: Moves) {
        let point = &mut self.points[index];
        match moves {
            Moves::Positions => point.at += push * point.inverse_mass,
            Moves::Velocities => point.previous -= push * point.inverse_mass,
        }
    }

    /// Static friction: a point touching something that slid less than
    /// [`STICK_SPEED`] along it this tick goes back to where it started along
    /// it, then the bones are pulled back to length once.
    ///
    /// The solve moves a resting point a little every tick, always the same
    /// way; stopping only its velocity let corpses walk a few centimeters a
    /// second. A point moved after the solve leaves its bones the wrong
    /// length, hence the last pull.
    fn hold_still(
        &mut self,
        skeleton: &Skeleton,
        world: &CollisionWorld,
        touching: &[Touched],
        clear: &mut [(Vec3, Option<Nearby<'_>>)],
        started: &[Vec3],
        dt: f32,
        active: &[usize],
        offsets: &[(f32, f32)],
    ) {
        let mut any = false;
        let kept = &self.kept;
        for ((point, contact), was) in kept_points(kept, self.points.iter_mut().zip(touching).zip(started)) {
            if contact.is_empty() {
                continue;
            }
            let mut across = point.at - *was;
            for normal in contact.iter() {
                across -= normal * across.dot(normal);
            }
            if across.length() < STICK_SPEED * dt {
                point.at -= across;
                any = true;
            }
        }
        if any {
            self.hold_together(skeleton, active, offsets);
            let mut contacts = Scratch::<Touched, POINTS_ON_THE_STACK>::new(self.points.len(), Touched::default());
            self.clear_walls(world, &mut contacts, clear, active);
        }
    }

    /// The mass of the bones this corpse keeps, which is one for a whole body.
    fn mass(&self) -> f32 {
        kept_points(&self.kept, self.points.iter()).map(|point| 1.0 / point.inverse_mass).sum()
    }

    /// Every kept point moved by `by`.
    fn shift(&mut self, by: Vec3, active: &[usize]) {
        for &i in active {
            self.points[i].at += by;
        }
    }

    /// Knock the bones near `at` along `push`, falling off to nothing at
    /// `radius`.
    ///
    /// `dt` because velocity is the gap between two positions.
    pub fn shove(&mut self, at: Vec3, push: Push, radius: f32, dt: f32) {
        if radius <= 0.0 {
            return;
        }

        let mut touched = false;
        for point in kept_points(&self.kept, self.points.iter_mut()) {
            let reach = falloff(point.at.distance(at), radius);
            if reach <= 0.0 {
                continue;
            }
            let along = match push {
                Push::Along(direction) => direction,
                // A bone exactly at the center is left for its neighbors to
                // drag out.
                Push::Outward(speed) => (point.at - at).normalize_or_zero() * speed,
            };
            // Subtracted from `previous`, which is how velocity is stored.
            point.previous -= along * reach * dt;
            touched = true;
        }

        if touched {
            self.asleep = false;
            self.resting = 0.0;
            for (point, anchor) in self.points.iter().zip(&mut self.anchor) {
                *anchor = point.at;
            }
        }
    }

    /// Seconds of game time this corpse has lain here.
    pub fn age(&self) -> f32 {
        self.age
    }

    /// The root bone's head, in world space; for a piece of a body, the head
    /// of the bone it hangs from.
    pub fn pelvis(&self) -> Vec3 {
        self.points[self.root * 2].at
    }

    /// Whether this corpse has bone `index`.
    pub fn keeps(&self, index: usize) -> bool {
        self.kept.get(index).copied().unwrap_or(false)
    }

    /// The smallest box round every bone this corpse keeps, as its least and
    /// greatest corners in world space.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        (0..self.kept.len())
            .filter(|&index| self.keeps(index))
            .flat_map(|index| {
                let (head, tail) = self.bone_points(index);
                [head, tail]
            })
            .fold(None, |bounds, point| match bounds {
                None => Some((point, point)),
                Some((least, most)) => Some((least.min(point), most.max(point))),
            })
    }

    pub fn bones_kept(&self) -> usize {
        self.kept.iter().filter(|&&kept| kept).count()
    }

    /// Where the solver has bone `index`'s two ends, in world space.
    ///
    /// Not where the bone is drawn: [`Ragdoll::pose`] goes through forward
    /// kinematics, so the two differ by how far the solve is from converging.
    pub fn bone_points(&self, index: usize) -> (Vec3, Vec3) {
        (self.points[index * 2].at, self.points[index * 2 + 1].at)
    }

    pub fn is_asleep(&self) -> bool {
        self.asleep
    }

    pub fn struck(&self) -> Option<GibImpact> {
        self.struck
    }

    pub fn torn_at(&self) -> Option<Vec3> {
        self.torn_at
    }

    /// Where a lost head hung from and the way the stump points, in world
    /// space: the tail of the head's parent, and along that bone.
    pub fn stump(&self) -> Option<(Vec3, Dir3)> {
        let bone = self.stump?;
        let (head, tail) = (self.points.get(bone * 2)?, self.points.get(bone * 2 + 1)?);
        Some((tail.at, Dir3::new(tail.at - head.at).ok()?))
    }

    pub fn is_grounded(&self) -> bool {
        self.grounded
    }

    /// Where a piece was torn off, in world space, with that point's velocity
    /// in meters per second: the head of its root if the root had a parent, and
    /// the tail of every bone that lost a child. `dt` is the tick length, since
    /// velocity is stored per tick.
    pub fn severed_ends<'a>(&'a self, skeleton: &'a Skeleton, dt: f32) -> impl Iterator<Item = (Vec3, Vec3)> + 'a {
        let bones = skeleton.bones();
        let torn_from_parent = bones
            .get(self.root)
            .and_then(|bone| bone.parent)
            .is_some_and(|parent| !self.keeps(parent))
            .then_some(self.root * 2);
        let lost_a_child = bones
            .iter()
            .enumerate()
            .filter(|&(_, bone)| bone.parent.is_some_and(|parent| self.keeps(parent)))
            .filter(|&(index, _)| !self.keeps(index))
            .filter_map(|(_, bone)| bone.parent)
            .map(|parent| parent * 2 + 1);
        let per_second = if dt > 0.0 { 1.0 / dt } else { 0.0 };
        torn_from_parent
            .into_iter()
            .chain(lost_a_child)
            .filter(|&point| !self.hat_only && point < self.points.len())
            .map(move |point| {
                let point = &self.points[point];
                (point.at, (point.at - point.previous) * per_second)
            })
    }

    /// Where the body is and what shape it is in, as something the rest of the
    /// skeleton layer can draw.
    ///
    /// The corpse's [`Transform`] is unrotated and the orientation goes into
    /// the pose, so a bone's rotation means the same here as on a living body.
    ///
    /// Bones are not placed at the points. Each pair gives a direction and
    /// forward kinematics places the bone, so an unconverged solve draws as a
    /// joint bent slightly too far rather than a gap in an arm.
    pub fn pose(&self, skeleton: &Skeleton) -> (Transform, Pose) {
        let mut pose = Pose::rest();
        let placed = self.pose_into(skeleton, &mut pose);
        (placed, pose)
    }

    /// [`Ragdoll::pose`], written over a pose that already exists.
    ///
    /// What the tick uses: a corpse's `Pose` is rewritten whole every tick it
    /// is awake, and building a fresh one each time is a map grown from empty
    /// per corpse per tick. Every bone is set, so the result is the same pose
    /// whatever was there before.
    pub fn pose_into(&self, skeleton: &Skeleton, pose: &mut Pose) -> Transform {
        let bones = skeleton.bones();
        let mut frames = Scratch::<Quat, BONES_ON_THE_STACK>::new(bones.len(), Quat::IDENTITY);
        pose.lay_out_for(skeleton.layout());
        pose.reset_to_rest();
        let root = self.root_frame();

        for (index, bone) in bones.iter().enumerate() {
            if !self.kept[index] {
                // Left at rest: only its frame matters, as what a piece
                // hanging from it is placed through.
                frames[index] = loose_frame(bone, &frames[..index]);
                continue;
            }
            let (rest, world, _) = self.frame(index, bone, &frames[..index], root);
            // A bone's global rotation is `parent * bone.rest * pose`; `rest`
            // here is the first two.
            skeleton.set_joint(pose, index, rest.inverse() * world);
            frames[index] = world;
        }

        // Forward kinematics puts the root's head at
        // `root.translation + root.rotation * bone.head` with identity rotation.
        // A loose hat uses the head segment as its collision proxy, centered
        // around the crown. Undo that displacement in the fitted model frame.
        let shift = if self.hat_only {
            let (a, b) = self.bone_points(self.root);
            (b - a) * HAT_SHIFT
        } else { Vec3::ZERO };
        if self.root == 0 {
            return Transform::from_translation(self.points[0].at - shift - bones[0].head);
        }
        // A piece's root hangs from bones it lacks, so its head is wherever
        // their rest frames put it; the transform takes up the difference.
        let mut heads = Scratch::<Vec3, BONES_ON_THE_STACK>::new(bones.len(), Vec3::ZERO);
        for (index, bone) in bones.iter().enumerate().take(self.root + 1) {
            heads[index] = match bone.parent {
                Some(parent) => heads[parent] + frames[parent] * bone.head,
                None => bone.head,
            };
        }
        Transform::from_translation(self.points[self.root * 2].at - shift - heads[self.root])
    }

    /// Bone lengths, and the offsets that hold one bone onto the next.
    ///
    /// A joint is two distances: the child's head to both its parent's head
    /// and tail. One alone lets the child orbit, and a hip, which hangs off
    /// the side of the pelvis, would swing round to the front.
    fn hold_together(&mut self, skeleton: &Skeleton, active: &[usize], offsets: &[(f32, f32)]) {
        for pair in active.chunks_exact(2) {
            let head = pair[0];
            let index = head / 2;
            let bone = &skeleton.bones()[index];
            self.pull(head, head + 1, bone.length);
            let Some(parent) = bone.parent.filter(|&parent| self.kept[parent]) else { continue };
            let (a, b) = offsets[index];
            self.pull(parent * 2, head, a);
            self.pull(parent * 2 + 1, head, b);
        }
    }

    /// Bring every bone back inside its joint's hard stops, its twist included. The soft stops
    /// and damping are [`Ragdoll::drive_joints`]'s.
    ///
    /// Parents first (see [`Ragdoll::frame`]). Only the tail moves: moving the
    /// head too would fight the joint constraints and the corpse hums.
    ///
    /// A tail is not pushed into a surface it touches. Otherwise a limit pointing into the floor
    /// and the floor push it back and forth every pass, and the sideways part of each push moves
    /// the corpse across the room.
    ///
    /// Returns the momentum it added, in per-tick units: moving a tail alone is
    /// not balanced by anything. The turn it gives the body the caller takes back
    /// ([`Ragdoll::take_back_turn`]).
    fn hold_joints(
        &mut self, skeleton: &Skeleton, root: Quat, touching: &[Touched],
        active: &[usize], frames: &mut [Quat], added: &mut [Vec3],
    ) -> Vec3 {
        let mut momentum = Vec3::ZERO;
        // Each detached root uses the piece's root rotation. Only kept
        // parents supply frames to constrained children.
        for pair in active.chunks_exact(2) {
            let index = pair[0] / 2;
            let bone = &skeleton.bones()[index];
            let jointed = bone.parent.is_some_and(|parent| self.kept[parent]);
            if jointed {
                let roll = self.roll[index].at;
                let wanted = bone.constraint.twist.clamp(roll);
                self.roll[index].at = turn_to(0.0, roll + turn_to(roll, wanted) * LIMIT_RELAXATION);
            }
            if let Some(parent) = bone.parent.filter(|_| jointed && bone.constraint.is_hinge()) {
                self.roll_toward_the_hinge(index, parent, skeleton, frames);
            }
            let (_, world, direction) = self.frame(index, bone, &frames[..index], root);
            let head = self.points[index * 2].at;

            // The hard stop is reached only partway, per `LIMIT_RELAXATION`.
            let was = (self.points[index * 2 + 1].at - head).normalize_or(direction);
            let eased = was.lerp(direction, LIMIT_RELAXATION).normalize_or(direction);

            let tail = &mut self.points[index * 2 + 1];
            let moved = touching[index * 2 + 1].clip(head + eased * bone.length - tail.at);
            // Only tails move here. Record the actual rounded displacement
            // for torque correction without copying all positions twice.
            let before = tail.at;
            tail.at += moved;
            added[index * 2 + 1] = tail.at - before;
            momentum += moved / tail.inverse_mass;
            frames[index] = world;
        }

        momentum
    }

    /// Turn hinge `index`'s parent's twist toward the plane `index` is bent in, by
    /// [`ROLL_FOLLOWS`], and its frame in `frames` with it. Never a bone with no joint, whose
    /// frame is the root's: reading a roll back into that closes the loop
    /// [`Ragdoll::root_seed`] describes.
    fn roll_toward_the_hinge(&mut self, index: usize, parent: usize, skeleton: &Skeleton, frames: &mut [Quat]) {
        let bones = skeleton.bones();
        if !bones[parent].parent.is_some_and(|grandparent| self.kept[grandparent]) {
            return;
        }
        let bone = &bones[index];
        let along = self.points[index * 2 + 1].at - self.points[index * 2].at;
        let Some(bent) = (frames[parent].inverse() * along).try_normalize() else { return };
        // The side of the plane the hinge folds to, in the parent's frame.
        let flex = bone.constraint.flex;
        let folds = bone.rest * if flex.hard[1] >= -flex.hard[0] { Vec3::Z } else { Vec3::NEG_Z };
        let Some(folds) = folds.xz().try_normalize() else { return };
        // How far the bone stands out of its plane, as the sine of its azimuth from the side it
        // folds to (about the parent's length) times how bent it is. Turning the parent by `t`
        // about its length adds `t` to that azimuth. A sine rather than the angle, so a bone
        // folded the wrong way pulls no harder than one folded sideways, and its pull does not
        // flip sign across the half turn.
        let across = bent.x * folds.y - bent.z * folds.x;
        let twist = &bones[parent].constraint.twist;
        let roll = self.roll[parent].at;
        let next = turn_to(0.0, roll + across * ROLL_FOLLOWS);
        self.roll[parent].at = next;
        frames[parent] *= Quat::from_rotation_y(turn_to(twist.clamp(roll), twist.clamp(next)));
    }

    /// Where bone `index` has ended up: its frame with the joint at rest, the
    /// frame it is actually in, and the direction it points once limited. The
    /// frame it is in is twisted by its [`Roll`] within its hard stops.
    ///
    /// `frames` holds the answer for every earlier bone, so callers walk the
    /// rig parents-first. A limit is stated against where the parent actually
    /// is, not the world.
    fn frame(&self, index: usize, bone: &Bone, frames: &[Quat], root: Quat) -> (Quat, Quat, Vec3) {
        let along = self.points[index * 2 + 1].at - self.points[index * 2].at;

        let Some(parent) = bone.parent.filter(|&parent| self.kept[parent]) else {
            // A root has no joint. A limit against the world would weld the
            // body upright. A piece's root is one too, its parent being gone.
            let direction = along.try_normalize().unwrap_or(root * Vec3::Y);
            let rest = match bone.parent {
                Some(parent) => frames[parent] * bone.rest,
                None => bone.rest,
            };
            return (rest, root, direction);
        };

        // Limits are in the bone's own rest frame, which is why one table
        // covers both sides of the body.
        let rest = frames[parent] * bone.rest;
        let direction = rest * bone.constraint.nearest(rest.inverse() * along);
        let twist = Quat::from_rotation_y(bone.constraint.twist.clamp(self.roll[index].at));
        (rest, Quat::from_rotation_arc(rest * Vec3::Y, direction) * rest * twist, direction)
    }

    /// The root bone's frame now: [`Ragdoll::root_seed`] swung onto wherever its
    /// two points point. Derived from the seed each time, so nothing drifts.
    fn root_frame(&self) -> Quat {
        let along = self.points[self.root * 2 + 1].at - self.points[self.root * 2].at;
        let direction = along.try_normalize().unwrap_or(self.root_seed * Vec3::Y);
        Quat::from_rotation_arc(self.root_seed * Vec3::Y, direction) * self.root_seed
    }

    /// Bring every point the rig moved back out of anything it moved into.
    ///
    /// A point that moved further than its own radius since it was last clear
    /// is swept from there instead: the rig moves points without sweeping them,
    /// and one pulled more than halfway into a thin wall was pushed out of its
    /// far side, leaving a bone through the wall for good. A shorter move
    /// cannot sink a clear point that far into anything, and pushing out costs
    /// half what a sweep does.
    ///
    /// Stopping at or being pushed off a surface counts as contact. Otherwise a
    /// foot the rig keeps pressing into the floor never gets friction and
    /// buzzes forever.
    fn clear_walls(&mut self, world: &CollisionWorld, touching: &mut [Touched], clear: &mut [(Vec3, Option<Nearby<'_>>)], active: &[usize]) {
        for &i in active {
            let point = &mut self.points[i];
            let contact = &mut touching[i];
            let (clear, nearby) = &mut clear[i];
            let moved = point.at - *clear;
            if moved == Vec3::ZERO {
                continue;
            }
            if moved.length_squared() > point.half.x * point.half.x {
                let (swept, touched) = world.slide(*clear, point.half, moved);
                for normal in touched.iter() {
                    contact.add(normal);
                }
                point.at = swept;
            } else {
                let out = nearby.as_ref().and_then(|area| area.resolve(world, point.at, point.half))
                    .unwrap_or_else(|| world.depenetrate(point.at, point.half));
                let pushed = out - point.at;
                if pushed.length_squared() > 1.0e-12 {
                    contact.add(pushed.normalize());
                }
                point.at = out;
            }
            *clear = point.at;
        }
    }

    /// This corpse with every point brought back to the body's side of any
    /// wall between it and the joint it hangs from.
    ///
    /// A body dies in a pose its hull does not bound, so a hand can start
    /// through a wall, or a head through a ceiling and out of the map, and
    /// once there the walls hold it there. Seat a whole body before tearing
    /// it: a piece's own root may be the part through the wall.
    pub fn seated(mut self, skeleton: &Skeleton, world: &CollisionWorld) -> Ragdoll {
        let root = self.root * 2;
        let (at, half) = (self.points[root].at, self.points[root].half);
        self.place(root, world.depenetrate(at, half));
        // Parents first, so each point is swept from one already seated.
        for (index, bone) in skeleton.bones().iter().enumerate() {
            if !self.kept[index] {
                continue;
            }
            if let Some(parent) = bone.parent.filter(|&parent| self.kept[parent]) {
                self.reach(world, parent * 2 + 1, index * 2);
            }
            self.reach(world, index * 2, index * 2 + 1);
        }
        for (anchor, point) in self.anchor.iter_mut().zip(&self.points) {
            *anchor = point.at;
        }
        self
    }

    /// Point `to` moved as far as it gets swept from point `from`.
    fn reach(&mut self, world: &CollisionWorld, from: usize, to: usize) {
        let (target, half) = (self.points[to].at, self.points[to].half);
        // A sweep starting inside a wall sees no wall, and `to` may be larger than `from`.
        let start = world.depenetrate(self.points[from].at, half);
        let (reached, _) = world.slide(start, half, target - start);
        self.place(to, reached);
    }

    /// Point `index` moved to `at`, keeping its velocity.
    fn place(&mut self, index: usize, at: Vec3) {
        let point = &mut self.points[index];
        point.previous += at - point.at;
        point.at = at;
    }

    fn pull(&mut self, a: usize, b: usize, rest: f32) {
        let (wa, wb) = (self.points[a].inverse_mass, self.points[b].inverse_mass);
        let share = wa + wb;
        if share <= 0.0 {
            return;
        }

        let apart = self.points[b].at - self.points[a].at;
        let distance = apart.length();
        // Coincident points have no direction; a later pass will.
        if distance < 1.0e-6 {
            return;
        }

        let correction = apart * ((distance - rest) / distance);
        self.points[a].at += correction * (wa / share);
        self.points[b].at -= correction * (wb / share);
    }

    /// `drowsy` is how far into [`DROWSY_RAMP`] it is, 0 to 1.
    fn settle(&mut self, dt: f32, drowsy: f32) {
        let drift = SLEEP_DRIFT * (1.0 + (DROWSY_DRIFT - 1.0) * drowsy);
        // A lacked bone's points never move, so they never count as drift.
        let drifted = self
            .points
            .iter()
            .zip(&self.anchor)
            .any(|(point, anchor)| point.at.distance_squared(*anchor) > drift * drift);

        if drifted {
            for (point, anchor) in self.points.iter().zip(&mut self.anchor) {
                *anchor = point.at;
            }
            self.resting = 0.0;
            return;
        }

        self.resting += dt;
        if self.resting >= SLEEP_AFTER {
            self.asleep = true;
        }
    }
}

/// Solver points kept on the stack: two per bone.
const POINTS_ON_THE_STACK: usize = BONES_ON_THE_STACK * 2;

/// The items of `points`, one per solver point, whose bone is `kept`.
fn kept_points<'a, T>(kept: &'a [bool], points: impl Iterator<Item = T> + 'a) -> impl Iterator<Item = T> + 'a {
    points.enumerate().filter(|(index, _)| kept[index / 2]).map(|(_, item)| item)
}

/// The frame of a bone a corpse lacks: its parent's with the joint at rest.
fn loose_frame(bone: &Bone, frames: &[Quat]) -> Quat {
    bone.parent.map_or(Quat::IDENTITY, |parent| frames[parent]) * bone.rest
}

/// The bones a blast may take: the hips (the root), the torso (the anatomy's
/// `carry`) and the head. Asked of the anatomy, so a rig file's are its own;
/// a rig naming one bone twice offers it once.
fn deletable(skeleton: &Skeleton) -> impl Iterator<Item = usize> {
    let anatomy = skeleton.anatomy();
    let (torso, head) = (anatomy.carry, anatomy.head);
    let hips = (!skeleton.bones().is_empty()).then_some(0);
    let head = head.filter(|&head| Some(head) != torso && Some(head) != hips);
    let torso = torso.filter(|&torso| Some(torso) != hips);
    hips.into_iter().chain(torso).chain(head)
}

/// The bone [`Ragdoll::torn`] removes, with its parent and children.
fn lost_bone(skeleton: &Skeleton, posed: &[PosedBone], how: BlownApart) -> Option<usize> {
    match how {
        BlownApart::Nearest(at) => deletable(skeleton)
            .min_by(|&a, &b| distance_to_bone(at, &posed[a]).total_cmp(&distance_to_bone(at, &posed[b]))),
        BlownApart::Torso => skeleton.anatomy().carry.or_else(|| deletable(skeleton).next()),
        // Not the root: a body is never all head.
        BlownApart::Head => skeleton.anatomy().head.filter(|&head| head != 0),
    }
}

/// The middle of the bone [`BlownApart::Torso`] removes, in world space.
/// `root` is the skeleton root, as for [`Ragdoll::from_body`].
pub fn torso_center(skeleton: &Skeleton, pose: &Pose, root: &Transform) -> Option<Vec3> {
    let posed = skeleton.posed_bones(pose, root);
    let torso = lost_bone(skeleton, &posed, BlownApart::Torso)?;
    Some((posed[torso].head + posed[torso].tail) * 0.5)
}

/// How far `at` is from the segment between a bone's two ends.
fn distance_to_bone(at: Vec3, bone: &PosedBone) -> f32 {
    let along = bone.tail - bone.head;
    let t = ((at - bone.head).dot(along) / along.length_squared().max(1.0e-12)).clamp(0.0, 1.0);
    at.distance(bone.head + along * t)
}

pub struct RagdollPlugin;

impl Plugin for RagdollPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::net::NetSetsExt::net_sets_in(app, OnExit(AppMode::Play));
        crate::common::net::NetSetsExt::net_sets_in(app, OnExit(AppMode::Weapon));
        crate::game::phases::ensure(app);
        app
            .add_message::<RagdollShove>()
            .add_message::<GibImpact>()
            // `add_message` is idempotent; registered here too so corpses can
            // be assembled without the damage layer, as tests do.
            //
            // On the tick, in order: `raise_ragdolls` before `reap_the_dead`,
            // or there is no pose left to copy; `shove_ragdolls` after all of
            // the damage, so the killing shot lands on the corpse it made;
            // `step_ragdolls` last, so a shove takes effect the tick it arrives.
            .add_systems(FixedUpdate, (
                // The authority makes the corpse; everybody else is sent it.
                raise_ragdolls
                    .after(announce_the_dead)
                    .before(reap_the_dead)
                    .in_set(NetSystems::Authority),
                (
                    shove_ragdolls,
                    // Not on replayed ticks: a corpse is not predicted.
                    (step_ragdolls, report_gib_impacts).chain().in_set(NetSystems::NotReplayed),
                    retire_ragdolls.in_set(NetSystems::Authority),
                ).chain().in_set(crate::game::phases::TickSystems::React),
            ).chain().run_if(crate::common::app_mode::simulating))
            // Ungated: a corpse arrives from the wire whenever, with no rig
            // until this runs.
            .add_systems(Update, dress_corpses_from_elsewhere)
            .add_systems(Update, hide_the_dying)
            .add_systems(OnExit(AppMode::Play), clear_ragdolls.in_set(NetSystems::Authority))
            .add_systems(OnExit(AppMode::Weapon), clear_ragdolls.in_set(NetSystems::Authority))
        ;
    }
}

/// Make a corpse of anything that has run out of health and had a body to
/// lose.
///
/// The authority raises it and it is replicated like any prop. Every machine
/// raising its own from the death races the body's despawn, which arrives with
/// the news of the death; narrowing that window never closes it.
///
/// What crosses is the seed: [`Ragdoll`] is `replicate_once`, and each machine
/// runs the solver from there.
///
/// The rule is the query: a [`Skeleton`] and a [`Damageable`] at zero. A crate
/// has no skeleton, and a spawn point's preview has no health.
pub fn raise_ragdolls(
    mut commands: Commands,
    catalog: Option<Res<crate::common::weapon::WeaponCatalog>>,
    outfits: Query<(Option<&crate::common::class::Class>, Option<&crate::game::hat::Cosmetics>)>,
    bodies: Query<
        (
            Entity,
            &Skeleton,
            &Pose,
            &GlobalTransform,
            Option<&SkeletonRoot>,
            Option<&BodyTint>,
            Option<&Team>,
            Option<&PlayerColor>,
            Option<&PhysicsBody>,
            Option<&Name>,
            Option<&PlayerId>,
            Option<&BlownApart>,
            Has<crate::common::flame::Burning>,
        ),
        (Added<Dying>, Without<Ragdolled>),
    >,
    world: Res<CollisionWorld>,
) {
    for (entity, skeleton, pose, global, offset, tint, team, player, physics, name, id, blown, burning) in &bodies {
        // Per-tick displacement, which is the unit the solver keeps.
        let carried = physics.map_or(Vec3::ZERO, |body| body.current - body.previous);
        let root = skeleton_root(global, offset);
        let mut whole = Ragdoll::from_body(skeleton, pose, &root, carried).seated(skeleton, &world);
        let (class, cosmetics) = outfits.get(entity).unwrap();
        let cosmetics = cosmetics.cloned().unwrap_or_else(|| {
            let hat = class.and_then(|c| catalog.as_ref()?.loadout(*c)?.hat.clone());
            crate::game::hat::Cosmetics::wearing(hat)
        });
        whole.class = class.copied();
        let mut loose = None;
        if blown.is_none() {
            whole.cosmetics = cosmetics;
        } else if !matches!(blown, Some(BlownApart::Head))
            && cosmetics.hat.is_some()
            && let Some(head) = skeleton.anatomy().head
        {
            let mut hat = whole.clone();
            hat.hat_only = true;
            hat.cosmetics = cosmetics;
            hat.kept.fill(false);
            hat.kept[head] = true;
            hat.root = head;
            hat.root_seed = skeleton.posed_bone(pose, &root, head).rotation;
            let (a, b) = hat.bone_points(head);
            let dt = crate::constants::one_tick().as_secs_f32();
            // Different velocities at the two ends send the brim tumbling.
            for (end, point) in hat.points[2 * head..2 * head + 2].iter_mut().enumerate() {
                let shift = (b - a) * HAT_SHIFT;
                point.at += shift;
                let spin = hat.root_seed * Vec3::X * (end as f32 * 2.0 - 0.5);
                point.previous += shift - (Vec3::Y * 3.0 + spin) * dt;
            }
            loose = Some(hat.seated(skeleton, &world));
        }
        let pieces = match blown {
            Some(&blown) => Ragdoll::tear(whole, skeleton, pose, &root, blown),
            None => vec![whole],
        };
        // The death cam follows one piece: the biggest, the first of equals.
        let largest = pieces
            .iter()
            .enumerate()
            .max_by_key(|(index, piece)| (piece.bones_kept(), std::cmp::Reverse(*index)))
            .map(|(index, _)| index);

        for (index, ragdoll) in pieces.into_iter().chain(loose).enumerate() {
            // Posed now, so the corpse is never drawn for a frame at the origin
            // in its rest pose.
            let (transform, pose) = ragdoll.pose(skeleton);

            let is_hat = ragdoll.hat_only;
            let mut corpse = commands.spawn((
                ragdoll,
                // Not a `SkeletonAnimator`: the solver owns this pose.
                skeleton.clone(),
                pose,
                transform,
                Name::new(match (name, blown.is_some()) {
                    (Some(name), false) => format!("Ragdoll of {name}"),
                    (Some(name), true) => format!("Gib of {name}"),
                    (None, false) => "Ragdoll".to_string(),
                    (None, true) => "Gib".to_string(),
                }),
            ));
            if let Some(tint) = tint {
                corpse.insert(*tint);
            }
            if let Some(team) = team {
                // Corpses keep their team color, so a pile of them shows which
                // way a fight went.
                corpse.insert(*team);
            }
            if let Some(player) = player {
                corpse.insert(*player);
            }
            if let Some(id) = id
                && Some(index) == largest
            {
                corpse.insert(CorpseOf(*id));
            }

            if burning && !is_hat {
                corpse.insert(DiedBurning);
            }

            // Read off the rig the body actually had.
            corpse.insert(CorpseBuild(skeleton.build().clone()));
        }

        commands.entity(entity).insert(Ragdolled);
    }
}

/// Build the rig for a corpse that arrived from somewhere else.
///
/// Not [`dress_bodies_from_elsewhere`](crate::game::skeleton), which hands out
/// a `SkeletonAnimator`. Posed immediately, so the corpse does not appear at
/// the origin for a frame.
///
/// Keyed on the absence of a rig, not `Added<Ragdoll>`: the seed and the build
/// can arrive in different packets (three in eight, measured), and keyed on
/// the seed a late build leaves the corpse invisible forever.
pub fn dress_corpses_from_elsewhere(
    mut commands: Commands,
    builds: Option<Res<ClassBuilds>>,
    corpses: Query<(Entity, &Ragdoll, &CorpseBuild), Without<Skeleton>>,
) {
    for (entity, ragdoll, build) in &corpses {
        let skeleton = match builds.as_deref() {
            Some(builds) => builds.skeleton(&build.0),
            None => humanoid(build.0.clone()),
        };
        let (transform, pose) = ragdoll.pose(&skeleton);
        commands
            .entity(entity)
            .insert((skeleton, pose, transform, Visibility::default()));
    }
}

/// Hide a body that has died, on every machine alike.
///
/// The body outlives its death by a tick, so the corpse's spawn reaches the
/// wire before the despawn; without this it stands inside its own corpse.
/// Keyed on [`Dying`] because `raise_ragdolls` runs on the authority only.
pub fn hide_the_dying(mut commands: Commands, dying: Query<Entity, Added<Dying>>) {
    for body in &dying {
        commands.entity(body).insert(Visibility::Hidden);
    }
}

/// Push every corpse each shove reaches.
///
/// Every corpse in reach, not the one that was hit: an explosion between two
/// bodies moves both.
pub fn shove_ragdolls(
    time: Res<Time<Fixed>>,
    mut shoves: MessageReader<RagdollShove>,
    mut corpses: Query<&mut Ragdoll>,
) {
    let dt = time.delta_secs();
    // Read even when there is nothing to push, or a later corpse takes the
    // whole backlog at once.
    let shoves: Vec<RagdollShove> = shoves.read().copied().collect();
    if shoves.is_empty() {
        return;
    }

    for mut corpse in &mut corpses {
        for shove in &shoves {
            corpse.shove(shove.at, shove.push, shove.radius, dt);
        }
    }
}

/// Fall, settle, and eventually be taken away.
///
/// `Time<Fixed>`, so corpses step with everything else and do not age in the
/// editor. In parallel: a corpse reads only its own components and the walls,
/// so stepping order cannot change any result.
pub fn step_ragdolls(
    time: Res<Time<Fixed>>,
    world: Res<CollisionWorld>,
    rules: Res<MovementRules>,
    mut corpses: Query<(&mut Ragdoll, &Skeleton, &mut Transform, &mut Pose)>,
) {
    let dt = time.delta_secs();
    let fall = rules.fall();
    let world = &*world;
    corpses.par_iter_mut().for_each(|(mut corpse, skeleton, mut transform, mut pose)| {
        if corpse.age() >= RAGDOLL_LIFETIME {
            return;
        }

        let settled = corpse.is_asleep();
        corpse.step(skeleton, world, fall, dt);
        // Writing a settled pose would dirty change detection every tick.
        if settled && corpse.is_asleep() {
            return;
        }

        *transform = corpse.pose_into(skeleton, &mut pose);
    });
}

/// Apart from [`step_ragdolls`], which steps in parallel and so cannot write
/// messages. A strike is taken as it is reported, so a corpse left unstepped
/// never reports it again.
pub fn report_gib_impacts(mut corpses: Query<&mut Ragdoll>, mut impacts: MessageWriter<GibImpact>) {
    for mut corpse in &mut corpses {
        // Read first, so a corpse with nothing to report is not marked changed.
        if !corpse.hat_only && corpse.struck.is_some()
            && let Some(impact) = corpse.struck.take()
        {
            impacts.write(impact);
        }
    }
}

/// Take away every corpse that has lain there long enough.
///
/// Authority only: a corpse is replicated, so a client must not remove it,
/// and its copy started aging later anyway.
pub fn retire_ragdolls(mut commands: Commands, corpses: Query<(Entity, &Ragdoll)>) {
    for (entity, corpse) in &corpses {
        if corpse.age() >= RAGDOLL_LIFETIME {
            commands.entity(entity).despawn();
        }
    }
}

/// Take every corpse away.
///
/// Called on leaving Play and from
/// [`reset_for_play`](crate::game::reset::reset_for_play), to cover a match
/// started by any route.
pub fn clear_ragdolls(mut commands: Commands, corpses: Query<Entity, With<Ragdoll>>) {
    for corpse in &corpses {
        commands.entity(corpse).despawn();
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use crate::common::damage::Damageable;

    use super::*;
    use crate::common::damage::{DamageLog, PlayerId};
    use crate::common::skeleton::rig::{bone, humanoid, PosedBone};
    use crate::tool::room::Room;

    /// One fixed step at 64 Hz, in seconds.
    const DT: f32 = 1.0 / 64.0;
    const FALL: f32 = -crate::common::movement_rules::DEFAULT_GRAVITY;

    fn rig() -> Skeleton {
        humanoid(crate::common::skeleton::rig::Build::default())
    }

    /// A body standing on the floor, freshly dead.
    fn stood_up(skeleton: &Skeleton, pose: &Pose) -> Ragdoll {
        Ragdoll::from_body(skeleton, pose, &Transform::IDENTITY, Vec3::ZERO)
    }

    fn a_room() -> CollisionWorld {
        let mut world = CollisionWorld::default();
        world.rebuild(&[Room::new(
            Vec3::new(-10.0, 0.0, -10.0),
            Vec3::new(10.0, 8.0, 10.0),
        )]);
        world
    }

    fn run(corpse: &mut Ragdoll, skeleton: &Skeleton, world: &CollisionWorld, steps: usize) {
        for _ in 0..steps {
            corpse.step(skeleton, world, FALL, DT);
        }
    }

    /// Run with cargo test --lib ragdoll_step_cost -- --ignored --nocapture.
    #[test]
    #[ignore = "manual CPU timing"]
    fn ragdoll_step_cost() {
        let skeleton = rig();
        let world = a_room();
        for torn in [false, true] {
            let initial = if torn {
                Ragdoll::torn(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, BlownApart::Torso)
            } else {
                vec![stood_up(&skeleton, &Pose::rest())]
            };
            let mut timings = Vec::new();
            for _ in 0..5 {
                let mut bodies = initial.clone();
                let mut active = 0;
                let start = std::time::Instant::now();
                for _ in 0..128 {
                    for body in &mut bodies {
                        active += usize::from(!body.is_asleep());
                        body.step(&skeleton, &world, FALL, DT);
                    }
                }
                timings.push((start.elapsed().as_micros() / 128, active));
                std::hint::black_box(bodies);
            }
            timings.sort();
            eprintln!("{} pieces, median (us/tick, active steps) {:?}", initial.len(), timings[2]);
        }
    }

    /// Where a named bone is drawn, which is what the mesh is placed from.
    fn drawn(corpse: &Ragdoll, skeleton: &Skeleton, name: &str) -> PosedBone {
        let (root, pose) = corpse.pose(skeleton);
        let index = skeleton.index_of(name).expect("no such bone");
        skeleton.posed_bones(&pose, &root)[index]
    }

    /// Before any step, the corpse is drawn exactly where and how the body
    /// was; otherwise it twitches at the moment of death.
    #[test]
    fn a_corpse_starts_where_the_body_was_standing_and_in_its_pose() {
        let skeleton = rig();
        let pose = Pose::rest()
            .with(bone::CHEST, Quat::from_rotation_x(0.4))
            .with(bone::SHIN_L, Quat::from_rotation_x(-0.9))
            .with(bone::UPPER_ARM_R, Quat::from_rotation_z(0.7));

        let root = Transform::from_translation(Vec3::new(3.0, 0.0, -2.0))
            .with_rotation(Quat::from_rotation_y(1.1));
        let was = skeleton.posed_bones(&pose, &root);

        let corpse = Ragdoll::from_body(&skeleton, &pose, &root, Vec3::ZERO);
        let (placed, held) = corpse.pose(&skeleton);
        let now = skeleton.posed_bones(&held, &placed);

        for (before, after) in was.iter().zip(&now) {
            assert!(
                before.head.abs_diff_eq(after.head, 1.0e-3)
                    && before.tail.abs_diff_eq(after.tail, 1.0e-3),
                "{} moved: {} -> {}",
                before.name,
                before.head,
                after.head
            );
        }
    }

    /// A turned body's facing survives in the pose, since the corpse's own
    /// transform is unrotated.
    #[test]
    fn a_corpse_of_a_turned_body_faces_the_same_way() {
        let skeleton = rig();
        let root = Transform::from_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));

        let corpse = Ragdoll::from_body(&skeleton, &Pose::rest(), &root, Vec3::ZERO);
        let (placed, _) = corpse.pose(&skeleton);
        assert!(
            placed.rotation.abs_diff_eq(Quat::IDENTITY, 1.0e-5),
            "the corpse's own frame should be the world's"
        );

        // After a quarter turn left, the right hand is at world -Z.
        let hand = drawn(&corpse, &skeleton, bone::HAND_R);
        assert!(hand.head.z < -0.2, "the facing was lost: right hand at {}", hand.head);
    }

    /// With no map at all, a corpse falls.
    #[test]
    fn a_corpse_with_nothing_under_it_falls() {
        let skeleton = rig();
        let mut corpse = stood_up(&skeleton, &Pose::rest());
        let start = drawn(&corpse, &skeleton, bone::PELVIS).head.y;

        run(&mut corpse, &skeleton, &CollisionWorld::default(), 64);

        assert!(
            drawn(&corpse, &skeleton, bone::PELVIS).head.y < start - 1.0,
            "did not fall"
        );
    }

    /// With a floor, it lands on it rather than through it.
    #[test]
    fn a_corpse_lands_on_the_floor_rather_than_through_it() {
        let skeleton = rig();
        let world = a_room();
        let mut corpse = stood_up(&skeleton, &Pose::rest());

        run(&mut corpse, &skeleton, &world, 64 * 6);

        let (root, pose) = corpse.pose(&skeleton);
        for placed in skeleton.posed_bones(&pose, &root) {
            assert!(
                placed.head.y > -0.3,
                "{} went through the floor to {}",
                placed.name,
                placed.head
            );
        }
    }

    /// A corpse collapses under its own weight with nothing pushing it.
    #[test]
    fn a_corpse_falls_over_on_its_own() {
        let skeleton = rig();
        let world = a_room();
        let standing = skeleton.height();
        let mut corpse = stood_up(&skeleton, &Pose::rest());

        run(&mut corpse, &skeleton, &world, 64 * 8);

        let head = drawn(&corpse, &skeleton, bone::HEAD).tail;
        assert!(
            head.y < standing * 0.5,
            "still standing: the crown is at {} of a {standing} m body",
            head.y
        );
    }

    /// Fails if the soft stops do nothing: a knee folded past its soft stop, floating with nothing
    /// to push it, opens back toward its soft range, and one inside it is left where it is.
    #[test]
    fn a_joint_past_its_soft_stop_springs_back() {
        let skeleton = rig();
        let world = a_room();
        let knee = skeleton.bones()[skeleton.index_of(bone::SHIN_L).unwrap()].constraint.flex;
        let bend = |corpse: &Ragdoll| {
            let (hip, knee) = corpse.bone_points(skeleton.index_of(bone::THIGH_L).unwrap());
            let (_, ankle) = corpse.bone_points(skeleton.index_of(bone::SHIN_L).unwrap());
            (knee - hip).angle_between(ankle - knee)
        };
        let folded = |angle: f32| {
            let pose = Pose::rest().with(bone::SHIN_L, Quat::from_rotation_x(angle));
            let mut corpse = Ragdoll::from_body(&skeleton, &pose, &Transform::from_xyz(0.0, 1.0, 0.0), Vec3::ZERO);
            let before = bend(&corpse);
            for _ in 0..32 {
                corpse.step(&skeleton, &world, 0.0, DT);
            }
            (before, bend(&corpse))
        };

        let deep = knee.hard[0] * 0.95;
        assert!(deep < knee.soft[0], "the test bends the knee only {} rad", -deep);
        let (before, after) = folded(deep);
        assert!(after < before - 0.05, "a knee folded {before} rad only came back to {after}");

        let comfortable = (knee.soft[0] + knee.center) * 0.5;
        let (before, after) = folded(comfortable);
        assert!((after - before).abs() < 0.02, "a knee bent {before} rad inside its soft stops moved to {after}");
    }

    /// A floating corpse whose left thigh died twisted by `twist` about its length, and that
    /// thigh's index.
    fn thigh_twisted(skeleton: &Skeleton, twist: f32) -> (Ragdoll, usize) {
        let pose = Pose::rest().with(bone::THIGH_L, Quat::from_rotation_y(twist));
        let corpse = Ragdoll::from_body(skeleton, &pose, &Transform::from_xyz(0.0, 1.0, 0.0), Vec3::ZERO);
        (corpse, skeleton.index_of(bone::THIGH_L).unwrap())
    }

    /// Fails if twist is not enforced: a thigh that died twisted past its hard stop is brought
    /// back within it, and is drawn as twisted as the solver has it.
    #[test]
    fn a_bone_twisted_past_its_hard_stop_is_brought_back_within_it() {
        let skeleton = rig();
        let world = a_room();
        let stops = skeleton.bones()[skeleton.index_of(bone::THIGH_L).unwrap()].constraint.twist;
        for past in [stops.hard[1] + 0.6, stops.hard[0] - 0.6] {
            let (mut corpse, thigh) = thigh_twisted(&skeleton, past);
            assert!((corpse.roll[thigh].at - past).abs() < 1e-4, "the corpse did not start in the pose's twist");
            for _ in 0..16 {
                corpse.step(&skeleton, &world, 0.0, DT);
            }
            let roll = corpse.roll[thigh].at;
            assert!(roll >= stops.hard[0] - 1e-3 && roll <= stops.hard[1] + 1e-3, "twisted {past} rad, still {roll} after 16 ticks");
            let (_, pose) = corpse.pose(&skeleton);
            let drawn = crate::common::skeleton::joints::twist_of(skeleton.joint(&pose, thigh));
            assert!((drawn - roll).abs() < 1e-3, "drawn twisted {drawn} rad, solved {roll}");
        }
    }

    /// Fails if the twist's soft stops do nothing: past them it springs back into its soft range,
    /// never past a hard stop, and settles there; inside them it is left where it is. The spring
    /// is strong enough to swing it through its center, so where it comes to rest is not asked.
    #[test]
    fn a_twist_past_its_soft_stop_springs_back() {
        let skeleton = rig();
        let world = a_room();
        let stops = skeleton.bones()[skeleton.index_of(bone::THIGH_L).unwrap()].constraint.twist;
        let after = |twist: f32, ticks: usize| {
            let (mut corpse, thigh) = thigh_twisted(&skeleton, twist);
            for _ in 0..ticks {
                corpse.step(&skeleton, &world, 0.0, DT);
                let roll = corpse.roll[thigh].at;
                assert!(
                    roll >= stops.hard[0] - 1e-3 && roll <= stops.hard[1] + 1e-3,
                    "a thigh twisted {twist} rad swung past a hard stop to {roll}"
                );
            }
            corpse.roll[thigh]
        };

        let deep = (stops.soft[1] + stops.hard[1]) * 0.5;
        let back = after(deep, 32).at;
        assert!(back < stops.soft[1], "a thigh twisted {deep} rad only came back to {back}");
        let rest = after(deep, 192);
        assert!(
            rest.at > stops.soft[0] - 0.02 && rest.at < stops.soft[1],
            "a thigh twisted {deep} rad came to rest at {} outside its soft stops",
            rest.at
        );
        assert!((rest.at - rest.previous).abs() < 1e-3, "a thigh twisted {deep} rad is still turning after 3 s");

        let comfortable = (stops.soft[0] + stops.center) * 0.5;
        let kept = after(comfortable, 32).at;
        assert!((kept - comfortable).abs() < 0.02, "a thigh twisted {comfortable} rad inside its soft stops moved to {kept}");
    }

    /// Bones do not stretch. Asks the solver directly, since forward kinematics
    /// would hide it.
    #[test]
    fn a_corpse_that_is_thrown_about_does_not_stretch() {
        let skeleton = rig();
        let world = a_room();
        let mut corpse = stood_up(&skeleton, &Pose::rest());

        // The wrist is the lightest point furthest from the pelvis. A headshot
        // writes about 13 m/s, so this is a rocket.
        let (wrist, _) = corpse.bone_points(skeleton.index_of(bone::HAND_R).unwrap());
        corpse.shove(wrist, Push::Along(Vec3::new(18.0, 11.0, 0.0)), 0.3, DT);
        run(&mut corpse, &skeleton, &world, 64 * 4);

        for (index, bone) in skeleton.bones().iter().enumerate() {
            let (head, tail) = corpse.bone_points(index);
            let length = head.distance(tail);
            assert!(
                (length - bone.length).abs() < bone.length * 0.02,
                "{} is {length} m long, not {}",
                bone.name,
                bone.length
            );
        }
    }

    /// Joints hold: each bone's head stays at its parent's.
    #[test]
    fn a_corpse_that_is_thrown_about_stays_in_one_piece() {
        let skeleton = rig();
        let world = a_room();
        let mut corpse = stood_up(&skeleton, &Pose::rest());

        let (ankle, _) = corpse.bone_points(skeleton.index_of(bone::FOOT_L).unwrap());
        corpse.shove(ankle, Push::Along(Vec3::new(-14.0, 14.0, 9.0)), 0.3, DT);
        run(&mut corpse, &skeleton, &world, 64 * 4);

        for (index, bone) in skeleton.bones().iter().enumerate() {
            let Some(parent) = bone.parent else { continue };
            let (_, parent_tail) = corpse.bone_points(parent);
            let (head, _) = corpse.bone_points(index);

            let rest = (bone.head - Vec3::Y * skeleton.bones()[parent].length).length();
            assert!(
                (head.distance(parent_tail) - rest).abs() < 0.05,
                "{} came off its parent",
                bone.name
            );
        }
    }

    /// A knee never bends forwards, checked on the drawn pose.
    #[test]
    fn no_amount_of_throwing_bends_a_knee_forwards() {
        let skeleton = rig();
        let world = a_room();
        let mut corpse = stood_up(&skeleton, &Pose::rest());

        // Up the front of the shin, the direction that would hyperextend it.
        let (knee, _) = corpse.bone_points(skeleton.index_of(bone::SHIN_L).unwrap());
        corpse.shove(knee, Push::Along(Vec3::new(0.0, 4.0, -35.0)), 0.35, DT);

        for _ in 0..64 * 4 {
            corpse.step(&skeleton, &world, FALL, DT);

            let (_, pose) = corpse.pose(&skeleton);
            // The joint's own rotation, so this reads the bend itself.
            let bend = pose.joint(bone::SHIN_L);
            let tail = bend * Vec3::Y;
            assert!(tail.z <= 0.1, "the knee bent forwards: {tail}");
        }
    }

    /// An explosion under a corpse lifts it; written as `Along` it would slide
    /// it sideways.
    #[test]
    fn a_blast_underneath_throws_a_corpse_upwards() {
        let skeleton = rig();
        let world = CollisionWorld::default();
        let mut corpse = stood_up(&skeleton, &Pose::rest());

        let (pelvis, _) = corpse.bone_points(0);
        let under = pelvis - Vec3::Y * 0.5;
        corpse.shove(under, Push::Outward(14.0), 2.0, DT);
        run(&mut corpse, &skeleton, &world, 2);

        let (after, _) = corpse.bone_points(0);
        assert!(after.y > pelvis.y + 0.005, "the blast did not lift it: {pelvis} -> {after}");
    }

    /// A tight shove moves the bone it reaches more than the rest. A solver
    /// moving the body as a lump would pass a test watching only the pelvis.
    #[test]
    fn a_tight_shove_moves_the_bone_it_names_more_than_the_rest() {
        let skeleton = rig();
        let mut corpse = stood_up(&skeleton, &Pose::rest());

        let head_index = skeleton.index_of(bone::HEAD).unwrap();
        let (before_head, _) = corpse.bone_points(head_index);
        let (before_foot, _) = corpse.bone_points(skeleton.index_of(bone::FOOT_L).unwrap());

        corpse.shove(before_head, Push::Along(Vec3::new(0.0, 0.0, -12.0)), 0.4, DT);
        // Enough steps for the shove to land, not for the body to catch up.
        run(&mut corpse, &skeleton, &CollisionWorld::default(), 2);

        let (after_head, _) = corpse.bone_points(head_index);
        let (after_foot, _) = corpse.bone_points(skeleton.index_of(bone::FOOT_L).unwrap());

        let head_moved = (after_head - before_head).z.abs();
        let foot_moved = (after_foot - before_foot).z.abs();
        assert!(head_moved > 0.02, "the head was not shoved at all");
        assert!(
            head_moved > foot_moved * 4.0,
            "the whole body moved as a lump: head {head_moved}, foot {foot_moved}"
        );
    }

    /// The joints drag the rest of the body after a shoved bone.
    #[test]
    fn what_the_shove_reached_pulls_the_rest_of_the_body_after_it() {
        let skeleton = rig();
        let mut corpse = stood_up(&skeleton, &Pose::rest());

        let head_index = skeleton.index_of(bone::HEAD).unwrap();
        let chest_index = skeleton.index_of(bone::CHEST).unwrap();
        let (at, _) = corpse.bone_points(head_index);
        let (before_chest, _) = corpse.bone_points(chest_index);

        corpse.shove(at, Push::Along(Vec3::new(0.0, 0.0, -12.0)), 0.4, DT);
        run(&mut corpse, &skeleton, &CollisionWorld::default(), 30);

        let (after_chest, _) = corpse.bone_points(chest_index);
        assert!(
            (after_chest - before_chest).z < -0.05,
            "the chest was not dragged along: {before_chest} -> {after_chest}"
        );
    }

    /// Every one of forty deterministic drops falls asleep. Whether a single
    /// drop settles depends on how it lands; a failure here means something is
    /// feeding energy back into the solver, not a constant to nudge.
    #[test]
    fn every_corpse_settles_however_it_lands() {
        let raptor = crate::common::class_file::tests::builds_with_a_raptor()
            .rig_for(crate::common::class::Class::Mercenary);
        let world = a_room();

        // The raptor's long neck and tail can rest balanced and then roll, slowing all the
        // while: a few drops in a hundred take 20 to 30 seconds, with or without its arms. A
        // corpse is gone after `RAGDOLL_LIFETIME` anyway, so this only costs the solve.
        for (skeleton, seconds) in [(rig(), 12), (raptor, 30)] {
            let anatomy = skeleton.anatomy();
            let name = |bone: Option<usize>| skeleton.bones()[bone.expect("the rig has it")].name;
            let (torso, head) = (name(anatomy.carry), name(anatomy.head));
            let thigh = anatomy.limbs[anatomy.feet[0].limb].chain.upper;

            let mut restless = Vec::new();
            for case in 0..40 {
                // Deterministic: a randomized sweep that failed one run in ten
                // would be worse than none.
                let a = case as f32 * 0.9;
                let pose = Pose::rest()
                    .with(torso, Quat::from_rotation_x(a.sin() * 0.5))
                    .with(thigh, Quat::from_rotation_x(a.cos() * 0.5));
                let root = Transform::from_translation(Vec3::new(a.cos(), 0.0, a.sin()))
                    .with_rotation(Quat::from_rotation_y(a));

                let mut corpse =
                    Ragdoll::from_body(&skeleton, &pose, &root, Vec3::new(a.sin(), 0.0, a.cos()) * 0.1);
                let (head, _) = corpse.bone_points(skeleton.index_of(head).unwrap());
                corpse.shove(head, Push::Along(Vec3::new(a.cos() * 9.0, 2.0, a.sin() * 9.0)), 0.4, DT);

                run(&mut corpse, &skeleton, &world, 64 * seconds);
                if !corpse.is_asleep() {
                    restless.push(case);
                }
            }

            assert!(restless.is_empty(), "a {} still moving after {seconds} seconds: {restless:?}", skeleton.kind());
        }
    }

    /// Angular momentum about the center of mass, and the most it could be if every point's speed
    /// were at right angles to its arm, so a test can ask how much of that it is.
    fn angular_momentum(corpse: &Ragdoll, dt: f32) -> (Vec3, f32) {
        let kept: Vec<&Point> = kept_points(&corpse.kept, corpse.points.iter()).collect();
        let mass: f32 = kept.iter().map(|point| 1.0 / point.inverse_mass).sum();
        let center = kept.iter().map(|point| point.at / point.inverse_mass).sum::<Vec3>() / mass;
        let mean = kept.iter().map(|point| (point.at - point.previous) / dt / point.inverse_mass).sum::<Vec3>() / mass;
        let (mut momentum, mut most) = (Vec3::ZERO, 0.0);
        for point in &kept {
            let arm = point.at - center;
            let velocity = (point.at - point.previous) / dt - mean;
            momentum += arm.cross(velocity) / point.inverse_mass;
            most += arm.length() * velocity.length() / point.inverse_mass;
        }
        (momentum, most)
    }

    /// Fails if the joints spin a body: one floating still with every joint between its soft and
    /// hard stops, with no gravity and nothing to touch, springs back without picking up angular
    /// momentum, though it may end up turned.
    #[test]
    fn a_contorted_body_untangles_without_spinning() {
        let raptor = crate::common::class_file::tests::builds_with_a_raptor()
            .rig_for(crate::common::class::Class::Mercenary);
        let world = a_room();
        for skeleton in [rig(), raptor] {
            // Every jointed bone halfway from its soft stop to its hard one, a different side each.
            let mut pose = Pose::rest();
            let past = |axis: &mut crate::common::skeleton::joints::JointAxis, side: usize| {
                let end = side % 2;
                axis.center = (axis.soft[end] + axis.hard[end]) * 0.5;
            };
            for (index, bone) in skeleton.bones().iter().enumerate() {
                if bone.parent.is_none() {
                    continue;
                }
                let mut stops = bone.constraint;
                past(&mut stops.flex, index);
                past(&mut stops.abduct, index / 2);
                past(&mut stops.twist, index / 3);
                pose = pose.with(bone.name, stops.center_rotation());
            }
            let root = Transform::from_xyz(0.0, 3.0, 0.0);
            let mut corpse = Ragdoll::from_body(&skeleton, &pose, &root, Vec3::ZERO);
            let mut worst = (0.0f32, 0.0f32, 0);
            for tick in 1..=64 * 3 {
                corpse.step(&skeleton, &world, 0.0, DT);
                let (momentum, most) = angular_momentum(&corpse, DT);
                if momentum.length() > worst.0 {
                    worst = (momentum.length(), most, tick);
                }
            }
            // A whole body weighs one, so these are in m²/s per body.
            let (momentum, most, tick) = worst;
            assert!(
                momentum <= 0.1 * most,
                "a contorted {} picked up {momentum} at tick {tick}, against {most} if every point swung",
                skeleton.kind()
            );
            let (left, _) = angular_momentum(&corpse, DT);
            assert!(left.length() < 0.01, "a contorted {} is still turning after 3 s: {}", skeleton.kind(), left.length());
        }
    }

    /// One stop-sign kill: a body standing at the origin turned by `facing`, moving at `carried`,
    /// swung at along `-Z`; the sign lands `height` up it and `aside` off its middle.
    #[derive(Clone, Copy, Debug)]
    struct StopSignKill {
        facing: f32,
        height: f32,
        aside: f32,
        carried: Vec3,
        critical: bool,
    }

    impl StopSignKill {
        /// The corpse, with the swing's own shove and the kill shove both at where the sign
        /// lands, as `swing` and `apply_damage` write them.
        fn corpse(&self, skeleton: &Skeleton, world: &CollisionWorld) -> Ragdoll {
            let root = Transform::from_rotation(Quat::from_rotation_y(self.facing));
            let mut corpse = Ragdoll::from_body(skeleton, &Pose::rest(), &root, self.carried).seated(skeleton, world);
            let worth = if self.critical { 35.0 * crate::common::damage::CRIT_MULTIPLIER } else { 35.0 };
            let at = Vec3::new(self.aside, self.height, 0.3);
            corpse.shove(at, Push::Along(Vec3::NEG_Z * worth * 0.15), 0.4, DT);
            corpse.shove(at, Push::Along(Vec3::NEG_Z * 9.0 + Vec3::Y * 3.0), 1.2, DT);
            corpse
        }

        /// Every way round, from the hips to the head, off either side, standing or running
        /// toward, away from or across the swing, and some crits.
        fn all() -> Vec<StopSignKill> {
            let mut kills = Vec::new();
            for facing in 0..8 {
                for height in [1.0, 1.4, 1.75] {
                    for aside in [-0.25, 0.0, 0.25] {
                        for (carried, critical) in [
                            (Vec3::ZERO, false),
                            (Vec3::Z * 6.0, false),
                            (Vec3::NEG_Z * 6.0, false),
                            (Vec3::X * 6.0, false),
                            (Vec3::ZERO, true),
                        ] {
                            let facing = facing as f32 * std::f32::consts::FRAC_PI_4;
                            kills.push(StopSignKill { facing, height, aside, carried, critical });
                        }
                    }
                }
            }
            kills
        }
    }

    /// How a corpse moved after a kill: seconds until it slept (`None` if not within the limit),
    /// and revolutions about the vertical of the line from its feet to its head and of its torso
    /// about every axis. Sampled every eighth of a second, so a shudder does not add up to turns.
    #[derive(Clone, Copy, Debug)]
    struct Settling {
        asleep_after: Option<f32>,
        spin: f32,
        tumble: f32,
    }

    fn settling(corpse: &mut Ragdoll, skeleton: &Skeleton, world: &CollisionWorld, limit: f32) -> Settling {
        const EVERY: usize = 8;
        let index = |name: &str| skeleton.index_of(name).unwrap();
        let (pelvis, chest, head) = (index(bone::PELVIS), index(bone::CHEST), index(bone::HEAD));
        let (thigh_l, thigh_r, foot_l, foot_r) =
            (index(bone::THIGH_L), index(bone::THIGH_R), index(bone::FOOT_L), index(bone::FOOT_R));
        let frame = |corpse: &Ragdoll| {
            let up = (corpse.bone_points(chest).1 - corpse.bone_points(pelvis).0).normalize_or(Vec3::Y);
            let across = corpse.bone_points(thigh_l).0 - corpse.bone_points(thigh_r).0;
            let across = (across - up * across.dot(up)).normalize_or(Vec3::X);
            Quat::from_mat3(&Mat3::from_cols(across, up, across.cross(up)))
        };
        // Only while the body lies down enough for a heading to mean anything.
        let heading = |corpse: &Ragdoll| {
            let feet = (corpse.bone_points(foot_l).0 + corpse.bone_points(foot_r).0) * 0.5;
            let length = corpse.bone_points(head).1 - feet;
            (length.x.hypot(length.z) > 0.5).then(|| length.x.atan2(length.z))
        };
        let (mut spin, mut tumble) = (0.0, 0.0);
        let (mut was, mut was_heading) = (frame(corpse), heading(corpse));
        let mut asleep_after = None;
        for tick in 1..=(limit / DT) as usize {
            corpse.step(skeleton, world, FALL, DT);
            let asleep = corpse.is_asleep();
            if tick % EVERY == 0 || asleep {
                let now = frame(corpse);
                tumble += (now * was.inverse()).to_axis_angle().1.abs();
                let now_heading = heading(corpse);
                if let (Some(a), Some(b)) = (was_heading, now_heading) {
                    spin += crate::common::skeleton::joints::turn_to(a, b).abs();
                }
                (was, was_heading) = (now, now_heading);
            }
            if asleep {
                asleep_after = Some(tick as f32 * DT);
                break;
            }
        }
        let turn = std::f32::consts::TAU;
        Settling { asleep_after, spin: spin / turn, tumble: tumble / turn }
    }

    /// Fails if a stop-sign kill sets the body spinning: every fifth of the kills
    /// `survey_stop_sign_kills` prints turns its length less than a full turn about the vertical
    /// and lies still within 8 s. Before joints stopped spinning bodies, the worst turned 2.5.
    #[test]
    fn stop_sign_kills_settle_without_spinning() {
        let skeleton = rig();
        let world = a_room();
        for kill in StopSignKill::all().into_iter().step_by(5) {
            let settled = settling(&mut kill.corpse(&skeleton, &world), &skeleton, &world, 8.0);
            assert!(settled.asleep_after.is_some(), "{kill:?} still moving after 8 s");
            assert!(settled.spin < 1.0, "{kill:?} spun {} turns", settled.spin);
        }
    }

    /// Prints how every stop-sign kill settles, worst first. Run with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn survey_stop_sign_kills() {
        let skeleton = rig();
        let world = a_room();
        let mut rows: Vec<_> = StopSignKill::all()
            .into_iter()
            .map(|kill| (kill, settling(&mut kill.corpse(&skeleton, &world), &skeleton, &world, 30.0)))
            .collect();
        let slept: Vec<f32> = rows.iter().filter_map(|row| row.1.asleep_after).collect();
        println!(
            "{} kills, {} asleep within 30 s, mean {:.2} s, slowest {:.2} s",
            rows.len(),
            slept.len(),
            slept.iter().sum::<f32>() / slept.len().max(1) as f32,
            slept.iter().copied().fold(0.0, f32::max),
        );
        let mean = |f: fn(&Settling) -> f32| rows.iter().map(|row| f(&row.1)).sum::<f32>() / rows.len() as f32;
        println!("mean spin {:.2} turns, mean tumble {:.2} turns", mean(|s| s.spin), mean(|s| s.tumble));
        for (label, key) in [("spin", (|s: &Settling| s.spin) as fn(&Settling) -> f32), ("tumble", |s| s.tumble)] {
            rows.sort_by(|a, b| key(&b.1).total_cmp(&key(&a.1)));
            println!("worst by {label}:");
            for (kill, s) in rows.iter().take(6) {
                println!(
                    "  facing {:>4.0}° height {:.2} aside {:+.2} carried {:?} crit {}: asleep {:?} s, spin {:.2}, tumble {:.2}",
                    kill.facing.to_degrees(),
                    kill.height,
                    kill.aside,
                    kill.carried,
                    kill.critical,
                    s.asleep_after,
                    s.spin,
                    s.tumble
                );
            }
        }
    }

    /// Times corpses on the shipped maps, one shoved at each spawn. Run with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn corpses_on_the_shipped_maps() {
        use crate::constants::MAP_BLUEPRINT_EXTENSION;

        let skeleton = rig();
        let head = skeleton.anatomy().head.unwrap();
        for name in ["arena", "cloister", "waterworks"] {
            let path = std::path::PathBuf::from(format!("assets/default/blueprints/{name}.{MAP_BLUEPRINT_EXTENSION}"));
            let mut timeline = crate::editor::save::load(&path).unwrap().timeline;
            timeline.resolve_all();
            let volumes: Vec<_> = timeline.active_features().flat_map(|(_, feature)| feature.object().volumes()).collect();
            let mut world = CollisionWorld::default();
            world.rebuild_volumes(&volumes);
            let spawns = timeline
                .active_features()
                .filter(|(_, feature)| feature.object().type_key() == "spawn_point")
                .map(|(_, feature)| feature.object().get_point("").unwrap());

            let mut corpses: Vec<Ragdoll> = spawns
                .enumerate()
                .map(|(i, feet)| {
                    let a = i as f32 * 0.9;
                    let root = Transform::from_translation(feet).with_rotation(Quat::from_rotation_y(a));
                    let mut corpse = Ragdoll::from_body(&skeleton, &Pose::rest(), &root, Vec3::ZERO);
                    let (head, _) = corpse.bone_points(head);
                    corpse.shove(head, Push::Along(Vec3::new(a.cos() * 9.0, 2.0, a.sin() * 9.0)), 0.4, DT);
                    corpse
                })
                .collect();

            let ticks = 128;
            let started = std::time::Instant::now();
            for _ in 0..ticks {
                for corpse in &mut corpses {
                    corpse.step(&skeleton, &world, FALL, DT);
                }
            }
            let per_tick = started.elapsed().as_secs_f64() * 1000.0 / ticks as f64;
            println!("{name}: {} volumes, {} corpses, {per_tick:.3} ms per tick", volumes.len(), corpses.len());
        }
    }

    /// A shove wakes a settled corpse.
    #[test]
    fn a_shove_wakes_a_settled_corpse() {
        let skeleton = rig();
        let world = a_room();
        let mut corpse = stood_up(&skeleton, &Pose::rest());
        run(&mut corpse, &skeleton, &world, 64 * 15);
        assert!(corpse.is_asleep());

        let (pelvis, _) = corpse.bone_points(0);
        corpse.shove(pelvis, Push::Along(Vec3::new(6.0, 3.0, 0.0)), 1.0, DT);
        assert!(!corpse.is_asleep(), "slept through being shot");

        let before = corpse.bone_points(0).0;
        run(&mut corpse, &skeleton, &world, 8);
        assert!(corpse.bone_points(0).0.distance(before) > 0.05, "woke but did not move");
    }

    /// A shove out of range leaves a corpse alone, so every shot can write one.
    #[test]
    fn a_shove_out_of_range_is_ignored() {
        let skeleton = rig();
        let world = a_room();
        let mut corpse = stood_up(&skeleton, &Pose::rest());
        run(&mut corpse, &skeleton, &world, 64 * 15);

        corpse.shove(Vec3::new(50.0, 0.0, 0.0), Push::Along(Vec3::X * 100.0), 0.4, DT);
        assert!(corpse.is_asleep(), "woken by a shot on the other side of the map");
    }

    /// Mass decides how much of the body a shove drags: a hand barely moves a
    /// pelvis, and a pelvis moves a hand easily.
    #[test]
    fn a_light_bone_cannot_drag_a_heavy_one_the_way_a_heavy_one_drags_it() {
        let skeleton = rig();
        let world = CollisionWorld::default();

        // Measured against the same drop without the shove, since a corpse in
        // free space is collapsing all the while.
        let settled = |pushed: Option<&str>, watched: usize| {
            let mut corpse = stood_up(&skeleton, &Pose::rest());
            if let Some(pushed) = pushed {
                let (at, _) = corpse.bone_points(skeleton.index_of(pushed).unwrap());
                corpse.shove(at, Push::Along(Vec3::X * 10.0), 0.25, DT);
            }
            run(&mut corpse, &skeleton, &world, 30);
            corpse.bone_points(watched).0
        };

        let carried = |pushed: &str, watched: &str| {
            let watched = skeleton.index_of(watched).unwrap();
            settled(Some(pushed), watched).distance(settled(None, watched))
        };

        let pelvis_pulled_by_a_hand = carried(bone::HAND_R, bone::PELVIS);
        let hand_pulled_by_the_pelvis = carried(bone::PELVIS, bone::HAND_R);

        assert!(
            hand_pulled_by_the_pelvis > pelvis_pulled_by_a_hand * 3.0,
            "the body has no sense of weight: a hand moved the pelvis \
             {pelvis_pulled_by_a_hand} m, the pelvis moved a hand \
             {hand_pulled_by_the_pelvis} m"
        );
    }

    /// A body with a skeleton, at zero health, marked `Dying`.
    fn a_dead_body(world: &mut World, extras: impl Bundle) -> Entity {
        world.init_resource::<CollisionWorld>();
        let mut health = Damageable::with_health(100);
        health.apply(100);
        let body = world
            .spawn((
                health,
                DamageLog::default(),
                rig(),
                Pose::rest(),
                Transform::IDENTITY,
                GlobalTransform::default(),
                extras,
            ))
            .id();
        announce(world, body);
        body
    }

    /// As `announce_the_dead` would, or replication on a client.
    fn announce(world: &mut World, victim: Entity) {
        world.entity_mut(victim).insert(Dying);
    }

    fn corpses(world: &mut World) -> usize {
        world.query::<&Ragdoll>().iter(world).count()
    }

    #[test]
    fn a_loose_hat_is_a_separate_non_bleeding_piece_on_every_client() {
        use crate::common::class::Class;
        use crate::game::hat::Cosmetics;
        for how in [BlownApart::Torso, BlownApart::Nearest(Vec3::Y * 1.9)] {
            let mut world = World::new();
            let hat = Cosmetics::wearing(Some("top_hat".into()));
            a_dead_body(&mut world, (PlayerId(5), Class::Cowboy, hat.clone(), how));
            world.run_system_once(raise_ragdolls).unwrap();
            let mut count = 0;
            for (r, owner, rig) in world.query::<(&Ragdoll, Option<&CorpseOf>, &Skeleton)>().iter(&world) {
                let mut copy: Ragdoll = postcard::from_bytes(&postcard::to_allocvec(r).unwrap()).unwrap();
                assert_eq!(copy.class, Some(Class::Cowboy));
                if !copy.hat_only {
                    assert_eq!(copy.cosmetics.hat, None);
                    continue;
                }
                count += 1;
                assert!(owner.is_none());
                assert_eq!(copy.cosmetics, hat);
                assert_eq!(copy.severed_ends(rig, DT).count(), 0);
                let start = copy.pelvis();
                copy.step(rig, &CollisionWorld::default(), FALL, DT);
                assert!(copy.pelvis().y > start.y);
            }
            assert_eq!(count, 1);
        }
    }

    #[test]
    fn a_humanoid_that_runs_out_of_health_leaves_a_body() {
        let mut world = World::new();
        a_dead_body(&mut world, PlayerId(3));
        world.run_system_once(raise_ragdolls).unwrap();

        assert_eq!(corpses(&mut world), 1);
    }

    /// Fails if a body that died burning leaves a corpse or gib without
    /// `DiedBurning`, or one that was not burning leaves one with it.
    #[test]
    fn every_piece_of_a_body_that_died_burning_remembers_it() {
        use crate::common::damage::DamageSource;
        use crate::common::flame::{Burning, FlameSpec};

        let mut world = World::new();
        let lit = Burning::lit(&FlameSpec::FLAMETHROWER, DamageSource::World);
        a_dead_body(&mut world, (PlayerId(1), lit, BlownApart::Nearest(Vec3::new(0.0, 1.0, 0.0))));
        a_dead_body(&mut world, PlayerId(2));
        world.run_system_once(raise_ragdolls).unwrap();

        let pieces: Vec<(Option<PlayerId>, bool)> = world
            .query::<(&Ragdoll, Option<&CorpseOf>, Has<DiedBurning>)>()
            .iter(&world)
            .map(|(_, of, burnt)| (of.map(|of| of.0), burnt))
            .collect();
        let burnt = pieces.iter().filter(|(_, burnt)| *burnt).count();
        assert!(burnt >= 2, "the burning body's pieces: {pieces:?}");
        assert!(pieces.iter().any(|&piece| piece == (Some(PlayerId(2)), false)), "{pieces:?}");
        assert_eq!(burnt, pieces.len() - 1, "the plain body's corpse burns too: {pieces:?}");
    }

    /// A dead thing with no skeleton, such as a crate, leaves no corpse.
    #[test]
    fn a_dead_thing_with_no_body_leaves_nothing() {
        let mut world = World::new();
        world.init_resource::<CollisionWorld>();
        let mut health = Damageable::with_health(20);
        health.apply(20);
        let crate_entity = world
            .spawn((health, DamageLog::default(), Transform::IDENTITY, GlobalTransform::default()))
            .id();
        announce(&mut world, crate_entity);
        world.run_system_once(raise_ragdolls).unwrap();

        assert_eq!(corpses(&mut world), 0);
    }

    /// A body nobody announced is left standing.
    #[test]
    fn a_body_nobody_announced_is_left_standing() {
        let mut world = World::new();
        world.init_resource::<CollisionWorld>();
        world.spawn((
            Damageable::with_health(100),
            DamageLog::default(),
            rig(),
            Pose::rest(),
            Transform::IDENTITY,
            GlobalTransform::default(),
        ));
        world.run_system_once(raise_ragdolls).unwrap();

        assert_eq!(corpses(&mut world), 0);
    }

    /// A body yields only one corpse, even if the reaping order in another
    /// module breaks.
    #[test]
    fn a_body_is_only_ever_made_into_one_corpse() {
        let mut world = World::new();
        a_dead_body(&mut world, ());

        for _ in 0..5 {
            world.run_system_once(raise_ragdolls).unwrap();
        }
        assert_eq!(corpses(&mut world), 1);
    }

    /// A corpse has no `SkeletonAnimator`, or it lies there playing its idle.
    #[test]
    fn a_corpse_is_not_animated() {
        use crate::common::skeleton::SkeletonAnimator;

        let mut world = World::new();
        a_dead_body(&mut world, SkeletonAnimator::default());
        world.run_system_once(raise_ragdolls).unwrap();

        let mut corpses = world.query_filtered::<Entity, With<Ragdoll>>();
        let corpse = corpses.single(&world).unwrap();
        assert!(world.get::<Skeleton>(corpse).is_some(), "a corpse needs its rig to be drawn");
        assert!(world.get::<SkeletonAnimator>(corpse).is_none(), "the corpse animates itself");
    }

    /// A corpse keeps the body's tint.
    #[test]
    fn a_corpse_keeps_the_color_the_body_was() {
        let mut world = World::new();
        let tint = BodyTint(Color::srgb(0.9, 0.1, 0.1));
        a_dead_body(&mut world, tint);
        world.run_system_once(raise_ragdolls).unwrap();

        let mut corpses = world.query_filtered::<&BodyTint, With<Ragdoll>>();
        let kept = corpses.single(&world).unwrap();
        assert_eq!(kept.0, tint.0);
    }

    /// The shot that kills a body throws the corpse it makes.
    #[test]
    fn the_shot_that_kills_a_body_throws_the_corpse_it_makes() {
        // `step_ragdolls` steps corpses in parallel, which needs the pool
        // `TaskPoolPlugin` stands up in the game. A bare `World` has none, and
        // the pool is global to the process — so without this the test passes
        // or panics depending on whether some other test happened to make one.
        bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
        let mut world = World::new();
        world.init_resource::<CollisionWorld>();
        world.init_resource::<MovementRules>();
        world.init_resource::<Messages<RagdollShove>>();
        // An unticked fixed clock would step zero time and move nothing.
        world.init_resource::<Time<Fixed>>();
        world
            .resource_mut::<Time<Fixed>>()
            .advance_by(std::time::Duration::from_micros(15_625));

        let feet = Vec3::new(2.0, 0.0, 0.0);
        // Propagation is not running, so `GlobalTransform` is set by hand.
        let placed = Transform::from_translation(feet);
        let body = a_dead_body(&mut world, ());
        world.entity_mut(body).insert((placed, GlobalTransform::from(placed)));

        world.run_system_once(raise_ragdolls).unwrap();

        let raised = {
            let mut corpses = world.query::<&Ragdoll>();
            corpses.single(&world).unwrap().bone_points(0).0
        };
        assert!((raised.x - feet.x).abs() < 0.01, "raised at {raised}, not over {feet}");

        world.write_message(RagdollShove {
            at: raised,
            push: Push::Along(Vec3::X * 20.0),
            radius: 1.0,
        });
        world.run_system_once(shove_ragdolls).unwrap();
        world.run_system_once(step_ragdolls).unwrap();

        let moved = {
            let mut corpses = world.query::<&Ragdoll>();
            corpses.single(&world).unwrap().bone_points(0).0
        };
        assert!(moved.x > raised.x + 0.001, "the shot did not move the corpse: {raised} -> {moved}");
    }

    /// A client makes no corpse of its own (it is sent one) and hides the body
    /// it is told died.
    #[test]
    fn a_client_makes_no_corpse_and_hides_the_body_it_is_told_died() {
        use crate::common::net::NetRole;
        use crate::game::damage::DamagePlugin;
        use crate::game::GamePlugin;

        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.add_plugins(bevy::input::InputPlugin);
        app.add_plugins(bevy::time::TimePlugin);
        app.add_plugins(GamePlugin);
        app.add_plugins(DamagePlugin);
        app.insert_resource(NetRole::Client { host: "elsewhere".into(), port: 27100 });
        app.world_mut()
            .resource_mut::<NextState<AppMode>>()
            .set(AppMode::Play);
        app.update();

        let placed = Transform::from_translation(Vec3::new(4.0, 0.0, 1.0));
        let body = app
            .world_mut()
            .spawn((
                rig(),
                Pose::rest(),
                placed,
                GlobalTransform::from(placed),
                Damageable::with_health(100),
                DamageLog::default(),
                PlayerId(11),
            ))
            .id();
        app.update();

        // As replication delivers it.
        app.world_mut().get_mut::<Damageable>(body).unwrap().apply(100);
        app.world_mut().entity_mut(body).insert(Dying);
        app.world_mut().run_schedule(FixedUpdate);
        app.update();

        let mut corpses = app.world_mut().query::<&Ragdoll>();
        assert_eq!(
            corpses.iter(app.world()).count(),
            0,
            "the client raised a corpse of its own; it is sent one"
        );
        assert!(
            app.world().get_entity(body).is_ok(),
            "the client removed a body that is the server's to remove"
        );
        assert_eq!(
            app.world().get::<Visibility>(body),
            Some(&Visibility::Hidden),
            "the body was left standing where its corpse is about to arrive"
        );
    }

    /// A corpse from the wire is dressed and posed from its build, and never
    /// given an animator.
    #[test]
    fn a_corpse_from_the_wire_is_dressed_by_its_build() {
        use crate::common::skeleton::SkeletonAnimator;

        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let placed = Transform::from_translation(Vec3::new(2.0, 1.0, -3.0));
        let seed = Ragdoll::from_body(&skeleton, &Pose::rest(), &placed, Vec3::ZERO);

        let mut app = App::new();
        app.add_systems(Update, dress_corpses_from_elsewhere);
        let corpse = app
            .world_mut()
            .spawn((seed, CorpseBuild(Build::default())))
            .id();
        app.update();

        assert!(app.world().get::<Skeleton>(corpse).is_some(), "the corpse was never dressed");
        assert!(app.world().get::<Pose>(corpse).is_some(), "the corpse has no pose to draw");
        assert!(
            app.world().get::<SkeletonAnimator>(corpse).is_none(),
            "a corpse was given an animator to argue with the solver"
        );
        let at = app.world().get::<Transform>(corpse).unwrap().translation;
        assert!(
            at.distance(placed.translation) < 1.0,
            "the corpse was not posed where it died: {at} against {}",
            placed.translation
        );
    }

    /// A corpse carries the build read off the rig, so a body with no `Class`
    /// can still be dressed on other machines.
    #[test]
    fn a_classless_corpse_carries_the_build_it_was_rigged_from() {
        use crate::common::class::Class;
        use crate::game::damage::DamagePlugin;
        use crate::game::GamePlugin;

        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.add_plugins(bevy::input::InputPlugin);
        app.add_plugins(bevy::time::TimePlugin);
        app.add_plugins(GamePlugin);
        app.add_plugins(DamagePlugin);
        app.world_mut()
            .resource_mut::<NextState<AppMode>>()
            .set(AppMode::Play);
        app.update();

        let placed = Transform::from_translation(Vec3::new(1.0, 0.0, 2.0));
        let body = app
            .world_mut()
            .spawn((
                rig(),
                Pose::rest(),
                placed,
                GlobalTransform::from(placed),
                Damageable::with_health(100),
                DamageLog::default(),
                PlayerId(4),
            ))
            .id();
        app.update();
        assert!(
            app.world().get::<Class>(body).is_none(),
            "this test is worthless if a body has a class to fall back on"
        );

        app.world_mut().get_mut::<Damageable>(body).unwrap().apply(100);
        app.world_mut().run_schedule(FixedUpdate);

        let mut corpses = app.world_mut().query::<&CorpseBuild>();
        let build = corpses
            .single(app.world())
            .expect("no corpse, or a corpse nobody else could draw");
        assert_eq!(
            &build.0,
            rig().build(),
            "the corpse was built from something other than the rig it came from"
        );
    }

    /// `raise_ragdolls` sees a body before `reap_the_dead` removes it, with
    /// both plugins assembled. If the cross-plugin `.before()` breaks, bodies
    /// silently stop leaving corpses.
    #[test]
    fn a_body_that_dies_in_the_running_game_leaves_a_corpse_behind_it() {
        use crate::game::damage::DamagePlugin;
        use crate::game::GamePlugin;

        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.add_plugins(bevy::input::InputPlugin);
        app.add_plugins(bevy::time::TimePlugin);
        app.add_plugins(GamePlugin);
        app.add_plugins(DamagePlugin);
        app.world_mut()
            .resource_mut::<NextState<AppMode>>()
            .set(AppMode::Play);
        app.update();

        let feet = Vec3::new(4.0, 0.0, 1.0);
        let placed = Transform::from_translation(feet);
        let body = app
            .world_mut()
            .spawn((
                rig(),
                Pose::rest(),
                placed,
                GlobalTransform::from(placed),
                Damageable::with_health(100),
                DamageLog::default(),
                PlayerId(11),
            ))
            .id();
        app.update();

        app.world_mut().get_mut::<Damageable>(body).unwrap().apply(100);
        app.world_mut().run_schedule(FixedUpdate);

        assert!(app.world().get_entity(body).is_err(), "the body was not reaped");

        let mut corpses = app.world_mut().query::<&Ragdoll>();
        let corpse = corpses.single(app.world()).expect("no corpse");
        assert!(
            corpse.bone_points(0).0.distance(feet + Vec3::Y * rig().anatomy().hip)
                < 0.05,
            "the corpse was not raised where the body was standing"
        );
    }


    /// Clearing takes every corpse away.
    #[test]
    fn leaving_the_match_takes_every_corpse_with_it() {
        let mut world = World::new();
        a_dead_body(&mut world, ());
        world.run_system_once(raise_ragdolls).unwrap();
        assert_eq!(corpses(&mut world), 1);

        world.run_system_once(clear_ragdolls).unwrap();
        assert_eq!(corpses(&mut world), 0);
    }

    /// Where the middle of a named bone stands in a body at rest at the origin.
    fn middle_of(skeleton: &Skeleton, name: &str) -> Vec3 {
        let placed = skeleton.posed_bones(&Pose::rest(), &Transform::IDENTITY)[skeleton.index_of(name).unwrap()];
        (placed.head + placed.tail) * 0.5
    }

    fn kept_names(piece: &Ragdoll, skeleton: &Skeleton) -> Vec<&'static str> {
        skeleton.bones().iter().enumerate().filter(|(index, _)| piece.keeps(*index)).map(|(_, bone)| bone.name).collect()
    }

    /// Fails if a blast at the chest keeps the chest or its neighbors, or does
    /// not leave five pieces.
    #[test]
    fn a_body_blown_apart_at_the_chest_loses_it_and_its_neighbors() {
        let skeleton = rig();
        let at = middle_of(&skeleton, bone::CHEST);
        let pieces = Ragdoll::blown_apart(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, at);

        let lost = [bone::CHEST, bone::PELVIS, bone::NECK, bone::CLAVICLE_L, bone::CLAVICLE_R];
        let mut owners = vec![0; skeleton.bones().len()];
        for piece in &pieces {
            for (index, owned) in owners.iter_mut().enumerate() {
                *owned += usize::from(piece.keeps(index));
            }
        }
        for (bone, owned) in skeleton.bones().iter().zip(&owners) {
            let expected = usize::from(!lost.contains(&bone.name));
            assert_eq!(*owned, expected, "{} is in {owned} pieces", bone.name);
        }

        let mut shapes: Vec<Vec<&str>> = pieces.iter().map(|piece| kept_names(piece, &skeleton)).collect();
        shapes.sort();
        assert_eq!(shapes.len(), 5, "pieces: {shapes:?}");
        assert!(shapes.contains(&vec![bone::HEAD]), "pieces: {shapes:?}");
        assert!(shapes.contains(&vec![bone::THIGH_L, bone::SHIN_L, bone::FOOT_L]), "pieces: {shapes:?}");
    }

    /// Fails if a blast takes anything but the nearest of the hips, torso and
    /// head.
    #[test]
    fn only_the_hips_torso_or_head_are_blown_away() {
        let skeleton = rig();
        let lost = |at: Vec3| -> Vec<&'static str> {
            let pieces = Ragdoll::blown_apart(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, at);
            skeleton
                .bones()
                .iter()
                .enumerate()
                .filter(|(index, _)| !pieces.iter().any(|piece| piece.keeps(*index)))
                .map(|(_, bone)| bone.name)
                .collect()
        };

        // A foot is nearest the hips; a hand, held at the side, the torso.
        let by_the_foot = lost(middle_of(&skeleton, bone::FOOT_L));
        assert!(by_the_foot.contains(&bone::PELVIS) && !by_the_foot.contains(&bone::FOOT_L), "{by_the_foot:?}");
        let by_the_hand = lost(middle_of(&skeleton, bone::HAND_R));
        assert!(!by_the_hand.contains(&bone::HAND_R), "{by_the_hand:?}");
        assert!(by_the_hand.contains(&bone::CHEST) || by_the_hand.contains(&bone::PELVIS), "{by_the_hand:?}");

        let by_the_face = lost(middle_of(&skeleton, bone::HEAD) + Vec3::new(0.0, 0.0, -0.3));
        assert_eq!(by_the_face, vec![bone::NECK, bone::HEAD]);
    }

    /// Fails if a piece's bones move at the moment it is torn off.
    #[test]
    fn a_piece_starts_where_its_bones_were() {
        let skeleton = rig();
        let pose = Pose::rest()
            .with(bone::CHEST, Quat::from_rotation_x(0.4))
            .with(bone::SHIN_L, Quat::from_rotation_x(-0.9))
            .with(bone::UPPER_ARM_R, Quat::from_rotation_z(0.7));
        let root = Transform::from_translation(Vec3::new(3.0, 0.0, -2.0)).with_rotation(Quat::from_rotation_y(1.1));
        let was = skeleton.posed_bones(&pose, &root);
        let at = (was[skeleton.index_of(bone::CHEST).unwrap()].head + was[skeleton.index_of(bone::CHEST).unwrap()].tail) * 0.5;

        let pieces = Ragdoll::blown_apart(&skeleton, &pose, &root, Vec3::ZERO, at);
        assert!(pieces.len() > 1);
        for piece in &pieces {
            let (placed, held) = piece.pose(&skeleton);
            let now = skeleton.posed_bones(&held, &placed);
            for (index, (before, after)) in was.iter().zip(&now).enumerate() {
                if !piece.keeps(index) {
                    continue;
                }
                assert!(
                    before.head.abs_diff_eq(after.head, 1.0e-3) && before.tail.abs_diff_eq(after.tail, 1.0e-3),
                    "{} moved: {} -> {}",
                    before.name,
                    before.head,
                    after.head
                );
            }
        }
    }

    /// Fails if a piece falls through the floor, stretches, never settles, or
    /// moves the points of bones it lacks.
    #[test]
    fn every_piece_lands_and_settles_in_one_piece() {
        let skeleton = rig();
        let world = a_room();
        for name in [bone::CHEST, bone::HEAD, bone::FOREARM_L, bone::SHIN_R, bone::PELVIS] {
            let at = middle_of(&skeleton, name) + Vec3::new(0.0, 0.0, 0.1);
            for mut piece in Ragdoll::blown_apart(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, at) {
                let lacked: Vec<(Vec3, Vec3)> = (0..skeleton.bones().len()).map(|index| piece.bone_points(index)).collect();
                piece.shove(at, Push::Outward(9.0), 2.8, DT);
                run(&mut piece, &skeleton, &world, 64 * 12);

                let shape = kept_names(&piece, &skeleton);
                assert!(piece.is_asleep(), "{shape:?} torn at {name} still moving");
                for (index, bone) in skeleton.bones().iter().enumerate() {
                    let (head, tail) = piece.bone_points(index);
                    if !piece.keeps(index) {
                        assert_eq!((head, tail), lacked[index], "{shape:?} moved {}, which it lacks", bone.name);
                        continue;
                    }
                    assert!(head.y > -0.05 && tail.y > -0.05, "{shape:?}: {} went through the floor", bone.name);
                    assert!((head.distance(tail) - bone.length).abs() < bone.length * 0.02, "{shape:?}: {} stretched {} vs {}", bone.name, head.distance(tail), bone.length);
                }
            }
        }
    }

    /// Fails if the blast that tore a body apart does not throw each piece
    /// away from it.
    #[test]
    fn the_blast_throws_every_piece_away_from_it() {
        let skeleton = rig();
        let at = middle_of(&skeleton, bone::CHEST) + Vec3::new(0.0, 0.0, -0.2);
        for mut piece in Ragdoll::blown_apart(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, at) {
            let before = piece.pelvis();
            piece.shove(at, Push::Outward(9.0), 2.8, DT);
            run(&mut piece, &skeleton, &CollisionWorld::default(), 3);
            let after = piece.pelvis();
            // Measured across the fall, which takes the vertical.
            let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
            assert!(
                flat(after - at).length() > flat(before - at).length() + 0.01,
                "{:?} was not thrown: {before} -> {after}",
                kept_names(&piece, &skeleton)
            );
        }
    }

    /// The running game, killing a body with one hit of `how` at its chest:
    /// how many corpses it leaves, and how many of them the death cam knows.
    fn corpses_left_by(how: crate::common::damage::How) -> (usize, usize) {
        use crate::common::damage::{Cause, Damage, DamageSource};
        use crate::game::damage::DamagePlugin;
        use crate::game::GamePlugin;

        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.add_plugins(bevy::input::InputPlugin);
        app.add_plugins(bevy::time::TimePlugin);
        app.add_plugins(GamePlugin);
        app.add_plugins(DamagePlugin);
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        app.update();

        let body = app
            .world_mut()
            .spawn((rig(), Pose::rest(), Transform::IDENTITY, GlobalTransform::IDENTITY, Damageable::with_health(100), DamageLog::default(), PlayerId(11)))
            .id();
        app.update();

        app.world_mut().write_message(Damage {
            target: body,
            source: DamageSource::World,
            amount: 500,
            point: middle_of(&rig(), bone::CHEST),
            from: None,
            kill_shove: None,
            cause: Cause::of(None, how),
        });
        app.world_mut().run_schedule(FixedUpdate);

        let corpses = app.world_mut().query::<&Ragdoll>().iter(app.world()).count();
        let followed = app.world_mut().query::<&CorpseOf>().iter(app.world()).count();
        (corpses, followed)
    }

    /// Fails if a direct hit's kill leaves a whole corpse, or the death cam is
    /// given more than one piece to follow.
    #[test]
    fn a_direct_hit_that_kills_blows_the_body_apart() {
        let (corpses, followed) = corpses_left_by(crate::common::damage::How::Direct);
        assert!(corpses > 1, "{corpses} corpse left");
        assert_eq!(followed, 1);
    }

    /// Fails if splash, or a bullet, tears a body apart.
    #[test]
    fn any_other_kill_leaves_the_body_whole() {
        for how in [crate::common::damage::How::Splash, crate::common::damage::How::Hitscan] {
            assert_eq!(corpses_left_by(how), (1, 1), "{how:?}");
        }
    }

    /// Every strike `corpse` reports over `steps` ticks.
    fn strikes(corpse: &mut Ragdoll, skeleton: &Skeleton, world: &CollisionWorld, steps: usize) -> Vec<GibImpact> {
        (0..steps)
            .filter_map(|_| {
                corpse.step(skeleton, world, FALL, DT);
                corpse.struck()
            })
            .collect()
    }

    /// A piece of a body: the left leg, torn off by a blast at the hips.
    fn a_leg(skeleton: &Skeleton, root: &Transform) -> Ragdoll {
        let at = root.transform_point(middle_of(skeleton, bone::PELVIS));
        Ragdoll::blown_apart(skeleton, &Pose::rest(), root, Vec3::ZERO, at)
            .into_iter()
            .find(|piece| piece.keeps(skeleton.index_of(bone::FOOT_L).unwrap()))
            .expect("no left leg")
    }

    /// Fails if a piece thrown at the floor reports no strike, or too slow a one.
    #[test]
    fn a_piece_thrown_at_the_floor_strikes_it() {
        let skeleton = rig();
        let world = a_room();
        let mut leg = a_leg(&skeleton, &Transform::from_xyz(0.0, 2.0, 0.0));
        let (knee, _) = leg.bone_points(skeleton.index_of(bone::SHIN_L).unwrap());
        leg.shove(knee, Push::Along(Vec3::NEG_Y * 8.0), 2.0, DT);

        let struck = strikes(&mut leg, &skeleton, &world, 64);
        let first = struck.first().expect("struck nothing");
        assert!(first.normal.abs_diff_eq(Vec3::Y, 1.0e-3), "struck a surface facing {}", first.normal);
        assert!(first.at.y.abs() < 0.01, "struck at {}", first.at);
        assert!(-first.velocity.y > GIB_SPLAT_SPEED, "struck at {} m/s", -first.velocity.y);
    }

    /// Fails if a piece set down on the floor, or a whole corpse thrown at it,
    /// reports a strike.
    #[test]
    fn only_a_piece_striking_hard_reports_it() {
        let skeleton = rig();
        let world = a_room();
        // Lying flat a few centimeters up: stood upright, a leg topples and its hip end strikes
        // at about 4 m/s.
        let lying = Transform::from_xyz(0.0, 0.15, 0.0).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2));
        let mut set_down = a_leg(&skeleton, &lying);
        assert_eq!(strikes(&mut set_down, &skeleton, &world, 64 * 4), vec![]);

        let mut whole = Ragdoll::from_body(&skeleton, &Pose::rest(), &Transform::from_xyz(0.0, 2.0, 0.0), Vec3::ZERO);
        let (pelvis, _) = whole.bone_points(0);
        whole.shove(pelvis, Push::Along(Vec3::NEG_Y * 8.0), 3.0, DT);
        assert_eq!(strikes(&mut whole, &skeleton, &world, 64), vec![]);
    }

    /// Fails if exploding loses anything but the torso: the same pieces as a
    /// blast at the chest, however the head is placed.
    #[test]
    fn exploding_loses_the_torso() {
        let skeleton = rig();
        let carry = skeleton.anatomy().carry.unwrap();
        let pieces = Ragdoll::torn(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, BlownApart::Torso);
        assert!(pieces.len() > 1);
        assert!(pieces.iter().all(|piece| !piece.keeps(carry)));
        let at_chest = Ragdoll::blown_apart(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, middle_of(&skeleton, bone::CHEST));
        let kept = |pieces: &[Ragdoll]| pieces.iter().map(|piece| kept_names(piece, &skeleton)).collect::<Vec<_>>();
        assert_eq!(kept(&pieces), kept(&at_chest));
    }

    /// Fails if a piece is not severed at each joint it was torn at, or a whole
    /// body is severed anywhere.
    #[test]
    fn a_piece_is_severed_where_its_neighbors_were_lost() {
        let skeleton = rig();
        let posed = skeleton.posed_bones(&Pose::rest(), &Transform::IDENTITY);
        let index = |name| skeleton.index_of(name).unwrap();
        let pieces = Ragdoll::blown_apart(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, middle_of(&skeleton, bone::CHEST));

        for piece in &pieces {
            let ends: Vec<Vec3> = piece.severed_ends(&skeleton, DT).map(|(at, _)| at).collect();
            let names = kept_names(piece, &skeleton);
            assert_eq!(ends.len(), 1, "{names:?} is severed at {ends:?}");
            assert!(ends[0].abs_diff_eq(posed[index(names[0])].head, 1.0e-4), "{names:?} is severed at {}", ends[0]);
        }

        let whole = Ragdoll::from_body(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO);
        assert_eq!(whole.severed_ends(&skeleton, DT).count(), 0);

        // A head lost leaves the chest bleeding from where the neck was.
        let headless = Ragdoll::blown_apart(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, middle_of(&skeleton, bone::HEAD) + Vec3::new(0.0, 0.0, -0.3));
        let body = headless.iter().find(|piece| piece.keeps(index(bone::CHEST))).expect("no body left");
        let ends: Vec<Vec3> = body.severed_ends(&skeleton, DT).map(|(at, _)| at).collect();
        assert_eq!(ends, vec![posed[index(bone::CHEST)].tail]);
    }

    /// Fails if a headshot's tear takes more than the head, leaves more than
    /// one piece, or does not put the stump at the neck's tail pointing up it.
    #[test]
    fn a_headshot_takes_only_the_head_and_leaves_the_neck_to_fountain() {
        let skeleton = rig();
        let posed = skeleton.posed_bones(&Pose::rest(), &Transform::IDENTITY);
        let index = |name| skeleton.index_of(name).unwrap();
        let pieces = Ragdoll::torn(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, BlownApart::Head);
        assert_eq!(pieces.len(), 1);
        let body = &pieces[0];
        assert!(!body.keeps(index(bone::HEAD)));
        assert_eq!(body.bones_kept(), skeleton.bones().len() - 1);

        let neck = &posed[index(bone::NECK)];
        let (at, up) = body.stump().expect("no stump");
        assert!(at.abs_diff_eq(neck.tail, 1.0e-4), "stump at {at}, not {}", neck.tail);
        assert!(up.dot((neck.tail - neck.head).normalize()) > 0.999);
        assert!(body.torn_at().is_some_and(|torn| torn.abs_diff_eq(middle_of(&skeleton, bone::HEAD), 1.0e-4)));

        let whole = Ragdoll::from_body(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO);
        assert!(whole.stump().is_none());
    }

    /// Fails if a body blown apart does not report, on exactly one piece, where
    /// its lost bones were, or a whole body reports being torn.
    #[test]
    fn one_piece_says_where_the_body_was_torn() {
        let skeleton = rig();
        let at = middle_of(&skeleton, bone::HEAD) + Vec3::new(0.0, 0.0, -0.3);
        let pieces = Ragdoll::blown_apart(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, at);
        let torn: Vec<Vec3> = pieces.iter().filter_map(Ragdoll::torn_at).collect();
        let expected = (middle_of(&skeleton, bone::HEAD) + middle_of(&skeleton, bone::NECK)) * 0.5;
        assert_eq!(torn.len(), 1, "torn at {torn:?}");
        assert!(torn[0].abs_diff_eq(expected, 1.0e-4), "torn at {}, not {expected}", torn[0]);

        let whole = Ragdoll::from_body(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO);
        assert_eq!(whole.torn_at(), None);
    }

    /// Fails if a severed end does not move with its piece.
    #[test]
    fn a_severed_end_moves_with_its_piece() {
        let skeleton = rig();
        let mut leg = a_leg(&skeleton, &Transform::from_xyz(0.0, 2.0, 0.0));
        let carried = Vec3::new(3.0, 0.0, 0.0);
        let (end, _) = leg.severed_ends(&skeleton, DT).next().expect("a leg is severed");
        leg.shove(end, Push::Along(carried), 10.0, DT);
        let (_, velocity) = leg.severed_ends(&skeleton, DT).next().unwrap();
        assert!(velocity.abs_diff_eq(carried, 1.0e-3), "moves at {velocity}");
    }

    /// Fails if a piece does not come off the wire as it went on.
    #[test]
    fn a_piece_crosses_the_wire_as_the_piece_it_is() {
        let skeleton = rig();
        let pieces = Ragdoll::blown_apart(&skeleton, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO, middle_of(&skeleton, bone::CHEST));
        for piece in &pieces {
            let wire = postcard::to_allocvec(piece).expect("a piece goes on the wire");
            let back: Ragdoll = postcard::from_bytes(&wire).expect("and comes back off it");
            assert_eq!(kept_names(&back, &skeleton), kept_names(piece, &skeleton));
            assert_eq!(back.pose(&skeleton).0, piece.pose(&skeleton).0);
        }
    }

    /// Radius zero does nothing, rather than dividing by zero.
    #[test]
    fn a_shove_with_no_reach_does_nothing() {
        let skeleton = rig();
        let mut corpse = stood_up(&skeleton, &Pose::rest());
        let before = corpse.bone_points(0).0;

        corpse.shove(before, Push::Along(Vec3::X * 100.0), 0.0, DT);
        run(&mut corpse, &skeleton, &CollisionWorld::default(), 1);

        assert!((corpse.bone_points(0).0.x - before.x).abs() < 1.0e-4);
    }

    /// A handful of corpses dropped, shoved and stepped, folded down to one
    /// number over the bits of every point and every drawn joint.
    fn fingerprint() -> u64 {
        let skeleton = rig();
        let world = a_room();
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut fold = |bits: u32| {
            hash ^= u64::from(bits);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        };

        for case in 0..6 {
            let a = case as f32 * 1.3;
            let pose = Pose::rest()
                .with(bone::CHEST, Quat::from_rotation_x(a.sin() * 0.5))
                .with(bone::THIGH_L, Quat::from_rotation_x(a.cos() * 0.5));
            let root = Transform::from_translation(Vec3::new(a.cos(), 0.0, a.sin()))
                .with_rotation(Quat::from_rotation_y(a));
            let mut corpse =
                Ragdoll::from_body(&skeleton, &pose, &root, Vec3::new(a.sin(), 0.0, a.cos()) * 0.1);

            for tick in 0..160 {
                if tick == 40 {
                    let (head, _) = corpse.bone_points(skeleton.index_of(bone::HEAD).unwrap());
                    corpse.shove(head, Push::Outward(7.0), 0.8, DT);
                }
                corpse.step(&skeleton, &world, FALL, DT);
            }

            for point in &corpse.points {
                for value in point.at.to_array().into_iter().chain(point.previous.to_array()) {
                    fold(value.to_bits());
                }
            }
            let (placed, drawn) = corpse.pose(&skeleton);
            placed.translation.to_array().into_iter().for_each(|value| fold(value.to_bits()));
            for bone in skeleton.bones() {
                drawn.joint(bone.name).to_array().into_iter().for_each(|value| fold(value.to_bits()));
            }
        }
        hash
    }

    /// One seed reaches the same bits twice in one build.
    ///
    /// A corpse is replicated as a seed and every machine runs this solver
    /// from it, so anything in it that is not a function of the seed (an
    /// iteration order, a value left over from another corpse) is a corpse
    /// that lies differently on two screens, and no settling test notices.
    /// Bits are not compared across builds: an optimized build already reaches
    /// different ones from a debug build of the same code.
    #[test]
    fn one_seed_reaches_the_same_bits_twice() {
        assert_eq!(fingerprint(), fingerprint(), "one seed reached two answers in one build");
    }

    /// The tick writes over the pose the corpse already has, and what was
    /// there must not survive into the answer — a stale joint or root offset
    /// would draw on top of the solver's.
    #[test]
    fn posing_over_an_old_pose_is_posing_from_rest() {
        let skeleton = rig();
        let world = a_room();
        let mut corpse = stood_up(&skeleton, &Pose::rest());
        run(&mut corpse, &skeleton, &world, 20);

        let (placed, fresh) = corpse.pose(&skeleton);
        let mut reused = Pose::rest().with(bone::HEAD, Quat::from_rotation_z(1.0));
        reused.root_offset = Vec3::ONE;
        reused.set("not a bone", Quat::from_rotation_x(0.5));
        assert_eq!(corpse.pose_into(&skeleton, &mut reused), placed);

        assert_eq!(reused.root_offset, Vec3::ZERO);
        assert_eq!(reused.joint("not a bone"), Quat::IDENTITY);
        for bone in skeleton.bones() {
            assert_eq!(reused.joint(bone.name), fresh.joint(bone.name), "{}", bone.name);
        }
    }

    /// Fails if a corpse of a rig-file body does not cross the wire, or is drawn as a humanoid.
    #[test]
    fn a_corpse_comes_back_as_the_rig_it_was() {
        use bevy::ecs::system::RunSystemOnce;
        let builds = crate::common::class_file::tests::builds_with_a_raptor();
        let body = builds.rig_for(crate::common::class::Class::Mercenary);
        let sent = CorpseBuild(body.build().clone());
        let wire = postcard::to_allocvec(&sent).expect("a corpse's build goes on the wire");
        let back: CorpseBuild = postcard::from_bytes(&wire).expect("and comes back off it");
        assert_eq!(back, sent);

        let mut world = World::new();
        world.insert_resource(builds);
        let seed = Ragdoll::from_body(&body, &Pose::rest(), &Transform::IDENTITY, Vec3::ZERO);
        let corpse = world.spawn((seed, back)).id();
        world.run_system_once(dress_corpses_from_elsewhere).unwrap();
        world.flush();
        assert_eq!(world.get::<Skeleton>(corpse).map(|rig| rig.kind().to_string()), Some("raptor".into()));
    }
}

