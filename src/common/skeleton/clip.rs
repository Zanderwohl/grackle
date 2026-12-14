//! Animation clips as data.
//!
//! A key holds a target, not a value: what to move, where, in which [`Space`]
//! and [`Unit`], per axis. Points are in leg- or arm-lengths for the same
//! reason [`FootOffset`] and [`HoldSpec::carry`] are: a point in meters is
//! right for one build only. The per-axis shape mirrors the map editor's
//! `PointRef`.
//!
//! A clip is sparse: a channel with no keys samples to `None`, not a default,
//! so a layer never overwrites the one beneath it with zeros. Absence means
//! rest, as in [`Pose`].
//!
//! [`Channel`] is internally tagged and [`Axis`] needs `deserialize_any`, so
//! neither survives postcard; the failure is silent, on the receive side.
//! Clips reach clients as the text of the `.gpp` holding them, and nothing
//! here is registered as a message (`a_clip_would_not_survive_the_wire`).
//!
//! [`FootOffset`]: super::gait::FootOffset
//! [`HoldSpec::carry`]: crate::prop::hold::HoldSpec::carry
//! [`Pose`]: super::rig::Pose

use std::collections::BTreeMap;
use std::fmt;

use bevy::asset::Asset;
use bevy::reflect::TypePath;
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::interpolation::Interpolation;

fn one() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

/// Where a point is measured from.
///
/// The frames are supplied by the caller (`play::Frames`) so a clip can be
/// sampled in a unit test with no `World`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Space {
    /// The body's own frame: origin at the feet, `+X` its right, `-Z` the way
    /// it faces.
    #[default]
    Body,
    /// The point between the shoulders, turned by the aim.
    Carry,
    /// The same point, turned with the body and not the aim: for hands up or
    /// a wave, which should not tilt as the player looks up.
    Shoulders,
    /// The weapon's frame, origin at its grip. A target here stays on the weapon
    /// through a recoil.
    Weapon,
    /// The eye, for a viewmodel clip.
    Eye,
    /// An arm's own grip on the weapon: origin where that hand holds, axes the
    /// weapon's. An arm effector here moves the grip rather than the hand, so
    /// a key at zero is holding and a reload can take the support hand to a
    /// magazine and back. Read by the grip, never solved by the clip.
    Grip,
    /// A bone's tail, turned with the bone as the pose has it then: a jaw, a tail tip, any part of
    /// a rig the frames above do not name.
    Bone(BoneRef),
}

/// A procedural pass a [`Channel::Weight`] track turns down: each acts on what the rig publishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Controller {
    /// The feet held on the floor.
    Plant,
    /// The look bones following the aim's pitch.
    Look,
    /// The hands on the weapon.
    Hold,
}

impl Controller {
    pub const ALL: [Controller; 3] = [Controller::Plant, Controller::Look, Controller::Hold];

    pub fn name_key(self) -> &'static str {
        match self {
            Controller::Plant => "anim.controller.plant",
            Controller::Look => "anim.controller.look",
            Controller::Hold => "anim.controller.hold",
        }
    }
}

/// A bone by name, interned so a [`Space`] naming one stays `Copy`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BoneRef(pub &'static str);

impl BoneRef {
    pub fn named(name: &str) -> BoneRef {
        BoneRef(super::rig::intern(name))
    }
}

impl Serialize for BoneRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0)
    }
}

impl<'de> Deserialize<'de> for BoneRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<BoneRef, D::Error> {
        String::deserialize(deserializer).map(|name| BoneRef::named(&name))
    }
}

/// What a number on a key is measured in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    #[default]
    Meters,
    LegLengths,
    ArmLengths,
    HipHeights,
}

/// What drives a clip's time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Clock {
    /// Seconds since this performance started. A fire, a reload, a deploy.
    #[default]
    Seconds,
    /// The body's stride, wrapping at 1. A walk, a run.
    Stride,
    /// The shared clock plus the body's own phase, wrapping at `length`. The
    /// per-body phase keeps an animation grid out of lockstep.
    Shared,
}

/// What a track does to the layer beneath it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Combine {
    #[default]
    Replace,
    /// Multiplied onto the layer beneath, in the joint's own frame.
    Compose,
}

/// What a track's keys are timed against.
///
/// A foot's cycle is normalized so 0–½ is that foot on the ground and ½–1 in
/// the air. Stance fraction changes with speed, so keys timed against a foot
/// stay right at every speed where keys timed against the stride would not.
/// Only meaningful on the stride clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Timing {
    /// The clip's own clock.
    #[default]
    Clip,
    /// The rig's first foot.
    LeftFoot,
    /// Its second.
    RightFoot,
    /// Any foot, by its place in the rig's `feet`.
    Foot(u8),
}

impl Timing {
    /// Every timing a rig with `feet` feet offers, in menu order.
    pub fn offered(feet: usize) -> impl Iterator<Item = Timing> {
        let named = [Timing::Clip, Timing::LeftFoot, Timing::RightFoot].into_iter().take(1 + feet.min(2));
        named.chain((2..feet.min(u8::MAX as usize + 1)).map(|foot| Timing::Foot(foot as u8)))
    }

    /// Which foot it times against, by its place in the rig's `feet`.
    pub fn foot(self) -> Option<usize> {
        match self {
            Timing::Clip => None,
            Timing::LeftFoot => Some(0),
            Timing::RightFoot => Some(1),
            Timing::Foot(foot) => Some(foot as usize),
        }
    }

    pub fn label(self) -> String {
        match self {
            Timing::Clip => crate::get!("anim.timing.clip"),
            Timing::LeftFoot => crate::get!("anim.timing.left_foot"),
            Timing::RightFoot => crate::get!("anim.timing.right_foot"),
            Timing::Foot(foot) => crate::get!("anim.timing.foot", "foot", foot + 1),
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Timing::Clip
    }
}

/// Which [`Limb`](super::anatomy::Limb) an effector track drives, by the name its rig gives it.
/// Interned, so a name read from a file is as cheap to copy and compare as the humanoid's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChainRef(&'static str);

impl ChainRef {
    pub const RIGHT_ARM: ChainRef = ChainRef("right_arm");
    pub const LEFT_ARM: ChainRef = ChainRef("left_arm");
    pub const RIGHT_LEG: ChainRef = ChainRef("right_leg");
    pub const LEFT_LEG: ChainRef = ChainRef("left_leg");
    const HUMANOID: [ChainRef; 4] = [ChainRef::RIGHT_ARM, ChainRef::LEFT_ARM, ChainRef::RIGHT_LEG, ChainRef::LEFT_LEG];

    pub fn named(name: &str) -> ChainRef {
        ChainRef(super::rig::intern(name))
    }

    pub fn key(self) -> &'static str {
        self.0
    }

    /// The humanoid's limbs by their translated names; any other rig's as the file names them.
    pub fn label(self) -> String {
        match ChainRef::HUMANOID.contains(&self) {
            true => crate::get!(&format!("anim.chain.{}", self.0)),
            false => self.0.to_string(),
        }
    }
}

impl Serialize for ChainRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0)
    }
}

impl<'de> Deserialize<'de> for ChainRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ChainRef, D::Error> {
        String::deserialize(deserializer).map(|name| ChainRef::named(&name))
    }
}

/// One component of a target.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Axis {
    /// Leave whatever the layer beneath put here.
    #[default]
    Free,
    /// `clearance` above the surface under the point, measured at sample time, in
    /// the track's unit. A leg's effector is the ankle, so a planted foot is the
    /// ankle's resting height off the floor, not zero. Vertical axis only.
    Ground { clearance: f32 },
    /// A number, in the track's own unit.
    Value(f32),
}

impl Axis {
    pub fn value(self) -> Option<f32> {
        match self {
            Axis::Value(at) => Some(at),
            _ => None,
        }
    }

    pub const ON_THE_GROUND: Axis = Axis::Ground { clearance: 0.0 };

    pub fn is_ground(self) -> bool {
        matches!(self, Axis::Ground { .. })
    }

    pub fn offset(self) -> Option<f32> {
        match self {
            Axis::Value(at) | Axis::Ground { clearance: at } => Some(at),
            Axis::Free => None,
        }
    }
}

/// Hand-written so a key reads `to = [0.2, ["ground", 0.08], "free"]`.
/// Derived, `Value` is a table; `#[serde(untagged)]` widens the float through
/// serde and prints `0.05000000074505806`, which `nice_f32` exists to avoid.
impl Serialize for Axis {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Axis::Free => serializer.serialize_str("free"),
            Axis::Ground { clearance } if *clearance == 0.0 => serializer.serialize_str("ground"),
            Axis::Ground { clearance } => {
                ("ground", crate::prop::nice_f32::widen(*clearance)).serialize(serializer)
            }
            Axis::Value(at) => crate::prop::nice_f32::widen(*at).serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Axis {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Axis, D::Error> {
        struct AxisVisitor;

        impl<'de> Visitor<'de> for AxisVisitor {
            type Value = Axis;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str(r#"a number, "free", or "ground""#)
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Axis, E> {
                match value {
                    "free" => Ok(Axis::Free),
                    "ground" => Ok(Axis::ON_THE_GROUND),
                    other => Err(E::unknown_variant(other, &["free", "ground"])),
                }
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Axis, E> {
                Ok(Axis::Value(value as f32))
            }

            // TOML parses a hand-typed `0` as an integer.
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Axis, E> {
                Ok(Axis::Value(value as f32))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Axis, E> {
                Ok(Axis::Value(value as f32))
            }

            /// The pair form, `["ground", 0.08]`.
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Axis, A::Error> {
                let datum: String = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(0, &self))?;
                if datum != "ground" {
                    return Err(de::Error::unknown_variant(&datum, &["ground"]));
                }
                let clearance: f64 = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(1, &self))?;
                Ok(Axis::Ground { clearance: clearance as f32 })
            }
        }

        deserializer.deserialize_any(AxisVisitor)
    }
}

/// Clip time within which two keys are at one time. A track holds at most one key there, since
/// the second would make the segment between them a jump.
pub const SAME_TIME: f32 = 1e-4;

/// One key: a time, three optional axes, and the curve out of it.
///
/// One type for every channel: a rotation's axes are Euler angles and a
/// point's are coordinates, and [`Axis::Free`] leaves an axis to the layer
/// beneath either way.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key {
    /// On the clip's own clock.
    #[serde(with = "crate::prop::nice_f32::scalar")]
    pub at: f32,
    /// For a rotation, Euler angles in the order [`crate::common::rotation`]
    /// owns, as `HoldSpec::grip_rotation` uses.
    pub to: [Axis; 3],
    /// Used **leaving** this key. See [`Interpolation`].
    #[serde(default)]
    pub ease: Interpolation,
    /// For a point, the space this key is measured in instead of its track's. Between keys in
    /// different spaces the target is blended in world space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<Space>,
}

impl Key {
    pub fn all(at: f32, to: [f32; 3], ease: Interpolation) -> Key {
        Key {
            at,
            to: to.map(Axis::Value),
            ease,
            space: None,
        }
    }
}

/// A track's second key list: how the thing it places is turned, as Euler angles in the track's
/// space. Its own combine, since a place may compose while its turn replaces.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    #[serde(default)]
    pub combine: Combine,
    #[serde(default)]
    pub keys: Vec<Key>,
}

impl Turn {
    pub fn is_unused(&self) -> bool {
        self.keys.is_empty() && self.combine == Combine::default()
    }

    pub fn of(combine: Combine, keys: Vec<Key>) -> Turn {
        Turn { combine, keys }
    }
}

/// Which way a limb's middle joint bends, as seen from the limb's root joint: a direction in the
/// body's frame, as two angles in radians. `yaw` turns left from straight ahead, `pitch` lifts above
/// level. The solver takes [`Pole::direction`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pole {
    #[serde(with = "crate::prop::nice_f32::scalar")]
    pub yaw: f32,
    #[serde(with = "crate::prop::nice_f32::scalar")]
    pub pitch: f32,
}

impl Pole {
    pub fn direction(self) -> bevy::math::Vec3 {
        bevy::math::Quat::from_euler(bevy::math::EulerRot::YXZ, self.yaw, self.pitch, 0.0) * bevy::math::Vec3::NEG_Z
    }

    /// The pole along `direction`, which need not be of unit length. Straight ahead for zero.
    pub fn toward(direction: bevy::math::Vec3) -> Pole {
        let Some(direction) = direction.try_normalize() else { return Pole::default() };
        Pole { yaw: (-direction.x).atan2(-direction.z), pitch: direction.y.clamp(-1.0, 1.0).asin() }
    }
}

/// Which of a track's key lists: where the thing goes, or how it is turned ([`Turn`]). Only an
/// effector and the weapon have a turn lane; every other channel has only `Place`, whatever its
/// keys mean.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    #[default]
    Place,
    Turn,
}

impl Lane {
    pub fn name_key(self) -> &'static str {
        match self {
            Lane::Place => "anim.lane.position",
            Lane::Turn => "anim.lane.rotation",
        }
    }
}

/// What a track drives.
///
/// Internally tagged for a readable file; see the module doc on the wire.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "channel", rename_all = "snake_case")]
pub enum Channel {
    /// A bone's rotation in its own rest frame, exactly as a [`Pose`] stores it.
    ///
    /// [`Pose`]: super::rig::Pose
    Rotation {
        bone: String,
        #[serde(default)]
        keys: Vec<Key>,
    },
    /// A two-bone chain solved onto a target through [`super::ik::solve`].
    Effector {
        chain: ChainRef,
        /// Which way the elbow or knee points. Defaults per chain when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pole: Option<Pole>,
        #[serde(default)]
        keys: Vec<Key>,
        /// How the chain's tip is turned once it is solved.
        #[serde(default, skip_serializing_if = "Turn::is_unused")]
        turn: Turn,
    },
    /// Where the weapon is, as a deviation from the hold's carry. The hands
    /// follow because `grip_the_weapon` solves both arms onto it afterward.
    Weapon {
        #[serde(default)]
        keys: Vec<Key>,
        /// How the weapon is turned there.
        #[serde(default, skip_serializing_if = "Turn::is_unused")]
        turn: Turn,
    },
    /// Where the whole body sits, in hip-heights: [`Pose::root_offset`]. Its own
    /// channel because a root offset is a displacement in the body's own frame
    /// and has no [`Space`] to choose.
    ///
    /// [`Pose::root_offset`]: super::rig::Pose::root_offset
    Root {
        #[serde(default)]
        keys: Vec<Key>,
    },
    /// Turns a bone so its length points at a target: a head at something, a tail, a turret. As
    /// far as its joint allows.
    LookAt {
        bone: String,
        #[serde(default)]
        keys: Vec<Key>,
    },
    /// How much a procedural pass acts, 0 to 1, on each key's first axis: a taunt that lets the
    /// feet leave the floor, or a head that stops following the aim.
    Weight {
        controller: Controller,
        #[serde(default)]
        keys: Vec<Key>,
    },
    /// A bone of the held or placed prop, turned about its pivot: Euler angles from rest. See
    /// [`crate::prop::rig`].
    PropBone {
        bone: String,
        #[serde(default)]
        keys: Vec<Key>,
    },
    /// A prop bone moved from rest, in meters in its parent's frame: a magazine sliding out.
    PropBoneOffset {
        bone: String,
        #[serde(default)]
        keys: Vec<Key>,
    },
}

impl Channel {
    pub fn kind_key(&self) -> &'static str {
        match self {
            Channel::Root { .. } => "anim.channel.root",
            Channel::Rotation { .. } => "anim.channel.rotation",
            Channel::Effector { .. } => "anim.channel.effector",
            Channel::Weapon { .. } => "anim.channel.weapon",
            Channel::LookAt { .. } => "anim.channel.look_at",
            Channel::Weight { .. } => "anim.channel.weight",
            Channel::PropBone { .. } => "anim.channel.prop_bone",
            Channel::PropBoneOffset { .. } => "anim.channel.prop_bone_offset",
        }
    }

    pub fn has_turn(&self) -> bool {
        matches!(self, Channel::Effector { .. } | Channel::Weapon { .. })
    }

    pub fn lanes(&self) -> &'static [Lane] {
        match self.has_turn() {
            true => &[Lane::Place, Lane::Turn],
            false => &[Lane::Place],
        }
    }

    pub fn turn(&self) -> Option<&Turn> {
        match self {
            Channel::Effector { turn, .. } | Channel::Weapon { turn, .. } => Some(turn),
            _ => None,
        }
    }

    pub fn turn_mut(&mut self) -> Option<&mut Turn> {
        match self {
            Channel::Effector { turn, .. } | Channel::Weapon { turn, .. } => Some(turn),
            _ => None,
        }
    }

    /// Empty for a lane the channel does not have.
    pub fn lane(&self, lane: Lane) -> &[Key] {
        match lane {
            Lane::Place => self.keys(),
            Lane::Turn => self.turn().map_or(&[], |turn| &turn.keys),
        }
    }

    pub fn lane_mut(&mut self, lane: Lane) -> Option<&mut Vec<Key>> {
        match lane {
            Lane::Place => Some(self.keys_mut()),
            Lane::Turn => self.turn_mut().map(|turn| &mut turn.keys),
        }
    }

    /// Whether a lane's keys are Euler angles.
    pub fn lane_is_rotation(&self, lane: Lane) -> bool {
        match lane {
            Lane::Place => self.is_rotation(),
            Lane::Turn => true,
        }
    }

    /// Every lane's keys.
    pub fn key_count(&self) -> usize {
        self.keys().len() + self.turn().map_or(0, |turn| turn.keys.len())
    }

    pub fn key_times(&self) -> Vec<f32> {
        match self {
            Channel::Rotation { keys, .. }
            | Channel::Effector { keys, .. }
            | Channel::Weapon { keys, .. }
            | Channel::Root { keys }
            | Channel::LookAt { keys, .. }
            | Channel::Weight { keys, .. }
            | Channel::PropBone { keys, .. }
            | Channel::PropBoneOffset { keys, .. } => keys.iter().map(|key| key.at).collect(),
        }
    }

    pub fn keys(&self) -> &[Key] {
        match self {
            Channel::Rotation { keys, .. }
            | Channel::Effector { keys, .. }
            | Channel::Weapon { keys, .. }
            | Channel::Root { keys }
            | Channel::LookAt { keys, .. }
            | Channel::Weight { keys, .. }
            | Channel::PropBone { keys, .. }
            | Channel::PropBoneOffset { keys, .. } => keys,
        }
    }

    pub fn keys_mut(&mut self) -> &mut Vec<Key> {
        match self {
            Channel::Rotation { keys, .. }
            | Channel::Effector { keys, .. }
            | Channel::Weapon { keys, .. }
            | Channel::Root { keys }
            | Channel::LookAt { keys, .. }
            | Channel::Weight { keys, .. }
            | Channel::PropBone { keys, .. }
            | Channel::PropBoneOffset { keys, .. } => keys,
        }
    }

    pub fn is_rotation(&self) -> bool {
        matches!(
            self,
            Channel::Rotation { .. } | Channel::PropBone { .. }
        )
    }

    /// Move keys in time, re-sort, and return where the moved ones landed.
    ///
    /// Keys are addressed by index rather than id, so a drag that reorders them
    /// has to report new indices for the selection to follow. `by` is narrowed so
    /// every moved key stays inside `0..=within`, so moved keys keep their spacing
    /// and never meet each other. A key that stays and that a moved key lands on is
    /// replaced, as a paste replaces one.
    pub fn nudge(&mut self, lane: Lane, held: &[usize], by: f32, within: f32) -> Vec<usize> {
        let Some(keys) = self.lane_mut(lane) else { return Vec::new() };
        let moving = |index: usize| held.contains(&index);
        let (earliest, latest) = keys
            .iter()
            .enumerate()
            .filter(|(index, _)| moving(*index))
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), (_, key)| (lo.min(key.at), hi.max(key.at)));
        if !earliest.is_finite() {
            return Vec::new();
        }
        let by = by.clamp(-earliest, (within - latest).max(-earliest));

        let mut marked: Vec<(Key, bool)> = keys
            .iter()
            .enumerate()
            .map(|(index, key)| {
                let mut key = *key;
                if moving(index) {
                    key.at = (key.at + by).clamp(0.0, within);
                }
                (key, moving(index))
            })
            .collect();
        let landed: Vec<f32> = marked.iter().filter(|(_, moved)| *moved).map(|(key, _)| key.at).collect();
        marked.retain(|(key, moved)| *moved || landed.iter().all(|at| (key.at - at).abs() >= SAME_TIME));
        marked.sort_by(|a, b| a.0.at.total_cmp(&b.0.at));

        *keys = marked.iter().map(|(key, _)| *key).collect();
        marked
            .iter()
            .enumerate()
            .filter_map(|(index, (_, moved))| moved.then_some(index))
            .collect()
    }

    /// Removed back to front so a removal does not shift later indices.
    pub fn remove_keys(&mut self, lane: Lane, indices: &[usize]) {
        let mut doomed: Vec<usize> = indices.to_vec();
        doomed.sort_unstable();
        doomed.dedup();
        let Some(keys) = self.lane_mut(lane) else { return };
        for index in doomed.iter().rev() {
            if *index < keys.len() {
                keys.remove(*index);
            }
        }
    }

    /// Called on load and after edits rather than in the sampler, which runs per
    /// channel per body per frame.
    pub fn sort(&mut self) {
        match self {
            Channel::Rotation { keys, .. }
            | Channel::Effector { keys, .. }
            | Channel::Weapon { keys, .. }
            | Channel::Root { keys }
            | Channel::LookAt { keys, .. }
            | Channel::Weight { keys, .. }
            | Channel::PropBone { keys, .. }
            | Channel::PropBoneOffset { keys, .. } => keys.sort_by(|a, b| a.at.total_cmp(&b.at)),
        }
        if let Some(turn) = self.turn_mut() {
            turn.keys.sort_by(|a, b| a.at.total_cmp(&b.at));
        }
    }
}

/// One channel of one clip, with the frame and units its keys are read in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    #[serde(default)]
    pub combine: Combine,
    #[serde(default)]
    pub space: Space,
    #[serde(default)]
    pub unit: Unit,
    /// Off for a track being auditioned.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Left out of a file when it is the clip's own clock.
    #[serde(default, skip_serializing_if = "Timing::is_default")]
    pub timing: Timing,
    pub channel: Channel,
}

impl Track {
    pub fn of(channel: Channel) -> Track {
        Track {
            combine: Combine::default(),
            space: Space::default(),
            unit: Unit::default(),
            enabled: true,
            timing: Default::default(),
            channel,
        }
    }

    pub fn rotation(bone: impl Into<String>) -> Track {
        Track::of(Channel::Rotation { bone: bone.into(), keys: Vec::new() })
    }
}

/// One authored motion.
///
/// **An asset**, so a body playing one holds a `Handle<Clip>` the way a held
/// part holds a `Handle<Mesh>`: sixty bodies playing one deploy share it, and
/// whoever owns the clip — a baked prop, the animation editor's preview —
/// updates it by inserting under the same handle, which every body playing it
/// sees on the next sample. Nothing is loaded through the `AssetServer`; a
/// clip is read through `AssetSource` with everything else in a pack, and
/// only stored here.
#[derive(Asset, TypePath, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    /// The lang key this clip's name is under. Empty for one nobody has named.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name_key: String,
    /// In this clip's own clock's unit: seconds, or strides.
    #[serde(default = "one", with = "crate::prop::nice_f32::scalar")]
    pub length: f32,
    #[serde(default)]
    pub clock: Clock,
    #[serde(default)]
    pub looping: bool,
    /// Why the numbers are what they are. Data rather than a TOML comment,
    /// because the editor rewrites the file on save and `toml` drops comments.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<Track>,
    /// Seconds to fade in over the layer beneath, overriding the layer's
    /// `layers.toml` entry. A clip that starts away from where its layer
    /// leaves things — a deploy, from below the frame — wants zero.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "crate::prop::nice_f32::option")]
    pub blend_in: Option<f32>,
    /// Seconds to fade back out, likewise.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "crate::prop::nice_f32::option")]
    pub blend_out: Option<f32>,
}

/// How many strides a [`Clock::Stride`] clip of `length` is played over, never
/// fewer than one. `stride` wraps at 1, so a one-stride clip plays once per step.
pub fn strides_spanned(length: f32) -> f32 {
    length.max(1.0)
}

impl Clip {
    /// Where this clip has got to, on whichever [`Clock`] it is authored against.
    pub fn time_from(&self, inputs: &super::state::PoseInputs) -> f32 {
        match self.clock {
            // They differ only in whether the clip wraps, which `looping` says.
            Clock::Seconds | Clock::Shared => inputs.seconds,
            Clock::Stride => inputs.stride * strides_spanned(self.length),
        }
    }

    pub fn normalize(&mut self) {
        for track in &mut self.tracks {
            track.channel.sort();
        }
    }

    /// `time` wrapped if the clip loops. A one-shot is left unwrapped and the
    /// sampler clamps, so it holds its last key rather than snapping back.
    pub fn wrap(&self, time: f32) -> f32 {
        if !self.looping || self.length <= 0.0 {
            return time;
        }
        time.rem_euclid(self.length)
    }

    /// What is wrong with this clip, for the Problems panel. Nothing refuses: a
    /// clip with a dangling bone name still plays its other tracks.
    pub fn problems(&self, known_bone: impl Fn(&str) -> bool) -> Vec<ClipProblem> {
        use crate::get;
        let mut problems = Vec::new();
        let clip_wide = |message: String| ClipProblem { track: None, message };
        if self.length <= 0.0 {
            problems.push(clip_wide(get!(
                "anim.problem.no_length",
                "length",
                self.length.to_string()
            )));
        }
        // A fractional stride count lurches every other step.
        if self.clock == Clock::Stride && (self.length - self.length.round()).abs() > 1e-3 {
            problems.push(clip_wide(get!(
                "anim.problem.stride_length",
                "length",
                self.length.to_string()
            )));
        }
        for (index, track) in self.tracks.iter().enumerate() {
            let mut on_track = |message: String| {
                problems.push(ClipProblem {
                    track: Some(index),
                    message,
                })
            };
            match &track.channel {
                Channel::Rotation { bone, .. } if !known_bone(bone) => {
                    on_track(get!("anim.problem.unknown_bone", "bone", bone.clone()));
                }
                Channel::Rotation { keys, .. } | Channel::PropBone { keys, .. } => {
                    for key in keys {
                        // An angle has no floor under it.
                        if key.to.iter().any(|axis| axis.is_ground()) {
                            on_track(get!("anim.problem.ground_angle", "at", key.at.to_string()));
                        }
                    }
                }
                Channel::Effector { keys, turn, .. } | Channel::Weapon { keys, turn } => {
                    for key in keys {
                        // Sideways has no floor; rejected rather than given an invented meaning.
                        if key.to[0].is_ground() || key.to[2].is_ground() {
                            on_track(get!(
                                "anim.problem.ground_sideways",
                                "at",
                                key.at.to_string()
                            ));
                        }
                    }
                    for key in &turn.keys {
                        if key.to.iter().any(|axis| axis.is_ground()) {
                            on_track(get!("anim.problem.ground_angle", "at", key.at.to_string()));
                        }
                    }
                }
                Channel::LookAt { .. } | Channel::Weight { .. } => {}
                Channel::Root { keys } => {
                    for key in keys {
                        // A root offset is already measured from where the floor put the body.
                        if key.to.iter().any(|axis| axis.is_ground()) {
                            on_track(get!("anim.problem.ground_root", "at", key.at.to_string()));
                        }
                    }
                }
                Channel::PropBoneOffset { keys, .. } => {
                    for key in keys {
                        if key.to.iter().any(|axis| axis.is_ground()) {
                            on_track(get!("anim.problem.ground_prop_bone", "at", key.at.to_string()));
                        }
                    }
                }
            }
            if !track.timing.is_default() && self.clock != Clock::Stride {
                on_track(get!("anim.problem.foot_timing_off_stride"));
            }
            for lane in track.channel.lanes() {
                let times: Vec<f32> = track.channel.lane(*lane).iter().map(|key| key.at).collect();
                for at in &times {
                    if *at < 0.0 || *at > self.length {
                        on_track(get!("anim.problem.outside", "at", at.to_string()));
                    }
                }
                for pair in times.windows(2) {
                    if pair[1] - pair[0] < SAME_TIME {
                        on_track(get!("anim.problem.same_time", "at", pair[0].to_string()));
                    }
                }
            }
        }
        problems
    }
}

/// One thing wrong with a clip. The track is carried rather than written into
/// the message so the strip can badge its row.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipProblem {
    /// `None` for something about the whole clip.
    pub track: Option<usize>,
    pub message: String,
}

/// What a body state plays: one clip, or several blended by heading.
///
/// Speed is handled exactly by [`Timing`]; heading is not, because a diagonal
/// tips the chest and mixes the swing, so a blend holds clips authored at
/// several headings. On disk a blend is `[[blend]]` tables, told apart by
/// looking for the key because `#[serde(untagged)]` only reports "did not
/// match any variant".
#[derive(Clone, Debug, PartialEq)]
pub enum StateAnimation {
    Single(Clip),
    /// Kept in heading order.
    Blend(Vec<Variant>),
}

/// One clip of a blend, and the heading it was authored at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Variant {
    /// Radians from the state's own direction to where the body is going.
    /// Counter-clockwise seen from above is positive.
    #[serde(with = "crate::prop::nice_f32::scalar")]
    pub heading: f32,
    #[serde(flatten)]
    pub clip: Clip,
}

impl From<Clip> for StateAnimation {
    fn from(clip: Clip) -> StateAnimation {
        StateAnimation::Single(clip)
    }
}

#[derive(Serialize, Deserialize)]
struct BlendFile {
    blend: Vec<Variant>,
}

impl StateAnimation {
    pub fn from_toml(text: &str) -> Result<StateAnimation, toml::de::Error> {
        let table: toml::Table = toml::from_str(text)?;
        let mut animation = match table.contains_key("blend") {
            true => StateAnimation::Blend(toml::from_str::<BlendFile>(text)?.blend),
            false => StateAnimation::Single(toml::from_str(text)?),
        };
        animation.normalize();
        Ok(animation)
    }

    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        match self {
            StateAnimation::Single(clip) => toml::to_string_pretty(clip),
            StateAnimation::Blend(variants) => toml::to_string_pretty(&BlendFile {
                blend: variants.clone(),
            }),
        }
    }

    /// Keys in time order, and variants in heading order.
    pub fn normalize(&mut self) {
        match self {
            StateAnimation::Single(clip) => clip.normalize(),
            StateAnimation::Blend(variants) => {
                for variant in variants.iter_mut() {
                    variant.clip.normalize();
                }
                variants.sort_by(|a, b| a.heading.total_cmp(&b.heading));
            }
        }
    }

    /// The clip a part of this names: the whole thing when it is one clip,
    /// or one variant of a blend.
    pub fn clip(&self, variant: Option<usize>) -> Option<&Clip> {
        match (self, variant) {
            (StateAnimation::Single(clip), None) => Some(clip),
            (StateAnimation::Blend(variants), Some(index)) => {
                variants.get(index).map(|variant| &variant.clip)
            }
            _ => None,
        }
    }

    pub fn clip_mut(&mut self, variant: Option<usize>) -> Option<&mut Clip> {
        match (self, variant) {
            (StateAnimation::Single(clip), None) => Some(clip),
            (StateAnimation::Blend(variants), Some(index)) => {
                variants.get_mut(index).map(|variant| &mut variant.clip)
            }
            _ => None,
        }
    }

    pub fn clips(&self) -> Vec<&Clip> {
        match self {
            StateAnimation::Single(clip) => vec![clip],
            StateAnimation::Blend(variants) => variants.iter().map(|variant| &variant.clip).collect(),
        }
    }

    /// The two clips either side of `heading`, and how far from the first to
    /// the second — or one clip at full weight, outside the range or for a
    /// plain clip. `None` for a blend with nothing in it.
    pub fn at_heading(&self, heading: f32) -> Option<(&Clip, Option<(&Clip, f32)>)> {
        let variants = match self {
            StateAnimation::Single(clip) => return Some((clip, None)),
            StateAnimation::Blend(variants) => variants,
        };
        // Found by looking rather than by position, so a heading edited in
        // the panel blends correctly before anything has re-sorted the list.
        let below = variants
            .iter()
            .filter(|variant| variant.heading <= heading)
            .max_by(|a, b| a.heading.total_cmp(&b.heading));
        let above = variants
            .iter()
            .filter(|variant| variant.heading > heading)
            .min_by(|a, b| a.heading.total_cmp(&b.heading));
        match (below, above) {
            (Some(below), Some(above)) => {
                let span = above.heading - below.heading;
                let t = if span > 0.0 { (heading - below.heading) / span } else { 0.0 };
                Some((&below.clip, Some((&above.clip, t))))
            }
            (Some(only), None) | (None, Some(only)) => Some((&only.clip, None)),
            (None, None) => None,
        }
    }

    /// Every clip's problems, plus whether a blend's variants can be blended.
    pub fn problems(&self, known_bone: impl Fn(&str) -> bool) -> Vec<ClipProblem> {
        let mut problems = Vec::new();
        for clip in self.clips() {
            problems.extend(clip.problems(&known_bone));
        }
        if let StateAnimation::Blend(variants) = self {
            if variants.is_empty() {
                problems.push(ClipProblem {
                    track: None,
                    message: crate::get!("anim.problem.empty_blend"),
                });
            }
            // A joint one variant drives and its neighbor does not blends toward
            // rest, so the body sags between headings.
            for pair in variants.windows(2) {
                let drives = |clip: &Clip| -> Vec<String> {
                    let mut names: Vec<String> = clip
                        .tracks
                        .iter()
                        .map(|track| match &track.channel {
                            Channel::Rotation { bone, .. } => bone.clone(),
                            other => other.kind_key().to_string(),
                        })
                        .collect();
                    names.sort();
                    names
                };
                if drives(&pair[0].clip) != drives(&pair[1].clip) {
                    problems.push(ClipProblem {
                        track: None,
                        message: crate::get!(
                            "anim.problem.unmatched_variants",
                            "from",
                            format!("{:.0}°", pair[0].heading.to_degrees()),
                            "to",
                            format!("{:.0}°", pair[1].heading.to_degrees())
                        ),
                    });
                }
            }
        }
        problems
    }
}

/// The clips a prop or pack has. A `.gpp`'s `[animations]` table and a `.gpa`
/// file are read the same way.
///
/// `BTreeMap` because it is compared for equality to decide whether to
/// resend, and `HashMap` order made equal reads compare unequal.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ClipSet {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clips: BTreeMap<String, Clip>,
}

/// Joins a clip's name to a class's key: a prop's `body_reload@raptor` is what a Raptor plays for
/// `body_reload`.
pub const FOR_CLASS: char = '@';

/// Each of `class`'s overrides under the name it overrides, whether or not a shared clip has that
/// name. No override is listed under its own name.
pub fn clips_for_class<T: Clone>(clips: &BTreeMap<String, T>, class: Option<&str>) -> BTreeMap<String, T> {
    let mut chosen: BTreeMap<String, T> =
        clips.iter().filter(|(name, _)| !name.contains(FOR_CLASS)).map(|(name, clip)| (name.clone(), clip.clone())).collect();
    for (name, clip) in clips {
        if let Some((base, of)) = name.split_once(FOR_CLASS)
            && Some(of) == class
        {
            chosen.insert(base.to_string(), clip.clone());
        }
    }
    chosen
}

impl ClipSet {
    pub fn get(&self, name: &str) -> Option<&Clip> {
        self.clips.get(name)
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    pub fn normalize(&mut self) {
        for clip in self.clips.values_mut() {
            clip.normalize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A class's override plays under the plain name, and nobody plays it under its own.
    #[test]
    fn a_class_plays_its_own_clip_in_place_of_the_shared_one() {
        let clips: BTreeMap<String, u8> =
            [("reload".into(), 1), ("reload@raptor".into(), 2), ("fire".into(), 3)].into_iter().collect();
        let raptor = clips_for_class(&clips, Some("raptor"));
        assert_eq!(raptor, [("fire".into(), 3), ("reload".into(), 2)].into_iter().collect());
        let scout = clips_for_class(&clips, Some("scout"));
        assert_eq!(scout, [("fire".into(), 3), ("reload".into(), 1)].into_iter().collect());
        assert_eq!(clips_for_class(&clips, None), scout);

        let only_its_own: BTreeMap<String, u8> = [("taunt@raptor".into(), 4)].into_iter().collect();
        assert_eq!(clips_for_class(&only_its_own, Some("raptor")), [("taunt".into(), 4)].into_iter().collect());
        assert!(clips_for_class(&only_its_own, Some("scout")).is_empty());
    }

    fn a_clip() -> Clip {
        Clip {
            name_key: "anim.test".into(),
            length: 2.0,
            clock: Clock::Seconds,
            looping: false,
            blend_in: None,
            blend_out: None,
            note: String::new(),
            tracks: vec![
                Track {
                    combine: Combine::Replace,
                    space: Space::Body,
                    unit: Unit::LegLengths,
                    enabled: true,
                    timing: Default::default(),
                    channel: Channel::Effector {
                        chain: ChainRef::RIGHT_LEG,
                        pole: None,
                        keys: vec![
                            Key {
                                at: 0.0,
                                to: [Axis::Value(0.25), Axis::Ground { clearance: 0.04 }, Axis::Free],
                                ease: Interpolation::SmoothStep,
                                space: None,
                            },
                            Key {
                                at: 1.5,
                                to: [Axis::Value(-0.25), Axis::Value(0.1), Axis::Free],
                                ease: Interpolation::Linear,
                                space: None,
                            },
                        ],
                        turn: Default::default(),
                    },
                },
                Track {
                    combine: Combine::Compose,
                    space: Space::Carry,
                    unit: Unit::Meters,
                    enabled: true,
                    timing: Default::default(),
                    channel: Channel::Rotation {
                        bone: "chest".into(),
                        keys: vec![Key::all(0.5, [0.05, 0.0, 0.0], Interpolation::CubicOut)],
                    },
                },
            ],
        }
    }

    #[test]
    fn a_clip_round_trips_through_its_own_text() {
        let clip = a_clip();
        let text = toml::to_string_pretty(&clip).expect("a clip should serialize");
        let back: Clip = toml::from_str(&text).expect("a clip should come back");
        assert_eq!(clip, back, "round trip changed the clip:\n{text}");
    }

    /// A derived `Axis` writes tables and widens floats exactly.
    #[test]
    fn an_axis_is_a_bare_number_or_a_bare_word() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct Holder {
            to: [Axis; 3],
        }

        let holder = Holder {
            to: [Axis::Value(0.05), Axis::ON_THE_GROUND, Axis::Free],
        };
        let text = toml::to_string(&holder).expect("axes should serialize");

        assert!(text.contains("0.05"), "nice_f32 was bypassed: {text}");
        assert!(
            !text.contains("0.05000000074505806"),
            "the float was widened exactly rather than nicely: {text}"
        );
        assert!(text.contains(r#""ground""#), "ground was not a bare word: {text}");
        assert!(text.contains(r#""free""#), "free was not a bare word: {text}");

        let back: Holder = toml::from_str(&text).expect("axes should come back");
        assert_eq!(holder, back);
    }

    /// TOML reads a hand-typed `0` as an integer, which `visit_i64` must accept.
    #[test]
    fn a_whole_number_axis_is_still_a_number() {
        #[derive(Deserialize)]
        struct Holder {
            to: [Axis; 3],
        }
        let back: Holder = toml::from_str(r#"to = [0, 1, -2]"#).expect("integers are numbers");
        assert_eq!(
            back.to,
            [Axis::Value(0.0), Axis::Value(1.0), Axis::Value(-2.0)]
        );
    }

    /// Postcard refuses `deserialize_any`: encoding succeeds and decoding fails,
    /// so clips must not be sent typed.
    #[test]
    fn a_clip_would_not_survive_the_wire() {
        let clip = a_clip();
        let bytes = postcard::to_allocvec(&clip).expect("encoding is not the half that fails");
        assert!(
            postcard::from_bytes::<Clip>(&bytes).is_err(),
            "a clip decoded from postcard — if this now works, the note about \
             sending clips as text can go, but check it on a real client first"
        );
    }

    /// Keys left out of order are a segment the sampler reads backwards.
    #[test]
    fn normalising_puts_keys_back_in_order() {
        let mut clip = a_clip();
        let Channel::Effector { keys, .. } = &mut clip.tracks[0].channel else {
            panic!("the fixture's first track is an effector");
        };
        keys.swap(0, 1);

        clip.normalize();

        let times = clip.tracks[0].channel.key_times();
        assert!(
            times.windows(2).all(|pair| pair[0] <= pair[1]),
            "keys came out of order: {times:?}"
        );
    }

    #[test]
    fn problems_names_what_is_actually_wrong() {
        let mut clip = a_clip();
        clip.tracks.push(Track::rotation("elbow.q"));
        clip.tracks.push(Track {
            combine: Combine::Replace,
            space: Space::Body,
            unit: Unit::Meters,
            enabled: true,
            timing: Default::default(),
            channel: Channel::Weapon {
                keys: vec![Key {
                    at: 0.5,
                    to: [Axis::ON_THE_GROUND, Axis::Free, Axis::Free],
                    ease: Interpolation::Linear,
                    space: None,
                }],
                turn: Default::default(),
            },
        });

        let known = |bone: &str| bone == "chest";
        let problems = clip.problems(known);

        assert!(
            problems.iter().any(|note| note.message.contains("elbow.q")),
            "a bone the rig has not got went unmentioned: {problems:?}"
        );
        assert!(
            problems.iter().any(|note| note.message.contains("horizontal")),
            "a sideways ground axis went unmentioned: {problems:?}"
        );
    }

    /// A fractional stride count is a limp that looks like a gait bug.
    #[test]
    fn half_a_stride_is_a_problem() {
        let clip = Clip {
            length: 1.5,
            clock: Clock::Stride,
            ..Clip::default()
        };
        assert!(
            clip.problems(|_| true).iter().any(|note| note.message.contains("whole number")),
            "a fractional stride length went unmentioned"
        );
    }

    fn times(channel: &Channel) -> Vec<f32> {
        channel.key_times()
    }

    fn point_track(at: &[f32]) -> Channel {
        Channel::Weapon {
            keys: at
                .iter()
                .map(|at| Key {
                    at: *at,
                    to: [Axis::Value(*at), Axis::Free, Axis::Free],
                    ease: Interpolation::Linear,
                    space: None,
                })
                .collect(),
                turn: Default::default(),
        }
    }

    /// `nudge` must report where a dragged key landed, or the next frame of the
    /// drag moves whichever key inherited its index.
    #[test]
    fn a_key_dragged_across_its_neighbor_is_followed() {
        let mut channel = point_track(&[0.0, 0.25, 0.5]);
        let landed = channel.nudge(Lane::Place, &[0], 0.4, 1.0);

        assert_eq!(times(&channel), vec![0.25, 0.4, 0.5]);
        assert_eq!(landed, vec![1], "the moved key was not followed");

        // And it is still the key it was: the value traveled with the time.
        let Channel::Weapon { keys, .. } = &channel else { unreachable!() };
        assert_eq!(keys[1].to[0], Axis::Value(0.0), "a key's value was left behind");
    }

    #[test]
    fn dragging_several_keys_moves_them_as_one() {
        let mut channel = point_track(&[0.0, 0.2, 0.8]);
        channel.nudge(Lane::Place, &[0, 1], 0.1, 1.0);
        assert_eq!(times(&channel), vec![0.1, 0.3, 0.8]);
    }

    /// A key outside the clip is held forever and the strip cannot show it. Keys dragged together
    /// stop as a group, so none is pressed onto another.
    #[test]
    fn a_drag_stops_at_the_ends() {
        let mut channel = point_track(&[0.25, 0.5]);
        channel.nudge(Lane::Place, &[0, 1], -10.0, 1.0);
        assert_eq!(times(&channel), vec![0.0, 0.25]);

        let mut channel = point_track(&[0.25, 0.5]);
        channel.nudge(Lane::Place, &[0, 1], 10.0, 1.0);
        assert_eq!(times(&channel), vec![0.75, 1.0]);
    }

    /// Two keys at one time make the segment between them a jump nobody can see on the strip.
    #[test]
    fn a_key_dropped_on_another_replaces_it() {
        // Quarters, so the landing is exact.
        let mut channel = point_track(&[0.25, 0.5, 0.75]);
        let landed = channel.nudge(Lane::Place, &[0], 0.25, 1.0);

        assert_eq!(times(&channel), vec![0.5, 0.75], "two keys stand at one time");
        assert_eq!(landed, vec![0]);
        let Channel::Weapon { keys, .. } = &channel else { unreachable!() };
        assert_eq!(keys[0].to[0], Axis::Value(0.25), "the key that stayed won over the one dropped on it");
    }

    #[test]
    fn two_keys_at_one_time_are_a_problem() {
        let clip = Clip {
            length: 1.0,
            tracks: vec![Track::of(point_track(&[0.5, 0.5]))],
            ..Clip::default()
        };
        assert!(
            clip.problems(|_| true).iter().any(|problem| problem.track == Some(0)),
            "two keys at 0.5 were not reported",
        );
    }

    /// Removed forwards, every index after the first is off by one.
    #[test]
    fn removing_keys_takes_the_ones_asked_for() {
        let mut channel = point_track(&[0.0, 0.1, 0.2, 0.3, 0.4]);
        channel.remove_keys(Lane::Place, &[1, 3]);
        assert_eq!(times(&channel), vec![0.0, 0.2, 0.4]);
    }

    /// Stale indices come from a selection a re-sort or undo left behind.
    #[test]
    fn removing_nonsense_indices_does_not_panic() {
        let mut channel = point_track(&[0.0, 0.5]);
        channel.remove_keys(Lane::Place, &[1, 1, 9]);
        assert_eq!(times(&channel), vec![0.0]);
    }

    /// Every channel stores the same three optional axes, so keys can be read
    /// without asking which kind a channel is.
    #[test]
    fn every_channel_holds_the_same_kind_of_key() {
        let mut channels = vec![
            Channel::Rotation { bone: "chest".into(), keys: vec![] },
            Channel::Effector { chain: ChainRef::RIGHT_ARM, pole: None, keys: vec![], turn: Default::default() },
            Channel::Weapon { keys: vec![], turn: Default::default() },
            Channel::Root { keys: vec![] },
        ];

        for channel in &mut channels {
            channel
                .keys_mut()
                .push(Key::all(0.5, [1.0, 2.0, 3.0], Interpolation::Linear));
            assert_eq!(channel.key_count(), 1);
            assert_eq!(channel.keys()[0].to[1], Axis::Value(2.0));
        }

        let angles: Vec<bool> = channels.iter().map(|c| c.is_rotation()).collect();
        assert_eq!(angles, vec![true, false, false, false]);
    }

    #[test]
    fn grounding_an_angle_is_a_problem() {
        let clip = Clip {
            length: 1.0,
            tracks: vec![Track {
                channel: Channel::Rotation {
                    bone: "chest".into(),
                    keys: vec![Key {
                        at: 0.0,
                        to: [Axis::ON_THE_GROUND, Axis::Free, Axis::Free],
                        ease: Interpolation::Linear,
                        space: None,
                    }],
                },
                ..Track::rotation("chest")
            }],
            ..Clip::default()
        };
        assert!(
            clip.problems(|_| true).iter().any(|note| note.message.contains("no floor")),
            "a grounded angle went unmentioned",
        );
    }

    /// A one-shot that wrapped would snap the weapon back to the hold as a reload
    /// ends.
    #[test]
    fn a_one_shot_holds_where_a_loop_wraps() {
        let looping = Clip { length: 2.0, looping: true, ..Clip::default() };
        let once = Clip { length: 2.0, looping: false, ..Clip::default() };

        assert!((looping.wrap(2.5) - 0.5).abs() < 1e-6);
        assert!((once.wrap(2.5) - 2.5).abs() < 1e-6);
    }

    /// Fails if a pole read as two angles points another way than the vector it came from.
    #[test]
    fn a_pole_turns_into_its_angles_and_back() {
        use bevy::math::Vec3;
        for direction in [Vec3::new(1.0, -1.0, 0.2), Vec3::new(-1.0, -0.2, 0.6), Vec3::NEG_Z, Vec3::X, Vec3::new(0.0, 0.3, 1.0)] {
            let back = Pole::toward(direction).direction();
            assert!(back.dot(direction.normalize()) > 1.0 - 1e-6, "{direction} came back as {back}");
        }
        let left = Pole { yaw: std::f32::consts::FRAC_PI_2, pitch: 0.0 }.direction();
        assert!(left.dot(Vec3::NEG_X) > 0.999, "a quarter turn of yaw is to the body's left: {left}");
        let up = Pole { yaw: 0.0, pitch: 0.5 }.direction();
        assert!(up.y > 0.4, "pitch lifts: {up}");
    }

}
