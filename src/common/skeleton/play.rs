//! Turning a [`Clip`] into motion.
//!
//! - [`sample_at`] is pure and stateless (no cursor), so a backwards scrub, a
//!   body in a match and a rollback replay all make the same call.
//! - [`apply`] turns a sample into a pose. It is handed the clip's spaces in
//!   [`Frames`] rather than looking them up, so a clip samples in a unit test
//!   with no `World`.
//!
//! Every sample returns an `Option`, and `None` (or [`Axis::Free`] on one axis)
//! leaves the layer beneath alone, as absence does in a [`Pose`].

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::anatomy::PerFoot;
use super::clip::{Axis, Channel, Clip, Combine, Controller, Key, Lane, Space, Unit};
use super::ik::{self, Chain, Reach};
use super::interpolation::Interpolation;
use super::rig::{Pose, Skeleton};
use crate::common::rotation::quat_from_euler;

/// The value a keyed channel holds at `time`, or `None` with no keys. `time`
/// must already be through [`Clip::wrap`].
///
/// Outside the keys a one-shot holds its end values, so a finished reload does
/// not snap back to the hold. A loop blends last to first across the seam,
/// over `(length - last.at) + first.at`. The outgoing key's curve governs each
/// segment, the seam's included.
///
/// A [`Interpolation::Spline`] segment is handed to `spline` with the keys either side, round
/// the seam on a loop: `[before, from, to, after]`, the gaps between them, and how far along.
#[allow(clippy::too_many_arguments)]
pub fn sample_at<K, T: Copy>(
    keys: &[K],
    time: f32,
    length: f32,
    looping: bool,
    at: impl Fn(&K) -> f32,
    value: impl Fn(&K) -> T,
    ease: impl Fn(&K) -> Interpolation,
    blend: impl Fn(T, T, Interpolation, f32) -> T,
    spline: impl Fn([T; 4], [f32; 3], f32) -> T,
) -> Option<T> {
    let first = keys.first()?;
    let last = keys.last()?;
    let count = keys.len();

    if count == 1 {
        return Some(value(first));
    }

    // The wrap-around segment's length; only meaningful while looping.
    let seam = (length - at(last)) + at(first);

    // Segment `from` to `from + 1`, the seam's when `from` is the last key.
    let segment = |from: usize, along: f32| -> T {
        let to = (from + 1) % count;
        let (start, end) = (&keys[from], &keys[to]);
        if ease(start) != Interpolation::Spline {
            return blend(value(start), value(end), ease(start), along);
        }
        let span = if to == 0 { seam } else { at(end) - at(start) };
        let (before, before_gap) = match from {
            0 if !looping => (value(start), 0.0),
            0 => (value(last), seam),
            _ => (value(&keys[from - 1]), at(start) - at(&keys[from - 1])),
        };
        let (after, after_gap) = match to + 1 {
            index if index < count => (value(&keys[index]), at(&keys[index]) - at(end)),
            _ if !looping => (value(end), 0.0),
            _ => (value(first), seam),
        };
        spline([before, value(start), value(end), after], [before_gap, span, after_gap], along)
    };

    if time <= at(first) {
        if !looping {
            return Some(value(first));
        }
        // The tail of the seam, past `length` and back round to zero.
        if seam <= 0.0 {
            return Some(value(first));
        }
        let along = (time + length - at(last)) / seam;
        return Some(segment(count - 1, along));
    }

    if time >= at(last) {
        if !looping || seam <= 0.0 {
            return Some(value(last));
        }
        let along = (time - at(last)) / seam;
        return Some(segment(count - 1, along));
    }

    // Linear scan: a track has tens of keys.
    for (index, pair) in keys.windows(2).enumerate() {
        let (from, to) = (&pair[0], &pair[1]);
        if time < at(from) || time > at(to) {
            continue;
        }
        let span = at(to) - at(from);
        // Two keys at one time is a legal snap; do not divide by zero.
        let along = if span > 0.0 { (time - at(from)) / span } else { 0.0 };
        return Some(segment(index, along));
    }

    Some(value(last))
}

/// Sample a track, each axis eased independently, so a key like
/// `[0.2, "ground", "free"]` mixes kinds.
pub fn sample_key(keys: &[Key], time: f32, length: f32, looping: bool) -> Option<[Axis; 3]> {
    sample_at(
        keys,
        time,
        length,
        looping,
        |key| key.at,
        |key| key.to,
        |key| key.ease,
        |from, to, ease, along| {
            let mut blended = [Axis::Free; 3];
            for axis in 0..3 {
                blended[axis] = match (from[axis], to[axis]) {
                    (Axis::Value(a), Axis::Value(b)) => Axis::Value(ease.f32(a, b, along)),
                    // Stays relative to the floor throughout a lift.
                    (Axis::Ground { clearance: a }, Axis::Ground { clearance: b }) => {
                        Axis::Ground { clearance: ease.f32(a, b, along) }
                    }
                    // A change of kind has no halfway; switch on arrival.
                    (a, b) => {
                        if ease.ease(along) >= 1.0 {
                            b
                        } else {
                            a
                        }
                    }
                };
            }
            blended
        },
        |[before, from, to, after], [before_gap, span, after_gap], along| {
            let number = |axis: Axis| match axis {
                Axis::Value(value) | Axis::Ground { clearance: value } => Some(value),
                Axis::Free => None,
            };
            let same = |a: Axis, b: Axis| std::mem::discriminant(&a) == std::mem::discriminant(&b);
            let mut blended = [Axis::Free; 3];
            for axis in 0..3 {
                let (a, b) = (from[axis], to[axis]);
                let (Some(start), Some(end), true) = (number(a), number(b), same(a, b)) else {
                    // A change of kind has no halfway; switch on arrival.
                    blended[axis] = if along >= 1.0 { b } else { a };
                    continue;
                };
                // A neighbor of another kind is no guide to the slope; the end stands in for it.
                let (previous, before_gap) = match same(before[axis], a) {
                    true => (number(before[axis]).unwrap_or(start), before_gap),
                    false => (start, 0.0),
                };
                let (next, after_gap) = match same(after[axis], a) {
                    true => (number(after[axis]).unwrap_or(end), after_gap),
                    false => (end, 0.0),
                };
                let value = super::interpolation::through([previous, start, end, next], [before_gap, span, after_gap], along);
                blended[axis] = match a {
                    Axis::Ground { .. } => Axis::Ground { clearance: value },
                    _ => Axis::Value(value),
                };
            }
            blended
        },
    )
}

/// A rotation track's turn at `time`. Each key is made a turn by `turn`, and the turns are joined
/// along the shortest arc between them, so keyed angles that wrap past ±π, or a gimbal-locked pair
/// written two ways, turn the short way rather than spinning each angle round on its own. A
/// spline segment runs through the turns either side, measured from the key it leaves.
pub fn sample_turn(
    keys: &[Key],
    time: f32,
    length: f32,
    looping: bool,
    turn: impl Fn(&Key) -> Option<Quat>,
) -> Option<Quat> {
    let blend = |from: Option<Quat>, to: Option<Quat>, ease: Interpolation, along: f32| match (from, to) {
        (Some(from), Some(to)) => Some(from.slerp(to, ease.ease(along))),
        (from, to) => if ease.ease(along) >= 1.0 { to } else { from },
    };
    sample_at(
        keys,
        time,
        length,
        looping,
        |key| key.at,
        turn,
        |key| key.ease,
        blend,
        |[before, from, to, after], [before_gap, span, after_gap], along| {
            let (Some(start), Some(end)) = (from, to) else {
                return blend(from, to, Interpolation::Linear, along);
            };
            // Each neighbor as a rotation vector from `start`, the short way round.
            let from_start = |turn: Quat| {
                let relative = start.inverse() * turn;
                let relative = if relative.w < 0.0 { -relative } else { relative };
                relative.to_scaled_axis()
            };
            let ahead = from_start(end);
            // A neighbor that cannot be turned is no guide to the slope; the end stands in for it.
            let (previous, before_gap) = before.map_or((Vec3::ZERO, 0.0), |turn| (from_start(turn), before_gap));
            let (next, after_gap) = after.map_or((ahead, 0.0), |turn| (from_start(turn), after_gap));
            let gaps = [before_gap, span, after_gap];
            let mut vector = Vec3::ZERO;
            for axis in 0..3 {
                vector[axis] = super::interpolation::through([previous[axis], 0.0, ahead[axis], next[axis]], gaps, along);
            }
            Some((start * Quat::from_scaled_axis(vector)).normalize())
        },
    )
    .flatten()
}

/// Euler angles for a `Replace` key, with `Free` axes read back from
/// `beneath`. Decomposition is in [`EULER_ORDER`]; near gimbal lock it is not
/// unique, so a key that needs certainty should set all three.
///
/// [`EULER_ORDER`]: crate::common::rotation::EULER_ORDER
pub(crate) fn angles_for(to: [Axis; 3], beneath: Quat) -> Vec3 {
    // A baked clip keys all three, and then nothing is read back from beneath.
    if let [Axis::Value(x), Axis::Value(y), Axis::Value(z)] = to {
        return Vec3::new(x, y, z);
    }
    let already = crate::common::rotation::euler_from_quat(beneath);
    let mut wanted = already;
    for axis in 0..3 {
        wanted[axis] = match to[axis] {
            Axis::Free => already[axis],
            Axis::Value(at) => at,
            // No floor under an angle; `Clip::problems` says so.
            Axis::Ground { .. } => already[axis],
        };
    }
    wanted
}

/// Euler angles for a `Compose` key. `Free` is zero here: reading the angle
/// beneath and multiplying it on would double it.
pub(crate) fn angles_onto(to: [Axis; 3]) -> Vec3 {
    let mut wanted = Vec3::ZERO;
    for axis in 0..3 {
        if let Axis::Value(at) = to[axis] {
            wanted[axis] = at;
        }
    }
    wanted
}

/// Insert a key at `at` holding the value the track already has there, so
/// keying never moves the pose at `at` (a spline either side bends a little to keep its speed
/// through the new key); an empty track gets three free axes, eased by spline. Returns the new
/// key's index, or that of the key already at `at`.
pub fn key_the_channel(channel: &mut Channel, at: f32, length: f32, looping: bool) -> usize {
    key_the_lane(channel, super::clip::Lane::Place, at, length, looping).unwrap_or(0)
}

/// [`key_the_channel`] on one lane; `None` for a lane the channel does not have.
pub fn key_the_lane(channel: &mut Channel, lane: super::clip::Lane, at: f32, length: f32, looping: bool) -> Option<usize> {
    let at = at.clamp(0.0, length);
    let keys = channel.lane_mut(lane)?;
    // A track holds one key at a time; keying where one stands picks that one.
    if let Some(had) = keys.iter().position(|key| (key.at - at).abs() < super::clip::SAME_TIME) {
        return Some(had);
    }

    let to = sample_key(keys, at, length, looping).unwrap_or([Axis::Free; 3]);
    let ease = keys.last().map_or(Interpolation::Spline, |key| key.ease);
    keys.push(Key { at, to, ease, space: None });
    keys.sort_by(|a, b| a.at.total_cmp(&b.at));
    keys.iter().position(|key| key.at == at)
}

/// How many meters one of `unit` is on this body.
pub fn meters_per(unit: Unit, skeleton: &Skeleton) -> f32 {
    let anatomy = skeleton.anatomy();
    match unit {
        Unit::Meters => 1.0,
        Unit::LegLengths => anatomy.leg,
        Unit::ArmLengths => anatomy.arm,
        Unit::HipHeights => anatomy.hip,
    }
}

/// What the spaces a clip names are, this frame, for this body. Filled by the
/// caller, since `prop::hold` and `game::collision` sit above this module.
pub struct Frames<'a> {
    /// The `root` [`ik::solve`] takes: feet on the floor, facing forward.
    pub body: Transform,
    /// The point between the shoulders, turned by the aim.
    pub carry: Transform,
    /// `None` for an empty hand; tracks in this space are then skipped.
    pub weapon: Option<Transform>,
    /// Eye position and look direction, for a viewmodel clip.
    pub eye: Option<Transform>,
    /// Floor height under a point. A closure so tests and the prop editor can
    /// answer with a plane and the game with a ray.
    pub ground: &'a dyn Fn(Vec3) -> f32,
    /// Each foot's phase in its own cycle, in the rig's `feet` order; see
    /// [`Timing`](super::clip::Timing). `None` spaces the feet half a stride apart.
    pub footfalls: Option<PerFoot<f32>>,
}

impl Frames<'_> {
    /// Nothing in hand, no eye, no gait.
    pub fn standing(body: Transform, carry: Transform, ground: &dyn Fn(Vec3) -> f32) -> Frames<'_> {
        Frames {
            body,
            carry,
            weapon: None,
            eye: None,
            ground,
            footfalls: None,
        }
    }

    fn of(&self, space: Space) -> Option<Transform> {
        match space {
            Space::Body => Some(self.body),
            Space::Carry => Some(self.carry),
            Space::Shoulders => Some(Transform::from_translation(self.carry.translation)
                .with_rotation(self.body.rotation)),
            Space::Weapon => self.weapon,
            Space::Eye => self.eye,
            // `grip_offsets`' to read; the grip solves onto it.
            Space::Grip => None,
            Space::Bone(_) => None,
        }
    }

    /// [`Frames::of`], and a bone's frame read off `pose` as it stands at this point in the stack.
    fn of_on(&self, space: Space, skeleton: &Skeleton, pose: &Pose) -> Option<Transform> {
        let Space::Bone(bone) = space else { return self.of(space) };
        let posed = skeleton.posed_bone(pose, &self.body, skeleton.index_of(bone.0)?);
        Some(Transform::from_translation(posed.tail).with_rotation(posed.rotation))
    }
}

/// Which part of the ranking a clip plays at. Later variants outrank earlier
/// ones wherever both claim a region; see `documentation/animation-layers.md`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Layer {
    /// A body clip: what the animator plays, or the editor previews.
    #[default]
    Locomotion,
    /// A weapon's own clips. The hold sits here too, as the arms' default.
    Weapon,
    Humiliation,
    /// Above humiliation, as in TF2: a humiliated body may still taunt.
    Taunt,
    /// Claims nothing, so its tracks compose onto whatever won; last so it is
    /// applied last.
    Flinch,
}

impl Layer {
    /// What a clip on this layer claims unless it says otherwise.
    pub const fn claims(self) -> Regions {
        match self {
            Layer::Locomotion => Regions::ALL,
            Layer::Weapon => Regions::ARMS.union(Regions::WEAPON),
            Layer::Humiliation => Regions::ARMS
                .union(Regions::TORSO)
                .union(Regions::HEAD)
                .union(Regions::WEAPON),
            // Each taunt states its own; see `taunts.toml`.
            Layer::Taunt => Regions::ALL,
            Layer::Flinch => Regions::NONE,
        }
    }

    /// How a layer is written in `layers.toml`.
    pub fn key(self) -> &'static str {
        match self {
            Layer::Locomotion => "locomotion",
            Layer::Weapon => "weapon",
            Layer::Humiliation => "humiliation",
            Layer::Taunt => "taunt",
            Layer::Flinch => "flinch",
        }
    }

    pub fn named(key: &str) -> Option<Layer> {
        Layer::ALL.into_iter().find(|layer| layer.key() == key)
    }

    pub const ALL: [Layer; 5] =
        [Layer::Locomotion, Layer::Weapon, Layer::Humiliation, Layer::Taunt, Layer::Flinch];
}

/// Seconds a layer takes to fade in over what is beneath it, and back out.
/// Zero snaps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Blend {
    #[serde(default, with = "crate::prop::nice_f32::scalar")]
    pub blend_in: f32,
    #[serde(default, with = "crate::prop::nice_f32::scalar")]
    pub blend_out: f32,
}

/// Each layer's [`Blend`], from the packs' `layers.toml`. A layer the file
/// does not name snaps.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct LayerBlends(pub std::collections::BTreeMap<Layer, Blend>);

impl LayerBlends {
    /// `clip`'s own numbers where it has them, its layer's otherwise.
    pub fn of(&self, layer: Layer, clip: Option<&Clip>) -> Blend {
        let layer = self.0.get(&layer).copied().unwrap_or_default();
        Blend {
            blend_in: clip.and_then(|clip| clip.blend_in).unwrap_or(layer.blend_in),
            blend_out: clip.and_then(|clip| clip.blend_out).unwrap_or(layer.blend_out),
        }
    }
}

/// What a layer claims: `layers.toml`'s where it states one (humiliation only), else
/// [`Layer::claims`].
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct LayerClaims(pub std::collections::BTreeMap<Layer, Regions>);

impl LayerClaims {
    pub fn of(&self, layer: Layer) -> Regions {
        self.0.get(&layer).copied().unwrap_or(layer.claims())
    }
}

/// Parts of a body a layer can claim. `WEAPON` is the weapon's placement, not
/// a bone. The six named below are every rig's; a rig names any others in the bits above them
/// (`Anatomy::region_names`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Regions(u32);

impl Regions {
    pub const NONE: Regions = Regions(0);
    /// The pelvis, the legs and the root offset.
    pub const LEGS: Regions = Regions(1);
    pub const TORSO: Regions = Regions(1 << 1);
    /// Neck and head.
    pub const HEAD: Regions = Regions(1 << 2);
    pub const ARM_L: Regions = Regions(1 << 3);
    pub const ARM_R: Regions = Regions(1 << 4);
    pub const WEAPON: Regions = Regions(1 << 5);
    pub const ARMS: Regions = Regions::ARM_L.union(Regions::ARM_R);
    pub const ALL: Regions = Regions(u32::MAX);
    /// The bits a rig's own regions start at.
    pub const FIRST_OWN: u32 = 6;

    pub const fn bit(index: u32) -> Regions {
        Regions(1 << index)
    }

    pub const fn union(self, other: Regions) -> Regions {
        Regions(self.0 | other.0)
    }

    pub const fn without(self, other: Regions) -> Regions {
        Regions(self.0 & !other.0)
    }

    pub fn overlaps(self, other: Regions) -> bool {
        self.0 & other.0 != 0
    }

    /// Each region on its own, as a pack file writes it.
    pub const NAMED: [(Regions, &'static str); 6] = [
        (Regions::LEGS, "legs"),
        (Regions::TORSO, "torso"),
        (Regions::HEAD, "head"),
        (Regions::ARM_L, "arm.l"),
        (Regions::ARM_R, "arm.r"),
        (Regions::WEAPON, "weapon"),
    ];

    pub fn named(name: &str) -> Option<Regions> {
        Regions::NAMED.into_iter().find(|(_, named)| *named == name).map(|(region, _)| region)
    }

    /// The names of the regions in this set, in [`Regions::NAMED`] order.
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        Regions::NAMED.into_iter().filter(move |(region, _)| self.overlaps(*region)).map(|(_, name)| name)
    }

    /// Tracks of `clip` moving something outside this set. They still play,
    /// but a layer above that claims what they move will cover them.
    pub fn uncovered_tracks(self, clip: &Clip, skeleton: &Skeleton) -> Vec<usize> {
        clip.tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| {
                let moved = Regions::of_track(&track.channel, skeleton);
                moved != Regions::NONE && !self.overlaps(moved)
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// `NONE` for a name the rig does not have, so it is never masked.
    pub fn of_bone(skeleton: &Skeleton, name: &str) -> Regions {
        skeleton.index_of(name).map_or(Regions::NONE, |bone| skeleton.anatomy().region_of(bone))
    }

    /// What a track moves.
    pub fn of_track(channel: &Channel, skeleton: &Skeleton) -> Regions {
        match channel {
            Channel::Rotation { bone, .. } => Regions::of_bone(skeleton, bone),
            Channel::Effector { chain, .. } => {
                skeleton.anatomy().limb(chain.key()).map_or(Regions::NONE, |limb| limb.region)
            }
            Channel::Weapon { .. } => Regions::WEAPON,
            Channel::Root { .. } => Regions::LEGS,
            Channel::LookAt { bone, .. } => Regions::of_bone(skeleton, bone),
            Channel::Weight { controller, .. } => Regions::of_controller(*controller),
            Channel::PropBone { .. } | Channel::PropBoneOffset { .. } => Regions::WEAPON,
        }
    }

    /// What a procedural pass moves, so a layer above that claims it masks a weight beneath.
    pub fn of_controller(controller: Controller) -> Regions {
        match controller {
            Controller::Plant => Regions::LEGS,
            Controller::Look => Regions::HEAD,
            Controller::Hold => Regions::ARMS.union(Regions::WEAPON),
        }
    }
}

/// One clip playing on one body.
///
/// A handle, not a copy: an edit is re-inserted under it, and a handle whose
/// clip is missing plays nothing.
#[derive(Clone, Debug)]
pub struct Playing {
    pub clip: Handle<Clip>,
    /// On the clip's own clock.
    pub time: f32,
    /// `0..=1`.
    pub weight: f32,
    /// `0..=1`: how far the clip moves what it plays. Not its fade, so it
    /// masks no less and [`ClipStack::fade`] leaves it alone.
    pub strength: f32,
    pub layer: Layer,
    /// Tracks outside these still play, unless a higher layer claims them.
    pub claims: Regions,
    /// Sent out: [`ClipStack::fade`] takes it down and off. Its owner may take
    /// it back.
    pub leaving: bool,
}

impl Playing {
    /// At full weight, claiming what its layer does.
    pub fn new(layer: Layer, clip: Handle<Clip>, time: f32) -> Playing {
        Playing { clip, time, weight: 1.0, strength: 1.0, layer, claims: layer.claims(), leaving: false }
    }

    /// At no weight, for [`ClipStack::fade`] to bring in.
    pub fn entering(layer: Layer, clip: Handle<Clip>, time: f32) -> Playing {
        Playing { weight: 0.0, ..Playing::new(layer, clip, time) }
    }
}

/// Everything playing on this body, in any order: [`apply_stack`] ranks it.
#[derive(Component, Clone, Debug, Default)]
pub struct ClipStack(pub Vec<Playing>);

impl ClipStack {
    /// The highest layer showing over any of `region`. `None` leaves it to the
    /// animator and the hold.
    pub fn owner(&self, region: Regions) -> Option<Layer> {
        self.0
            .iter()
            .filter(|playing| playing.weight > 0.0 && playing.claims.overlaps(region))
            .map(|playing| playing.layer)
            .max()
    }

    /// How much of `region` layers above `above` show, `0..=1`: the most any
    /// one of them does.
    pub fn cover(&self, region: Regions, above: Layer) -> f32 {
        self.0
            .iter()
            .filter(|playing| playing.layer > above && playing.claims.overlaps(region))
            .map(|playing| playing.weight)
            .fold(0.0, f32::max)
    }

    /// At each clip's [`Blend`]. A leaving clip's time is ticked here; its
    /// owner has stopped.
    pub fn fade(&mut self, delta: f32, clips: &Assets<Clip>, blends: &LayerBlends) {
        for playing in &mut self.0 {
            let blend = blends.of(playing.layer, clips.get(&playing.clip));
            let step = |seconds: f32| if seconds > 0.0 { delta / seconds } else { 1.0 };
            if playing.leaving {
                playing.weight = (playing.weight - step(blend.blend_out)).max(0.0);
                playing.time += delta;
            } else if playing.weight < 1.0 {
                playing.weight = (playing.weight + step(blend.blend_in)).min(1.0);
            }
        }
        self.0.retain(|playing| !playing.leaving || playing.weight > 0.0);
    }

    /// Make `wanted` the one clip of `ours` staying, taking it back if it was
    /// leaving, and send out the rest. Returns it for its owner to tick.
    pub fn keep(
        &mut self,
        ours: impl Fn(Layer) -> bool,
        wanted: Option<(Layer, &Handle<Clip>)>,
    ) -> Option<&mut Playing> {
        let is_wanted = |playing: &Playing| {
            wanted.is_some_and(|(layer, clip)| playing.layer == layer && playing.clip == *clip)
        };
        let mut staying = None;
        for (index, playing) in self.0.iter_mut().enumerate() {
            if !ours(playing.layer) {
                continue;
            }
            if staying.is_none() && is_wanted(playing) {
                playing.leaving = false;
                staying = Some(index);
            } else {
                playing.leaving = true;
            }
        }
        let index = match (staying, wanted) {
            (Some(index), _) => index,
            (None, Some((layer, clip))) => {
                self.0.push(Playing::entering(layer, clip.clone(), 0.0));
                self.0.len() - 1
            }
            (None, None) => return None,
        };
        Some(&mut self.0[index])
    }

    /// Whether any clip of `ours` is playing and not on its way out.
    pub fn has_staying(&self, ours: impl Fn(Layer) -> bool) -> bool {
        self.0.iter().any(|playing| ours(playing.layer) && !playing.leaving)
    }

    /// Whether [`ClipStack::fade`] has anything to do.
    pub fn is_fading(&self) -> bool {
        self.0.iter().any(|playing| playing.leaving || playing.weight < 1.0)
    }

    /// Everything fully covered by layers above `layer`. A layer still blending
    /// in masks nothing, so it fades in over what is beneath it.
    pub fn claimed_above(&self, layer: Layer) -> Regions {
        self.0
            .iter()
            .filter(|playing| playing.weight >= 1.0 && playing.layer > layer)
            .fold(Regions::NONE, |claimed, playing| claimed.union(playing.claims))
    }
}

/// Registers `Clip` as an asset, whoever asks first.
///
/// Every plugin that plays a clip adds this, so no binary or test has to
/// remember to. Safe to add more than once — a second `init_asset` would
/// replace the storage and drop every clip in it, so it does nothing if the
/// storage is already there.
///
/// It needs `AssetPlugin` first, and says so rather than quietly making do: a
/// bare `Assets<Clip>` with no asset systems behind it sends no `AssetEvent`s
/// and never frees a clip whose last handle has gone, and nothing about that
/// would be loud. A headless test adds `AssetPlugin` like the game does.
pub struct ClipAssetsPlugin;

impl Plugin for ClipAssetsPlugin {
    fn build(&self, app: &mut App) {
        if app.world().contains_resource::<Assets<Clip>>() {
            return;
        }
        assert!(
            app.world().contains_resource::<AssetServer>(),
            "ClipAssetsPlugin needs AssetPlugin added before it",
        );
        app.init_asset::<Clip>();
    }

    fn is_unique(&self) -> bool {
        false
    }
}

/// Put `clip` under `handle`, unless that is already what it holds.
///
/// How a clip that was edited or saved reaches whatever is playing it: the
/// handle stays, the asset behind it changes. Compared first, so refilling
/// with the same clip is not a `Modified` event for nothing.
pub fn refill(assets: &mut Assets<Clip>, handle: &Handle<Clip>, clip: &Clip) {
    if assets.get(handle) != Some(clip) {
        // The caller holds `handle` strongly, so its id cannot have been
        // freed and the insert cannot fail.
        let _ = assets.insert(handle.id(), clip.clone());
    }
}

/// Where the end of a chain currently is, in world space.
fn chain_tip(skeleton: &Skeleton, pose: &Pose, root: &Transform, chain: &Chain) -> Option<Vec3> {
    // `solve` puts the lower bone's tail on its target.
    let lower = skeleton.index_of(chain.lower)?;
    Some(skeleton.posed_bone(pose, root, lower).tail)
}

/// Resolve a sampled target to a world point. `tip` is read back into the
/// track's space and unit so `Free` axes keep it.
fn resolve_point(
    to: [Axis; 3],
    tip: Vec3,
    frame: &Transform,
    scale: f32,
    combine: Combine,
    ground: &dyn Fn(Vec3) -> f32,
) -> Vec3 {
    let inverse = frame.to_matrix().inverse();
    let local = inverse.transform_point3(tip) / scale;

    let mut wanted = local;
    for axis in 0..3 {
        wanted[axis] = match to[axis] {
            Axis::Free => local[axis],
            Axis::Value(at) => match combine {
                Combine::Replace => at,
                Combine::Compose => local[axis] + at,
            },
            // Set in world space below; a height through a turned frame is not
            // a height.
            Axis::Ground { .. } => local[axis],
        };
    }

    let mut target = frame.transform_point(wanted * scale);
    if let Axis::Ground { clearance } = to[1] {
        target.y = ground(target) + clearance * scale;
    }
    target
}

/// Where each effector and look-at track of `clip` aims at `time`, measured from `pose`: what the
/// animation editor draws, by track index.
pub fn track_targets(clip: &Clip, time: f32, skeleton: &Skeleton, pose: &Pose, frames: &Frames) -> Vec<(usize, Vec3)> {
    let time = clip.wrap(time);
    clip.tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track.enabled)
        .filter_map(|(index, track)| {
            let time = track_time(track.timing, time, frames.footfalls.as_deref());
            let (keys, tip) = match &track.channel {
                Channel::Effector { chain, keys, .. } => {
                    let limb = skeleton.anatomy().limb(chain.key())?;
                    (keys, chain_tip(skeleton, pose, &frames.body, &limb.chain)?)
                }
                Channel::LookAt { bone, keys } => {
                    (keys, skeleton.posed_bone(pose, &frames.body, skeleton.index_of(bone)?).tail)
                }
                _ => return None,
            };
            let target = sample_point(keys, time, clip.length, clip.looping, track, tip, frames, skeleton, pose)?;
            Some((index, target))
        })
        .collect()
}

/// How a drag in the viewport becomes a key's numbers, for one track at one time. Positions and
/// rotations are in the frame `frames` was built in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackHandle {
    pub track: usize,
    pub lane: super::clip::Lane,
    /// On the track's own clock, so a foot-timed track's key is found by its own time.
    pub time: f32,
    pub at: Vec3,
    pub kind: HandleKind,
    /// Where a limb's tip ends up when `at` is out of its reach. Effectors only.
    pub short_of: Option<Vec3>,
    /// A set pole and what the limb made of it. Effectors with a pole only.
    pub pole: Option<PoleReading>,
}

/// From the limb's root joint: the set pole's direction, and the way the middle joint bends once
/// solved, the set pole's component square to the reach. Directions in the frame `frames` was built
/// in; `bends` is `None` for a straight limb.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PoleReading {
    pub from: Vec3,
    pub set: Vec3,
    pub bends: Option<Vec3>,
    /// The limb's whole length, tip included, in meters.
    pub length: f32,
}

fn read_pole(skeleton: &Skeleton, after: &Pose, body: &Transform, chain: &ik::Chain, pole: Vec3) -> Option<PoleReading> {
    let bones = skeleton.posed_bones(after, body);
    let at = |name: &str| skeleton.index_of(name).map(|index| bones[index]);
    let root = at(chain.upper)?;
    let bend = at(chain.bones().nth(1)?)?;
    let tip = chain_tip(skeleton, after, body, chain)?;
    let reach = (tip - root.head).try_normalize()?;
    let off = bend.head - root.head;
    let rest = skeleton.posed_bones(&Pose::rest(), &Transform::IDENTITY);
    let length = chain
        .bones()
        .chain(chain.tip)
        .filter_map(|name| skeleton.index_of(name))
        .map(|index| rest[index].head.distance(rest[index].tail))
        .sum();
    Some(PoleReading {
        from: root.head,
        set: pole.normalize_or_zero(),
        bends: (off - reach * off.dot(reach)).try_normalize(),
        length,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HandleKind {
    /// The point moves `scale` meters along `frame`'s axis `k` for each unit on axis `k`, whether
    /// the track replaces or composes. `local` is `at` in the frame's units, the value a free axis
    /// takes once it is dragged on a replacing track.
    Move { frame: Quat, scale: f32, local: Vec3 },
    /// The thing turned is `frame * now`, `now` being the rotation the key's angles make here.
    Turn { frame: Quat, now: Quat },
}

/// [`TrackHandle`]s for `clip` at `time`, one per lane. `before` is the pose beneath the clip and
/// `after` the pose once it is applied; `weapon` is where the weapon is once it is applied. Prop
/// bones and weights have none.
#[allow(clippy::too_many_arguments)]
pub fn track_handles(
    clip: &Clip,
    time: f32,
    skeleton: &Skeleton,
    before: &Pose,
    after: &Pose,
    frames: &Frames,
    weapon: Option<Transform>,
) -> Vec<TrackHandle> {
    let time = clip.wrap(time);
    let (length, looping) = (clip.length, clip.looping);
    let mut handles = Vec::new();
    for (index, track) in clip.tracks.iter().enumerate() {
        if !track.enabled {
            continue;
        }
        let time = track_time(track.timing, time, frames.footfalls.as_deref());
        let keys = track.channel.keys();
        // A key on the playhead may name its own space; its handle moves in that one.
        let space = keys
            .iter()
            .find(|key| (key.at - time).abs() < KEY_ON_THE_PLAYHEAD)
            .and_then(|key| key.space)
            .unwrap_or(track.space);
        let scale = meters_per(track.unit, skeleton);
        let moving = |at: Vec3, frame: Transform, scale: f32| {
            let local = frame.to_matrix().inverse().transform_point3(at) / scale;
            HandleKind::Move { frame: frame.rotation, scale, local }
        };
        let mut short_of = None;
        let mut pole_reading = None;
        let kind_and_place = match &track.channel {
            Channel::Effector { chain, pole, .. } => (|| {
                let authored = *pole;
                let limb = skeleton.anatomy().limb(chain.key())?;
                let tip = chain_tip(skeleton, before, &frames.body, &limb.chain)?;
                let target = sample_point(keys, time, length, looping, track, tip, frames, skeleton, before);
                if let Some(target) = target {
                    // Solved alone, so a later track or layer moving the limb is not taken for a miss.
                    let pole = frames.body.rotation * pole.map(|pole| pole.direction()).unwrap_or(limb.pole);
                    let mut alone = before.clone();
                    if ik::solve(skeleton, &mut alone, &frames.body, &limb.chain, target, pole) == Reach::Short {
                        short_of = chain_tip(skeleton, &alone, &frames.body, &limb.chain);
                    }
                }
                if let Some(set) = authored {
                    pole_reading = read_pole(skeleton, after, &frames.body, &limb.chain, frames.body.rotation * set.direction());
                }
                let at = target.unwrap_or(tip);
                let frame = frames.of_on(space, skeleton, before)?;
                Some((moving(at, frame, scale), at))
            })(),
            Channel::LookAt { bone, .. } => (|| {
                let tip = skeleton.posed_bone(before, &frames.body, skeleton.index_of(bone)?).tail;
                let at = sample_point(keys, time, length, looping, track, tip, frames, skeleton, before).unwrap_or(tip);
                let frame = frames.of_on(space, skeleton, before)?;
                Some((moving(at, frame, scale), at))
            })(),
            Channel::Weapon { .. } => (|| {
                let at = weapon?.translation;
                let frame = frames.of_on(space, skeleton, before)?;
                Some((moving(at, frame, scale), at))
            })(),
            // Always hip-heights in the body's frame, as `apply` reads it.
            Channel::Root { .. } => (|| {
                let root = skeleton.bones().iter().position(|bone| bone.parent.is_none())?;
                let at = skeleton.posed_bone(after, &frames.body, root).head;
                let kind = HandleKind::Move { frame: frames.body.rotation, scale: skeleton.anatomy().hip, local: after.root_offset };
                Some((kind, at))
            })(),
            Channel::Rotation { bone, .. } => (|| {
                let bone = skeleton.index_of(bone)?;
                let posed = skeleton.posed_bone(after, &frames.body, bone);
                let now = match track.combine {
                    Combine::Replace => skeleton.joint(after, bone),
                    Combine::Compose => sample_turn(keys, time, length, looping, |key| Some(quat_from_euler(angles_onto(key.to))))?,
                };
                Some((HandleKind::Turn { frame: posed.rotation * now.inverse(), now }, posed.head))
            })(),
            Channel::Weight { .. } | Channel::PropBone { .. } | Channel::PropBoneOffset { .. } => None,
        };
        if let Some((kind, at)) = kind_and_place {
            handles.push(TrackHandle { track: index, lane: Lane::Place, time, at, kind, short_of, pole: pole_reading });
        }

        // The tip or the weapon as the clip left it, and its rotation at rest in the body's frame.
        let turned = match &track.channel {
            Channel::Effector { chain, .. } => (|| {
                let tip = skeleton.index_of(skeleton.anatomy().limb(chain.key())?.chain.tip?)?;
                let posed = skeleton.posed_bone(after, &frames.body, tip);
                let natural = skeleton.posed_bone(&Pose::rest(), &Transform::IDENTITY, tip).rotation;
                Some((posed.head, posed.rotation, natural))
            })(),
            Channel::Weapon { .. } => weapon.map(|placed| (placed.translation, placed.rotation, Quat::IDENTITY)),
            _ => None,
        };
        if let (Some(lane), Some((at, current, natural))) = (track.channel.turn(), turned) {
            let space = lane
                .keys
                .iter()
                .find(|key| (key.at - time).abs() < KEY_ON_THE_PLAYHEAD)
                .and_then(|key| key.space)
                .unwrap_or(track.space);
            // `frame * now` is what a ring turns: the tip without its rest turn when replacing, so a
            // key's angles are about the space's axes, and the tip itself when composing.
            let kind = match lane.combine {
                Combine::Replace => frames.of_on(space, skeleton, before).map(|frame| {
                    let now = frame.rotation.inverse() * current * natural.inverse();
                    HandleKind::Turn { frame: frame.rotation, now }
                }),
                Combine::Compose => {
                    let now = sample_turn(&lane.keys, time, length, looping, |key| Some(quat_from_euler(angles_onto(key.to))))
                        .unwrap_or(Quat::IDENTITY);
                    Some(HandleKind::Turn { frame: current * now.inverse(), now })
                }
            };
            if let Some(kind) = kind {
                handles.push(TrackHandle { track: index, lane: Lane::Turn, time, at, kind, short_of: None, pole: None });
            }
        }
    }
    handles
}

/// Set `track`'s unit to `to`, rescaling its place keys so each stays as long on `skeleton`.
pub fn reunit(track: &mut super::clip::Track, to: Unit, skeleton: &Skeleton) {
    let factor = meters_per(track.unit, skeleton) / meters_per(to, skeleton);
    for key in track.channel.keys_mut() {
        for axis in &mut key.to {
            *axis = match *axis {
                Axis::Value(value) => Axis::Value(value * factor),
                Axis::Ground { clearance } => Axis::Ground { clearance: clearance * factor },
                Axis::Free => Axis::Free,
            };
        }
    }
    track.unit = to;
}

/// What [`reframe`] measures keys against: the body's frames, the pose beneath the clip, the weapon
/// at rest and each hand's grip on it in the weapon's frame.
pub struct Reframing<'a> {
    pub skeleton: &'a Skeleton,
    pub before: &'a Pose,
    pub frames: &'a Frames<'a>,
    pub weapon: Option<Transform>,
    pub grips: [Transform; 2],
}

/// Set `track`'s frame to `to`, rewriting each key that uses it so the clip poses the same at that
/// key's time (see [`carry_keys`]). A key with a frame of its own keeps it and its numbers. Refused,
/// returning `false` and changing nothing, where a key cannot be carried.
pub fn reframe(clip: &mut Clip, track: usize, to: Space, how: &Reframing) -> bool {
    let Some(from) = clip.tracks.get(track).map(|spec| spec.space) else { return false };
    if from == to {
        return true;
    }
    if !carry_keys(clip, track, how, |_, _, key| key.space.is_none().then_some((from, to))) {
        return false;
    }
    clip.tracks[track].space = to;
    true
}

/// Give the picked keys of `track` the frame `to` (`None` is the track's own), each rewritten so
/// the clip poses the same at its time (see [`carry_keys`]). Refused, returning `false` and changing
/// nothing, where a key cannot be carried.
pub fn reframe_keys(clip: &mut Clip, track: usize, picked: &[(Lane, usize)], to: Option<Space>, how: &Reframing) -> bool {
    let Some(own) = clip.tracks.get(track).map(|spec| spec.space) else { return false };
    let new = to.unwrap_or(own);
    let carried = carry_keys(clip, track, how, |lane, index, key| {
        picked.contains(&(lane, index)).then_some((key.space.unwrap_or(own), new))
    });
    if !carried {
        return false;
    }
    for (lane, index) in picked {
        if let Some(key) = clip.tracks[track].channel.lane_mut(*lane).and_then(|keys| keys.get_mut(*index)) {
            key.space = to;
        }
    }
    true
}

/// Rewrite the keys of `track` that `moving` names, from the frame it gives as old to the one it
/// gives as new, so each makes the same point or turn at its time: resolved in the old frame, with
/// the tracks above applied, and read back in the new one. A free axis whose value then changes is
/// keyed; a grounded height stays grounded where the new frame is upright. A replacing turn key
/// moved onto a grip, which has no turn, keeps its old frame as its own. Where a key's frame is
/// missing at its time (no weapon in hand, or the eye in the editor), nothing is changed and `false`
/// is returned. Frames themselves are left to the caller.
fn carry_keys(clip: &mut Clip, track: usize, how: &Reframing, moving: impl Fn(Lane, usize, &Key) -> Option<(Space, Space)>) -> bool {
    let Some(spec) = clip.tracks.get(track).cloned() else { return false };
    let mut every = true;
    let Reframing { skeleton, before, frames, weapon, grips } = *how;
    let above = Clip { tracks: clip.tracks[..track].to_vec(), ..clip.clone() };
    let scale = meters_per(spec.unit, skeleton);
    let anatomy = skeleton.anatomy();
    let limb = match &spec.channel {
        Channel::Effector { chain, .. } => anatomy.limb(chain.key()).copied(),
        _ => None,
    };
    let hand = limb.and_then(|limb| (0..2).find(|hand| anatomy.hand(*hand).is_some_and(|other| other.name == limb.name)));

    let posed = |clip: &Clip, time: f32| {
        let mut pose = before.clone();
        let mut held = weapon;
        apply_masked_into(clip, time, skeleton, &mut pose, frames, held.as_mut(), Regions::NONE, None);
        (pose, held)
    };
    let frame_of = |space: Space, pose: &Pose, held: Option<Transform>| match space {
        // `grip_offsets` reads a grip key as an offset from that hand's grip, in the weapon's axes.
        Space::Grip => {
            let held = held?;
            let grip = grips[hand?];
            Some(Transform::from_translation(held.transform_point(grip.translation)).with_rotation(held.rotation))
        }
        space => frames.of_on(space, skeleton, pose),
    };
    let tip = |pose: &Pose, held: Option<Transform>| match &spec.channel {
        Channel::Effector { .. } => chain_tip(skeleton, pose, &frames.body, &limb?.chain),
        Channel::LookAt { bone, .. } => Some(skeleton.posed_bone(pose, &frames.body, skeleton.index_of(bone)?).tail),
        Channel::Weapon { .. } => held.map(|held| held.translation),
        _ => None,
    };

    let mut channel = spec.channel.clone();
    if let Some(keys) = channel.lane_mut(Lane::Place) {
        for (index, key) in keys.iter_mut().enumerate() {
            let Some((from, to)) = moving(Lane::Place, index, key).filter(|(from, to)| from != to) else { continue };
            let (pose, held) = posed(&above, key.at);
            let (Some(old), Some(new), Some(tip)) = (frame_of(from, &pose, held), frame_of(to, &pose, held), tip(&pose, held))
            else {
                every = false;
                continue;
            };
            key.to = reframed_point(key.to, tip, &old, &new, scale, spec.combine, (from == Space::Grip, to == Space::Grip), frames.ground);
        }
    }

    // A composing turn is about the tip's own axes, which no frame changes; a grip has no turn.
    if channel.turn().is_some_and(|turn| turn.combine == Combine::Replace) {
        let mut unturned = spec.clone();
        if let Some(turn) = unturned.channel.turn_mut() {
            turn.keys.clear();
        }
        let through = Clip { tracks: clip.tracks[..track].iter().cloned().chain([unturned]).collect(), ..clip.clone() };
        let tip_bone = limb.and_then(|limb| skeleton.index_of(limb.chain.tip?));
        let turned = |pose: &Pose, held: Option<Transform>| match &spec.channel {
            Channel::Effector { .. } => tip_bone.map(|index| {
                let current = skeleton.posed_bone(pose, &frames.body, index).rotation;
                (current, skeleton.posed_bone(&Pose::rest(), &Transform::IDENTITY, index).rotation)
            }),
            Channel::Weapon { .. } => held.map(|held| (held.rotation, Quat::IDENTITY)),
            _ => None,
        };
        if let Some(turn) = channel.turn_mut() {
            for (index, key) in turn.keys.iter_mut().enumerate() {
                let Some((from, to)) = moving(Lane::Turn, index, key).filter(|(from, to)| from != to && *from != Space::Grip)
                else {
                    continue;
                };
                if to == Space::Grip {
                    key.space = Some(from);
                    continue;
                }
                let (pose, held) = posed(&above, key.at);
                let (Some(old), Some(new)) = (frame_of(from, &pose, held), frame_of(to, &pose, held)) else {
                    every = false;
                    continue;
                };
                let (solved, solved_weapon) = posed(&through, key.at);
                let Some((current, natural)) = turned(&solved, solved_weapon) else {
                    every = false;
                    continue;
                };
                let beneath = old.rotation.inverse() * current * natural.inverse();
                let angles = quat_from_euler(angles_for(key.to, beneath));
                let carried = new.rotation.inverse() * old.rotation * angles;
                key.to = crate::common::rotation::euler_from_quat(carried).to_array().map(Axis::Value);
            }
        }
    }
    if every {
        clip.tracks[track].channel = channel;
    }
    every
}

/// One place key's numbers in `new` for the point it makes in `old`. `grip` says which of the two is
/// a grip, whose keys are offsets with a free axis at zero.
#[allow(clippy::too_many_arguments)]
fn reframed_point(
    to: [Axis; 3],
    tip: Vec3,
    old: &Transform,
    new: &Transform,
    scale: f32,
    combine: Combine,
    grip: (bool, bool),
    ground: &dyn Fn(Vec3) -> f32,
) -> [Axis; 3] {
    let offset = Vec3::from_array(to.map(|axis| axis.value().unwrap_or(0.0)));
    let local = match (combine, grip.0) {
        (Combine::Compose, _) => new.rotation.inverse() * (old.rotation * offset * scale) / scale,
        (Combine::Replace, true) => new.to_matrix().inverse().transform_point3(old.transform_point(offset * scale)) / scale,
        (Combine::Replace, false) => {
            let at = resolve_point(to, tip, old, scale, Combine::Replace, ground);
            new.to_matrix().inverse().transform_point3(at) / scale
        }
    };
    let upright = (new.rotation * Vec3::Y).dot(Vec3::Y) > 1.0 - 1e-5;
    std::array::from_fn(|axis| match to[axis] {
        Axis::Ground { clearance } if axis == 1 && upright && !grip.1 => Axis::Ground { clearance },
        Axis::Free if combine == Combine::Compose && local[axis].abs() < 1e-6 => Axis::Free,
        _ => Axis::Value(local[axis]),
    })
}

/// Clip time within which a key counts as the one under the playhead.
pub const KEY_ON_THE_PLAYHEAD: f32 = 1e-4;

/// Where a point track puts its target this frame, from `tip` where the layers beneath left it.
/// `None` when every axis is free: re-solving onto the current tip is not the identity, since
/// `ik::solve` re-derives roll.
///
/// A key may name its own space; keys placed in different spaces are each resolved and blended
/// in world space, so one track can take a hand from a weapon's magazine to the belt.
#[allow(clippy::too_many_arguments)]
fn sample_point(
    keys: &[Key],
    time: f32,
    length: f32,
    looping: bool,
    track: &super::clip::Track,
    tip: Vec3,
    frames: &Frames,
    skeleton: &Skeleton,
    pose: &Pose,
) -> Option<Vec3> {
    let scale = meters_per(track.unit, skeleton);
    if keys.iter().all(|key| key.space.is_none()) {
        let to = sample_key(keys, time, length, looping)?;
        if to.iter().all(|axis| matches!(axis, Axis::Free)) {
            return None;
        }
        let frame = frames.of_on(track.space, skeleton, pose)?;
        return Some(resolve_point(to, tip, &frame, scale, track.combine, frames.ground));
    }
    let placed = |key: &Key| {
        let frame = frames.of_on(key.space.unwrap_or(track.space), skeleton, pose)?;
        Some(resolve_point(key.to, tip, &frame, scale, track.combine, frames.ground))
    };
    sample_at(keys, time, length, looping, |key| key.at, placed, |key| key.ease, |from, to, ease, along| {
        match (from, to) {
            (Some(from), Some(to)) => Some(Vec3::new(
                ease.f32(from.x, to.x, along),
                ease.f32(from.y, to.y, along),
                ease.f32(from.z, to.z, along),
            )),
            // A space with no frame now (an empty hand) has no halfway; switch on arrival.
            (from, to) => if ease.ease(along) >= 1.0 { to } else { from },
        }
    }, |[before, from, to, after], gaps, along| {
        let (Some(start), Some(end)) = (from, to) else {
            return if along >= 1.0 { to } else { from };
        };
        let (previous, before_gap) = before.map_or((start, 0.0), |point| (point, gaps[0]));
        let (next, after_gap) = after.map_or((end, 0.0), |point| (point, gaps[2]));
        let gaps = [before_gap, gaps[1], after_gap];
        let axis = |pick: fn(Vec3) -> f32| {
            super::interpolation::through([pick(previous), pick(start), pick(end), pick(next)], gaps, along)
        };
        Some(Vec3::new(axis(|v| v.x), axis(|v| v.y), axis(|v| v.z)))
    })
    .flatten()
}

/// A track's time given its clip's. A foot-timed track keeps the whole strides
/// and swaps the fraction for its foot's phase.
pub fn track_time(timing: super::clip::Timing, time: f32, footfalls: Option<&[f32]>) -> f32 {
    let Some(foot) = timing.foot() else { return time };
    let fraction = match footfalls.and_then(|feet| feet.get(foot)) {
        Some(fraction) => *fraction,
        None => (time + 0.5 * foot as f32).rem_euclid(1.0),
    };
    time.floor() + fraction
}

/// Apply `clip` at `time` to `pose`, in place. `weapon` is moved by weapon
/// tracks; the arms are solved onto it later by `grip_the_weapon`, so no hand
/// is keyed. Returns each effector track's [`Reach`], in track order.
pub fn apply(
    clip: &Clip,
    time: f32,
    skeleton: &Skeleton,
    pose: &mut Pose,
    frames: &Frames,
    weapon: Option<&mut Transform>,
) -> Vec<Reach> {
    apply_masked(clip, time, skeleton, pose, frames, weapon, Regions::NONE)
}

/// [`apply`], skipping every track in `masked`: regions a higher layer owns.
pub fn apply_masked(
    clip: &Clip,
    time: f32,
    skeleton: &Skeleton,
    pose: &mut Pose,
    frames: &Frames,
    weapon: Option<&mut Transform>,
    masked: Regions,
) -> Vec<Reach> {
    let mut reaches = Vec::new();
    apply_masked_into(clip, time, skeleton, pose, frames, weapon, masked, Some(&mut reaches));
    reaches
}

/// [`apply_masked`], pushing each effector track's [`Reach`] onto `reaches` if given.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_masked_into(
    clip: &Clip,
    time: f32,
    skeleton: &Skeleton,
    pose: &mut Pose,
    frames: &Frames,
    mut weapon: Option<&mut Transform>,
    masked: Regions,
    mut reaches: Option<&mut Vec<Reach>>,
) {
    let time = clip.wrap(time);
    let length = clip.length;
    let looping = clip.looping;

    for track in &clip.tracks {
        if !track.enabled {
            continue;
        }
        // Looked up once, for the mask and the track alike.
        let rotated = match &track.channel {
            Channel::Rotation { bone, .. } => Some(skeleton.index_of(bone)),
            _ => None,
        };
        if masked != Regions::NONE {
            let moved = match rotated {
                Some(index) => index.map_or(Regions::NONE, |index| skeleton.anatomy().region_of(index)),
                None => Regions::of_track(&track.channel, skeleton),
            };
            if masked.overlaps(moved) {
                continue;
            }
        }
        let time = track_time(track.timing, time, frames.footfalls.as_deref());

        match &track.channel {
            Channel::Rotation { keys, .. } => {
                // `Pose::set` needs the rig's `&'static str`. An unknown bone is
                // dropped here; `Clip::problems` reports it.
                let Some(Some(index)) = rotated else {
                    continue;
                };
                let beneath = skeleton.joint(pose, index);
                let rotation = match track.combine {
                    Combine::Replace => {
                        sample_turn(keys, time, length, looping, |key| Some(quat_from_euler(angles_for(key.to, beneath))))
                    }
                    Combine::Compose => sample_turn(keys, time, length, looping, |key| Some(quat_from_euler(angles_onto(key.to))))
                        .map(|turn| beneath * turn),
                };
                let Some(rotation) = rotation else {
                    continue;
                };
                skeleton.set_joint(pose, index, rotation);
            }

            Channel::Effector { chain, pole, keys, turn } => {
                let Some(limb) = skeleton.anatomy().limb(chain.key()).copied() else {
                    continue;
                };
                let solved = limb.chain;
                let Some(tip) = chain_tip(skeleton, pose, &frames.body, &solved) else {
                    continue;
                };
                if let Some(target) = sample_point(keys, time, length, looping, track, tip, frames, skeleton, pose) {
                    // Authored and default poles alike are in the body's frame.
                    let pole = frames.body.rotation * pole.map(|pole| pole.direction()).unwrap_or(limb.pole);
                    // Out of reach, the limb points at the target: the clip placed it there, unlike a
                    // grip, which `reach_or_leave` lets go of.
                    let reach = ik::solve(skeleton, pose, &frames.body, &solved, target, pole);
                    if let Some(reaches) = reaches.as_deref_mut() {
                        reaches.push(reach);
                    }
                }
                // After the solve, so the turn is the tip's whatever the arm did.
                if let Some(index) = solved.tip.and_then(|tip| skeleton.index_of(tip))
                    && !turn.keys.is_empty()
                {
                    let natural = skeleton.posed_bone(&Pose::rest(), &Transform::IDENTITY, index).rotation;
                    let current = skeleton.posed_bone(pose, &frames.body, index).rotation;
                    let turning = Turning { track, time, length, looping, frames, skeleton, pose };
                    if let Some(rotation) = turning.turn(turn, current, natural) {
                        ik::set_world_rotation_at(skeleton, pose, &frames.body, index, rotation);
                    }
                }
            }

            Channel::LookAt { bone, keys } => {
                let Some(index) = skeleton.index_of(bone) else { continue };
                let posed = skeleton.posed_bone(pose, &frames.body, index);
                let Some(target) = sample_point(keys, time, length, looping, track, posed.tail, frames, skeleton, pose)
                else {
                    continue;
                };
                let Some(wanted) = (target - posed.head).try_normalize() else { continue };
                let rig_bone = &skeleton.bones()[index];
                let parent = rig_bone
                    .parent
                    .map_or(frames.body.rotation, |parent| skeleton.posed_bone(pose, &frames.body, parent).rotation);
                let rest = parent * rig_bone.rest;
                let allowed = rest * rig_bone.constraint.nearest(rest.inverse() * wanted);
                let turned = Quat::from_rotation_arc(posed.rotation * Vec3::Y, allowed) * posed.rotation;
                skeleton.set_joint(pose, index, rest.inverse() * turned);
            }

            // Read by the pass it weighs; see `controller_weight`.
            Channel::Weight { .. } => {}
            // Posed by `prop::rig::apply_stack`.
            Channel::PropBone { .. } | Channel::PropBoneOffset { .. } => {}

            Channel::Root { keys } => {
                let Some(to) = sample_key(keys, time, length, looping) else {
                    continue;
                };
                // Always hip-heights in the body frame; the track's space and
                // unit are ignored.
                for axis in 0..3 {
                    let was = pose.root_offset[axis];
                    pose.root_offset[axis] = match (to[axis], track.combine) {
                        (Axis::Free, _) => was,
                        (Axis::Value(at), Combine::Replace) => at,
                        (Axis::Value(at), Combine::Compose) => was + at,
                        // Meaningless here; `Clip::problems` says so.
                        (Axis::Ground { .. }, _) => was,
                    };
                }
            }

            Channel::Weapon { keys, turn } => {
                let Some(placed) = weapon.as_deref_mut() else {
                    continue;
                };
                if let Some(target) =
                    sample_point(keys, time, length, looping, track, placed.translation, frames, skeleton, pose)
                {
                    placed.translation = target;
                }
                let turning = Turning { track, time, length, looping, frames, skeleton, pose };
                if let Some(rotation) = turning.turn(turn, placed.rotation, Quat::IDENTITY) {
                    placed.rotation = rotation;
                }
            }
        }
    }
}

/// What a turn lane is read against: its track's settings and the pose as it stands.
struct Turning<'a> {
    track: &'a super::clip::Track,
    time: f32,
    length: f32,
    looping: bool,
    frames: &'a Frames<'a>,
    skeleton: &'a Skeleton,
    pose: &'a Pose,
}

impl Turning<'_> {
    /// The world rotation `lane` gives a thing whose world rotation is `current`. Replacing, all
    /// zeros in a space is `natural` turned with that space's frame; a free axis keeps `current`'s.
    /// Composing, the turn is about the thing's own axes. `None` while the lane says nothing.
    fn turn(&self, lane: &super::clip::Turn, current: Quat, natural: Quat) -> Option<Quat> {
        let Turning { track, time, length, looping, frames, skeleton, pose } = *self;
        let keys = &lane.keys;
        match lane.combine {
            // Keys in spaces of their own are turned between in world space, as a point's are.
            Combine::Replace => {
                let in_frame = |space: Space| {
                    let frame = frames.of_on(space, skeleton, pose)?.rotation;
                    Some((frame, frame.inverse() * current * natural.inverse()))
                };
                match keys.iter().any(|key| key.space.is_some()) {
                    true => sample_turn(keys, time, length, looping, |key: &Key| {
                        let (frame, beneath) = in_frame(key.space.unwrap_or(track.space))?;
                        Some(frame * quat_from_euler(angles_for(key.to, beneath)))
                    })
                    .map(|turn| turn * natural),
                    false => {
                        let (frame, beneath) = in_frame(track.space)?;
                        let turn = sample_turn(keys, time, length, looping, |key: &Key| {
                            Some(quat_from_euler(angles_for(key.to, beneath)))
                        })?;
                        Some(frame * turn * natural)
                    }
                }
            }
            Combine::Compose => {
                let turn = sample_turn(keys, time, length, looping, |key: &Key| Some(quat_from_euler(angles_onto(key.to))))?;
                Some(current * turn)
            }
        }
    }
}

/// Where the stack has moved each hand's grip, trigger hand first: meters
/// from the grip, in the weapon's axes. A clip that keys no hand leaves it
/// where the clips beneath put it, so a kick over a reload does not snap it
/// back.
/// How much `controller` acts on a body playing `stack`, 0 to 1: every `Weight` track for it,
/// lowest layer first, each blended over what is beneath by how far its clip is shown. A layer
/// above that claims the controller's region masks a weight beneath, as it masks any track.
pub fn controller_weight(stack: &ClipStack, clips: &Assets<Clip>, controller: Controller) -> f32 {
    let mut weight = 1.0;
    for (playing, clip, shown, masked) in shown_layers(stack, clips) {
        if masked.overlaps(Regions::of_controller(controller)) {
            continue;
        }
        let time = clip.wrap(playing.time);
        for track in clip.tracks.iter().filter(|track| track.enabled) {
            let Channel::Weight { controller: weighs, keys } = &track.channel else { continue };
            if *weighs != controller {
                continue;
            }
            let time = track_time(track.timing, time, None);
            if let Some([Axis::Value(keyed), ..]) = sample_key(keys, time, clip.length, clip.looping) {
                weight = weight + (keyed.clamp(0.0, 1.0) - weight) * shown;
            }
        }
    }
    weight
}

pub fn grip_offsets(stack: &ClipStack, clips: &Assets<Clip>, skeleton: &Skeleton) -> Grips {
    let mut grips = Grips::default();
    if stack.0.is_empty() {
        return grips;
    }
    // No sorted copy: this runs for every holding body every frame.
    let ranked = Layer::ALL
        .into_iter()
        .flat_map(|layer| stack.0.iter().filter(move |playing| playing.layer == layer));

    for playing in ranked {
        let shown = (playing.weight * playing.strength).clamp(0.0, 1.0);
        let Some(clip) = clips.get(&playing.clip).filter(|_| shown > 0.0) else { continue };
        let masked = stack.claimed_above(playing.layer);
        let time = clip.wrap(playing.time);
        for track in clip.tracks.iter().filter(|track| track.enabled && track.space == Space::Grip) {
            let Channel::Effector { chain, keys, .. } = &track.channel else { continue };
            let anatomy = skeleton.anatomy();
            let Some(hand) = (0..2).find(|hand| anatomy.hand(*hand).is_some_and(|limb| limb.name == chain.key()))
            else {
                continue;
            };
            if masked.overlaps(Regions::of_track(&track.channel, skeleton)) {
                continue;
            }
            let time = track_time(track.timing, time, None);
            let Some(to) = sample_key(keys, time, clip.length, clip.looping) else { continue };
            let scale = meters_per(track.unit, skeleton);
            let moved = Vec3::from_array(to.map(|axis| match axis {
                Axis::Value(at) => at * scale,
                Axis::Free | Axis::Ground { .. } => 0.0,
            }));
            grips.offsets[hand] = grips.offsets[hand].lerp(moved, shown);
            grips.taken[hand] += (1.0 - grips.taken[hand]) * shown;
        }
    }
    grips
}

/// What a stack's `Space::Grip` tracks ask of each hand, trigger hand first.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Grips {
    /// Each grip's move, in the weapon's axes, in meters.
    pub offsets: [Vec3; 2],
    /// The share of `offsets` the tracks blended in, 0 to 1, so `offsets / taken` is their keys
    /// averaged by weight.
    pub taken: [f32; 2],
}

impl std::ops::Index<usize> for Grips {
    type Output = Vec3;

    fn index(&self, hand: usize) -> &Vec3 {
        &self.offsets[hand]
    }
}

/// Each clip on `stack` that shows, lowest layer first and within a layer in stack order, with
/// how far it shows (0 to 1) and the regions layers above it claim. Shared so every pass over a
/// stack ranks and masks alike.
pub fn shown_layers<'a>(
    stack: &'a ClipStack,
    clips: &'a Assets<Clip>,
) -> impl Iterator<Item = (&'a Playing, &'a Clip, f32, Regions)> + 'a {
    shown_layers_where(stack, clips, |_| true)
}

/// [`shown_layers`] over only the clips `keep` accepts, as if the rest were not on the stack.
pub fn shown_layers_where<'a>(
    stack: &'a ClipStack,
    clips: &'a Assets<Clip>,
    keep: impl Fn(&Playing) -> bool + Copy + 'a,
) -> impl Iterator<Item = (&'a Playing, &'a Clip, f32, Regions)> + 'a {
    // Layer by layer in stack order, which is the order a stable sort by layer gives.
    let ranked = Layer::ALL
        .into_iter()
        .filter(move |_| !stack.0.is_empty())
        .flat_map(move |layer| stack.0.iter().filter(move |playing| playing.layer == layer && keep(playing)));
    ranked.filter_map(move |playing| {
        let shown = (playing.weight * playing.strength).clamp(0.0, 1.0);
        let clip = clips.get(&playing.clip).filter(|_| shown > 0.0)?;
        let masked = stack
            .0
            .iter()
            .filter(|above| above.weight >= 1.0 && above.layer > playing.layer && keep(above))
            .fold(Regions::NONE, |claimed, above| claimed.union(above.claims));
        Some((playing, clip, shown, masked))
    })
}

/// A track in a region a higher layer claims is skipped. A layer shown below full weight or
/// strength is applied to a copy and blended back.
pub fn apply_stack(
    stack: &ClipStack,
    clips: &Assets<Clip>,
    skeleton: &Skeleton,
    pose: &mut Pose,
    frames: &Frames,
    weapon: Option<&mut Transform>,
) {
    apply_stack_where(stack, clips, skeleton, pose, frames, weapon, |_| true);
}

/// [`apply_stack`] over only the clips `keep` accepts, as if the rest were not on the stack.
pub fn apply_stack_where(
    stack: &ClipStack,
    clips: &Assets<Clip>,
    skeleton: &Skeleton,
    pose: &mut Pose,
    frames: &Frames,
    mut weapon: Option<&mut Transform>,
    keep: impl Fn(&Playing) -> bool + Copy,
) {
    let mut before: Option<super::rig::ScratchPose> = None;
    for (playing, clip, shown, masked) in shown_layers_where(stack, clips, keep) {
        if shown >= 1.0 {
            apply_masked_into(clip, playing.time, skeleton, pose, frames, weapon.as_deref_mut(), masked, None);
            continue;
        }

        let before = before.get_or_insert_with(super::rig::ScratchPose::take);
        before.copy_from(pose);
        // The weapon blends by weight too.
        let was = weapon.as_deref().copied();
        apply_masked_into(clip, playing.time, skeleton, pose, frames, weapon.as_deref_mut(), masked, None);
        before.blend_toward(pose, shown);
        std::mem::swap(pose, &mut **before);

        if let (Some(placed), Some(was)) = (weapon.as_deref_mut(), was) {
            placed.translation = was.translation.lerp(placed.translation, shown);
            placed.rotation = was.rotation.slerp(placed.rotation, shown);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::skeleton::clip::{ChainRef, Clock, Track};
    use crate::common::skeleton::rig::{bone, default_humanoid};

    fn keys(times: &[f32]) -> Vec<Key> {
        times
            .iter()
            .enumerate()
            .map(|(index, at)| Key {
                at: *at,
                to: [Axis::Value(index as f32), Axis::Free, Axis::Free],
                ease: Interpolation::Linear,
                space: None,
            })
            .collect()
    }

    fn first_axis(sampled: Option<[Axis; 3]>) -> f32 {
        sampled.expect("expected a sample")[0]
            .value()
            .expect("expected a number")
    }

    /// A default from an empty track would overwrite the layer beneath.
    #[test]
    fn an_empty_track_has_nothing_to_say() {
        assert!(sample_key(&[], 0.5, 1.0, false).is_none());
        assert!(sample_key(&[], 0.5, 1.0, false).is_none());
    }

    /// One key is a constant, not a degenerate segment.
    #[test]
    fn one_key_is_a_constant() {
        let keys = keys(&[0.4]);
        for time in [0.0, 0.4, 0.9] {
            assert_eq!(first_axis(sample_key(&keys, time, 1.0, false)), 0.0);
        }
    }

    /// Extrapolating a one-shot puts a limb somewhere no key asked for.
    #[test]
    fn a_one_shot_holds_at_both_ends() {
        let keys = keys(&[0.25, 0.75]);
        assert_eq!(first_axis(sample_key(&keys, 0.0, 1.0, false)), 0.0);
        assert_eq!(first_axis(sample_key(&keys, 1.0, 1.0, false)), 1.0);
    }

    /// Rollback and backwards scrubbing ask for times out of order.
    #[test]
    fn sampling_is_stateless() {
        let keys = keys(&[0.0, 0.5, 1.0]);
        let forwards: Vec<f32> = (0..=20)
            .map(|step| first_axis(sample_key(&keys, step as f32 / 20.0, 1.0, false)))
            .collect();
        let backwards: Vec<f32> = (0..=20)
            .rev()
            .map(|step| first_axis(sample_key(&keys, step as f32 / 20.0, 1.0, false)))
            .collect();

        let mut backwards = backwards;
        backwards.reverse();
        assert_eq!(forwards, backwards);
    }

    /// A discontinuous seam makes a loop lurch.
    #[test]
    fn a_looping_clip_is_continuous_across_the_seam() {
        let keys = keys(&[0.0, 0.6]);
        let length = 1.0;

        let before = first_axis(sample_key(&keys, length - 1e-4, length, true));
        let after = first_axis(sample_key(&keys, 0.0, length, true));

        assert!(
            (before - after).abs() < 0.01,
            "the seam jumped: {before} then {after}"
        );
    }

    /// There is no blend between a `Ground` constraint and a value.
    #[test]
    fn a_change_of_kind_switches_rather_than_blending() {
        let keys = vec![
            Key { at: 0.0, to: [Axis::Free, Axis::ON_THE_GROUND, Axis::Free], ease: Interpolation::Linear, space: None },
            Key { at: 1.0, to: [Axis::Free, Axis::Value(0.5), Axis::Free], ease: Interpolation::Linear, space: None },
        ];
        assert_eq!(sample_key(&keys, 0.5, 1.0, false).unwrap()[1], Axis::ON_THE_GROUND);
        assert_eq!(sample_key(&keys, 1.0, 1.0, false).unwrap()[1], Axis::Value(0.5));
    }

    #[test]
    fn two_keys_at_one_time_do_not_divide_by_zero() {
        let keys = keys(&[0.5, 0.5]);
        let sampled = first_axis(sample_key(&keys, 0.5, 1.0, false));
        assert!(sampled.is_finite(), "a zero-length segment produced {sampled}");
    }

    #[test]
    fn a_unit_is_a_fraction_of_the_body_it_is_on() {
        let rig = default_humanoid();
        assert_eq!(meters_per(Unit::Meters, rig), 1.0);
        assert!((meters_per(Unit::LegLengths, rig) - ik::leg_length(rig)).abs() < 1e-6);
        assert!(meters_per(Unit::HipHeights, rig) > 0.0);
        assert!(meters_per(Unit::ArmLengths, rig) > 0.0);
    }

    /// One clip must land the foot on floors at different heights. The
    /// clearance is the ankle's resting height, since the effector is the
    /// ankle and a bare floor height is out of the leg's reach.
    #[test]
    fn a_ground_axis_lands_on_the_floor_under_the_body() {
        let rig = default_humanoid().clone();
        let scale = meters_per(Unit::LegLengths, &rig);

        let resting = chain_tip(&rig, &Pose::rest(), &Transform::IDENTITY, &ik::RIGHT_LEG)
            .expect("the rig has a right leg");
        let clearance = resting.y / scale;

        let clip = Clip {
            length: 1.0,
            clock: Clock::Seconds,
            tracks: vec![Track {
                combine: Combine::Replace,
                space: Space::Body,
                unit: Unit::LegLengths,
                enabled: true,
                timing: Default::default(),
                channel: Channel::Effector {
                    chain: ChainRef::RIGHT_LEG,
                    pole: None,
                    keys: vec![Key {
                        at: 0.0,
                        to: [Axis::Free, Axis::Ground { clearance }, Axis::Free],
                        ease: Interpolation::Linear,
                        space: None,
                    }],
                    turn: Default::default(),
                },
            }],
            ..Clip::default()
        };

        for floor in [0.0_f32, 0.1, 0.2] {
            let root = Transform::IDENTITY;
            let ground = move |_: Vec3| floor;
            let frames = Frames::standing(root, Transform::IDENTITY, &ground);

            let mut pose = Pose::rest();
            apply(&clip, 0.0, &rig, &mut pose, &frames, None);

            let ankle = chain_tip(&rig, &pose, &root, &ik::RIGHT_LEG).expect("the rig has a leg");
            let wanted = floor + clearance * scale;
            assert!(
                (ankle.y - wanted).abs() < 1e-3,
                "with the floor at {floor} the ankle wanted {wanted} and landed at {}",
                ankle.y
            );
        }

        // Out of reach: `Short`, not stretched.
        let ground = |_: Vec3| -0.5;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let mut pose = Pose::rest();
        let reaches = apply(&clip, 0.0, &rig, &mut pose, &frames, None);
        assert_eq!(reaches, vec![Reach::Short], "a floor out of reach was reached");
    }

    /// Fails if an arm keyed out of reach is put back as it was rather than pointed at its target.
    #[test]
    fn an_arm_out_of_reach_points_at_its_target() {
        let rig = default_humanoid().clone();
        let target = Vec3::new(0.3, 1.4, -5.0);
        let clip = Clip {
            length: 1.0,
            tracks: vec![Track {
                combine: Combine::Replace,
                space: Space::Body,
                unit: Unit::Meters,
                enabled: true,
                timing: Default::default(),
                channel: Channel::Effector {
                    chain: ChainRef::RIGHT_ARM,
                    pole: None,
                    keys: vec![Key::all(0.0, target.to_array(), Interpolation::Linear)],
                    turn: Default::default(),
                },
            }],
            ..Clip::default()
        };
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let mut pose = Pose::rest();
        let reaches = apply(&clip, 0.0, &rig, &mut pose, &frames, None);
        assert_eq!(reaches, vec![Reach::Short]);

        let posed = rig.posed_bones(&pose, &Transform::IDENTITY);
        let find = |name: &str| posed.iter().find(|bone| bone.name == name).unwrap();
        let shoulder = find(bone::UPPER_ARM_R).head;
        let hand = find(bone::FOREARM_R).tail;
        let pointing = (hand - shoulder).normalize().dot((target - shoulder).normalize());
        assert!(pointing > 0.99, "the arm points {pointing} of the way at its target");
    }

    fn turned_arm(place: [Axis; 3], turn: crate::common::skeleton::clip::Turn) -> Clip {
        Clip {
            length: 1.0,
            tracks: vec![Track {
                combine: Combine::Replace,
                space: Space::Body,
                unit: Unit::Meters,
                enabled: true,
                timing: Default::default(),
                channel: Channel::Effector {
                    chain: ChainRef::RIGHT_ARM,
                    pole: None,
                    keys: vec![Key { at: 0.0, to: place, ease: Interpolation::Linear, space: None }],
                    turn,
                },
            }],
            ..Clip::default()
        }
    }

    fn hand_after(clip: &Clip, body: Transform) -> Quat {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(body, body, &ground);
        let mut pose = Pose::rest();
        apply(clip, 0.0, &rig, &mut pose, &frames, None);
        let hand = rig.index_of(bone::HAND_R).unwrap();
        rig.posed_bone(&pose, &body, hand).rotation
    }

    /// Fails if a hand turned in the body's space faces another way when the arm reaches somewhere
    /// else, or out of reach, or not at all.
    #[test]
    fn a_turned_hand_faces_the_same_way_wherever_the_arm_goes() {
        let angles = [0.3, -0.8, 0.5];
        let turn = crate::common::skeleton::clip::Turn::of(Combine::Replace, vec![Key::all(0.0, angles, Interpolation::Linear)]);
        let body = Transform::from_rotation(Quat::from_rotation_y(0.9));
        let rig = default_humanoid();
        let hand = rig.index_of(bone::HAND_R).unwrap();
        let natural = rig.posed_bone(&Pose::rest(), &Transform::IDENTITY, hand).rotation;
        let wanted = body.rotation * crate::common::rotation::quat_from_euler(Vec3::from_array(angles)) * natural;
        for place in [
            [Axis::Value(0.3), Axis::Value(1.3), Axis::Value(-0.3)],
            [Axis::Value(-0.2), Axis::Value(1.6), Axis::Value(-0.2)],
            [Axis::Value(0.3), Axis::Value(1.4), Axis::Value(-5.0)],
            [Axis::Free; 3],
        ] {
            let got = hand_after(&turned_arm(place, turn.clone()), body);
            assert!(got.angle_between(wanted) < 1e-4, "with the target at {place:?} the hand is {} off", got.angle_between(wanted));
        }
    }

    /// Fails if a turn of all zeros is anything but the hand as it is at rest, against the body.
    #[test]
    fn a_turn_of_zeros_is_the_hand_at_rest() {
        let turn = crate::common::skeleton::clip::Turn::of(Combine::Replace, vec![Key::all(0.0, [0.0; 3], Interpolation::Linear)]);
        let body = Transform::from_rotation(Quat::from_rotation_y(-0.4));
        let rig = default_humanoid();
        let hand = rig.index_of(bone::HAND_R).unwrap();
        let natural = rig.posed_bone(&Pose::rest(), &Transform::IDENTITY, hand).rotation;
        let got = hand_after(&turned_arm([Axis::Free; 3], turn), body);
        assert!(got.angle_between(body.rotation * natural) < 1e-4);
    }

    /// Fails if a composed turn turns about anything but the hand's own axes.
    #[test]
    fn a_composed_turn_is_about_the_hands_own_axes() {
        let place = [Axis::Value(0.3), Axis::Value(1.3), Axis::Value(-0.3)];
        let beneath = hand_after(&turned_arm(place, Default::default()), Transform::IDENTITY);
        let angles = [0.0, 0.0, 0.6];
        let turn = crate::common::skeleton::clip::Turn::of(Combine::Compose, vec![Key::all(0.0, angles, Interpolation::Linear)]);
        let got = hand_after(&turned_arm(place, turn), Transform::IDENTITY);
        let wanted = beneath * crate::common::rotation::quat_from_euler(Vec3::from_array(angles));
        assert!(got.angle_between(wanted) < 1e-4);
    }

    /// Fails if the editor's handle does not say where an out-of-reach arm ends up, or says so of
    /// one that reaches.
    #[test]
    fn a_handle_marks_only_a_target_out_of_reach() {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let handle_for = |target: Vec3| {
            let clip = Clip {
                length: 1.0,
                tracks: vec![Track {
                    combine: Combine::Replace,
                    space: Space::Body,
                    unit: Unit::Meters,
                    enabled: true,
                    timing: Default::default(),
                    channel: Channel::Effector {
                        chain: ChainRef::RIGHT_ARM,
                        pole: None,
                        keys: vec![Key::all(0.0, target.to_array(), Interpolation::Linear)],
                        turn: Default::default(),
                    },
                }],
                ..Clip::default()
            };
            let mut after = Pose::rest();
            apply(&clip, 0.0, &rig, &mut after, &frames, None);
            track_handles(&clip, 0.0, &rig, &Pose::rest(), &after, &frames, None)[0]
        };

        let far = Vec3::new(0.3, 1.4, -5.0);
        let tip = handle_for(far).short_of.expect("a target five meters off was reached");
        let shoulder = rig.posed_bones(&Pose::rest(), &Transform::IDENTITY).into_iter().find(|bone| bone.name == bone::UPPER_ARM_R).unwrap().head;
        assert!((tip - shoulder).normalize().dot((far - shoulder).normalize()) > 0.99, "the tip is not toward the target");

        let near = shoulder + Vec3::new(0.0, -0.2, -0.3);
        assert_eq!(handle_for(near).short_of, None, "a target in reach was marked");
    }

    /// Fails if carrying a track into another frame moves anything at its keys: an arm keyed in the
    /// body's frame, over a weapon that moves, is carried into every other frame and back, and the
    /// hand and the weapon end up where they were.
    #[test]
    fn a_track_carried_into_another_frame_poses_the_same_at_its_keys() {
        use super::super::clip::Turn;
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let carry = Transform::from_xyz(0.0, 1.45, 0.0).with_rotation(Quat::from_rotation_y(0.3));
        let weapon = Transform::from_xyz(0.2, 1.25, -0.4).with_rotation(Quat::from_rotation_x(0.2));
        let frames = Frames { weapon: Some(weapon), ..Frames::standing(Transform::IDENTITY, carry, &ground) };
        let key = |at: f32, to: [Axis; 3]| Key { at, to, ease: Interpolation::Linear, space: None };
        let v = Axis::Value;
        let original = Clip {
            length: 1.0,
            tracks: vec![
                Track {
                    combine: Combine::Compose,
                    space: Space::Carry,
                    ..Track::of(Channel::Weapon {
                        keys: vec![key(0.0, [v(0.0); 3]), key(0.5, [v(0.1), v(-0.05), v(0.08)])],
                        turn: Turn::of(Combine::Replace, vec![key(0.5, [v(0.2), v(-0.3), v(0.1)])]),
                    })
                },
                Track {
                    space: Space::Body,
                    ..Track::of(Channel::Effector {
                        chain: ChainRef::LEFT_ARM,
                        pole: None,
                        keys: vec![
                            key(0.0, [v(-0.2), v(1.2), v(-0.3)]),
                            key(0.5, [Axis::Free, v(1.3), v(-0.35)]),
                            key(1.0, [v(-0.15), Axis::Ground { clearance: 1.1 }, v(-0.3)]),
                        ],
                        turn: Turn::of(Combine::Replace, vec![key(0.5, [v(0.4), Axis::Free, v(-0.2)])]),
                    })
                },
            ],
            ..Clip::default()
        };
        let how = Reframing { skeleton: &rig, before: &Pose::rest(), frames: &frames, weapon: Some(weapon), grips: [Transform::IDENTITY, Transform::from_xyz(0.0, 0.0, -0.25)] };
        let posed = |clip: &Clip, at: f32| {
            let mut pose = Pose::rest();
            let mut held = weapon;
            apply(clip, at, &rig, &mut pose, &frames, Some(&mut held));
            let hand = rig.posed_bone(&pose, &Transform::IDENTITY, rig.index_of(bone::HAND_L).unwrap());
            (hand.head, hand.rotation, held)
        };
        let bone = Space::Bone(super::super::clip::BoneRef(bone::CHEST));
        for (track, frame) in [
            (1, Space::Shoulders),
            (1, Space::Carry),
            (1, Space::Weapon),
            (1, bone),
            (0, Space::Body),
            (0, Space::Weapon),
        ] {
            let mut carried = original.clone();
            reframe(&mut carried, track, frame, &how);
            assert_eq!(carried.tracks[track].space, frame);
            let mut back = carried.clone();
            reframe(&mut back, track, original.tracks[track].space, &how);
            for at in [0.0, 0.5, 1.0] {
                let (hand, turned, held) = posed(&original, at);
                for (clip, name) in [(&carried, "carried"), (&back, "carried back")] {
                    let (moved, turned_now, held_now) = posed(clip, at);
                    assert!(moved.distance(hand) < 1e-3, "{name} into {frame:?}: the hand moved {} m at {at}", moved.distance(hand));
                    assert!(held_now.translation.distance(held.translation) < 1e-4, "{name} into {frame:?}: the weapon moved at {at}");
                    // The grip has no turn, so a turn lane carried there does nothing.
                    assert!(turned_now.angle_between(turned) < 1e-3, "{name} into {frame:?}: the hand turned at {at}");
                    assert!(held_now.rotation.angle_between(held.rotation) < 1e-3, "{name} into {frame:?}: the weapon turned at {at}");
                }
            }
        }

        // One key at a time: a key given a frame of its own is carried into it, and back to the track's.
        for frame in [Space::Shoulders, Space::Weapon, bone] {
            let mut keyed = original.clone();
            reframe_keys(&mut keyed, 1, &[(Lane::Place, 1), (Lane::Turn, 0)], Some(frame), &how);
            assert_eq!(keyed.tracks[1].channel.keys()[1].space, Some(frame));
            assert_eq!(keyed.tracks[1].channel.keys()[0].space, None, "a key not picked keeps the track's frame");
            let mut back = keyed.clone();
            reframe_keys(&mut back, 1, &[(Lane::Place, 1), (Lane::Turn, 0)], None, &how);
            assert_eq!(back.tracks[1].channel.keys()[1].space, None);
            for at in [0.0, 0.5, 1.0] {
                let (hand, turned, _) = posed(&original, at);
                for (clip, name) in [(&keyed, "a key carried"), (&back, "a key carried back")] {
                    let (moved, turned_now, _) = posed(clip, at);
                    assert!(moved.distance(hand) < 1e-3, "{name} into {frame:?}: the hand moved {} m at {at}", moved.distance(hand));
                    assert!(turned_now.angle_between(turned) < 1e-3, "{name} into {frame:?}: the hand turned at {at}");
                }
            }
        }

        // `apply` leaves a grip track to the hold, so the grip is checked by the point it names: an
        // offset from the support grip on the weapon as the tracks above move it.
        // The eye is not among the frames, so nothing is carried and the track stays where it was.
        let mut eyed = original.clone();
        assert!(!reframe(&mut eyed, 1, Space::Eye, &how));
        assert_eq!(eyed, original, "a refused change of frame changed the clip");

        let mut gripped = original.clone();
        assert!(reframe(&mut gripped, 1, Space::Grip, &how));
        let turn = gripped.tracks[1].channel.turn().unwrap();
        assert!(turn.keys.iter().all(|key| key.space == Some(Space::Body)), "a turn key went onto the grip, which has no turn");
        for (index, at) in [0.0, 0.5, 1.0].into_iter().enumerate() {
            let wanted = track_targets(&original, at, &rig, &Pose::rest(), &frames).into_iter().find(|(track, _)| *track == 1).unwrap().1;
            let (_, _, held) = posed(&Clip { tracks: original.tracks[..1].to_vec(), ..original.clone() }, at);
            let offset = Vec3::from_array(gripped.tracks[1].channel.keys()[index].to.map(|axis| axis.value().unwrap()));
            let grip = held.transform_point(how.grips[1].translation) + held.rotation * offset;
            assert!(grip.distance(wanted) < 1e-4, "the grip key names {grip}, not {wanted}, at {at}");
        }
    }

    /// Fails if the pole the editor draws is not the one set, or the bend it draws is not where the
    /// elbow went: square to the reach, on the set pole's side.
    #[test]
    fn a_set_pole_reads_back_with_the_bend_it_made() {
        use super::super::clip::Pole;
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let set = Vec3::new(1.0, -0.5, 0.3).normalize();
        let shoulder = rig.posed_bones(&Pose::rest(), &Transform::IDENTITY).into_iter().find(|bone| bone.name == bone::UPPER_ARM_R).unwrap().head;
        let target = shoulder + Vec3::new(0.05, -0.15, -0.35);
        let clip = Clip {
            length: 1.0,
            tracks: vec![Track {
                space: Space::Body,
                ..Track::of(Channel::Effector {
                    chain: ChainRef::RIGHT_ARM,
                    pole: Some(Pole::toward(set)),
                    keys: vec![Key::all(0.0, target.to_array(), Interpolation::Linear)],
                    turn: Default::default(),
                })
            }],
            ..Clip::default()
        };
        let mut after = Pose::rest();
        apply(&clip, 0.0, &rig, &mut after, &frames, None);
        let pole = track_handles(&clip, 0.0, &rig, &Pose::rest(), &after, &frames, None)[0].pole.expect("a pole reading");
        assert!(pole.set.dot(set) > 0.9999, "{} is not the pole set", pole.set);
        assert!(pole.from.distance(shoulder) < 1e-4, "drawn from {} rather than the shoulder", pole.from);
        let bends = pole.bends.expect("a bent arm");
        let reach = (target - shoulder).normalize();
        assert!(bends.dot(reach).abs() < 1e-3, "the bend is not square to the reach");
        assert!(bends.dot(set) > 0.0, "the elbow went away from the pole");
        assert!(pole.length > rig.anatomy().arm * 0.8, "{} is short of an arm", pole.length);
    }

    /// Fails if a ring's reading of a replacing turn is not the key's own angles: a free axis would
    /// then key a different turn from the one shown, and a drag would jump.
    #[test]
    fn a_turn_handle_reads_back_the_keyed_angles() {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let angles = [0.3, -0.4, 0.2];
        let turn = super::super::clip::Turn::of(Combine::Replace, vec![Key::all(0.0, angles, Interpolation::Linear)]);
        let track = |channel| Track { space: Space::Body, ..Track::of(channel) };
        let clip = Clip {
            length: 1.0,
            tracks: vec![
                track(Channel::Effector { chain: ChainRef::RIGHT_ARM, pole: None, keys: vec![], turn: turn.clone() }),
                track(Channel::Weapon { keys: vec![], turn }),
            ],
            ..Clip::default()
        };
        let mut after = Pose::rest();
        apply(&clip, 0.0, &rig, &mut after, &frames, None);
        let weapon = Transform::from_rotation(quat_from_euler(Vec3::from_array(angles)));
        let handles = track_handles(&clip, 0.0, &rig, &Pose::rest(), &after, &frames, Some(weapon));
        let wanted = quat_from_euler(Vec3::from_array(angles));
        for track in [0, 1] {
            let handle = handles.iter().find(|handle| handle.track == track && handle.lane == Lane::Turn).expect("a turn handle");
            let HandleKind::Turn { now, .. } = handle.kind else { panic!("a turn lane's handle is a ring") };
            assert!(now.angle_between(wanted) < 1e-4, "track {track}: {now} is not {wanted}");
        }
    }

    /// Re-solving onto an unchanged tip rewrites the roll, so a silent clip
    /// slowly rolls a limb over.
    #[test]
    fn a_wholly_free_track_leaves_the_pose_exactly_alone() {
        let rig = default_humanoid().clone();
        let clip = Clip {
            length: 1.0,
            tracks: vec![Track {
                combine: Combine::Replace,
                space: Space::Body,
                unit: Unit::Meters,
                enabled: true,
                timing: Default::default(),
                channel: Channel::Effector {
                    chain: ChainRef::RIGHT_ARM,
                    pole: None,
                    keys: vec![Key {
                        at: 0.0,
                        to: [Axis::Free; 3],
                        ease: Interpolation::Linear,
                        space: None,
                    }],
                    turn: Default::default(),
                },
            }],
            ..Clip::default()
        };

        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);

        let before = Pose::rest().with(bone::UPPER_ARM_R, Quat::from_rotation_x(0.3));
        let mut pose = before.clone();
        apply(&clip, 0.0, &rig, &mut pose, &frames, None);

        // Exact: nothing should have run.
        assert_eq!(
            pose.joint(bone::UPPER_ARM_R),
            before.joint(bone::UPPER_ARM_R),
            "a wholly free track moved a joint"
        );
    }

    /// A `Replace` key turning one axis must not zero the other two.
    #[test]
    fn a_rotation_key_that_frees_an_axis_leaves_it_alone() {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);

        let mut clip = Clip {
            length: 1.0,
            tracks: vec![Track::rotation(bone::CHEST)],
            ..Clip::default()
        };
        let Channel::Rotation { keys, .. } = &mut clip.tracks[0].channel else { unreachable!() };
        keys.push(Key {
            at: 0.0,
            to: [Axis::Value(0.3), Axis::Free, Axis::Free],
            ease: Interpolation::Linear,
            space: None,
        });

        let beneath = quat_from_euler(Vec3::new(-0.9, 0.4, -0.25));
        let mut pose = Pose::rest().with(bone::CHEST, beneath);
        apply(&clip, 0.0, &rig, &mut pose, &frames, None);

        let after = crate::common::rotation::euler_from_quat(pose.joint(bone::CHEST));
        assert!((after.x - 0.3).abs() < 1e-4, "the keyed axis did not take: {after:?}");
        assert!((after.y - 0.4).abs() < 1e-4, "a free axis was overwritten: {after:?}");
        assert!((after.z + 0.25).abs() < 1e-4, "a free axis was overwritten: {after:?}");
    }

    /// Under `Compose`, keeping the angle beneath would double it.
    #[test]
    fn a_composed_rotation_key_turns_a_free_axis_by_nothing() {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);

        let mut clip = Clip {
            length: 1.0,
            tracks: vec![Track {
                combine: Combine::Compose,
                ..Track::rotation(bone::CHEST)
            }],
            ..Clip::default()
        };
        let Channel::Rotation { keys, .. } = &mut clip.tracks[0].channel else { unreachable!() };
        keys.push(Key {
            at: 0.0,
            to: [Axis::Value(0.2), Axis::Free, Axis::Free],
            ease: Interpolation::Linear,
            space: None,
        });

        let beneath = quat_from_euler(Vec3::new(0.0, 0.5, 0.0));
        let mut pose = Pose::rest().with(bone::CHEST, beneath);
        apply(&clip, 0.0, &rig, &mut pose, &frames, None);

        let wanted = beneath * quat_from_euler(Vec3::new(0.2, 0.0, 0.0));
        assert!(
            pose.joint(bone::CHEST).abs_diff_eq(wanted, 1e-5),
            "a free axis contributed a turn of its own",
        );
    }

    /// Keying a fresh track must not move a body.
    #[test]
    fn keying_an_empty_track_changes_no_pose() {
        let mut channel = Channel::Rotation {
            bone: bone::CHEST.to_string(),
            keys: Vec::new(),
        };
        key_the_channel(&mut channel, 0.5, 1.0, false);

        let Channel::Rotation { keys, .. } = &channel else { unreachable!() };
        assert_eq!(keys[0].to, [Axis::Free; 3], "a fresh key had an opinion");
    }

    #[test]
    fn a_disabled_track_does_nothing() {
        let rig = default_humanoid().clone();
        let mut clip = Clip {
            length: 1.0,
            tracks: vec![Track {
                enabled: false,
                timing: Default::default(),
                ..Track::rotation(bone::CHEST)
            }],
            ..Clip::default()
        };
        let Channel::Rotation { keys, .. } = &mut clip.tracks[0].channel else {
            unreachable!()
        };
        keys.push(Key::all(0.0, [0.5, 0.0, 0.0], Interpolation::Linear));

        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let mut pose = Pose::rest();
        apply(&clip, 0.0, &rig, &mut pose, &frames, None);

        assert_eq!(pose.joint(bone::CHEST), Quat::IDENTITY);
    }

    #[test]
    fn compose_builds_on_what_was_there_and_replace_does_not() {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let beneath = Quat::from_rotation_x(0.2);
        let turn = [0.3_f32, 0.0, 0.0];

        let build = |combine| {
            let mut clip = Clip { length: 1.0, tracks: vec![Track { combine, ..Track::rotation(bone::CHEST) }], ..Clip::default() };
            let Channel::Rotation { keys, .. } = &mut clip.tracks[0].channel else { unreachable!() };
            keys.push(Key::all(0.0, turn, Interpolation::Linear));
            clip
        };

        let mut replaced = Pose::rest().with(bone::CHEST, beneath);
        apply(&build(Combine::Replace), 0.0, &rig, &mut replaced, &frames, None);

        let mut composed = Pose::rest().with(bone::CHEST, beneath);
        apply(&build(Combine::Compose), 0.0, &rig, &mut composed, &frames, None);

        let authored = quat_from_euler(Vec3::from_array(turn));
        assert!(replaced.joint(bone::CHEST).abs_diff_eq(authored, 1e-5));
        assert!(composed.joint(bone::CHEST).abs_diff_eq(beneath * authored, 1e-5));
    }

    /// One mistyped bone must not blank the whole clip.
    #[test]
    fn a_clip_naming_an_unknown_bone_still_plays_its_other_tracks() {
        let rig = default_humanoid().clone();
        let mut clip = Clip {
            length: 1.0,
            tracks: vec![Track::rotation("elbow.q"), Track::rotation(bone::CHEST)],
            ..Clip::default()
        };
        for track in &mut clip.tracks {
            let Channel::Rotation { keys, .. } = &mut track.channel else { unreachable!() };
            keys.push(Key::all(0.0, [0.4, 0.0, 0.0], Interpolation::Linear));
        }

        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let mut pose = Pose::rest();
        apply(&clip, 0.0, &rig, &mut pose, &frames, None);

        assert_ne!(pose.joint(bone::CHEST), Quat::IDENTITY, "the good track did not play");
    }

    #[test]
    fn a_weapon_track_moves_the_weapon() {
        let rig = default_humanoid().clone();
        let clip = Clip {
            length: 1.0,
            tracks: vec![Track {
                combine: Combine::Compose,
                space: Space::Carry,
                unit: Unit::Meters,
                enabled: true,
                timing: Default::default(),
                channel: Channel::Weapon {
                    keys: vec![Key {
                        at: 0.0,
                        to: [Axis::Free, Axis::Value(-0.2), Axis::Free],
                        ease: Interpolation::Linear,
                        space: None,
                    }],
                    turn: Default::default(),
                },
            }],
            ..Clip::default()
        };

        let ground = |_: Vec3| 0.0;
        let frames = Frames {
            body: Transform::IDENTITY,
            carry: Transform::IDENTITY,
            weapon: Some(Transform::IDENTITY),
            eye: None,
            ground: &ground,
            footfalls: None,
        };

        let mut placed = Transform::IDENTITY;
        let mut pose = Pose::rest();
        apply(&clip, 0.0, &rig, &mut pose, &frames, Some(&mut placed));

        assert!((placed.translation.y + 0.2).abs() < 1e-5, "the weapon did not dip: {placed:?}");
    }

    #[test]
    fn a_weapon_track_on_an_empty_hand_does_nothing() {
        let rig = default_humanoid().clone();
        let clip = Clip {
            length: 1.0,
            tracks: vec![Track {
                combine: Combine::Compose,
                space: Space::Weapon,
                unit: Unit::Meters,
                enabled: true,
                timing: Default::default(),
                channel: Channel::Weapon {
                    keys: vec![Key { at: 0.0, to: [Axis::Value(1.0); 3], ease: Interpolation::Linear, space: None }],
                    turn: Default::default(),
                },
            }],
            ..Clip::default()
        };

        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let mut pose = Pose::rest();
        apply(&clip, 0.0, &rig, &mut pose, &frames, None);
        assert!(pose.posed_joints().next().is_none());
    }

    /// A key landing on a default would jump the body when added.
    #[test]
    fn inserting_a_key_holds_what_the_track_already_said() {
        let mut channel = Channel::Weapon {
            keys: vec![
                Key { at: 0.0, to: [Axis::Value(0.0), Axis::Free, Axis::Free], ease: Interpolation::Linear, space: None },
                Key { at: 1.0, to: [Axis::Value(1.0), Axis::Free, Axis::Free], ease: Interpolation::Linear, space: None },
            ],
            turn: Default::default(),
        };

        let before = sample_key(
            match &channel { Channel::Weapon { keys, .. } => keys, _ => unreachable!() },
            0.25, 1.0, false,
        );

        let landed = key_the_channel(&mut channel, 0.25, 1.0, false);

        let Channel::Weapon { keys, .. } = &channel else { unreachable!() };
        assert_eq!(keys.len(), 3, "the key was not added");
        assert_eq!(keys[landed].at, 0.25, "the key did not land where it was asked for");
        assert_eq!(
            Some(keys[landed].to), before,
            "adding a key changed what the track said at that moment",
        );
    }

    #[test]
    fn inserting_a_key_does_not_bend_the_curve_around_it() {
        let keys = vec![
            Key { at: 0.0, to: [Axis::Value(0.0), Axis::Free, Axis::Free], ease: Interpolation::Linear, space: None },
            Key { at: 1.0, to: [Axis::Value(1.0), Axis::Free, Axis::Free], ease: Interpolation::Linear, space: None },
        ];
        let before: Vec<f32> = (0..=20)
            .map(|step| {
                sample_key(&keys, step as f32 / 20.0, 1.0, false).unwrap()[0].value().unwrap()
            })
            .collect();

        let mut channel = Channel::Weapon { keys, turn: Default::default() };
        key_the_channel(&mut channel, 0.25, 1.0, false);
        let Channel::Weapon { keys, .. } = &channel else { unreachable!() };

        for (step, was) in before.iter().enumerate() {
            let now = sample_key(keys, step as f32 / 20.0, 1.0, false).unwrap()[0]
                .value()
                .unwrap();
            assert!(
                (now - was).abs() < 1e-5,
                "adding a key moved the curve at {}: {was} became {now}",
                step as f32 / 20.0,
            );
        }
    }

    /// A grip track moves its hand by how much its clip shows; a clip above
    /// that keys no hand leaves the hand where the one beneath put it.
    #[test]
    fn a_grip_offset_blends_and_an_unkeyed_clip_leaves_it() {
        let rig = default_humanoid().clone();
        let mut clips = Assets::<Clip>::default();
        let reach = clips.add(Clip {
            length: 1.0,
            tracks: vec![Track {
                space: Space::Grip,
                channel: Channel::Effector {
                    chain: ChainRef::LEFT_ARM,
                    pole: None,
                    keys: vec![Key::all(0.0, [0.0, -0.1, 0.2], Interpolation::Linear)],
                    turn: Default::default(),
                },
                ..Track::rotation(bone::CHEST)
            }],
            ..Clip::default()
        });
        let kick = clips.add(Clip { length: 1.0, ..Clip::default() });

        let full = grip_offsets(&ClipStack(vec![Playing::new(Layer::Weapon, reach.clone(), 0.0)]), &clips, &rig);
        assert_eq!(full.offsets, [Vec3::ZERO, Vec3::new(0.0, -0.1, 0.2)], "the trigger hand moved, or the support did not");
        assert_eq!(full.taken, [0.0, 1.0]);

        let half = grip_offsets(
            &ClipStack(vec![Playing { weight: 0.5, ..Playing::new(Layer::Weapon, reach.clone(), 0.0) }]),
            &clips,
            &rig,
        );
        assert!((half[1] - Vec3::new(0.0, -0.05, 0.1)).length() < 1e-6, "{}", half[1]);
        assert!((half.taken[1] - 0.5).abs() < 1e-6);

        let both = grip_offsets(
            &ClipStack(vec![
                Playing { weight: 0.5, ..Playing::new(Layer::Weapon, reach.clone(), 0.0) },
                Playing { weight: 0.5, ..Playing::new(Layer::Weapon, reach.clone(), 0.0) },
            ]),
            &clips,
            &rig,
        );
        let average = both.offsets[1] / both.taken[1];
        assert!((average - Vec3::new(0.0, -0.1, 0.2)).length() < 1e-6, "{average}");

        let under_a_kick = grip_offsets(
            &ClipStack(vec![
                Playing::new(Layer::Weapon, reach, 0.0),
                Playing::new(Layer::Weapon, kick, 0.0),
            ]),
            &clips,
            &rig,
        );
        assert_eq!(under_a_kick, full, "a clip keying no hand snapped it back to the grip");
    }

    #[test]
    fn a_layer_shows_as_much_of_itself_as_its_weight() {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);

        let mut clip = Clip { length: 1.0, tracks: vec![Track::rotation(bone::CHEST)], ..Clip::default() };
        let Channel::Rotation { keys, .. } = &mut clip.tracks[0].channel else { unreachable!() };
        keys.push(Key::all(0.0, [0.6, 0.0, 0.0], Interpolation::Linear));
        let mut clips = Assets::<Clip>::default();
        let clip = clips.add(clip);

        let full = {
            let mut pose = Pose::rest();
            apply_stack(
                &ClipStack(vec![Playing::new(Layer::Locomotion, clip.clone(), 0.0)]),
                &clips, &rig, &mut pose, &frames, None,
            );
            pose.joint(bone::CHEST)
        };

        let half = {
            let mut pose = Pose::rest();
            apply_stack(
                &ClipStack(vec![Playing { weight: 0.5, ..Playing::new(Layer::Locomotion, clip.clone(), 0.0) }]),
                &clips, &rig, &mut pose, &frames, None,
            );
            pose.joint(bone::CHEST)
        };

        let gentle = {
            let mut pose = Pose::rest();
            apply_stack(
                &ClipStack(vec![Playing { strength: 0.5, ..Playing::new(Layer::Locomotion, clip.clone(), 0.0) }]),
                &clips, &rig, &mut pose, &frames, None,
            );
            pose.joint(bone::CHEST)
        };
        assert!(gentle.angle_between(half) < 1e-5, "half strength is not half weight's pose");

        let none = {
            let mut pose = Pose::rest();
            apply_stack(
                &ClipStack(vec![Playing { weight: 0.0, ..Playing::new(Layer::Locomotion, clip, 0.0) }]),
                &clips, &rig, &mut pose, &frames, None,
            );
            pose.joint(bone::CHEST)
        };

        assert_eq!(none, Quat::IDENTITY, "a weightless layer showed");
        assert!(half.angle_between(Quat::IDENTITY) < full.angle_between(Quat::IDENTITY));
        assert!(half.angle_between(Quat::IDENTITY) > 1e-3, "a half-weight layer did not show at all");
    }

    /// Whatever order a stack is in, the higher layer wins a region it claims,
    /// and a lower layer still plays where nothing outranks it.
    #[test]
    fn a_higher_layer_wins_what_it_claims_and_nothing_else() {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let turning = |bones: &[(&str, f32)]| {
            let tracks = bones
                .iter()
                .map(|(bone, angle)| {
                    let mut track = Track::rotation(*bone);
                    let Channel::Rotation { keys, .. } = &mut track.channel else { unreachable!() };
                    keys.push(Key::all(0.0, [*angle, 0.0, 0.0], Interpolation::Linear));
                    track
                })
                .collect();
            Clip { length: 1.0, tracks, ..Clip::default() }
        };
        let mut clips = Assets::<Clip>::default();
        let below = clips.add(turning(&[(bone::CHEST, 0.6), (bone::THIGH_L, 0.4)]));
        let above = clips.add(turning(&[(bone::CHEST, 0.2)]));

        let mut pose = Pose::rest();
        let stack = ClipStack(vec![
            Playing { claims: Regions::TORSO, ..Playing::new(Layer::Humiliation, above, 0.0) },
            Playing::new(Layer::Locomotion, below, 0.0),
        ]);
        apply_stack(&stack, &clips, &rig, &mut pose, &frames, None);

        let angle = |joint| pose.joint(joint).angle_between(Quat::IDENTITY);
        assert!((angle(bone::CHEST) - 0.2).abs() < 1e-4, "the lower layer won the chest");
        assert!((angle(bone::THIGH_L) - 0.4).abs() < 1e-4, "the higher layer masked a leg it never claimed");
        assert_eq!(stack.owner(Regions::TORSO), Some(Layer::Humiliation));
        assert_eq!(stack.owner(Regions::LEGS), Some(Layer::Locomotion));
    }

    /// In over its blend, out over its blend, then off the stack; a layer
    /// with no blend snaps both ways.
    #[test]
    fn a_clip_fades_in_and_out_at_its_layers_blend() {
        let mut clips = Assets::<Clip>::default();
        let clip = clips.add(Clip::default());
        let blends = LayerBlends(
            [(Layer::Humiliation, Blend { blend_in: 0.2, blend_out: 0.4 })].into_iter().collect(),
        );
        let wanted = Some((Layer::Humiliation, &clip));
        let ours = |layer| layer == Layer::Humiliation;

        let mut stack = ClipStack::default();
        stack.keep(ours, wanted);
        assert_eq!(stack.0[0].weight, 0.0, "a clip came in already showing");
        stack.fade(0.1, &clips, &blends);
        assert!((stack.0[0].weight - 0.5).abs() < 1e-5, "{}", stack.0[0].weight);
        stack.fade(0.1, &clips, &blends);
        assert_eq!(stack.0[0].weight, 1.0);

        stack.keep(ours, None);
        stack.fade(0.2, &clips, &blends);
        assert!((stack.0[0].weight - 0.5).abs() < 1e-5, "{}", stack.0[0].weight);
        assert!((stack.0[0].time - 0.2).abs() < 1e-5, "a leaving clip stopped its clock");

        // Wanted back halfway out: the same clip returns, from where it was.
        stack.keep(ours, wanted);
        assert_eq!(stack.0.len(), 1, "a second copy was brought in");
        stack.fade(0.05, &clips, &blends);
        assert!((stack.0[0].weight - 0.75).abs() < 1e-5, "{}", stack.0[0].weight);

        stack.keep(ours, None);
        stack.fade(1.0, &clips, &blends);
        assert!(stack.0.is_empty(), "a faded-out clip stayed on the stack");

        let mut snapping = ClipStack::default();
        snapping.keep(ours, wanted);
        snapping.fade(1e-3, &clips, &LayerBlends::default());
        assert_eq!(snapping.0[0].weight, 1.0, "a layer with no blend faded");
    }

    /// A layer fading in masks nothing, so it blends over what is beneath.
    #[test]
    fn a_layer_fading_in_shows_over_the_one_beneath() {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let mut clips = Assets::<Clip>::default();
        let below = clips.add(chest_turned_by(0.6));
        let above = clips.add(chest_turned_by(0.2));

        let mut pose = Pose::rest();
        let stack = ClipStack(vec![
            Playing { weight: 0.5, ..Playing::new(Layer::Humiliation, above, 0.0) },
            Playing::new(Layer::Locomotion, below, 0.0),
        ]);
        apply_stack(&stack, &clips, &rig, &mut pose, &frames, None);
        let angle = pose.joint(bone::CHEST).angle_between(Quat::IDENTITY);
        assert!((angle - 0.4).abs() < 1e-3, "halfway from 0.6 to 0.2 should be 0.4, not {angle}");
    }

    /// A weapon clip keying a leg is outside its layer's claim and says so;
    /// one keying an arm and the weapon is not.
    #[test]
    fn a_track_outside_the_claim_is_found_and_the_claim_is_named() {
        let mut clip = chest_turned_by(0.1);
        clip.tracks.push(Track::rotation(bone::THIGH_L));
        clip.tracks.push(Track::rotation(bone::FOREARM_R));
        clip.tracks.push(Track::rotation("not a bone"));
        let claims = Layer::Weapon.claims();
        assert_eq!(claims.uncovered_tracks(&clip, default_humanoid()), vec![0, 1], "the chest and the thigh are not the weapon's");
        assert_eq!(claims.names().collect::<Vec<_>>(), ["arm.l", "arm.r", "weapon"]);
        for (region, name) in Regions::NAMED {
            assert_eq!(Regions::named(name), Some(region));
        }
    }

    fn chest_turned_by(angle: f32) -> Clip {
        let mut clip = Clip { length: 1.0, tracks: vec![Track::rotation(bone::CHEST)], ..Clip::default() };
        let Channel::Rotation { keys, .. } = &mut clip.tracks[0].channel else { unreachable!() };
        keys.push(Key::all(0.0, [angle, 0.0, 0.0], Interpolation::Linear));
        clip
    }

    /// **Updating a clip is inserting it under the handle it already has.** A
    /// stack built once goes on playing whatever that handle now holds, so a
    /// saved or re-sent clip reaches every body playing it without anybody
    /// rebuilding a stack or copying a clip onto it each frame.
    #[test]
    fn a_clip_reinserted_under_its_handle_is_what_plays_next() {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);

        let mut clips = Assets::<Clip>::default();
        let handle = clips.add(chest_turned_by(0.2));
        let stack = ClipStack(vec![Playing::new(Layer::Locomotion, handle.clone(), 0.0)]);

        let chest = |clips: &Assets<Clip>| {
            let mut pose = Pose::rest();
            apply_stack(&stack, clips, &rig, &mut pose, &frames, None);
            pose.joint(bone::CHEST)
        };

        let before = chest(&clips);
        clips.insert(handle.id(), chest_turned_by(0.6)).unwrap();
        let after = chest(&clips);

        assert!(
            after.angle_between(Quat::IDENTITY) > before.angle_between(Quat::IDENTITY) + 0.3,
            "the stack went on playing the clip it was built with: {before} then {after}",
        );
    }

    /// A handle with nothing behind it plays nothing, rather than panicking —
    /// the same "key on absence" every other lookup on a body follows.
    #[test]
    fn a_handle_whose_clip_is_gone_plays_nothing() {
        let rig = default_humanoid().clone();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);

        let mut clips = Assets::<Clip>::default();
        let handle = clips.add(chest_turned_by(0.6));
        clips.remove(&handle);

        let mut pose = Pose::rest();
        apply_stack(
            &ClipStack(vec![Playing::new(Layer::Locomotion, handle, 0.0)]),
            &clips, &rig, &mut pose, &frames, None,
        );
        assert_eq!(pose.joint(bone::CHEST), Quat::IDENTITY);
    }

    fn weighing(controller: Controller, keyed: f32) -> Clip {
        let mut track = Track::rotation(bone::CHEST);
        track.channel = Channel::Weight { controller, keys: vec![Key::all(0.0, [keyed, 0.0, 0.0], Interpolation::Linear)] };
        Clip { length: 1.0, tracks: vec![track], ..Clip::default() }
    }

    /// A weight is blended over the one beneath by how far its clip is shown, and a layer above
    /// claiming what the controller moves masks it.
    #[test]
    fn a_weight_track_turns_a_controller_down() {
        let mut clips = Assets::<Clip>::default();
        let loose = clips.add(weighing(Controller::Plant, 0.0));
        let stack = |playing: Vec<Playing>| ClipStack(playing);

        assert_eq!(controller_weight(&stack(vec![]), &clips, Controller::Plant), 1.0);
        let full = stack(vec![Playing::new(Layer::Weapon, loose.clone(), 0.0)]);
        assert_eq!(controller_weight(&full, &clips, Controller::Plant), 0.0);
        assert_eq!(controller_weight(&full, &clips, Controller::Look), 1.0, "a plant weight turned the look down");

        let half = stack(vec![Playing { weight: 0.5, ..Playing::new(Layer::Weapon, loose.clone(), 0.0) }]);
        assert!((controller_weight(&half, &clips, Controller::Plant) - 0.5).abs() < 1e-6);

        let still = clips.add(Clip { length: 1.0, ..Clip::default() });
        let masked = stack(vec![
            Playing::new(Layer::Weapon, loose, 0.0),
            Playing { claims: Regions::LEGS, ..Playing::new(Layer::Taunt, still, 0.0) },
        ]);
        assert_eq!(controller_weight(&masked, &clips, Controller::Plant), 1.0, "a claim above did not mask the weight");
    }

    /// A bone turned to look at a point points at it, within its joint.
    #[test]
    fn a_look_at_track_points_a_bone_at_its_target() {
        let rig = default_humanoid().clone();
        let root = Transform::IDENTITY;
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(root, root, &ground);
        let shoulder = rig.posed_bone(&Pose::rest(), &root, rig.index_of(bone::UPPER_ARM_R).unwrap()).head;
        let target = shoulder + Vec3::new(0.2, 0.1, -0.5);

        let mut track = Track::rotation(bone::UPPER_ARM_R);
        track.channel = Channel::LookAt {
            bone: bone::UPPER_ARM_R.into(),
            keys: vec![Key::all(0.0, target.to_array(), Interpolation::Linear)],
        };
        let clip = Clip { length: 1.0, tracks: vec![track], ..Clip::default() };
        let drawn = track_targets(&clip, 0.0, &rig, &Pose::rest(), &frames);
        assert!(matches!(drawn[..], [(0, at)] if at.distance(target) < 1e-5), "the editor would draw {drawn:?}");
        let mut pose = Pose::rest();
        apply(&clip, 0.0, &rig, &mut pose, &frames, None);

        let arm = rig.posed_bone(&pose, &root, rig.index_of(bone::UPPER_ARM_R).unwrap());
        let along = (arm.tail - arm.head).normalize();
        assert!(along.dot((target - shoulder).normalize()) > 0.999, "the arm points along {along}");
    }

    fn spline_keys(keys: &[(f32, f32)]) -> Vec<Key> {
        keys.iter().map(|(at, value)| Key::all(*at, [*value, 0.0, 0.0], Interpolation::Spline)).collect()
    }

    fn sampled(keys: &[Key], time: f32, looping: bool) -> f32 {
        match sample_key(keys, time, 1.0, looping) {
            Some([Axis::Value(value), ..]) => value,
            other => panic!("sampled {other:?}"),
        }
    }

    /// A spline lands on every key, and crosses each at one speed, however unevenly the keys
    /// are spaced and round a loop's seam too. Any other curve either stops or turns a corner.
    #[test]
    fn a_spline_runs_through_its_keys_without_a_change_of_speed() {
        let keys = spline_keys(&[(0.1, 0.0), (0.25, 1.0), (0.7, -0.5), (0.8, 0.2)]);
        // Short, since the curve bends hard between close keys and a step mixes the bend in.
        let d = 1e-4;
        for looping in [true, false] {
            for key in &keys {
                let Axis::Value(value) = key.to[0] else { unreachable!() };
                assert!((sampled(&keys, key.at, looping) - value).abs() < 1e-5, "missed the key at {}", key.at);
            }
            // The inner keys, and on a loop the first and last, which border the seam.
            let crossed: Vec<f32> = match looping {
                true => keys.iter().map(|key| key.at).collect(),
                false => keys[1..keys.len() - 1].iter().map(|key| key.at).collect(),
            };
            for at in crossed {
                let before = (sampled(&keys, at, looping) - sampled(&keys, at - d, looping)) / d;
                let after = (sampled(&keys, at + d, looping) - sampled(&keys, at, looping)) / d;
                assert!(
                    (before - after).abs() < 0.05 * before.abs().max(after.abs()).max(1.0),
                    "looping {looping}: at {at} the speed goes from {before} to {after}"
                );
            }
        }
        // A one-shot still holds its ends.
        assert_eq!(sampled(&keys, 0.0, false), 0.0);
        assert_eq!(sampled(&keys, 1.0, false), 0.2);
    }

    /// A spline key next to a key of another kind takes no slope from it.
    #[test]
    fn a_spline_beside_a_ground_key_stays_a_value() {
        let mut keys = spline_keys(&[(0.0, 0.0), (0.5, 1.0), (1.0, 2.0)]);
        keys[2].to[0] = Axis::Ground { clearance: 0.1 };
        let mid = sampled(&keys, 0.25, false);
        assert!(mid > 0.0 && mid < 1.0, "{mid}");
    }

    /// Fails if a handle sits anywhere but where `apply` put the thing, or if a unit dragged on a
    /// move handle is not `scale` meters along its frame's axis.
    #[test]
    fn a_handle_says_how_its_key_moves_the_pose() {
        let rig = default_humanoid().clone();
        let key = |to: [f32; 3]| Key::all(0.0, to, Interpolation::Linear);
        let carry = Transform::from_xyz(0.1, 1.4, 0.0).with_rotation(Quat::from_rotation_y(0.4));
        let clip_with = |x: f32| Clip {
            length: 1.0,
            tracks: vec![
                Track::of(Channel::Rotation { bone: bone::UPPER_ARM_R.into(), keys: vec![key([0.3, 0.2, -0.1])] }),
                Track {
                    space: Space::Carry,
                    unit: Unit::ArmLengths,
                    ..Track::of(Channel::Effector { chain: ChainRef::LEFT_ARM, pole: None, keys: vec![key([x, -0.3, -0.4])], turn: Default::default() })
                },
            ],
            ..Clip::default()
        };
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, carry, &ground);
        let before = Pose::rest();
        let handles_at = |x: f32| {
            let clip = clip_with(x);
            let mut after = before.clone();
            apply(&clip, 0.0, &rig, &mut after, &frames, None);
            (track_handles(&clip, 0.0, &rig, &before, &after, &frames, None), after)
        };
        let (handles, after) = handles_at(0.1);

        let arm = rig.index_of(bone::UPPER_ARM_R).unwrap();
        let posed = rig.posed_bone(&after, &frames.body, arm);
        let HandleKind::Turn { frame, now } = handles[0].kind else { panic!("a rotation turns") };
        assert!(handles[0].at.distance(posed.head) < 1e-5);
        assert!((frame * now).angle_between(posed.rotation) < 1e-5, "frame and now make the bone's turn");
        assert!(now.angle_between(quat_from_euler(Vec3::new(0.3, 0.2, -0.1))) < 1e-5, "now is the key's angles");

        let HandleKind::Move { frame, scale, .. } = handles[1].kind else { panic!("an effector moves") };
        assert_eq!(scale, meters_per(Unit::ArmLengths, &rig));
        let (moved, _) = handles_at(0.2);
        let shift = moved[1].at - handles[1].at;
        let wanted = frame * Vec3::X * 0.1 * scale;
        assert!(shift.distance(wanted) < 1e-5, "{shift} is not {wanted}");
    }

    /// The flash's deploy: keys written with angles a turn apart turn the short way. A spline bends
    /// through the keys either side, so it may turn a little further, but never round the long way.
    #[test]
    fn a_turn_takes_the_shortest_arc() {
        let angles = [[-1.5620697, -3.1415832, 2.9670596], [-1.5620697, 3.1415927, -2.9680293], [-0.4680066, 0.0, -0.2147676]];
        for ease in Interpolation::ALL.iter().copied().filter(|ease| *ease != Interpolation::Step) {
            let keys: Vec<Key> = [0.0, 0.1, 0.25]
                .into_iter()
                .zip(angles)
                .map(|(at, to)| Key::all(at, to, ease))
                .collect();
            let turn = |key: &Key| Some(quat_from_euler(angles_onto(key.to)));
            for (from, to) in [(0, 1), (1, 2)] {
                let (start, end) = (keys[from].at, keys[to].at);
                let whole = quat_from_euler(Vec3::from_array(angles[from])).angle_between(quat_from_euler(Vec3::from_array(angles[to])));
                let mut previous = sample_turn(&keys, start, 0.25, false, turn).expect("a turn");
                let mut travelled = 0.0;
                for step in 1..=50 {
                    let now = sample_turn(&keys, start + (end - start) * step as f32 / 50.0, 0.25, false, turn).expect("a turn");
                    travelled += previous.angle_between(now);
                    previous = now;
                }
                let allowed = if ease == Interpolation::Spline { 1.25 } else { 1.001 };
                assert!(
                    travelled < whole * allowed + 1e-3,
                    "{ease:?}: keys {from} to {to} turned {travelled} rad where {whole} rad was the way",
                );
            }
        }
    }

    /// Set Key on a key adds no second key at its time.
    #[test]
    fn keying_where_a_key_stands_adds_none() {
        let mut channel = Channel::Weapon { keys: keys(&[0.0, 0.5, 1.0]), turn: Default::default() };
        let index = key_the_channel(&mut channel, 0.5, 1.0, false);
        assert_eq!(index, 1);
        assert_eq!(channel.keys().len(), 3);
    }
}

