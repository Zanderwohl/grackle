//! Skeletons, built from rig files by [`super::rig_file`].
//!
//! A rig is bones with rest positions derived from a [`Build`]; a [`Pose`]
//! is joint rotations relative to rest. Motion is stored as rotations only, so
//! one animation or IK result is valid on every build; a stored position would
//! put one class's hand through another's knee.
//!
//! A pose names only the joints it moves, so layering is composition. It stores them by bone
//! index in the rig's [`BoneLayout`], so a rig working on its own pose never looks a name up.
//!
//! Plain math over `bevy_math`: builds for wasm as-is.

use std::sync::OnceLock;

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};


/// The bone names a humanoid rig publishes. A misspelled name in a [`Pose`]
/// silently never moves.
pub mod bone {
    pub const PELVIS: &str = "pelvis";
    pub const CHEST: &str = "chest";
    pub const NECK: &str = "neck";
    pub const HEAD: &str = "head";

    pub const CLAVICLE_L: &str = "clavicle.l";
    pub const UPPER_ARM_L: &str = "upper_arm.l";
    pub const FOREARM_L: &str = "forearm.l";
    pub const HAND_L: &str = "hand.l";
    pub const THIGH_L: &str = "thigh.l";
    pub const SHIN_L: &str = "shin.l";
    pub const FOOT_L: &str = "foot.l";

    pub const CLAVICLE_R: &str = "clavicle.r";
    pub const UPPER_ARM_R: &str = "upper_arm.r";
    pub const FOREARM_R: &str = "forearm.r";
    pub const HAND_R: &str = "hand.r";
    pub const THIGH_R: &str = "thigh.r";
    pub const SHIN_R: &str = "shin.r";
    pub const FOOT_R: &str = "foot.r";
}

/// Which side of the body a bone is on, read off its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Center,
}

impl Side {
    pub fn of(bone_name: &str) -> Side {
        if bone_name.ends_with(".l") {
            Side::Left
        } else if bone_name.ends_with(".r") {
            Side::Right
        } else {
            Side::Center
        }
    }
}

/// One bone, stored relative to its parent. Local `+Y` runs from `head` to
/// tail, which is at local `(0, length, 0)`.
#[derive(Clone, Debug)]
pub struct Bone {
    pub name: &'static str,
    /// Index into [`Skeleton::bones`], always less than this bone's own, so
    /// forward kinematics is one pass.
    pub parent: Option<usize>,
    /// In the parent's frame.
    pub head: Vec3,
    /// Rest orientation in the parent's frame. A pose's rotation is applied
    /// after this, so an empty pose is rest.
    pub rest: Quat,
    pub length: f32,
    /// Full width on the bone's local X and Z.
    pub thickness: Vec2,
    /// What the ragdoll and IK let it do, in its own rest frame, abduct already mirrored for its
    /// side of the body.
    pub constraint: super::joints::JointConstraint,
    pub profile: super::mesh::Profile,
}

/// How a corpse's joints spring back and are damped, from a rig file's `[ragdoll]`; see
/// `Ragdoll::drive_joints` in `src/game/ragdoll.rs`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RagdollTuning {
    /// Past a soft stop, the turn per tick a joint gains toward the stop for each radian it is
    /// past, at the soft stop and at the hard one; squared in between. Toward the stop rather than
    /// the center, so it starts at nothing.
    pub spring: [f32; 2],
    /// The share of a joint's turn relative to its parent taken away each tick, anywhere in its
    /// range. It pulls toward nothing, so it cannot hold a corpse up or walk it across a floor.
    pub damping: f32,
    /// Extra damping past a soft stop, as a share of the spring's critical damping, so a joint
    /// sprung back does not swing through its range.
    pub spring_damping: f32,
}

impl Default for RagdollTuning {
    fn default() -> Self {
        RagdollTuning { spring: [0.04, 0.6], damping: 0.05, spring_damping: 0.5 }
    }
}

/// A rig: bones in dependency order, plus the numbers they were built from.
#[derive(Component, Clone, Debug)]
pub struct Skeleton {
    build: Build,
    /// The crown above the floor at rest, meters.
    height: f32,
    bones: Vec<Bone>,
    ragdoll: RagdollTuning,
    anatomy: super::anatomy::Anatomy,
    layout: &'static BoneLayout,
    /// The rig file's `clips_from`.
    pub(super) clips_from: Option<&'static str>,
}

/// The rigs whose clips a body plays, its own first: the rig it is, then the one its file borrows
/// clips from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipRigs<'a> {
    pub own: &'a str,
    pub from: Option<&'a str>,
}

impl<'a> ClipRigs<'a> {
    pub const HUMANOID: ClipRigs<'static> = ClipRigs { own: HUMANOID, from: None };

    pub fn only(own: &'a str) -> ClipRigs<'a> {
        ClipRigs { own, from: None }
    }

    pub fn iter(self) -> impl Iterator<Item = &'a str> {
        std::iter::once(self.own).chain(self.from)
    }

    /// Whether the humanoid's own clips and pose functions are this body's.
    pub fn plays_the_humanoids(self) -> bool {
        self.iter().any(|rig| rig == HUMANOID)
    }
}

/// A rig's bone names in its own order, parents first, each name's place in that list being the
/// index a [`Pose`] stores its joint at. Interned per distinct list, so every build of one rig
/// shares one, and a pose made on one Scout is laid out for every Scout.
#[derive(Debug)]
pub struct BoneLayout {
    names: Vec<&'static str>,
    index: HashMap<&'static str, usize>,
}

impl BoneLayout {
    /// Leaked once per distinct list, which is bounded by the rigs a pack ships.
    pub fn intern(names: &[&'static str]) -> &'static BoneLayout {
        use std::sync::Mutex;
        static LAYOUTS: OnceLock<Mutex<Vec<&'static BoneLayout>>> = OnceLock::new();
        let mut layouts = LAYOUTS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        if let Some(known) = layouts.iter().find(|layout| layout.names == names) {
            return known;
        }
        let index = names.iter().enumerate().map(|(index, name)| (*name, index)).collect();
        let leaked: &'static BoneLayout = Box::leak(Box::new(BoneLayout { names: names.to_vec(), index }));
        layouts.push(leaked);
        leaked
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }

    pub fn names(&self) -> &[&'static str] {
        &self.names
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// What a rig is built from: a rig file's name and what sizes it. Every length the file states
/// may be overridden by name, in meters at scale 1; `scale` then multiplies every length, offset
/// and thickness, and `girth` and `belly` each bone's thickness by its share of them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Build {
    pub rig: String,
    pub scale: f32,
    pub lengths: std::collections::BTreeMap<String, f32>,
    pub girth: f32,
    pub belly: f32,
    /// The prop under a pack's `props/` the body is drawn from, its frame the body's: feet at the
    /// origin, facing `-Z`.
    pub model: Option<String>,
    /// Which of the model's bodies rides which bone. A bone with none keeps its generated mesh.
    pub parts: Vec<Part>,
}

/// A body of a [`Build`]'s model that rides one bone rigidly, bound in the rest pose at the build's
/// own lengths. The body is the prop's `BodyRef`, in plain fields so a corpse's build crosses the
/// wire, where the `BodyRef`'s untagged form cannot.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Part {
    pub feature: u32,
    pub index: u32,
    pub of: u32,
    pub bone: String,
}

impl Default for Build {
    fn default() -> Self {
        Build {
            rig: HUMANOID.to_string(),
            scale: 1.0,
            lengths: Default::default(),
            girth: 1.0,
            belly: 1.0,
            model: None,
            parts: Vec::new(),
        }
    }
}

/// The humanoid's rig file's name.
pub const HUMANOID: &str = "humanoid";

impl Build {
    pub fn kind(&self) -> &str {
        &self.rig
    }

    pub fn with_length(mut self, name: &str, meters: f32) -> Build {
        self.lengths.insert(name.to_string(), meters);
        self
    }

    /// Short legs, long arms, heavy girth. A test build, not a class.
    pub fn stocky() -> Build {
        STOCKY.with_lengths(Build { girth: 1.6, ..default() })
    }

    /// Small, long-legged, thin. A test build, not a class.
    pub fn lanky() -> Build {
        LANKY.with_lengths(Build { scale: 0.85, girth: 0.75, ..default() })
    }
}

/// A humanoid test build's lengths.
struct TestLengths(&'static [(&'static str, f32)]);

impl TestLengths {
    fn with_lengths(&self, build: Build) -> Build {
        self.0.iter().fold(build, |build, (name, meters)| build.with_length(name, *meters))
    }
}

const STOCKY: TestLengths = TestLengths(&[
    ("arm", 0.66),
    ("head", 0.29),
    ("hip_width", 0.15),
    ("leg", 0.84038),
    ("neck", 0.15),
    ("shoulder", 0.38533),
    ("torso", 0.64),
]);
const LANKY: TestLengths = TestLengths(&[
    ("head", 0.24),
    ("hip_width", 0.096),
    ("leg", 1.06048),
    ("neck", 0.1),
    ("shoulder", 0.20069),
    ("torso", 0.52),
]);

/// A list of names read from a file, made `&'static` once per distinct list, so a chain holding
/// one stays `Copy`.
pub fn intern_list(names: &[String]) -> &'static [&'static str] {
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    static LISTS: OnceLock<Mutex<BTreeSet<&'static [&'static str]>>> = OnceLock::new();
    let wanted: Vec<&'static str> = names.iter().map(|name| intern(name)).collect();
    let mut lists = LISTS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = lists.get(wanted.as_slice()) {
        return known;
    }
    let leaked: &'static [&'static str] = Box::leak(wanted.into_boxed_slice());
    lists.insert(leaked);
    leaked
}

/// A bone or limb name read from a file, made `&'static` as a [`Pose`] keys it. Leaked once per
/// distinct name, which is bounded by the rigs a pack ships.
pub fn intern(name: &str) -> &'static str {
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    static NAMES: OnceLock<Mutex<BTreeSet<&'static str>>> = OnceLock::new();
    let mut names = NAMES.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = names.get(name) {
        return known;
    }
    let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
    names.insert(leaked);
    leaked
}

impl Skeleton {
    /// Parents first.
    pub fn bones(&self) -> &[Bone] {
        &self.bones
    }

    /// Also the index into [`Skeleton::posed_bones`] and into a [`Pose`] laid out for this rig.
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.layout.index_of(name)
    }

    pub fn layout(&self) -> &'static BoneLayout {
        self.layout
    }

    /// The joint at bone `index`, read by index when the pose is laid out for this rig.
    pub fn joint(&self, pose: &Pose, index: usize) -> Quat {
        pose.joint_in(self.layout, index)
    }

    /// Sets the joint at bone `index`, laying the pose out for this rig first if it is not.
    pub fn set_joint(&self, pose: &mut Pose, index: usize, rotation: Quat) {
        pose.set_in(self.layout, index, rotation);
    }

    /// The crown above the floor at rest, meters.
    pub fn height(&self) -> f32 {
        self.height
    }

    pub fn build(&self) -> &Build {
        &self.build
    }

    pub(super) fn from_parts(build: Build, bones: Vec<Bone>, anatomy: super::anatomy::Anatomy, ragdoll: RagdollTuning) -> Skeleton {
        let names: Vec<&'static str> = bones.iter().map(|bone| bone.name).collect();
        let mut skeleton =
            Skeleton { build, height: 0.0, bones, ragdoll, anatomy, layout: BoneLayout::intern(&names), clips_from: None };
        let mut height = f32::MIN;
        skeleton.each_posed_bone(&Pose::rest(), &Transform::IDENTITY, |bone| height = height.max(bone.head.y).max(bone.tail.y));
        skeleton.height = height;
        skeleton
    }

    pub fn clip_rigs(&self) -> ClipRigs<'_> {
        ClipRigs { own: self.kind(), from: self.clips_from }
    }

    pub fn ragdoll(&self) -> RagdollTuning {
        self.ragdoll
    }

    pub fn anatomy(&self) -> &super::anatomy::Anatomy {
        &self.anatomy
    }

    /// The rig file's name, or [`HUMANOID`].
    pub fn kind(&self) -> &str {
        self.build.kind()
    }

    /// Forward kinematics into world space. `root` places the feet, the same
    /// end a `SpawnPoint` marks. For one or two bones use
    /// [`Skeleton::posed_bone`]; to visit them without a list,
    /// [`Skeleton::each_posed_bone`].
    pub fn posed_bones(&self, pose: &Pose, root: &Transform) -> Vec<PosedBone> {
        let mut posed = Vec::with_capacity(self.bones.len());
        self.each_posed_bone(pose, root, |bone| posed.push(bone));
        posed
    }

    /// Every bone placed, handed over one at a time, parents first — the same
    /// values [`Skeleton::posed_bones`] collects, without the list.
    ///
    /// The parents' frames are kept on the stack for any rig that fits, which
    /// every rig built here does. This is what `posed_bones` is written on,
    /// so the two cannot disagree.
    pub fn each_posed_bone(&self, pose: &Pose, root: &Transform, mut visit: impl FnMut(PosedBone)) {
        let root = self.offset_root(pose, root);
        let mut globals = Scratch::<Transform, BONES_ON_THE_STACK>::new(self.bones.len(), Transform::IDENTITY);

        for (index, bone) in self.bones.iter().enumerate() {
            let parent = match bone.parent {
                Some(parent) => globals[parent],
                None => root,
            };
            let global = parent.mul_transform(self.local(pose, bone, index));
            visit(Self::place(bone, &global));
            globals[index] = global;
        }
    }

    /// One bone placed, exactly as it comes out of [`Skeleton::posed_bones`]
    /// at the same index.
    ///
    /// Walks that bone's own ancestors and nothing else, so reading a hand or
    /// a head costs four or five transforms rather than the whole rig. The
    /// products are taken root-first, in the same order the full pass takes
    /// them, which is what makes the answer identical rather than merely
    /// close: floating-point multiplication does not reassociate.
    ///
    /// Panics on an index the rig does not have, as indexing the list would.
    pub fn posed_bone(&self, pose: &Pose, root: &Transform, index: usize) -> PosedBone {
        let root = self.offset_root(pose, root);
        Self::place(&self.bones[index], &self.global(pose, &root, index))
    }

    /// A bone's world frame, recursing to the root first so the products are
    /// taken in the order [`Skeleton::each_posed_bone`] takes them. Bounded
    /// by the rig's depth, which is a handful.
    fn global(&self, pose: &Pose, root: &Transform, index: usize) -> Transform {
        let bone = &self.bones[index];
        let parent = match bone.parent {
            Some(parent) => self.global(pose, root, parent),
            None => *root,
        };
        parent.mul_transform(self.local(pose, bone, index))
    }

    /// The root the bones hang from, moved by the pose's root offset.
    fn offset_root(&self, pose: &Pose, root: &Transform) -> Transform {
        let mut root = *root;
        // The offset is in hip-heights, so a crouch authored on one body is
        // the same crouch on a taller one. Applied in the root's own frame so
        // it turns with the body.
        root.translation += root.rotation * (pose.root_offset * self.anatomy.hip);
        root
    }

    fn local(&self, pose: &Pose, bone: &Bone, index: usize) -> Transform {
        Transform {
            translation: bone.head,
            rotation: bone.rest * self.joint(pose, index),
            scale: Vec3::ONE,
        }
    }

    fn place(bone: &Bone, global: &Transform) -> PosedBone {
        PosedBone {
            name: bone.name,
            head: global.translation,
            tail: global.translation + global.rotation * (Vec3::Y * bone.length),
            rotation: global.rotation,
            length: bone.length,
            thickness: bone.thickness,
        }
    }
}

/// The default build's humanoid, built once.
pub fn default_humanoid() -> &'static Skeleton {
    static RIG: OnceLock<Skeleton> = OnceLock::new();
    RIG.get_or_init(|| humanoid(Build::default()))
}

/// The default pack's `rigs/humanoid.toml`, compiled in so a body can be built before any pack is
/// read, and on a machine that reads none. A pack's own copy replaces it through
/// [`crate::common::class::ClassBuilds`].
pub fn humanoid_file() -> &'static super::rig_file::RigFile {
    static FILE: OnceLock<super::rig_file::RigFile> = OnceLock::new();
    FILE.get_or_init(|| {
        toml::from_str(include_str!("../../../assets/default/rigs/humanoid.toml"))
            .unwrap_or_else(|why| panic!("the built-in rigs/humanoid.toml will not read: {why}"))
    })
}

/// Bones a per-body working list keeps on the stack. Every rig built here
/// fits; one that does not spills to the heap rather than failing.
pub(crate) const BONES_ON_THE_STACK: usize = 32;

/// A working list as long as a rig, on the stack for any rig that fits and on
/// the heap for one that does not.
///
/// Forward kinematics wants each parent's frame, and the ragdoll solver wants
/// a few lists per tick — where each point started, which are touching a
/// wall, each bone's frame. As `Vec`s those were allocations per body per
/// frame, and a rocket into a crowd is dozens of bodies at once. One type for
/// all of them, so the allowance and the fallback are said once.
pub(crate) struct Scratch<T, const N: usize> {
    inline: [T; N],
    spilled: Vec<T>,
    len: usize,
}

impl<T: Copy, const N: usize> Scratch<T, N> {
    pub(crate) fn new(len: usize, fill: T) -> Self {
        Scratch {
            inline: [fill; N],
            // `Vec::new` does not allocate, so a rig that fits pays nothing
            // for the fallback.
            spilled: if len > N { vec![fill; len] } else { Vec::new() },
            len,
        }
    }
}

impl<T, const N: usize> std::ops::Deref for Scratch<T, N> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        if self.len <= N { &self.inline[..self.len] } else { &self.spilled }
    }
}

impl<T, const N: usize> std::ops::DerefMut for Scratch<T, N> {
    fn deref_mut(&mut self) -> &mut [T] {
        if self.len <= N { &mut self.inline[..self.len] } else { &mut self.spilled }
    }
}

/// A bone after forward kinematics, in world space.
#[derive(Clone, Copy, Debug)]
pub struct PosedBone {
    pub name: &'static str,
    pub head: Vec3,
    pub tail: Vec3,
    /// `+Y` head to tail. Carries the roll the endpoints cannot.
    pub rotation: Quat,
    pub length: f32,
    pub thickness: Vec2,
}

impl PosedBone {
    pub fn prism(&self) -> Transform {
        Transform {
            translation: self.head + self.rotation * (Vec3::Y * self.length * 0.5),
            rotation: self.rotation,
            scale: Vec3::new(self.thickness.x, self.length, self.thickness.y),
        }
    }
}

/// Joint rotations away from rest. Sparse: a pose names only the joints it
/// moves, and is valid on any skeleton with those bones.
///
/// Stored by bone index in a rig's [`BoneLayout`] once it has one, so a rig reading or writing a
/// joint does no name lookup. A joint named with no layout, or one the layout lacks, is kept by
/// name in `loose`, which is where a pose built by name with no rig in hand puts everything.
#[derive(Component, Clone, Debug, Default)]
pub struct Pose {
    /// The body's offset from standing, in hip-heights so it means the same on
    /// every build.
    pub root_offset: Vec3,
    layout: Option<&'static BoneLayout>,
    /// By the layout's index. `None` is a joint this pose does not name.
    joints: Vec<Option<Quat>>,
    loose: Vec<(&'static str, Quat)>,
}

impl PartialEq for Pose {
    fn eq(&self, other: &Pose) -> bool {
        if self.root_offset != other.root_offset {
            return false;
        }
        if self.same_layout(other) && self.loose.is_empty() && other.loose.is_empty() {
            let shared = self.joints.len().min(other.joints.len());
            return self.joints[..shared] == other.joints[..shared]
                && self.joints[shared..].iter().all(Option::is_none)
                && other.joints[shared..].iter().all(Option::is_none);
        }
        self.posed_joints().count() == other.posed_joints().count()
            && self.posed_joints().all(|(name, rotation)| other.named(name) == Some(rotation))
    }
}

impl Pose {
    pub fn rest() -> Pose {
        Pose::default()
    }

    fn same_layout(&self, other: &Pose) -> bool {
        match (self.layout, other.layout) {
            (Some(a), Some(b)) => std::ptr::eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    fn is_laid_out_for(&self, layout: &'static BoneLayout) -> bool {
        self.layout.is_some_and(|ours| std::ptr::eq(ours, layout))
    }

    fn named(&self, name: &str) -> Option<Quat> {
        if let Some(index) = self.layout.and_then(|layout| layout.index_of(name)) {
            return self.joints.get(index).copied().flatten();
        }
        self.loose.iter().find(|(loose, _)| *loose == name).map(|(_, rotation)| *rotation)
    }

    /// Identity for a bone this pose does not name. By name: a rig reading its own bones asks
    /// [`Skeleton::joint`], which reads by index.
    pub fn joint(&self, name: &str) -> Quat {
        self.named(name).unwrap_or(Quat::IDENTITY)
    }

    /// By name: a rig writing its own bones asks [`Skeleton::set_joint`].
    pub fn set(&mut self, name: &'static str, rotation: Quat) {
        if let Some(index) = self.layout.and_then(|layout| layout.index_of(name)) {
            self.put(index, rotation);
            return;
        }
        match self.loose.iter_mut().find(|(loose, _)| *loose == name) {
            Some((_, slot)) => *slot = rotation,
            None => self.loose.push((name, rotation)),
        }
    }

    fn put(&mut self, index: usize, rotation: Quat) {
        if self.joints.len() <= index {
            self.joints.resize(index + 1, None);
        }
        self.joints[index] = Some(rotation);
    }

    /// See [`Skeleton::joint`].
    pub fn joint_in(&self, layout: &'static BoneLayout, index: usize) -> Quat {
        if self.is_laid_out_for(layout) && self.loose.is_empty() {
            return self.joints.get(index).copied().flatten().unwrap_or(Quat::IDENTITY);
        }
        self.joint(layout.names[index])
    }

    /// See [`Skeleton::set_joint`].
    pub fn set_in(&mut self, layout: &'static BoneLayout, index: usize, rotation: Quat) {
        self.lay_out_for(layout);
        self.put(index, rotation);
    }

    /// Moves every joint to where `layout` keeps it. Free when the pose is already laid out for
    /// it, which is every pose a rig works on after its first write.
    pub fn lay_out_for(&mut self, layout: &'static BoneLayout) {
        if self.is_laid_out_for(layout) {
            return;
        }
        let named: Vec<(&'static str, Quat)> = self.posed_joints().collect();
        self.layout = Some(layout);
        self.joints.clear();
        self.joints.resize(layout.len(), None);
        self.loose.clear();
        for (name, rotation) in named {
            self.set(name, rotation);
        }
    }

    /// Back to [`Pose::rest`], keeping the joints' storage and layout for reuse.
    pub fn reset_to_rest(&mut self) {
        self.root_offset = Vec3::ZERO;
        self.joints.fill(None);
        self.loose.clear();
    }

    /// A joint only one side names blends toward rest. Slerp takes the short
    /// way, since a long way round bends a knee backwards in transit.
    pub fn lerp(from: &Pose, to: &Pose, t: f32) -> Pose {
        let mut blended = from.clone();
        blended.blend_toward(to, t);
        blended
    }

    /// `*self = Pose::lerp(self, to, t)`, in place.
    pub fn blend_toward(&mut self, to: &Pose, t: f32) {
        let t = t.clamp(0.0, 1.0);
        self.root_offset = self.root_offset.lerp(to.root_offset, t);
        if let Some(layout) = to.layout {
            self.lay_out_for(layout);
        }
        if self.same_layout(to) && self.loose.is_empty() && to.loose.is_empty() {
            if self.joints.len() < to.joints.len() {
                self.joints.resize(to.joints.len(), None);
            }
            for (index, ours) in self.joints.iter_mut().enumerate() {
                let theirs = to.joints.get(index).copied().flatten();
                *ours = match (*ours, theirs) {
                    (Some(ours), theirs) => Some(ours.slerp(theirs.unwrap_or(Quat::IDENTITY), t)),
                    (None, Some(theirs)) => Some(Quat::IDENTITY.slerp(theirs, t)),
                    (None, None) => None,
                };
            }
            return;
        }
        // Each joint once: a joint both sides name is blended here and skipped below, rather
        // than slerped twice.
        let ours: Vec<(&'static str, Quat)> = self.posed_joints().collect();
        for (name, rotation) in &ours {
            self.set(name, rotation.slerp(to.joint(name), t));
        }
        for (name, rotation) in to.posed_joints() {
            if !ours.iter().any(|(ours, _)| *ours == name) {
                self.set(name, Quat::IDENTITY.slerp(rotation, t));
            }
        }
    }

    /// `*self = from.clone()`, keeping this pose's storage.
    pub fn copy_from(&mut self, from: &Pose) {
        self.root_offset = from.root_offset;
        self.layout = from.layout;
        self.joints.clone_from(&from.joints);
        self.loose.clone_from(&from.loose);
    }

    pub fn with(mut self, name: &'static str, rotation: Quat) -> Pose {
        self.set(name, rotation);
        self
    }

    pub fn posed_joints(&self) -> impl Iterator<Item = (&'static str, Quat)> + '_ {
        let names = self.layout.map_or(&[][..], |layout| layout.names());
        names
            .iter()
            .zip(&self.joints)
            .filter_map(|(name, rotation)| rotation.map(|rotation| (*name, rotation)))
            .chain(self.loose.iter().copied())
    }
}

/// A [`Pose`] borrowed from a per-thread pool and handed back on drop, so a
/// working copy made every frame keeps its storage. Its contents are whatever
/// it last held.
pub(crate) struct ScratchPose(Option<Pose>);

thread_local! {
    static SCRATCH_POSES: std::cell::RefCell<Vec<Pose>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl ScratchPose {
    pub(crate) fn take() -> ScratchPose {
        ScratchPose(Some(SCRATCH_POSES.with(|pool| pool.borrow_mut().pop()).unwrap_or_default()))
    }
}

impl std::ops::Deref for ScratchPose {
    type Target = Pose;

    fn deref(&self) -> &Pose {
        self.0.as_ref().expect("held until drop")
    }
}

impl std::ops::DerefMut for ScratchPose {
    fn deref_mut(&mut self) -> &mut Pose {
        self.0.as_mut().expect("held until drop")
    }
}

impl Drop for ScratchPose {
    fn drop(&mut self) {
        if let Some(pose) = self.0.take() {
            // `try_with`: a thread being torn down has no pool to return to.
            let _ = SCRATCH_POSES.try_with(|pool| {
                let mut pool = pool.borrow_mut();
                if pool.len() < 8 {
                    pool.push(pose);
                }
            });
        }
    }
}

/// The built-in humanoid sized by `build`, whatever rig `build` names: an A-pose (arms 45° down),
/// feet on `y = 0` at the origin, facing `-Z` (forward for [`crate::game::player`]); `+X` is the
/// character's right. A build that will not build is drawn at the default build's size.
pub fn humanoid(build: Build) -> Skeleton {
    let build = Build { rig: HUMANOID.to_string(), ..build };
    super::rig_file::build_rig(humanoid_file(), &build).unwrap_or_else(|why| {
        warn!("The humanoid will not build as asked: {why}");
        super::rig_file::build_rig(humanoid_file(), &Build::default()).expect("the built-in humanoid builds")
    })
}

/// Turns world-space landmarks into parent-relative bones.
#[derive(Default)]
pub(super) struct Builder {
    pub(super) bones: Vec<Bone>,
    /// Each bone's rest orientation and head position in world rest space.
    rest: Vec<(Quat, Vec3)>,
}

impl Builder {
    /// Parents first: panics on a parent not yet added, which a rig file is checked for.
    pub(super) fn bone_shaped(
        &mut self,
        name: &'static str,
        parent: Option<&'static str>,
        head: Vec3,
        tail: Vec3,
        thickness: Vec2,
        (constraint, profile): (super::joints::JointConstraint, super::mesh::Profile),
    ) {
        let parent = parent.map(|parent| {
            self.bones
                .iter()
                .position(|bone| bone.name == parent)
                .unwrap_or_else(|| panic!("bone {name} is attached to {parent}, which has not been added yet"))
        });

        let along = tail - head;
        let length = along.length();
        let rest_global = bone_rotation(along);

        let (local_head, local_rest) = match parent {
            Some(parent) => {
                let (parent_rotation, parent_head) = self.rest[parent];
                let inverse = parent_rotation.inverse();
                (inverse * (head - parent_head), inverse * rest_global)
            }
            None => (head, rest_global),
        };

        self.bones.push(Bone {
            name,
            parent,
            head: local_head,
            rest: local_rest,
            length,
            thickness,
            constraint,
            profile,
        });
        self.rest.push((rest_global, head));
    }
}

/// The orientation that points a bone's local `+Y` down its own length, with
/// local `+Z` at world forward where meaningful so mirrored bones come out
/// mirrored. `Quat::from_rotation_arc` picks an arbitrary roll for a bone
/// pointing straight down, which every leg does.
fn bone_rotation(along: Vec3) -> Quat {
    let y = along.normalize_or_zero();
    if y == Vec3::ZERO {
        return Quat::IDENTITY;
    }
    // Feet lie along forward, so they take up as reference instead.
    let reference = if y.z.abs() > 0.9 { Vec3::Y } else { Vec3::NEG_Z };
    let z = (reference - y * reference.dot(y)).normalize();
    let x = y.cross(z);
    Quat::from_mat3(&Mat3::from_cols(x, y, z))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_build_of_a_rig_shares_one_layout() {
        let short = humanoid(Build { scale: 0.8, ..Build::default() });
        let tall = humanoid(Build::default().with_length("arm", 0.7));
        assert!(std::ptr::eq(short.layout(), tall.layout()));
        for (index, bone) in short.bones().iter().enumerate() {
            assert_eq!(short.index_of(bone.name), Some(index));
        }
    }

    #[test]
    fn a_pose_reads_the_same_by_name_and_by_index() {
        let skeleton = humanoid(Build::default());
        let bent = Quat::from_rotation_x(0.4);
        let by_name = Pose::rest().with(bone::SHIN_L, bent);
        let mut by_index = Pose::rest();
        let shin = skeleton.index_of(bone::SHIN_L).unwrap();
        skeleton.set_joint(&mut by_index, shin, bent);
        assert_eq!(by_name, by_index, "a loose pose and a laid-out one naming the same joints differ");
        assert_eq!(skeleton.joint(&by_name, shin), bent);
        assert_eq!(by_index.joint(bone::SHIN_L), bent);
        let mut laid_out = by_name.clone();
        laid_out.lay_out_for(skeleton.layout());
        assert_eq!(laid_out, by_name);
        assert_eq!(posed(&skeleton, &laid_out)[bone::FOOT_L].head, posed(&skeleton, &by_name)[bone::FOOT_L].head);
    }

    #[test]
    fn a_pose_laid_out_for_one_rig_still_reads_on_another() {
        let skeleton = humanoid(Build::default());
        let other = BoneLayout::intern(&["tail", bone::CHEST]);
        let turned = Quat::from_rotation_y(0.3);
        let mut pose = Pose::rest();
        pose.set_in(other, 1, turned);
        pose.set_in(other, 0, turned);
        let chest = skeleton.index_of(bone::CHEST).unwrap();
        assert_eq!(skeleton.joint(&pose, chest), turned);
        pose.lay_out_for(skeleton.layout());
        assert_eq!(skeleton.joint(&pose, chest), turned);
        assert_eq!(pose.joint("tail"), turned, "a joint the new rig lacks was dropped");
    }

    #[test]
    fn blending_a_loose_pose_into_a_laid_out_one_blends_every_joint_once() {
        let skeleton = humanoid(Build::default());
        let mut pose = Pose::rest();
        let chest = skeleton.index_of(bone::CHEST).unwrap();
        skeleton.set_joint(&mut pose, chest, Quat::from_rotation_x(1.0));
        let to = Pose::rest().with(bone::CHEST, Quat::from_rotation_x(0.0)).with(bone::NECK, Quat::from_rotation_x(1.0));
        pose.blend_toward(&to, 0.5);
        assert!(pose.joint(bone::CHEST).abs_diff_eq(Quat::from_rotation_x(0.5), 1e-5));
        assert!(pose.joint(bone::NECK).abs_diff_eq(Quat::from_rotation_x(0.5), 1e-5));
        assert_eq!(pose.posed_joints().count(), 2);
    }

    fn posed(skeleton: &Skeleton, pose: &Pose) -> HashMap<&'static str, PosedBone> {
        skeleton
            .posed_bones(pose, &Transform::IDENTITY)
            .into_iter()
            .map(|bone| (bone.name, bone))
            .collect()
    }

    fn rest(proportions: Build) -> HashMap<&'static str, PosedBone> {
        let skeleton = humanoid(proportions.clone());
        posed(&skeleton, &Pose::rest())
    }

    /// A floating or sunken rig disagrees with the spawn clearance check.
    /// Fails if the humanoid's anatomy names a bone or limb it lacks, or points a foot or hand at
    /// the wrong limb.
    #[test]
    fn every_build_publishes_an_anatomy_that_names_its_own_bones() {
        for class in crate::common::class::ClassBuilds::shipped().humanoids() {
            let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(class));
            let anatomy = skeleton.anatomy();
            assert_eq!(anatomy.problems(skeleton.bones()), Vec::<String>::new(), "{class:?}");
            let named = |limb: Option<&super::super::anatomy::Limb>| limb.map(|limb| limb.name);
            assert_eq!(named(anatomy.hand(0)), Some("right_arm"), "{class:?}: the trigger hand");
            assert_eq!(named(anatomy.hand(1)), Some("left_arm"), "{class:?}: the support hand");
            let feet: Vec<_> = anatomy.feet.iter().map(|foot| anatomy.limbs[foot.limb].name).collect();
            assert_eq!(feet, ["left_leg", "right_leg"], "{class:?}: the feet");
            assert!(anatomy.carry.is_some() && anatomy.head.is_some(), "{class:?}: no carry or head");
            let shares: f32 = anatomy.look.iter().map(|(_, share)| share).sum();
            assert!((shares - 1.0).abs() < 1e-6, "{class:?}: the look shares come to {shares}");
            assert!((anatomy.leg - super::super::ik::chain_length(&skeleton, &super::super::ik::LEFT_LEG)).abs() < 1e-6);
        }
    }

    #[test]
    fn a_rest_pose_stands_on_the_ground_at_its_stated_height() {
        for build in [Build::default(), Build::stocky(), Build::lanky()] {
            let skeleton = humanoid(build);
            let bones = posed(&skeleton, &Pose::rest());
            let crown = bones[bone::HEAD].tail.y;
            assert!((crown - skeleton.height()).abs() < 1e-4, "crown at {crown}, height is {}", skeleton.height());

            let lowest = bones.values().map(|bone| bone.head.y.min(bone.tail.y)).fold(f32::MAX, f32::min);
            assert!(lowest >= 0.0, "a bone is underground at y = {lowest}");
            assert!(lowest < skeleton.height() * 0.06, "the body is floating: lowest bone at y = {lowest}");
        }
    }

    /// Wide classes must not start their arms inside the chest.
    #[test]
    fn no_build_starts_its_arms_inside_its_own_chest() {
        for class in crate::common::class::ClassBuilds::shipped().humanoids() {
            let proportions = crate::common::class::ClassBuilds::shipped().of(class);
            let skeleton = humanoid(proportions.clone());
            let bones = posed(&skeleton, &Pose::rest());
            let chest_half = bones[bone::CHEST].thickness.x * 0.5;
            let shoulder = bones[bone::UPPER_ARM_R].head.x;

            assert!(
                shoulder >= chest_half - 1e-4,
                "the {:?}'s shoulder is {shoulder:.3} m out and its chest {chest_half:.3} m",
                class,
            );
        }
    }

    /// A T-pose rest would silently change every arm animation.
    #[test]
    fn the_rest_pose_is_an_a_pose() {
        let bones = rest(Build::default());
        let shoulder = bones[bone::UPPER_ARM_R].head;
        let hand = bones[bone::HAND_R].tail;

        assert!(hand.x > shoulder.x, "the arm is not out: {} vs {}", hand.x, shoulder.x);
        assert!(hand.y < shoulder.y, "the arm is not down: {} vs {}", hand.y, shoulder.y);
        let drop = shoulder.y - hand.y;
        let out = hand.x - shoulder.x;
        assert!((drop / out - 1.0).abs() < 0.2, "the arm is at the wrong angle: out {out}, down {drop}");
    }

    /// Otherwise every animation is subtly one-sided.
    #[test]
    fn the_two_sides_mirror() {
        let bones = rest(Build::default());
        for (left, right) in [
            (bone::HAND_L, bone::HAND_R),
            (bone::FOOT_L, bone::FOOT_R),
            (bone::UPPER_ARM_L, bone::UPPER_ARM_R),
        ] {
            let l = bones[left].tail;
            let r = bones[right].tail;
            assert!(
                (l - Vec3::new(-r.x, r.y, r.z)).length() < 1e-5,
                "{left} at {l} does not mirror {right} at {r}"
            );
        }
    }

    /// Otherwise the rig comes apart when rotated.
    #[test]
    fn a_chain_joins_up_when_posed() {
        let skeleton = humanoid(Build::stocky());
        let pose = Pose::rest()
            .with(bone::UPPER_ARM_R, Quat::from_rotation_x(-0.9))
            .with(bone::FOREARM_R, Quat::from_rotation_x(-1.2))
            .with(bone::CHEST, Quat::from_rotation_z(0.3));
        let bones = posed(&skeleton, &pose);

        for (parent, child) in [
            (bone::UPPER_ARM_R, bone::FOREARM_R),
            (bone::FOREARM_R, bone::HAND_R),
            (bone::THIGH_L, bone::SHIN_L),
            (bone::SHIN_L, bone::FOOT_L),
        ] {
            let joint = bones[parent].tail;
            let head = bones[child].head;
            assert!((joint - head).length() < 1e-5, "{child} came off {parent}: {head} vs {joint}");
        }
    }

    /// One pose must give the same joint angles on different builds; storing
    /// positions breaks this.
    #[test]
    fn one_pose_reads_the_same_on_bodies_of_different_proportions() {
        let pose = Pose::rest()
            .with(bone::UPPER_ARM_R, Quat::from_rotation_x(-1.1))
            .with(bone::FOREARM_R, Quat::from_rotation_x(-1.4));

        let angle_between = |bones: &HashMap<&'static str, PosedBone>| {
            let upper = (bones[bone::UPPER_ARM_R].tail - bones[bone::UPPER_ARM_R].head).normalize();
            let fore = (bones[bone::FOREARM_R].tail - bones[bone::FOREARM_R].head).normalize();
            upper.dot(fore).clamp(-1.0, 1.0).acos()
        };

        let stocky = posed(&humanoid(Build::stocky()), &pose);
        let lanky = posed(&humanoid(Build::lanky()), &pose);

        let (a, b) = (angle_between(&stocky), angle_between(&lanky));
        assert!((a - b).abs() < 1e-4, "the same pose bent the elbow differently: {a} vs {b}");

        // The builds must actually differ.
        let stocky_hand = stocky[bone::HAND_R].tail;
        let lanky_hand = lanky[bone::HAND_R].tail;
        assert!(
            (stocky_hand - lanky_hand).length() > 0.1,
            "the two builds put the hand in the same place: {stocky_hand} and {lanky_hand}"
        );
    }

    /// In meters a crouch would drop a short build through the floor.
    #[test]
    fn a_root_offset_scales_with_the_body() {
        let mut pose = Pose::rest();
        pose.root_offset = Vec3::new(0.0, -0.25, 0.0);

        for proportions in [Build::default(), Build::lanky()] {
            let skeleton = humanoid(proportions.clone());
            let standing = posed(&skeleton, &Pose::rest())[bone::HEAD].tail.y;
            let crouched = posed(&skeleton, &pose)[bone::HEAD].tail.y;
            let dropped = standing - crouched;
            let expected = skeleton.anatomy().hip * 0.25;
            assert!((dropped - expected).abs() < 1e-4, "dropped {dropped}, expected {expected}");
        }
    }

    /// An IK pass on one leg must not straighten the other.
    #[test]
    fn a_pose_leaves_unnamed_joints_alone() {
        let skeleton = humanoid(Build::default());
        let before = posed(&skeleton, &Pose::rest());
        let after = posed(&skeleton, &Pose::rest().with(bone::THIGH_R, Quat::from_rotation_x(0.7)));

        assert!((before[bone::FOOT_L].tail - after[bone::FOOT_L].tail).length() < 1e-6);
        assert!((before[bone::FOOT_R].tail - after[bone::FOOT_R].tail).length() > 0.05);
    }

    /// The root transform places the feet, as a spawn point marks them.
    #[test]
    fn the_root_transform_places_the_feet() {
        let skeleton = humanoid(Build::default());
        let feet = Vec3::new(3.0, 2.0, -4.0);
        let yaw = std::f32::consts::FRAC_PI_2;
        let root = Transform::from_translation(feet).with_rotation(Quat::from_rotation_y(yaw));

        let bones = posed(&skeleton, &Pose::rest());
        let placed: HashMap<_, _> = skeleton
            .posed_bones(&Pose::rest(), &root)
            .into_iter()
            .map(|bone| (bone.name, bone))
            .collect();

        let crown = placed[bone::HEAD].tail;
        assert!((crown - (feet + Vec3::Y * skeleton.height())).length() < 1e-4, "crown at {crown}");

        let hand = placed[bone::HAND_R].tail - feet;
        let unturned = bones[bone::HAND_R].tail;
        assert!((hand - Quat::from_rotation_y(yaw) * unturned).length() < 1e-4);
    }

    /// Reading one bone is the full pass's answer for that bone, to the bit.
    /// Hitboxes, IK and the hold all read single bones now, so "close" would
    /// be a body whose head box or planted foot depends on which function
    /// asked. Every bone, every build, through poses that bend every joint,
    /// with roots that move, turn, scale and carry a root offset.
    #[test]
    fn one_bone_is_placed_exactly_as_the_whole_rig_places_it() {
        let bent = |seed: f32| {
            let mut pose = Pose::rest();
            for (n, bone) in humanoid(Build::default()).bones().iter().enumerate() {
                let k = seed + n as f32 * 0.37;
                pose.set(bone.name, Quat::from_euler(EulerRot::YXZ, k.sin() * 0.6, (k * 1.3).cos() * 0.8, (k * 0.7).sin() * 0.4));
            }
            pose.root_offset = Vec3::new(0.05 * seed.sin(), -0.3 * seed.cos().abs(), 0.1);
            pose
        };
        let poses = [Pose::rest(), bent(0.5), bent(1.9), bent(-3.2)];
        let roots = [
            Transform::IDENTITY,
            Transform::from_xyz(3.0, -1.5, 7.25).with_rotation(Quat::from_rotation_y(2.1)),
            Transform::from_xyz(-0.4, 0.2, 1.0)
                .with_rotation(Quat::from_euler(EulerRot::XYZ, 0.3, -1.2, 0.8))
                .with_scale(Vec3::new(1.1, 0.9, 1.3)),
        ];

        for proportions in [Build::default(), Build::stocky(), Build::lanky()] {
            let skeleton = humanoid(proportions.clone());
            for pose in &poses {
                for root in &roots {
                    let all = skeleton.posed_bones(pose, root);
                    let mut visited = 0;
                    skeleton.each_posed_bone(pose, root, |posed| {
                        assert_eq!(posed.tail, all[visited].tail);
                        visited += 1;
                    });
                    assert_eq!(visited, all.len());

                    for (index, whole) in all.iter().enumerate() {
                        let one = skeleton.posed_bone(pose, root, index);
                        assert_eq!(one.name, whole.name);
                        assert_eq!(one.head, whole.head, "{} head", whole.name);
                        assert_eq!(one.tail, whole.tail, "{} tail", whole.name);
                        assert_eq!(one.rotation, whole.rotation, "{} rotation", whole.name);
                    }
                }
            }
        }
    }
}
