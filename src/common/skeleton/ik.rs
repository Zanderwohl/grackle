//! Putting the end of a limb where it has to be.
//!
//! Joint angles retarget across builds; contacts do not, since different leg
//! lengths at the same angles put the feet in different places. So a contact
//! is a target and the angles are solved for. The solver is a general two-bone
//! chain, used by gaits and by clip contacts alike.
//!
//! [`AnimationState::plants_feet`] decides which corrections a body gets;
//! [`finish_pose`] applies them.

use bevy::prelude::*;

use crate::common::class::CROUCH_HEIGHT;
use crate::common::skeleton::anatomy::PerFoot;
use crate::common::skeleton::gait::FootOffset;
use crate::common::skeleton::interpolation::Interpolation;
use std::f32::consts::{FRAC_PI_2, PI};
#[cfg(test)]
use std::f32::consts::FRAC_PI_4;

use crate::common::skeleton::rig::{bone, Bone, Pose, Scratch, ScratchPose, Skeleton};
use crate::common::skeleton::clip::{Clip, StateAnimation};
use crate::common::skeleton::play::{apply_masked_into, Frames, Regions};
use crate::common::skeleton::state::{AnimationState, ClipLibrary, PoseInputs, SkeletonAnimator};

/// How far from straight and from folded a limb is kept, since both leave the
/// bend plane undefined. Small enough that full stretch still counts as reached.
const STRAIGHT_MARGIN: f32 = 1e-5;

/// `upper`, any `middle` bones, and `lower`, root first, and optionally a `tip` that keeps its
/// world orientation through the solve, so a sole stays flat while the knee bends. Two bones are
/// solved exactly; more by [`fabrik`].
#[derive(Clone, Copy, Debug)]
pub struct Chain {
    pub upper: &'static str,
    /// Interned (`rig::intern_list`), so a chain stays `Copy`.
    pub middle: &'static [&'static str],
    pub lower: &'static str,
    pub tip: Option<&'static str>,
    /// Bit `i`: the joint at the head of bone `i` (root first) bends away from the pole. Only a
    /// digitigrade hock, bit 2 of three bones, is solved that way.
    pub away: u32,
}

impl Chain {
    /// Three bones, the knee toward the pole and the hock away.
    pub fn is_digitigrade(&self) -> bool {
        self.middle.len() == 1 && self.away == 1 << 2
    }

    /// Root first, without the tip.
    pub fn bones(&self) -> impl Iterator<Item = &'static str> + '_ {
        std::iter::once(self.upper).chain(self.middle.iter().copied()).chain(std::iter::once(self.lower))
    }
}

pub const LEFT_LEG: Chain = Chain {
    upper: bone::THIGH_L,
    middle: &[],
    lower: bone::SHIN_L,
    tip: Some(bone::FOOT_L),
    away: 0,
};

pub const RIGHT_LEG: Chain = Chain {
    upper: bone::THIGH_R,
    middle: &[],
    lower: bone::SHIN_R,
    tip: Some(bone::FOOT_R),
    away: 0,
};

pub const LEFT_ARM: Chain = Chain {
    upper: bone::UPPER_ARM_L,
    middle: &[],
    lower: bone::FOREARM_L,
    tip: Some(bone::HAND_L),
    away: 0,
};

pub const RIGHT_ARM: Chain = Chain {
    upper: bone::UPPER_ARM_R,
    middle: &[],
    lower: bone::FOREARM_R,
    tip: Some(bone::HAND_R),
    away: 0,
};

/// What happened when a chain was asked to reach somewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reach {
    /// The tip is on the target.
    Reached,
    /// Out of reach: the limb is pointed straight at it, not stretched.
    Short,
    /// The chain is not in this skeleton, or the target is on its root joint.
    /// Nothing was written.
    #[default]
    Impossible,
}

/// Bend `chain` so its end lands on `target`, with the joint pointing along
/// `pole`. Writes only the chain's joints. `target` and `pole` are world space.
pub fn solve(
    skeleton: &Skeleton,
    pose: &mut Pose,
    root: &Transform,
    chain: &Chain,
    target: Vec3,
    pole: Vec3,
) -> Reach {
    if chain.is_digitigrade() {
        return digitigrade(skeleton, pose, root, chain, target, pole);
    }
    if !chain.middle.is_empty() {
        return fabrik(skeleton, pose, root, chain, target, pole);
    }
    let bones = skeleton.bones();
    let (Some(upper), Some(lower)) = (skeleton.index_of(chain.upper), skeleton.index_of(chain.lower))
    else {
        return Reach::Impossible;
    };

    // Relative to the posed chain: the pose may have moved the hip or shoulder.
    // Only the bones read are placed, and the tip before its joints are rewritten.
    let joint = skeleton.posed_bone(pose, root, upper).head;
    let (first, second) = (bones[upper].length, bones[lower].length);
    let parent = parent_rotation(skeleton, pose, root, upper);
    let tip = held_tip(skeleton, pose, root, chain);
    let Some(bent) = bend(joint, target, pole, first, second, (first - second).abs(), first + second) else {
        return Reach::Impossible;
    };

    // Roll from the hinge, not the pole: a bone near-parallel to the pole (a
    // shin in a deep crouch) flips its frame half a turn. See `aim`.
    let upper_rotation = aim(bent.upper, bent.axis);
    let lower_rotation = aim(bent.lower, bent.axis);

    // World orientation to rest-relative, parent-frame rotation.
    skeleton.set_joint(pose, upper, (parent * bones[upper].rest).inverse() * upper_rotation);
    skeleton.set_joint(pose, lower, (upper_rotation * bones[lower].rest).inverse() * lower_rotation);
    keep_tip(skeleton, pose, tip, lower_rotation);
    bent.reach
}

/// Two bones from `joint` toward `target`, bent toward `pole`. `near` and `far` bound the end's
/// distance from `joint`.
struct Bent {
    axis: Vec3,
    upper: Vec3,
    lower: Vec3,
    reach: Reach,
}

fn bend(joint: Vec3, target: Vec3, pole: Vec3, first: f32, second: f32, near: f32, far: f32) -> Option<Bent> {
    let to_target = target - joint;
    let distance = to_target.length();
    if distance < 1e-5 {
        return None;
    }
    let direction = to_target / distance;

    // See `STRAIGHT_MARGIN`.
    let usable = distance.clamp(near + STRAIGHT_MARGIN, (far - STRAIGHT_MARGIN).max(near + STRAIGHT_MARGIN));

    // Law of cosines: the first bone's angle off the line to the target.
    let cosine = ((first * first + usable * usable - second * second) / (2.0 * first * usable)).clamp(-1.0, 1.0);

    let axis = direction.cross(pole);
    let axis = if axis.length_squared() < 1e-8 {
        // Pole along the limb: any plane, as long as it is stable.
        direction.any_orthonormal_vector()
    } else {
        axis.normalize()
    };

    let upper = Quat::from_axis_angle(axis, cosine.acos()) * direction;
    let elbow = joint + upper * first;
    let end = joint + direction * usable;
    let lower = (end - elbow).try_normalize()?;
    let reach = if distance <= far + STRAIGHT_MARGIN { Reach::Reached } else { Reach::Short };
    Some(Bent { axis, upper, lower, reach })
}

fn parent_rotation(skeleton: &Skeleton, pose: &Pose, root: &Transform, index: usize) -> Quat {
    match skeleton.bones()[index].parent {
        Some(parent) => skeleton.posed_bone(pose, root, parent).rotation,
        None => root.rotation,
    }
}

/// The chain's tip and its world rotation, read before the chain is rewritten.
fn held_tip(skeleton: &Skeleton, pose: &Pose, root: &Transform, chain: &Chain) -> Option<(usize, Quat)> {
    let index = skeleton.index_of(chain.tip?)?;
    Some((index, skeleton.posed_bone(pose, root, index).rotation))
}

/// Restores what [`held_tip`] read, under the tip's parent's new `rotation`.
fn keep_tip(skeleton: &Skeleton, pose: &mut Pose, tip: Option<(usize, Quat)>, rotation: Quat) {
    if let Some((index, was)) = tip {
        skeleton.set_joint(pose, index, (rotation * skeleton.bones()[index].rest).inverse() * was);
    }
}

/// Hold each of the rig's feet at its rest position plus its offset, so the knees take whatever
/// the animation does above the hips. `offsets` is in `Anatomy::feet` order.
pub fn plant_feet(
    skeleton: &Skeleton,
    pose: &mut Pose,
    root: &Transform,
    offsets: &[FootOffset],
) -> PerFoot<Reach> {
    let standing = Pose::rest();
    let forward = root.rotation * Vec3::NEG_Z;
    let across = root.rotation * Vec3::X;
    let anatomy = skeleton.anatomy();
    anatomy
        .feet
        .iter()
        .zip(offsets)
        .map(|(foot, offset)| {
            let Some(limb) = anatomy.limbs.get(foot.limb) else { return Reach::Impossible };
            let chain = &limb.chain;
            let Some(resting) = skeleton
                .index_of(chain.lower)
                .map(|lower| skeleton.posed_bone(&standing, root, lower).tail)
            else {
                return Reach::Impossible;
            };
            // Offsets are in leg-lengths.
            let leg = chain_length(skeleton, chain);
            let mut target = resting
                + (forward * offset.ahead + across * offset.across + Vec3::Y * offset.lift) * leg;
            // The foot flat as it rests, turned by its pitch: about the ankle as the toes come
            // up, about the toes as the heel does, so the ankle rises with it.
            let roll = Quat::from_axis_angle(across, offset.pitch);
            let foot = chain
                .tip
                .and_then(|tip| skeleton.index_of(tip))
                .map(|tip| skeleton.posed_bone(&standing, root, tip));
            if let Some(foot) = foot.filter(|_| offset.pitch < 0.0) {
                let toes = foot.tail - foot.head;
                target += toes - roll * toes;
            }
            let reach = solve(skeleton, pose, root, chain, target, root.rotation * limb.pole);
            if let (Some(tip), Some(foot)) = (chain.tip.and_then(|tip| skeleton.index_of(tip)), foot) {
                set_world_rotation_at(skeleton, pose, root, tip, roll * foot.rotation);
            }
            reach
        })
        .collect()
}

/// [`solve`], but a limb that does not reach is left as it was. [`solve`]
/// writes a straightened limb before reporting [`Reach::Short`], which reads as
/// broken on an arm at a grip it cannot hold.
pub fn reach_or_leave(
    skeleton: &Skeleton,
    pose: &mut Pose,
    root: &Transform,
    chain: &Chain,
    target: Vec3,
    pole: Vec3,
) -> Reach {
    let joints = chain.bones().chain(chain.tip).count();
    let mut before = Scratch::<(Option<usize>, Quat), 8>::new(joints, (None, Quat::IDENTITY));
    for (slot, joint) in before.iter_mut().zip(chain.bones().chain(chain.tip)) {
        let index = skeleton.index_of(joint);
        *slot = (index, index.map_or(Quat::IDENTITY, |index| skeleton.joint(pose, index)));
    }

    let reach = solve(skeleton, pose, root, chain, target, pole);
    if reach != Reach::Reached {
        for &(index, rotation) in before.iter() {
            if let Some(index) = index {
                skeleton.set_joint(pose, index, rotation);
            }
        }
    }
    reach
}

/// Turn a bone to a world orientation, whatever its parents are doing.
pub fn set_world_rotation(
    skeleton: &Skeleton,
    pose: &mut Pose,
    root: &Transform,
    name: &'static str,
    wanted: Quat,
) {
    if let Some(index) = skeleton.index_of(name) {
        set_world_rotation_at(skeleton, pose, root, index, wanted);
    }
}

/// [`set_world_rotation`] by bone index.
pub fn set_world_rotation_at(skeleton: &Skeleton, pose: &mut Pose, root: &Transform, index: usize, wanted: Quat) {
    let posed = skeleton.posed_bone(pose, root, index).rotation;
    let base = posed * skeleton.joint(pose, index).inverse();
    // Renormalized: the product drifts off unit length by parts in a million, which an angle
    // read off it by `acos` of a dot product magnifies to a fifth of a degree.
    skeleton.set_joint(pose, index, (base.inverse() * wanted).normalize());
}

/// Which way an elbow points: back, a little out and down. `side` is +1 on the
/// right. In the body's frame; rotate it by the root before solving, or a
/// turned body poles its elbows against a fixed direction.
pub fn elbow_pole(side: f32) -> Vec3 {
    Vec3::new(0.35 * side, -0.85, 0.55).normalize()
}

/// Fully extended, or a digitigrade leg at its straightest; excludes the tip.
pub fn chain_length(skeleton: &Skeleton, chain: &Chain) -> f32 {
    reach_of(skeleton.bones(), chain)
}

/// [`chain_length`] for a rig still being built.
pub fn reach_of(bones: &[Bone], chain: &Chain) -> f32 {
    if let Some(leg) = chain.is_digitigrade().then(|| DigitigradeLeg::of(bones, chain).ok()).flatten() {
        return leg.far;
    }
    chain.bones().filter_map(|name| bones.iter().find(|bone| bone.name == name)).map(|bone| bone.length).sum()
}

/// The unit a gait's strides are measured in.
pub fn leg_length(skeleton: &Skeleton) -> f32 {
    skeleton.anatomy().leg
}

/// Sit a body exactly under `ceiling` (meters above its feet), never above
/// rest. The crouch hull is one size for every build, so the duck depth is
/// solved per build rather than authored.
///
/// Raises as well as lowers, which cancels a step bob so the head stays level.
/// Exact in one pass since the root offset is rigid; [`plant_feet`] fixes the
/// knees afterward.
pub fn duck_under(skeleton: &Skeleton, pose: &mut Pose, root: &Transform, ceiling: f32) {
    let mut highest = f32::MIN;
    skeleton.each_posed_bone(pose, root, |posed| {
        highest = f32::max(highest, posed.head.y.max(posed.tail.y));
    });

    let slack = (highest - root.translation.y) - ceiling;
    if slack.abs() < 1e-5 {
        return;
    }

    // Clamped at rest, so a small body is not stretched up to the ceiling.
    let hips = pose.root_offset.y - slack / skeleton.anatomy().hip;
    pose.root_offset.y = hips.min(0.0);
}

/// How far above the bottom of its box a tucked leg is kept, meters: the mesh is thicker than
/// the bone.
const TUCK_CLEARANCE: f32 = 0.06;

/// Lift each foot of a body ducked in the air until its whole leg is above the root, the
/// bottom of a box that kept its head and gave up its lower half. Straight up, so a leg keeps
/// the shape it was swinging in; the knee folds forward by the limb's pole.
pub fn tuck_into_the_box(skeleton: &Skeleton, pose: &mut Pose, root: &Transform) {
    let anatomy = skeleton.anatomy();
    let floor = root.translation.y + TUCK_CLEARANCE;
    for foot in &anatomy.feet {
        let Some(limb) = anatomy.limbs.get(foot.limb) else { continue };
        let chain = &limb.chain;
        let lowest = |pose: &Pose| {
            chain
                .bones()
                .chain(chain.tip)
                .filter_map(|name| skeleton.index_of(name))
                .map(|index| {
                    let posed = skeleton.posed_bone(pose, root, index);
                    posed.head.y.min(posed.tail.y)
                })
                .fold(f32::MAX, f32::min)
        };
        let below = floor - lowest(pose);
        let Some(ankle) = skeleton.index_of(chain.lower).map(|lower| skeleton.posed_bone(pose, root, lower).tail) else {
            continue;
        };
        if below > 0.0 {
            solve(skeleton, pose, root, chain, ankle + Vec3::Y * below, root.rotation * limb.pole);
        }
    }
}

/// The pose during a state transition. Blends the finished poses, since a
/// crouch is only a crouch after `duck_under`. `crouch` is as [`ducked_pose`].
pub fn animator_pose(
    skeleton: &Skeleton,
    animator: &SkeletonAnimator,
    inputs: &PoseInputs,
    root: &Transform,
    clips: Option<&ClipLibrary>,
    crouch: Option<f32>,
) -> Pose {
    let mut pose = Pose::rest();
    animator_pose_into(skeleton, animator, inputs, root, clips, crouch, &mut pose);
    pose
}

/// [`animator_pose`] into `pose`, keeping its storage.
pub fn animator_pose_into(
    skeleton: &Skeleton,
    animator: &SkeletonAnimator,
    inputs: &PoseInputs,
    root: &Transform,
    clips: Option<&ClipLibrary>,
    crouch: Option<f32>,
    pose: &mut Pose,
) {
    ducked_pose_into(skeleton, animator.state(), inputs, root, clips, crouch, pose);
    if animator.blend() >= 1.0 || animator.previous() == animator.state() {
        return;
    }

    let mut leaving = ScratchPose::take();
    ducked_pose_into(skeleton, animator.previous(), inputs, root, clips, crouch, &mut leaving);
    leaving.blend_toward(pose, Interpolation::SmoothStep.ease(animator.blend()));
    std::mem::swap(pose, &mut *leaving);
}

/// How much of the way toward where the body is going its legs turn. The rest is a step at an
/// angle, which the gait already takes.
const LEG_TURN: f32 = 0.75;

/// How far a body's legs turn from its aim toward where it is going, radians, positive to its
/// right. Backing up turns them toward the way it backs from. Zero for a rig with no
/// [`Anatomy::twist`](super::anatomy::Anatomy::twist) to take the turn back up the body.
///
/// A function of the state and the measured travel, so every viewer agrees and the turn lags a
/// flick of the aim by the travel's own smoothing. Which way a strafe-and-back body faces is
/// the state's to decide, and a change is blended as any change of state is.
pub fn leg_turn(skeleton: &Skeleton, state: AnimationState, inputs: &PoseInputs) -> f32 {
    if skeleton.anatomy().twist.is_empty() || !state.uses_gait() {
        return 0.0;
    }
    let travel = state.travel(inputs);
    let ahead = if state.backs_up() { -travel } else { travel };
    ahead.x.atan2(ahead.y).clamp(-FRAC_PI_2, FRAC_PI_2) * LEG_TURN
}

/// `travel`, `x` right and `y` forwards, as seen from legs turned `turn` to the right.
pub fn travel_from_legs(travel: Vec2, turn: f32) -> Vec2 {
    let (sin, cos) = turn.sin_cos();
    Vec2::new(travel.x * cos - travel.y * sin, travel.x * sin + travel.y * cos)
}

/// Where a body's steps are measured: the state they are taken in, and the travel from the legs.
pub fn stepping(skeleton: &Skeleton, state: AnimationState, inputs: &PoseInputs) -> (AnimationState, Vec2) {
    let turn = leg_turn(skeleton, state, inputs);
    let stepped = match skeleton.anatomy().twist.is_empty() {
        true => state,
        false => state.with_turned_legs(),
    };
    (stepped, travel_from_legs(state.travel(inputs), turn))
}

/// `state` done `crouch` of the way from standing to crouched, 0 to 1. `None` takes the state as
/// it is, for a body with no duck of its own, whose state alone says whether it is crouched.
///
/// The legs turn toward where the body is going ([`leg_turn`]) and the body above them turns
/// back by [`Anatomy::twist`](super::anatomy::Anatomy::twist), so the head faces the aim.
pub fn ducked_pose(
    skeleton: &Skeleton,
    state: AnimationState,
    inputs: &PoseInputs,
    root: &Transform,
    clips: Option<&ClipLibrary>,
    crouch: Option<f32>,
) -> Pose {
    let mut pose = Pose::rest();
    ducked_pose_into(skeleton, state, inputs, root, clips, crouch, &mut pose);
    pose
}

/// [`ducked_pose`] into `pose`, keeping its storage.
pub fn ducked_pose_into(
    skeleton: &Skeleton,
    state: AnimationState,
    inputs: &PoseInputs,
    root: &Transform,
    clips: Option<&ClipLibrary>,
    crouch: Option<f32>,
    pose: &mut Pose,
) {
    let turn = leg_turn(skeleton, state, inputs);
    let (stepped, travel) = stepping(skeleton, state, inputs);
    if turn == 0.0 && stepped == state {
        return facing_pose(skeleton, state, inputs, root, clips, crouch, pose);
    }
    // Rightward is a negative turn about +Y.
    let legs = Quat::from_rotation_y(-turn);
    let legs_root = Transform { rotation: root.rotation * legs, ..*root };
    facing_pose(skeleton, stepped, &PoseInputs { travel, ..*inputs }, &legs_root, clips, crouch, pose);
    unturn_the_root(skeleton, pose, legs);
    twist_back(skeleton, pose, root, turn);
}

/// Restate a pose built under a root turned by `legs` as the same placement under the unturned
/// root: every bone stays where it was in the world.
fn unturn_the_root(skeleton: &Skeleton, pose: &mut Pose, legs: Quat) {
    let hip = skeleton.anatomy().hip;
    let Some(first) = skeleton.bones().iter().find(|bone| bone.parent.is_none()) else { return };
    // The root bone's head swings round the turn's axis too; the offset carries it there. Only
    // the first root's, since a pose has one offset.
    let offset = pose.root_offset * hip + first.head;
    pose.root_offset = (legs * offset - first.head) / hip;
    for (index, bone) in skeleton.bones().iter().enumerate().filter(|(_, bone)| bone.parent.is_none()) {
        let turned = bone.rest.inverse() * legs * bone.rest * skeleton.joint(pose, index);
        skeleton.set_joint(pose, index, turned);
    }
}

/// Turn each twist bone back about the root's vertical by its share of `turn`.
fn twist_back(skeleton: &Skeleton, pose: &mut Pose, root: &Transform, turn: f32) {
    let up = root.rotation * Vec3::Y;
    for &(index, share) in &skeleton.anatomy().twist {
        let posed = skeleton.posed_bone(pose, root, index).rotation;
        set_world_rotation_at(skeleton, pose, root, index, Quat::from_axis_angle(up, turn * share) * posed);
    }
}

/// [`ducked_pose`] with the legs facing the way the body does, into `pose`.
fn facing_pose(
    skeleton: &Skeleton,
    state: AnimationState,
    inputs: &PoseInputs,
    root: &Transform,
    clips: Option<&ClipLibrary>,
    crouch: Option<f32>,
    pose: &mut Pose,
) {
    let finish = |state, pose: &mut Pose| finish_pose_into(skeleton, state, inputs, root, clips, pose);
    let crouch = match crouch {
        None => return finish(state, pose),
        Some(crouch) if crouch <= 0.0 => return finish(state.upright(), pose),
        Some(crouch) if crouch >= 1.0 => return finish(state.ducked(), pose),
        Some(crouch) => crouch,
    };
    let (upright, ducked) = (state.upright(), state.ducked());
    let (mut standing, mut crouched) = (ScratchPose::take(), ScratchPose::take());
    finish(upright, &mut standing);
    finish(ducked, &mut crouched);
    pose.copy_from(&standing);
    pose.blend_toward(&crouched, crouch);
    // A squat, then a hunch: the hips go down with the duck and the body above them leans in
    // late, so the head drops rather than swinging forward on its way down.
    let lean = crouch * crouch;
    for index in 0..skeleton.bones().len() {
        if !matches!(skeleton.anatomy().region_of(index), Regions::LEGS | Regions::NONE) {
            let leaned = skeleton.joint(&standing, index).slerp(skeleton.joint(&crouched, index), lean);
            skeleton.set_joint(pose, index, leaned);
        }
    }
    // Blended knees do not follow blended hips down, and the feet sink through the floor.
    if upright.plants_feet() && ducked.plants_feet() {
        let feet = |state: AnimationState| state.foot_offsets(inputs, skeleton.anatomy());
        let offsets: PerFoot<FootOffset> = feet(upright)
            .iter()
            .zip(feet(ducked).iter())
            .map(|(from, to)| FootOffset {
                ahead: from.ahead.lerp(to.ahead, crouch),
                across: from.across.lerp(to.across, crouch),
                lift: from.lift.lerp(to.lift, crouch),
                pitch: from.pitch.lerp(to.pitch, crouch),
            })
            .collect();
        plant_by(skeleton, pose, root, &offsets, inputs.feet_free);
    }
}

/// A state's pose plus its corrections. Shared by drawing and hitboxes, which
/// must not disagree.
pub fn finish_pose(
    skeleton: &Skeleton,
    state: AnimationState,
    inputs: &PoseInputs,
    root: &Transform,
    clips: Option<&ClipLibrary>,
) -> Pose {
    let mut pose = Pose::rest();
    finish_pose_into(skeleton, state, inputs, root, clips, &mut pose);
    pose
}

/// [`finish_pose`] into `pose`, keeping its storage.
pub fn finish_pose_into(
    skeleton: &Skeleton,
    state: AnimationState,
    inputs: &PoseInputs,
    root: &Transform,
    clips: Option<&ClipLibrary>,
    pose: &mut Pose,
) {
    // A state without a clip falls back to its function; `None` is the
    // all-function baseline the comparison tests measure against.
    match clips.and_then(|library| skeleton.clip_rigs().iter().find_map(|rig| library.get_for(rig, state))) {
        Some(animation) => animation_pose_into(animation, state, inputs, skeleton, root, pose),
        None => fallback_pose(skeleton, state, inputs, pose),
    }
    correct_for_state(skeleton, pose, state, inputs, root);
}

/// A state with no clip: the humanoid's pose function, which names the humanoid's bones, for the
/// humanoid and a rig borrowing its clips, or rest for any other rig.
fn fallback_pose(skeleton: &Skeleton, state: AnimationState, inputs: &PoseInputs, pose: &mut Pose) {
    match skeleton.clip_rigs().plays_the_humanoids() {
        true => {
            *pose = state.pose(inputs);
            pose.lay_out_for(skeleton.layout());
        }
        false => pose.reset_to_rest(),
    }
}

/// The corrections a state calls for. Public so the animation editor previews
/// a clip as it is played rather than as authored.
pub fn correct_for_state(
    skeleton: &Skeleton,
    pose: &mut Pose,
    state: AnimationState,
    inputs: &PoseInputs,
    root: &Transform,
) {
    // Duck first; planting puts the knees back under the lowered hips.
    if state.ducks() {
        // In the air the box keeps its head and the legs need all of it to tuck into.
        let crown = if state.plants_feet() { skeleton.anatomy().crouched_crown } else { 1.0 };
        duck_under(skeleton, pose, root, CROUCH_HEIGHT * crown);
        if !state.plants_feet() {
            tuck_into_the_box(skeleton, pose, root);
        }
    }
    if state.plants_feet() {
        plant_by(skeleton, pose, root, &state.foot_offsets(inputs, skeleton.anatomy()), inputs.feet_free);
    }
}

/// [`plant_feet`], blended back toward the unplanted legs by `free`.
fn plant_by(skeleton: &Skeleton, pose: &mut Pose, root: &Transform, offsets: &[FootOffset], free: f32) {
    if free >= 1.0 {
        return;
    }
    let loose = (free > 0.0).then(|| {
        let mut loose = ScratchPose::take();
        loose.copy_from(pose);
        loose
    });
    plant_feet(skeleton, pose, root, offsets);
    let Some(loose) = loose else { return };
    let anatomy = skeleton.anatomy();
    for foot in &anatomy.feet {
        let Some(limb) = anatomy.limbs.get(foot.limb) else { continue };
        for index in limb.chain.bones().chain(limb.chain.tip).filter_map(|name| skeleton.index_of(name)) {
            let freed = skeleton.joint(pose, index).slerp(skeleton.joint(&loose, index), free);
            skeleton.set_joint(pose, index, freed);
        }
    }
}

/// A state's animation before corrections. A blend lerps the two variants
/// either side of the heading joint by joint, which is why neighboring
/// variants must drive the same joints. Public so the animation editor plays a
/// blend the same way.
pub fn animation_pose(
    animation: &StateAnimation,
    state: AnimationState,
    inputs: &PoseInputs,
    skeleton: &Skeleton,
    root: &Transform,
) -> Pose {
    let mut pose = Pose::rest();
    animation_pose_into(animation, state, inputs, skeleton, root, &mut pose);
    pose
}

fn animation_pose_into(
    animation: &StateAnimation,
    state: AnimationState,
    inputs: &PoseInputs,
    skeleton: &Skeleton,
    root: &Transform,
    pose: &mut Pose,
) {
    let Some((first, second)) = animation.at_heading(state.heading(inputs)) else {
        return fallback_pose(skeleton, state, inputs, pose);
    };
    let footfalls = state
        .stance(inputs)
        .and_then(|stance| super::gait::footfalls(inputs.stride, stance, skeleton.anatomy()));
    clip_pose(first, inputs, footfalls, skeleton, root, pose);
    if let Some((other, t)) = second {
        let mut other_pose = ScratchPose::take();
        clip_pose(other, inputs, footfalls, skeleton, root, &mut other_pose);
        pose.blend_toward(&other_pose, t);
    }
}

/// One clip on a body, into `pose`. A body clip has no weapon or eye frame; the ground is
/// flat at the root's height.
fn clip_pose(
    clip: &Clip,
    inputs: &PoseInputs,
    footfalls: Option<PerFoot<f32>>,
    skeleton: &Skeleton,
    root: &Transform,
    pose: &mut Pose,
) {
    pose.lay_out_for(skeleton.layout());
    pose.reset_to_rest();
    let floor = root.translation.y;
    let ground = move |_: Vec3| floor;
    let frames = Frames {
        body: *root,
        carry: *root,
        weapon: None,
        eye: None,
        ground: &ground,
        footfalls,
    };
    apply_masked_into(clip, clip.time_from(inputs), skeleton, pose, &frames, None, Regions::NONE, None);
}

/// A thigh, shin and metatarsus at rest, in the plane the leg bends in. The metatarsus keeps its
/// rest angle to the thigh, so the two act as one rigid bone, `upper + lower·e^(i·hock)`, and the
/// leg solves as two bones.
#[derive(Clone, Copy, Debug)]
pub struct DigitigradeLeg {
    thigh: usize,
    shin: usize,
    meta: usize,
    /// Thigh plus metatarsus, meters.
    first: f32,
    middle: f32,
    /// Turns about the hinge: the thigh's from `first`, the metatarsus's from the thigh.
    offset: f32,
    hock: f32,
    /// The ankle's distance from the hip, meters, within the knee's and hock's stops.
    pub near: f32,
    pub far: f32,
}

impl DigitigradeLeg {
    /// Errs unless each bone is the child of the one before and the knee and hock rest as turns
    /// about the thigh's `+X`, so the leg has one bend plane.
    pub fn of(bones: &[Bone], chain: &Chain) -> Result<Self, String> {
        let find = |name: &str| bones.iter().position(|bone| bone.name == name).ok_or_else(|| format!("no bone called {name}"));
        let thigh = find(chain.upper)?;
        let shin = find(chain.middle.first().ok_or("a digitigrade leg needs a shin")?)?;
        let meta = find(chain.lower)?;
        if bones[shin].parent != Some(thigh) || bones[meta].parent != Some(shin) {
            return Err(format!("{}, {} and {} are not each the child of the one before", chain.upper, bones[shin].name, chain.lower));
        }
        for joint in [shin, meta] {
            if (bones[joint].rest * Vec3::X).distance(Vec3::X) > 1e-3 {
                return Err(format!("{} does not rest in its parent's bend plane", bones[joint].name));
            }
        }
        let angle = |direction: Vec3| direction.z.atan2(direction.y);
        let knee = angle(bones[shin].rest * Vec3::Y);
        let hock = angle(bones[shin].rest * bones[meta].rest * Vec3::Y);
        let (upper, middle, lower) = (bones[thigh].length, bones[shin].length, bones[meta].length);
        let (along, across) = (upper + lower * hock.cos(), lower * hock.sin());
        let (first, offset) = (along.hypot(across), across.atan2(along));

        // The hock turns as far as the knee, the other way, so both stops limit the knee.
        let stops = |joint: usize| {
            let flex = bones[joint].constraint.flex;
            if bones[joint].constraint.abduct.is_held() { (flex.hard[0], flex.hard[1]) } else { (-PI, PI) }
        };
        let ((knee_min, knee_max), (hock_min, hock_max)) = (stops(shin), stops(meta));
        let (least, most) = (knee_min.max(-hock_max), knee_max.min(-hock_min));
        // Unsigned: the shin stays on its rest side, and a smaller angle puts the ankle further
        // from the hip.
        let side = (knee - offset).signum();
        let (a, b) = ((knee + least - offset) * side, (knee + most - offset) * side);
        let (open, folded) = (a.min(b).clamp(0.0, PI), a.max(b).clamp(0.0, PI));
        let span = |angle: f32| (first * first + middle * middle + 2.0 * first * middle * angle.cos()).max(0.0).sqrt();
        Ok(DigitigradeLeg { thigh, shin, meta, first, middle, offset, hock, near: span(folded), far: span(open) })
    }
}

/// Exact, so every machine poses it the same. Out of reach straightens the [`DigitigradeLeg`],
/// not the real chain.
fn digitigrade(skeleton: &Skeleton, pose: &mut Pose, root: &Transform, chain: &Chain, target: Vec3, pole: Vec3) -> Reach {
    let bones = skeleton.bones();
    let Ok(leg) = DigitigradeLeg::of(bones, chain) else { return Reach::Impossible };
    let hip = skeleton.posed_bone(pose, root, leg.thigh).head;
    let parent = parent_rotation(skeleton, pose, root, leg.thigh);
    let tip = held_tip(skeleton, pose, root, chain);
    let Some(bent) = bend(hip, target, pole, leg.first, leg.middle, leg.near, leg.far) else {
        return Reach::Impossible;
    };

    let thigh_direction = Quat::from_axis_angle(bent.axis, -leg.offset) * bent.upper;
    let meta_direction = Quat::from_axis_angle(bent.axis, leg.hock) * thigh_direction;
    let thigh_rotation = aim(thigh_direction, bent.axis);
    let shin_rotation = aim(bent.lower, bent.axis);
    let meta_rotation = aim(meta_direction, bent.axis);
    skeleton.set_joint(pose, leg.thigh, (parent * bones[leg.thigh].rest).inverse() * thigh_rotation);
    skeleton.set_joint(pose, leg.shin, (thigh_rotation * bones[leg.shin].rest).inverse() * shin_rotation);
    skeleton.set_joint(pose, leg.meta, (shin_rotation * bones[leg.meta].rest).inverse() * meta_rotation);
    keep_tip(skeleton, pose, tip, meta_rotation);
    bent.reach
}

/// Rounds of [`fabrik`]: positions, then rotations through each joint's limit, then positions
/// again from where the limits left the joints. Fixed, so a hitbox rebuilt on the tick is the
/// same on every machine.
const FABRIK_ROUNDS: usize = 4;
/// Back-and-forth passes over the positions in each round.
const FABRIK_PASSES: usize = 8;
/// How close the tip must come to count as reached, meters.
const FABRIK_REACHED: f32 = 1e-3;

/// A chain of three or more bones onto `target`, bending toward `pole` (world space). FABRIK:
/// joint positions are pulled to the target and back to the root, then each bone is turned to
/// its new direction as far as its [`JointConstraint`](super::joints::JointConstraint) allows.
fn fabrik(skeleton: &Skeleton, pose: &mut Pose, root: &Transform, chain: &Chain, target: Vec3, pole: Vec3) -> Reach {
    let bones = skeleton.bones();
    let Some(indices) = chain.bones().map(|name| skeleton.index_of(name)).collect::<Option<Vec<_>>>() else {
        return Reach::Impossible;
    };
    let tip = held_tip(skeleton, pose, root, chain);
    let lengths: Vec<f32> = indices.iter().map(|index| bones[*index].length).collect();
    let pole = pole.normalize_or_zero();

    let joints = |pose: &Pose| -> Vec<Vec3> {
        let mut points: Vec<Vec3> = indices.iter().map(|index| skeleton.posed_bone(pose, root, *index).head).collect();
        if let Some(last) = indices.last() {
            points.push(skeleton.posed_bone(pose, root, *last).tail);
        }
        points
    };
    let base = joints(pose)[0];
    if (target - base).length() < 1e-5 {
        return Reach::Impossible;
    }
    // One roll reference, square to the bend plane: per bone, `bone × pole` vanishes along the
    // pole. Kept on the side of the first bone's rest hinge, since `(target - base) × pole`
    // reverses as the target crosses the pole.
    let rest_hinge = parent_rotation(skeleton, pose, root, indices[0]) * bones[indices[0]].rest * Vec3::X;
    let hinge = match (target - base).cross(pole).try_normalize() {
        Some(hinge) if hinge.dot(rest_hinge) < 0.0 => -hinge,
        Some(hinge) => hinge,
        None => rest_hinge,
    };

    // From the natural posture first, as the bend the rig rests in; from the arc bowed toward the
    // pole when that falls short, since a natural bend the other way folds against the limits
    // short of some targets in reach (the raptor's raised tail lifted high).
    let start: Vec<Quat> = indices.iter().map(|index| skeleton.joint(pose, *index)).collect();
    let run = |pose: &mut Pose, seed: &[Vec3]| -> f32 {
        for round in 0..FABRIK_ROUNDS {
            let mut points = if round == 0 { seed.to_vec() } else { joints(pose) };
            for _ in 0..FABRIK_PASSES {
                let last = points.len() - 1;
                points[last] = target;
                for at in (0..last).rev() {
                    let toward = (points[at] - points[at + 1]).normalize_or(Vec3::Y);
                    points[at] = points[at + 1] + toward * lengths[at];
                }
                points[0] = base;
                for at in 0..last {
                    let toward = (points[at + 1] - points[at]).normalize_or(Vec3::Y);
                    points[at + 1] = points[at] + toward * lengths[at];
                }
            }

            // Root first, each from where the bones before it actually ended up.
            for (at, index) in indices.iter().enumerate() {
                let bone = &bones[*index];
                let head = skeleton.posed_bone(pose, root, *index).head;
                let parent = match bone.parent {
                    Some(parent) => skeleton.posed_bone(pose, root, parent).rotation,
                    None => root.rotation,
                };
                let frame = parent * bone.rest;
                let wanted = (points[at + 1] - head).normalize_or(frame * Vec3::Y);
                let allowed = frame * bone.constraint.nearest(frame.inverse() * wanted);
                let rotation = aim(allowed, hinge);
                skeleton.set_joint(pose, *index, frame.inverse() * rotation);
            }
        }
        joints(pose).last().copied().unwrap_or(base).distance(target)
    };
    let off = match natural_seed(skeleton, pose, root, &indices, &lengths, base, target) {
        Some(seed) => run(pose, &seed),
        None => f32::INFINITY,
    };
    if off > FABRIK_REACHED {
        let mut bowed = pose.clone();
        for (index, rotation) in indices.iter().zip(&start) {
            skeleton.set_joint(&mut bowed, *index, *rotation);
        }
        if run(&mut bowed, &bowed_seed(&lengths, base, target, pole)) < off {
            *pose = bowed;
        }
    }

    if let Some((index, was)) = tip {
        let lower = skeleton.posed_bone(pose, root, *indices.last().unwrap_or(&index)).rotation;
        skeleton.set_joint(pose, index, (lower * bones[index].rest).inverse() * was);
    }
    let reached = joints(pose).last().copied().unwrap_or(base);
    match reached.distance(target) <= FABRIK_REACHED {
        true => Reach::Reached,
        false => Reach::Short,
    }
}

/// The chain in its natural posture (each bone at its joint's center, under the chain root's
/// parent), swung whole about `base` so its tip points at `target`, which leaves the passes only
/// the distance to correct.
fn natural_seed(skeleton: &Skeleton, pose: &Pose, root: &Transform, indices: &[usize], lengths: &[f32], base: Vec3, target: Vec3) -> Option<Vec<Vec3>> {
    let bones = skeleton.bones();
    let mut frame = parent_rotation(skeleton, pose, root, indices[0]);
    let mut points = vec![base];
    for (at, index) in indices.iter().enumerate() {
        frame = frame * bones[*index].rest * bones[*index].constraint.center_rotation();
        points.push(points[at] + frame * Vec3::Y * lengths[at]);
    }
    let tip = *points.last()?;
    let swing = Quat::from_rotation_arc((tip - base).try_normalize()?, (target - base).try_normalize()?);
    for point in points.iter_mut().skip(1) {
        *point = base + swing * (*point - base);
    }
    Some(points)
}

/// An arc from `base` to `target` bowed toward `pole`, so the chain settles bending that way.
fn bowed_seed(lengths: &[f32], base: Vec3, target: Vec3, pole: Vec3) -> Vec<Vec3> {
    let across = target - base;
    let bow = (pole - across * pole.dot(across) / across.length_squared()).normalize_or_zero();
    let total = lengths.iter().sum::<f32>();
    let rise = (total * total - across.length_squared()).max(0.0).sqrt() * 0.5;
    let mut along = 0.0;
    let mut points = vec![base];
    for length in &lengths[..lengths.len() - 1] {
        along += length / total;
        points.push(base + across * along + bow * rise * (PI * along).sin());
    }
    points.push(target);
    points
}

/// Points local `+Y` along `along` with local `+X` along `hinge`. The roll
/// reference must stay square to the bone; a joint's hinge does, while a
/// near-parallel reference flips the frame half a turn.
fn aim(along: Vec3, hinge: Vec3) -> Quat {
    let y = along.normalize_or_zero();
    if y == Vec3::ZERO {
        return Quat::IDENTITY;
    }

    let flattened = hinge - y * hinge.dot(y);
    let x = if flattened.length_squared() < 1e-8 {
        y.any_orthonormal_vector()
    } else {
        flattened.normalize()
    };

    Quat::from_mat3(&Mat3::from_cols(x, y, x.cross(y)))
}

/// Where the left foot bears on the floor: the ankle, or the toes once the heel has risen. Of
/// another kind than `was`, it did not slide.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Contact {
    on_toes: bool,
    at: Vec3,
}

#[cfg(test)]
impl Contact {
    pub(crate) fn slid_from(&self, was: Contact) -> f32 {
        if self.on_toes != was.on_toes {
            return 0.0;
        }
        self.at.distance(was.at)
    }
}

#[cfg(test)]
pub(crate) fn left_foot_contact(skeleton: &Skeleton, pose: &Pose, root: &Transform) -> Contact {
    let posed = |pose: &Pose, name: &str| skeleton.posed_bone(pose, root, skeleton.index_of(name).unwrap());
    let foot = posed(pose, bone::FOOT_L);
    let rest = posed(&Pose::rest(), bone::FOOT_L);
    let toes_down = (foot.tail - foot.head).normalize().y < (rest.tail - rest.head).normalize().y - 1e-4;
    match toes_down {
        true => Contact { on_toes: true, at: foot.tail },
        false => Contact { on_toes: false, at: foot.head },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::skeleton::rig::humanoid;

    /// Breaks if a duck blends knees without replanting them, so the feet sink through the floor
    /// halfway down, or the body leans in as early as the hips drop and the head swings forward.
    #[test]
    fn a_duck_squats_with_the_feet_on_the_floor_and_hunches_late() {
        use super::super::rig::bone;
        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let root = Transform::IDENTITY;
        let inputs = PoseInputs::default();
        let at = |crouch: f32, name: &str| {
            let pose = ducked_pose(&skeleton, AnimationState::Idle, &inputs, &root, None, Some(crouch));
            skeleton.posed_bones(&pose, &root)[skeleton.index_of(name).unwrap()]
        };
        let ankle = at(0.0, bone::FOOT_L).head.y;
        for step in 1..10 {
            let crouch = step as f32 / 10.0;
            let sunk = ankle - at(crouch, bone::FOOT_L).head.y;
            assert!(sunk.abs() < 0.01, "{crouch} of the way down the ankle is {sunk} m off the floor");
        }
        let (head, halfway, down) = (at(0.0, bone::HEAD).tail, at(0.5, bone::HEAD).tail, at(1.0, bone::HEAD).tail);
        let forward = |head: Vec3| -head.z;
        assert!(forward(halfway) < forward(down) * 0.35, "halfway down the head is {} of the way forward", forward(halfway) / forward(down));
        assert!(halfway.y < head.y - (head.y - down.y) * 0.35, "halfway down the head has hardly dropped");
    }

    fn tip_of(skeleton: &Skeleton, pose: &Pose, root: &Transform, name: &str) -> Vec3 {
        skeleton
            .posed_bones(pose, root)
            .into_iter()
            .find(|posed| posed.name == name)
            .expect("no such bone")
            .tail
    }

    #[test]
    fn the_end_of_a_chain_lands_on_its_target() {
        for proportions in [crate::common::skeleton::rig::Build::default(), crate::common::skeleton::rig::Build::stocky(), crate::common::skeleton::rig::Build::lanky()] {
            let skeleton = humanoid(proportions.clone());
            let root = Transform::from_xyz(1.0, 0.0, -2.0);
            let standing = tip_of(&skeleton, &Pose::rest(), &root, bone::SHIN_L);

            for target in [
                standing + Vec3::new(0.0, 0.1, -0.3),
                standing + Vec3::new(-0.15, 0.25, 0.2),
                standing + Vec3::new(0.05, 0.4, 0.0),
                standing,
            ] {
                let mut pose = Pose::rest();
                let reach = solve(&skeleton, &mut pose, &root, &LEFT_LEG, target, root.rotation * Vec3::NEG_Z);

                assert_eq!(reach, Reach::Reached);
                let landed = tip_of(&skeleton, &pose, &root, bone::SHIN_L);
                assert!(
                    (landed - target).length() < 1e-4,
                    "asked for {target}, got {landed} on {proportions:?}"
                );
            }
        }
    }

    #[test]
    fn an_arm_reaches_too() {
        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let root = Transform::IDENTITY;
        let target = Vec3::new(0.35, 1.4, -0.45);

        let mut pose = Pose::rest();
        let reach = solve(&skeleton, &mut pose, &root, &RIGHT_ARM, target, Vec3::NEG_Z);

        assert_eq!(reach, Reach::Reached);
        assert!((tip_of(&skeleton, &pose, &root, bone::FOREARM_R) - target).length() < 1e-4);
    }

    #[test]
    fn an_unreachable_target_is_reported_rather_than_stretched_to() {
        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let root = Transform::IDENTITY;
        let hip = skeleton
            .posed_bones(&Pose::rest(), &root)
            .into_iter()
            .find(|posed| posed.name == bone::THIGH_L)
            .unwrap()
            .head;
        let target = hip + Vec3::new(0.0, 0.0, -5.0);

        let mut pose = Pose::rest();
        assert_eq!(
            solve(&skeleton, &mut pose, &root, &LEFT_LEG, target, Vec3::NEG_Z),
            Reach::Short
        );

        let landed = tip_of(&skeleton, &pose, &root, bone::SHIN_L);
        let leg = (landed - hip).length();
        assert!(leg.is_finite(), "the solve produced {landed}");
        assert!((landed - hip).normalize().dot(Vec3::NEG_Z) > 0.99, "the leg is not pointing at the target");
        let bones = skeleton.bones();
        let bone_length: f32 = [bone::THIGH_L, bone::SHIN_L]
            .iter()
            .map(|name| bones[skeleton.index_of(name).unwrap()].length)
            .sum();
        assert!((leg - bone_length).abs() < 1e-3, "the leg is {leg} long, not {bone_length}");
    }

    #[test]
    fn the_joint_bends_towards_the_pole() {
        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let root = Transform::IDENTITY;
        let target = tip_of(&skeleton, &Pose::rest(), &root, bone::SHIN_L) + Vec3::Y * 0.3;

        let knee = |pole: Vec3| {
            let mut pose = Pose::rest();
            solve(&skeleton, &mut pose, &root, &LEFT_LEG, target, pole);
            skeleton
                .posed_bones(&pose, &root)
                .into_iter()
                .find(|posed| posed.name == bone::SHIN_L)
                .unwrap()
                .head
        };

        assert!(knee(Vec3::NEG_Z).z < knee(Vec3::Z).z, "the pole did not choose the side");
    }

    #[test]
    fn the_foot_keeps_its_orientation() {
        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let root = Transform::IDENTITY;
        let facing = |pose: &Pose| {
            let posed = skeleton
                .posed_bones(pose, &root)
                .into_iter()
                .find(|posed| posed.name == bone::FOOT_L)
                .unwrap();
            posed.tail - posed.head
        };

        let mut pose = Pose::rest();
        let before = facing(&pose);
        let target = tip_of(&skeleton, &Pose::rest(), &root, bone::SHIN_L) + Vec3::Y * 0.25;
        solve(&skeleton, &mut pose, &root, &LEFT_LEG, target, Vec3::NEG_Z);

        assert!(
            (facing(&pose) - before).length() < 1e-4,
            "the foot turned from {before} to {}",
            facing(&pose)
        );
    }

    #[test]
    fn planting_holds_the_feet_while_the_hips_drop() {
        for proportions in [crate::common::skeleton::rig::Build::default(), crate::common::skeleton::rig::Build::stocky(), crate::common::skeleton::rig::Build::lanky()] {
            let skeleton = humanoid(proportions.clone());
            let root = Transform::from_xyz(-3.0, 1.0, 4.0)
                .with_rotation(Quat::from_rotation_y(0.9));
            let standing: Vec<Vec3> = [bone::FOOT_L, bone::FOOT_R]
                .iter()
                .map(|name| tip_of(&skeleton, &Pose::rest(), &root, name))
                .collect();

            for drop in [0.0, 0.01, 0.05, 0.12] {
                let mut pose = Pose::rest();
                pose.root_offset = Vec3::NEG_Y * drop;
                plant_feet(&skeleton, &mut pose, &root, &[FootOffset::default(); 2]);

                for (name, was) in [bone::FOOT_L, bone::FOOT_R].iter().zip(&standing) {
                    let now = tip_of(&skeleton, &pose, &root, name);
                    assert!(
                        (now - *was).length() < 1e-4,
                        "{name} moved {:.5} m when the hips dropped {drop} on {proportions:?}",
                        (now - *was).length()
                    );
                }
            }
        }
    }

    /// A roll reference that can go parallel to a bone flips it half a turn
    /// between samples; this samples the states that bring limbs nearest that.
    #[test]
    fn a_solved_limb_never_lurches() {
        use crate::common::class::Class;
        use crate::common::skeleton::rig::humanoid;

        let corner = Vec2::new(1.0, 1.0).normalize();
        for proportions in [crate::common::skeleton::rig::Build::default(), crate::common::class::ClassBuilds::shipped().of(Class::Heavy)] {
            let skeleton = humanoid(proportions.clone());
            let root = Transform::IDENTITY;

            for (state, speed, travel) in [
                (AnimationState::CrouchWalk, 4.5, Vec2::Y),
                (AnimationState::CrouchWalkBackward, 4.5, Vec2::NEG_Y),
                (AnimationState::CrouchStrafeLeft, 4.5, Vec2::NEG_X),
                (AnimationState::RunForward, 2.0, Vec2::Y),
                (AnimationState::RunForward, 7.5, Vec2::Y),
                (AnimationState::RunForward, 4.5, corner),
                (AnimationState::StrafeRight, 4.5, Vec2::X),
            ] {
                let mut previous: Option<Pose> = None;
                for step in 0..400 {
                    let inputs = PoseInputs {
                        seconds: 0.0,
                        stride: step as f32 / 400.0,
                        speed,
                        travel,
                        ..Default::default()
                    };
                    let pose = finish_pose(&skeleton, state, &inputs, &root, None);

                    if let Some(before) = &previous {
                        for bone in skeleton.bones() {
                            let turned =
                                before.joint(bone.name).angle_between(pose.joint(bone.name));
                            assert!(
                                turned < 0.2,
                                "{} turns {turned:.2} rad in a four-hundredth of a {state:?} \
                                 cycle on {proportions:?}",
                                bone.name
                            );
                        }
                    }
                    previous = Some(pose);
                }
            }
        }
    }

    /// An airborne body with planted feet does the splits.
    #[test]
    fn only_states_that_ask_for_it_get_their_feet_planted() {
        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let root = Transform::IDENTITY;

        assert!(AnimationState::Idle.plants_feet());
        assert!(!AnimationState::Airborne.plants_feet());

        let inputs = PoseInputs { seconds: 1.0, ..default() };
        let finished = finish_pose(&skeleton, AnimationState::Airborne, &inputs, &root, None);
        let untouched = AnimationState::Airborne.pose(&inputs);
        assert_eq!(finished.joint(bone::THIGH_L), untouched.joint(bone::THIGH_L));
        assert_eq!(finished.joint(bone::SHIN_L), untouched.joint(bone::SHIN_L));

        let idling = finish_pose(&skeleton, AnimationState::Idle, &inputs, &root, None);
        assert_ne!(idling.joint(bone::THIGH_L), Quat::IDENTITY, "the idle was never corrected");
    }

    /// How far a bone has turned about the vertical from where it rests, radians, positive to
    /// the body's right.
    fn turn_of(skeleton: &Skeleton, pose: &Pose, root: &Transform, name: &str) -> f32 {
        let index = skeleton.index_of(name).unwrap();
        let rest = skeleton.posed_bone(&Pose::rest(), root, index).rotation;
        let ahead = skeleton.posed_bone(pose, root, index).rotation * rest.inverse() * Vec3::NEG_Z;
        ahead.x.atan2(-ahead.z)
    }

    /// The legs swing most of the way toward a strafe, the chest halfway back, and the head
    /// faces the aim; backing up diagonally turns the legs toward the way the body backs from.
    #[test]
    fn a_strafe_turns_the_legs_and_the_head_keeps_the_aim() {
        use super::super::rig::bone;
        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let root = Transform::IDENTITY;
        let tolerance = 6f32.to_radians();
        let back_left = Vec2::new(-1.0, -1.0).normalize();
        for (state, travel, legs) in [
            (AnimationState::StrafeRight, Vec2::X, FRAC_PI_2 * LEG_TURN),
            (AnimationState::StrafeLeft, Vec2::NEG_X, -FRAC_PI_2 * LEG_TURN),
            (AnimationState::CrouchStrafeRight, Vec2::X, FRAC_PI_2 * LEG_TURN),
            (AnimationState::RunBackward, back_left, FRAC_PI_4 * LEG_TURN),
            (AnimationState::RunForward, Vec2::Y, 0.0),
        ] {
            // The hips and chest swing about their turn as the body steps, so they are measured
            // over a stride; the head rides steady through it.
            const STEPS: usize = 16;
            let mut mean = [0.0; 2];
            for step in 0..STEPS {
                let inputs = PoseInputs { stride: step as f32 / STEPS as f32, speed: 6.0, travel, ..default() };
                assert!((leg_turn(&skeleton, state, &inputs) - legs).abs() < 1e-5, "{state:?}");
                let pose = ducked_pose(&skeleton, state, &inputs, &root, None, None);
                for (index, name) in [bone::PELVIS, bone::CHEST].into_iter().enumerate() {
                    mean[index] += turn_of(&skeleton, &pose, &root, name) / STEPS as f32;
                }
                let head = turn_of(&skeleton, &pose, &root, bone::HEAD);
                assert!(head.abs() < tolerance, "{state:?}: the head turned {:.1}° off the aim", head.to_degrees());
            }
            for (name, turned, wanted) in [(bone::PELVIS, mean[0], legs), (bone::CHEST, mean[1], legs * 0.5)] {
                assert!(
                    (turned - wanted).abs() < tolerance,
                    "{state:?}: {name} turned {:.1}°, not {:.1}°",
                    turned.to_degrees(),
                    wanted.to_degrees()
                );
            }
        }
    }

    /// A planted foot holds still in the world through a turned stride: the stride advances by
    /// the turned legs' own steps, as `advance_gaits` measures them.
    #[test]
    fn a_planted_foot_holds_through_a_turned_stride() {
        use super::super::gait::{feet_offsets, Gait};
        let builds = crate::common::class::ClassBuilds::shipped();
        for class in builds.humanoids() {
            let skeleton = builds.rig_for(class);
            let leg = leg_length(&skeleton);
            let dt = 1.0 / 64.0;
            for (state, travel) in [
                (AnimationState::StrafeRight, Vec2::X),
                (AnimationState::CrouchStrafeLeft, Vec2::NEG_X),
                (AnimationState::RunForward, Vec2::new(1.0, 1.0).normalize()),
                (AnimationState::RunBackward, Vec2::new(1.0, -1.0).normalize()),
            ] {
                let speed = if state.ducks() { 2.0 } else { 6.0 };
                let mut gait = Gait::default();
                let mut at = Vec2::ZERO;
                let mut was: Option<crate::common::skeleton::ik::Contact> = None;
                for tick in 0..200 {
                    let moved = travel * speed * leg * dt;
                    at += moved;
                    gait.advance_stepping(moved, leg, dt, |gait| {
                        let inputs = PoseInputs { speed: gait.speed(), travel: gait.travel(), ..default() };
                        let (stepped, travel) = stepping(&skeleton, state, &inputs);
                        (stepped.stride_shape(&inputs), travel)
                    });
                    // Past the speed's smoothing, so the stride is steady.
                    if tick < 64 {
                        continue;
                    }
                    let inputs = PoseInputs { stride: gait.phase(), speed: gait.speed(), travel: gait.travel(), ..default() };
                    let root = Transform::from_xyz(at.x, 0.0, -at.y);
                    let pose = ducked_pose(&skeleton, state, &inputs, &root, None, None);
                    let ankle = crate::common::skeleton::ik::left_foot_contact(&skeleton, &pose, &root);
                    let (stepped, legs_travel) = stepping(&skeleton, state, &inputs);
                    let shape = stepped.stride_shape(&inputs);
                    let planted = feet_offsets(gait.phase(), legs_travel, shape, skeleton.anatomy())[0].lift == 0.0;
                    if let (true, Some(was)) = (planted, was) {
                        assert!(
                            ankle.slid_from(was) < 2e-3,
                            "{state:?} on {class:?}: the planted foot slid {:.4} m",
                            ankle.slid_from(was)
                        );
                    }
                    was = planted.then_some(ankle);
                }
            }
        }
    }

    /// Ducked in the air the box keeps its head and loses its lower half, so the pedaling legs
    /// must stay above its bottom as well as under its top, on every class, through the pedal.
    #[test]
    fn a_body_ducked_in_the_air_fits_its_short_box() {
        use crate::common::class::{Class, ClassBuilds};
        use crate::common::skeleton::state::AIRBORNE_PERIOD;
        let builds = ClassBuilds::shipped();
        let root = Transform::IDENTITY;
        for class in Class::known().into_iter() {
            let skeleton = builds.rig_for(class);
            for step in 0..16 {
                let seconds = AIRBORNE_PERIOD * step as f32 / 16.0;
                let inputs = PoseInputs { seconds, ..default() };
                let pose = finish_pose(&skeleton, AnimationState::CrouchAirborne, &inputs, &root, None);
                let (mut low, mut high) = (f32::MAX, f32::MIN);
                skeleton.each_posed_bone(&pose, &root, |posed| {
                    low = low.min(posed.head.y.min(posed.tail.y));
                    high = high.max(posed.head.y.max(posed.tail.y));
                });
                assert!(low >= TUCK_CLEARANCE - 1e-3, "{class:?} at {seconds:.2} s hangs to {low:.3} m, below its box");
                assert!(high <= CROUCH_HEIGHT + 1e-3, "{class:?} at {seconds:.2} s reaches {high:.3} m, above its box");
            }
        }
    }
}
