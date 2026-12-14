//! A rig read from a pack's `rigs/<name>.toml`: named lengths, joint constraints, bones that
//! refer to both, and the [`Anatomy`] that says what the bones are for. A class names one in
//! a body file (`bodies/<class>.toml`); see `documentation/skeleton-files.md` and `documentation/rigs.md`.
//!
//! A bone states no length of its own and no position: it names a length (or a share of one),
//! a direction in the body's rest frame, and where along its parent it hangs. A build overrides
//! any length by name and scales the whole rig, so a slider is a length and the rig cannot
//! disagree with itself about how long a limb is.


use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::anatomy::{Anatomy, Foot, Limb};
use super::ik::Chain;
use super::joints::{JointAxis, JointConstraint};
use super::play::Regions;
use super::rig::{intern, intern_list, Build, Builder, RagdollTuning, Skeleton};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigFile {
    /// The lowest bone end's height off the floor at scale 1, meters: what a foot's mesh adds
    /// below its bone.
    #[serde(default)]
    pub sole: f32,
    /// Another rig whose clips this one plays for any clip it has none of its own for, matched to
    /// its bones by name; `humanoid` is the shared clips under no folder. A track naming a bone or
    /// limb this rig lacks does nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clips_from: Option<String>,
    pub lengths: Vec<LengthEntry>,
    pub constraints: Vec<ConstraintEntry>,
    /// Parents before children.
    pub bones: Vec<BoneEntry>,
    #[serde(default)]
    pub limbs: Vec<LimbEntry>,
    #[serde(default)]
    pub feet: Vec<FootEntry>,
    /// Limb names: the trigger hand, then the support hand.
    #[serde(default)]
    pub hands: Vec<String>,
    /// The bone whose tail a weapon hangs from.
    #[serde(default)]
    pub carry: Option<String>,
    /// The bone the head hitbox is built from.
    #[serde(default)]
    pub head: Option<String>,
    /// Where a weapon is fixed on a body with no hands.
    #[serde(default)]
    pub mount: Option<MountEntry>,
    #[serde(default)]
    pub look: Vec<LookEntry>,
    /// Bones that turn back against the legs; see `Anatomy::twist`. Shaped as `look` is.
    #[serde(default)]
    pub twist: Vec<LookEntry>,
    #[serde(default)]
    pub viewmodel: Vec<ViewmodelEntry>,
    pub measures: Measures,
    #[serde(default, skip_serializing_if = "RagdollEntry::is_empty")]
    pub ragdoll: RagdollEntry,
}

/// `[ragdoll]` as written: each field absent is [`RagdollTuning::default`]'s.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RagdollEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spring: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damping: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spring_damping: Option<f32>,
}

impl RagdollEntry {
    fn is_empty(&self) -> bool {
        *self == RagdollEntry::default()
    }

    pub fn tuning(&self) -> RagdollTuning {
        let default = RagdollTuning::default();
        RagdollTuning {
            spring: self.spring.unwrap_or(default.spring),
            damping: self.damping.unwrap_or(default.damping),
            spring_damping: self.spring_damping.unwrap_or(default.spring_damping),
        }
    }

    /// Why a corpse could not be stepped with it: a spring or damping that adds speed rather than
    /// taking it away, or a stronger spring at the soft stop than at the hard one.
    pub fn problem(&self) -> Option<String> {
        let tuning = self.tuning();
        let [soft, hard] = tuning.spring;
        let numbers = [soft, hard, tuning.damping, tuning.spring_damping];
        if numbers.iter().any(|value| !value.is_finite() || *value < 0.0) {
            return Some("[ragdoll]: every value must be a number of 0 or more".into());
        }
        if soft > hard {
            return Some("[ragdoll]: spring at the soft stop is more than at the hard one".into());
        }
        if tuning.damping > 1.0 {
            return Some("[ragdoll]: damping is a share of a turn, at most 1".into());
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LengthEntry {
    pub name: String,
    /// Meters at scale 1.
    pub length: f32,
}

/// A joint's three axes in degrees; an axis left out is held at rest. See [`JointConstraint`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConstraintEntry {
    pub name: String,
    #[serde(default)]
    pub flex: Option<AxisEntry>,
    #[serde(default)]
    pub abduct: Option<AxisEntry>,
    #[serde(default)]
    pub twist: Option<AxisEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AxisEntry {
    pub hard: [f32; 2],
    /// Absent: the hard stops.
    #[serde(default)]
    pub soft: Option<[f32; 2]>,
    /// The natural body posture.
    #[serde(default)]
    pub center: f32,
}

impl AxisEntry {
    pub fn radians(&self) -> JointAxis {
        let soft = self.soft.unwrap_or(self.hard);
        JointAxis {
            hard: self.hard.map(f32::to_radians),
            soft: soft.map(f32::to_radians),
            center: self.center.to_radians(),
        }
    }
}

impl ConstraintEntry {
    pub fn constraint(&self) -> Result<JointConstraint, String> {
        let axis = |axis: &Option<AxisEntry>| axis.map_or(JointAxis::HELD, |axis| axis.radians());
        let constraint = JointConstraint { flex: axis(&self.flex), abduct: axis(&self.abduct), twist: axis(&self.twist) };
        match constraint.problem() {
            Some(problem) => Err(format!("constraint {}: {problem}", self.name)),
            None => Ok(constraint),
        }
    }
}

/// A length's name, or a share of one: a limb whose bones grow together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LengthRef {
    Named(String),
    Share { of: String, share: f32 },
}

impl LengthRef {
    pub fn name(&self) -> &str {
        match self {
            LengthRef::Named(name) | LengthRef::Share { of: name, .. } => name,
        }
    }

    fn share(&self) -> f32 {
        match self {
            LengthRef::Named(_) => 1.0,
            LengthRef::Share { share, .. } => *share,
        }
    }
}

/// Meters at scale 1 in the body's rest frame, or a length along a direction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Offset {
    Meters([f32; 3]),
    Length { length: String, along: [f32; 3] },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoneEntry {
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    /// How far along its parent its head sits, 0 the parent's head and 1 its tail.
    #[serde(default = "one")]
    pub at: f32,
    /// From there, before the build's scale.
    #[serde(default)]
    pub offset: Option<Offset>,
    /// Head to tail at rest, in the body's frame; normalized on load.
    pub direction: [f32; 3],
    pub length: LengthRef,
    /// Full width on the bone's own X and Z, meters at scale 1.
    pub thickness: [f32; 2],
    /// How much of the build's girth its thickness takes.
    #[serde(default = "one")]
    pub girth: f32,
    /// How much of the build's belly its thickness takes.
    #[serde(default)]
    pub belly: f32,
    /// One of `Regions::NAMED`, or a name of the rig's own; absent is never masked.
    #[serde(default)]
    pub region: Option<String>,
    /// One of the file's `constraints`.
    pub constraint: String,
    /// A shape from `mesh::profile_named`.
    #[serde(default)]
    pub profile: Option<String>,
}

fn one() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimbEntry {
    pub name: String,
    pub upper: String,
    /// Bones between `upper` and `lower`, root first: a chain of three or more is solved by
    /// FABRIK, within each bone's joint limit.
    #[serde(default)]
    pub between: Vec<String>,
    pub lower: String,
    #[serde(default)]
    pub tip: Option<String>,
    /// -1 left, 1 right.
    pub side: f32,
    /// In the body's frame. Absent is forward for a limb that straightens, else an elbow's.
    #[serde(default)]
    pub pole: Option<[f32; 3]>,
    /// Bones whose head joint bends away from the pole; only a three-bone leg's `lower`, the
    /// hock, is accepted.
    #[serde(default)]
    pub bends_away: Vec<String>,
    /// Only picks the default pole: forward, as a knee, rather than an elbow's.
    #[serde(default)]
    pub straightens: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootEntry {
    pub limb: String,
    /// Fraction of a stride.
    pub phase: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountEntry {
    pub bone: String,
    /// Meters at scale 1, from the bone's tail, in the aim's frame (`-Z` along it).
    #[serde(default)]
    pub offset: [f32; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LookEntry {
    pub bone: String,
    pub share: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewmodelEntry {
    pub bone: String,
    /// 0 the trigger hand, 1 the support hand.
    pub hand: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Measures {
    /// The limb whose length is a leg-length.
    pub leg: String,
    /// What an arm-length is: a limb's reach, or one of the file's lengths. Absent is a
    /// leg-length.
    #[serde(default)]
    pub arm: Option<ArmMeasure>,
    /// The bone whose head's height off the floor is a hip-height.
    pub hip: String,
    /// Where a crouched body's crown sits, as a share of the crouched box's height; see
    /// `Anatomy::crouched_crown`.
    #[serde(default = "the_box_top")]
    pub crouched_crown: f32,
    /// The bone the eye sits in, `EYE_UP_THE_HEAD` of the way to its tail: where the play
    /// camera and every shot start. Absent, the eye is at the shared standing height.
    #[serde(default)]
    pub eye: Option<String>,
}

fn the_box_top() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ArmMeasure {
    Limb(String),
    Length { length: String },
}

impl RigFile {
    /// Builds it at scale 1, as a check: anything [`build_rig`] or [`Anatomy::problems`] objects
    /// to.
    pub fn check(&self, name: &str) -> Result<(), String> {
        let skeleton = build_rig(self, &Build { rig: name.to_string(), ..default() })?;
        match skeleton.anatomy().problems(skeleton.bones()).as_slice() {
            [] => Ok(()),
            problems => Err(problems.join("; ")),
        }
    }

    /// A length at scale 1 as `build` has it: its own value, else the file's.
    pub fn length(&self, build: &Build, name: &str) -> Option<f32> {
        let stated = self.lengths.iter().find(|length| length.name == name)?.length;
        Some(build.lengths.get(name).copied().unwrap_or(stated))
    }

    /// Every joint at its constraint's center: the rig's natural body posture.
    pub fn natural_pose(skeleton: &Skeleton) -> super::rig::Pose {
        let mut pose = super::rig::Pose::rest();
        Self::natural_pose_into(skeleton, &mut pose);
        pose
    }

    /// Sets every jointed bone of `pose` to its constraint's center, leaving the rest as they were.
    pub fn natural_pose_into(skeleton: &Skeleton, pose: &mut super::rig::Pose) {
        for (index, bone) in skeleton.bones().iter().enumerate() {
            if bone.parent.is_some() {
                skeleton.set_joint(pose, index, bone.constraint.center_rotation());
            }
        }
    }
}

/// `file` sized by `build`. Fails on a file that names a bone, length, limb, region, constraint or
/// shape it does not define, or lists a child before its parent.
pub fn build_rig(file: &RigFile, build: &Build) -> Result<Skeleton, String> {
    if !(build.scale.is_finite() && build.scale > 0.0) {
        return Err(format!("a build's scale is above zero, not {}", build.scale));
    }
    for length in &file.lengths {
        if !(length.length.is_finite() && length.length > 0.0) {
            return Err(format!("length {} is {} m, not above zero", length.name, length.length));
        }
    }
    let scale = build.scale;
    let length = |name: &str| {
        file.length(build, name).map(|meters| meters * scale).ok_or_else(|| format!("no length called {name}"))
    };
    let index_of = |name: &str| file.bones.iter().position(|bone| bone.name == name);

    let mut placed: Vec<(Vec3, Vec3)> = Vec::with_capacity(file.bones.len());
    for (index, bone) in file.bones.iter().enumerate() {
        let start = match &bone.parent {
            None => Vec3::ZERO,
            Some(parent) => {
                let parent_index = index_of(parent)
                    .filter(|at| *at < index)
                    .ok_or_else(|| format!("bone {} hangs from {parent}, which is not listed before it", bone.name))?;
                let (head, tail) = placed[parent_index];
                head.lerp(tail, bone.at)
            }
        };
        let offset = match &bone.offset {
            None => Vec3::ZERO,
            Some(Offset::Meters(meters)) => Vec3::from_array(*meters) * scale,
            Some(Offset::Length { length: name, along }) => {
                Vec3::from_array(*along).try_normalize().ok_or_else(|| format!("bone {}: its offset goes nowhere", bone.name))?
                    * length(name)?
            }
        };
        let direction = Vec3::from_array(bone.direction)
            .try_normalize()
            .ok_or_else(|| format!("bone {}: its direction is no direction", bone.name))?;
        let meters = length(bone.length.name())? * bone.length.share();
        if !(meters.is_finite() && meters > 0.0) {
            return Err(format!("bone {} is {meters} m long", bone.name));
        }
        let head = start + offset;
        placed.push((head, head + direction * meters));
    }
    let floor = placed.iter().flat_map(|(head, tail)| [head.y, tail.y]).fold(f32::MAX, f32::min);
    let lift = Vec3::Y * (file.sole * scale - floor);

    let constraints = file
        .constraints
        .iter()
        .map(|entry| Ok((entry.name.as_str(), entry.constraint()?)))
        .collect::<Result<Vec<_>, String>>()?;
    let mut builder = Builder::default();
    for (bone, (head, tail)) in file.bones.iter().zip(&placed) {
        let constraint = constraints
            .iter()
            .find(|(name, _)| *name == bone.constraint)
            .map(|(_, constraint)| *constraint)
            .ok_or_else(|| format!("bone {}: no constraint called {}", bone.name, bone.constraint))?;
        // Stated as away from the midline; a bone's own abduct is toward its local `-X`, which
        // is outward on the left only.
        let constraint = if (head.x + tail.x) * 0.5 > 1.0e-4 { constraint.mirrored() } else { constraint };
        let profile = match &bone.profile {
            Some(kind) => super::mesh::profile_named(kind).ok_or_else(|| format!("bone {}: no shape called {kind}", bone.name))?,
            None => super::mesh::profile_named("default").ok_or("the default shape is missing")?,
        };
        let thickness = Vec2::from_array(bone.thickness)
            * scale
            * (1.0 + (build.girth - 1.0) * bone.girth)
            * (1.0 + (build.belly - 1.0) * bone.belly);
        builder.bone_shaped(
            intern(&bone.name),
            bone.parent.as_deref().map(intern),
            *head + lift,
            *tail + lift,
            thickness,
            (constraint, profile),
        );
    }
    let bones = builder.bones;

    let bone = |name: &str| bones.iter().position(|bone| bone.name == name).ok_or_else(|| format!("no bone called {name}"));
    // Every rig's six, then a bit for each name of the rig's own, in the order its bones name them.
    let mut region_names: Vec<(&'static str, Regions)> =
        Regions::NAMED.into_iter().map(|(region, name)| (name, region)).collect();
    let mut regions = Vec::with_capacity(file.bones.len());
    for entry in &file.bones {
        let Some(name) = &entry.region else {
            regions.push(Regions::NONE);
            continue;
        };
        let region = match region_names.iter().find(|(named, _)| named == name) {
            Some((_, region)) => *region,
            None => {
                let index = Regions::FIRST_OWN + (region_names.len() - Regions::NAMED.len()) as u32;
                if index >= u32::BITS {
                    return Err(format!("bone {}: more regions than a rig may name", entry.name));
                }
                region_names.push((intern(name), Regions::bit(index)));
                Regions::bit(index)
            }
        };
        regions.push(region);
    }
    let limbs = file
        .limbs
        .iter()
        .map(|limb| {
            let upper = bone(&limb.upper)?;
            bone(&limb.lower)?;
            for name in &limb.between {
                bone(name)?;
            }
            if let Some(tip) = &limb.tip {
                bone(tip)?;
            }
            let order: Vec<&String> =
                std::iter::once(&limb.upper).chain(&limb.between).chain(std::iter::once(&limb.lower)).collect();
            let mut away = 0u32;
            for name in &limb.bends_away {
                match order.iter().position(|bone| *bone == name) {
                    Some(2) if order.len() == 3 => away |= 1 << 2,
                    _ => {
                        return Err(format!(
                            "limb {}: only a three-bone leg's last joint bends away, not {name}'s",
                            limb.name
                        ))
                    }
                }
            }
            let pole = match (limb.pole, limb.straightens) {
                (Some(pole), _) => Vec3::from_array(pole),
                (None, true) => Vec3::NEG_Z,
                (None, false) => super::ik::elbow_pole(limb.side),
            };
            let chain = Chain {
                upper: intern(&limb.upper),
                middle: intern_list(&limb.between),
                lower: intern(&limb.lower),
                tip: limb.tip.as_deref().map(intern),
                away,
            };
            if chain.is_digitigrade() {
                super::ik::DigitigradeLeg::of(&bones, &chain).map_err(|problem| format!("limb {}: {problem}", limb.name))?;
            }
            Ok(Limb {
                name: intern(&limb.name),
                chain,
                side: limb.side,
                pole,
                region: regions[upper],
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let limb = |name: &str| limbs.iter().position(|limb| limb.name == name).ok_or_else(|| format!("no limb called {name}"));
    let feet = file
        .feet
        .iter()
        .map(|foot| Ok(Foot { limb: limb(&foot.limb)?, phase: foot.phase }))
        .collect::<Result<Vec<_>, String>>()?;
    let mut hands = [None; 2];
    for (slot, name) in hands.iter_mut().zip(&file.hands) {
        *slot = Some(limb(name)?);
    }
    let reach = |limb: usize| super::ik::reach_of(&bones, &limbs[limb].chain);
    let leg = reach(limb(&file.measures.leg)?);
    let arm = match &file.measures.arm {
        Some(ArmMeasure::Limb(name)) => reach(limb(name)?),
        Some(ArmMeasure::Length { length: name }) => length(name)?,
        None => leg,
    };
    let hip = bone(&file.measures.hip)?;
    let hip = placed[hip].0.y + lift.y;
    let eye = match &file.measures.eye {
        Some(name) => {
            let (head, tail) = placed[bone(name)?];
            Some(head.lerp(tail, super::anatomy::EYE_UP_THE_HEAD).y + lift.y)
        }
        None => None,
    };

    let head = file.head.as_deref().map(bone).transpose()?;
    let feet_move_the_head = super::anatomy::feet_move(&bones, head, &feet, &limbs);
    let anatomy = Anatomy {
        feet,
        hands,
        carry: file.carry.as_deref().map(bone).transpose()?,
        head,
        mount: file
            .mount
            .as_ref()
            .map(|mount| Ok::<_, String>((bone(&mount.bone)?, Vec3::from_array(mount.offset) * scale)))
            .transpose()?,
        look: file.look.iter().map(|look| Ok((bone(&look.bone)?, look.share))).collect::<Result<_, String>>()?,
        twist: file.twist.iter().map(|twist| Ok((bone(&twist.bone)?, twist.share))).collect::<Result<_, String>>()?,
        viewmodel: file.viewmodel.iter().map(|entry| Ok((bone(&entry.bone)?, entry.hand))).collect::<Result<_, String>>()?,
        regions,
        region_names,
        leg,
        arm,
        hip,
        crouched_crown: file.measures.crouched_crown.clamp(0.1, 1.0),
        eye,
        feet_move_the_head,
        limbs,
    };
    if let Some(problem) = file.ragdoll.problem() {
        return Err(problem);
    }
    if let Some(from) = &file.clips_from
        && *from == build.rig
    {
        return Err(format!("the rig takes its clips from itself, {from}"));
    }
    let mut skeleton = Skeleton::from_parts(build.clone(), bones, anatomy, file.ragdoll.tuning());
    skeleton.clips_from = file.clips_from.as_deref().map(super::rig::intern);
    Ok(skeleton)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::assets::{default_packs, Assets};
    use crate::common::skeleton::ik::{finish_pose, plant_feet, solve, Reach};
    use crate::common::skeleton::rig::Pose;
    use crate::common::skeleton::state::{AnimationState, PoseInputs};

    /// Fails if a rig borrowing the humanoid's clips does not play them as the humanoid does, or a
    /// rig may borrow from itself.
    #[test]
    fn a_rig_plays_the_clips_it_borrows() {
        use crate::common::skeleton::state::AnimationState;
        let library = crate::common::clip_file::load_body_clips(&Assets::default(), &default_packs());
        let mut copy = crate::common::skeleton::rig::humanoid_file().clone();
        let own = build_rig(&copy, &Build { rig: "humanoid_copy".into(), ..default() }).unwrap();
        copy.clips_from = Some(crate::common::skeleton::rig::HUMANOID.into());
        let borrowing = build_rig(&copy, &Build { rig: "humanoid_copy".into(), ..default() }).unwrap();
        let humanoid = build_rig(crate::common::skeleton::rig::humanoid_file(), &Build::default()).unwrap();
        assert!(library.get(AnimationState::Idle).is_some(), "the default pack has no idle clip to borrow");

        let posed = |skeleton: &Skeleton| {
            let mut pose = super::super::rig::Pose::rest();
            let inputs = super::super::PoseInputs { stride: 0.3, speed: 6.0, ..default() };
            super::super::ik::finish_pose_into(skeleton, AnimationState::Idle, &inputs, &Transform::IDENTITY, Some(&library), &mut pose);
            (0..skeleton.bones().len()).map(|index| skeleton.joint(&pose, index)).collect::<Vec<Quat>>()
        };
        let (borrowed, theirs, unborrowed) = (posed(&borrowing), posed(&humanoid), posed(&own));
        for (index, (a, b)) in borrowed.iter().zip(&theirs).enumerate() {
            assert!(a.angle_between(*b) < 1e-4, "{} is posed apart from the humanoid's", humanoid.bones()[index].name);
        }
        assert!(borrowed.iter().zip(&unborrowed).any(|(a, b)| a.angle_between(*b) > 1e-3), "borrowing changed nothing");

        copy.clips_from = Some("humanoid_copy".into());
        assert!(build_rig(&copy, &Build { rig: "humanoid_copy".into(), ..default() }).is_err());
    }

    fn raptor() -> RigFile {
        crate::common::class_file::load_rig(&Assets::default(), &default_packs(), "raptor")
            .expect("the default pack's raptor should load")
    }

    /// The raptor at `scale`, with `lengths` overridden in meters at scale 1.
    fn sized(scale: f32, lengths: &[(&str, f32)]) -> Skeleton {
        let build = Build {
            rig: "raptor".into(),
            scale,
            lengths: lengths.iter().map(|(name, meters)| (name.to_string(), *meters)).collect(),
            ..default()
        };
        build_rig(&raptor(), &build).unwrap()
    }

    fn lowest(skeleton: &Skeleton) -> f32 {
        skeleton
            .posed_bones(&Pose::rest(), &Transform::IDENTITY)
            .iter()
            .map(|bone| bone.head.y.min(bone.tail.y))
            .fold(f32::MAX, f32::min)
    }

    /// Fails if the shipped example stops building, or names something it does not define.
    #[test]
    fn the_raptor_builds_with_nothing_to_complain_about() {
        let rig = sized(1.0, &[]);
        assert_eq!(rig.kind(), "raptor");
        assert_eq!(rig.anatomy().problems(rig.bones()), Vec::<String>::new());
        assert_eq!(rig.anatomy().feet.len(), 2);
        assert!(rig.anatomy().hand(0).is_some() && rig.anatomy().hand(1).is_some(), "the raptor has no hands");
        assert!(rig.anatomy().mount.is_none(), "the raptor holds its weapon, not mounts it");
        assert!(lowest(&rig).abs() < 1e-4, "the raptor's feet are off the floor at {}", lowest(&rig));
    }

    /// A build scales the whole rig and overrides each length by name, feet on the floor.
    #[test]
    fn a_build_sizes_the_rig_and_keeps_its_feet_down() {
        let reference = sized(1.0, &[]);
        let short = sized(0.5, &[]);
        assert!((short.anatomy().leg - reference.anatomy().leg * 0.5).abs() < 1e-4);
        assert!((short.height() - reference.height() * 0.5).abs() < 1e-4);

        let file = raptor();
        let lengthened = |name: &'static str| (name, file.length(&Build::default(), name).unwrap() * 1.25);
        let long_legged = sized(1.0, &[lengthened("thigh"), lengthened("shin"), lengthened("metatarsus")]);
        assert!((long_legged.anatomy().leg - reference.anatomy().leg * 1.25).abs() < 1e-3);
        assert!(lowest(&long_legged).abs() < 1e-4, "longer legs put the feet at {}", lowest(&long_legged));
        assert!(long_legged.anatomy().hip > reference.anatomy().hip, "longer legs did not lift the hips");
    }

    #[test]
    fn a_file_naming_what_it_does_not_define_is_refused() {
        let mut child_first = raptor();
        child_first.bones.swap(0, 1);
        assert!(child_first.check("raptor").is_err(), "a child listed before its parent built");

        let mut bad_limb = raptor();
        bad_limb.limbs[0].lower = "elbow".into();
        assert!(bad_limb.check("raptor").is_err(), "a limb on a missing bone built");

        let mut bad_joint = raptor();
        bad_joint.bones[1].constraint = "swivel".into();
        assert!(bad_joint.check("raptor").is_err(), "an unknown constraint built");

        let mut bad_length = raptor();
        bad_length.bones[1].length = LengthRef::Named("wingspan".into());
        assert!(bad_length.check("raptor").is_err(), "an unknown length built");

        let mut out_of_order = raptor();
        out_of_order.constraints[1].flex = Some(AxisEntry { hard: [-10.0, 10.0], soft: Some([-20.0, 5.0]), center: 0.0 });
        assert!(out_of_order.check("raptor").is_err(), "soft stops outside the hard ones built");
    }

    /// The feet plant and the walk reaches, through the same path a match poses a body by; with no
    /// clip of its own a state stands in rest, never in the humanoid's pose functions.
    #[test]
    fn a_raptor_stands_and_walks_on_its_own_feet() {
        let rig = sized(1.0, &[]);
        let root = Transform::IDENTITY;
        let mut pose = Pose::rest();
        let reached = plant_feet(&rig, &mut pose, &root, &[Default::default(); 2]);
        assert_eq!(reached[..], [Reach::Reached; 2]);

        for step in 0..16 {
            let inputs = PoseInputs { seconds: 0.0, stride: step as f32 / 16.0, speed: 4.0, travel: Vec2::Y, ..Default::default() };
            let pose = finish_pose(&rig, AnimationState::RunForward, &inputs, &root, None);
            assert!(
                pose.joint("chest") == Quat::IDENTITY && pose.joint("upper_arm.l") == Quat::IDENTITY,
                "the raptor was posed by the humanoid's functions",
            );
            assert!(pose.joint("thigh.l") != Quat::IDENTITY, "the raptor's legs did not walk at stride {step}");
        }
    }

    /// A clip for another rig names its limbs, its bones as frames and its feet by number, and
    /// survives being written and read back.
    #[test]
    fn a_clip_can_name_the_rigs_own_parts() {
        use crate::common::skeleton::clip::{Clip, Space, Timing};
        use crate::common::skeleton::play::{apply, Frames};

        let text = r#"
length = 1.0

[[tracks]]
combine = "replace"
unit = "meters"
enabled = true
timing = { foot = 1 }

[tracks.space]
bone = "pelvis"

[tracks.channel]
channel = "effector"
chain = "left_leg"

[[tracks.channel.keys]]
at = 0.0
to = [0.0, -0.6, 0.1]
"#;
        let clip: Clip = toml::from_str(text).expect("the clip should read");
        assert_eq!(clip.tracks[0].space, Space::Bone(crate::common::skeleton::clip::BoneRef::named("pelvis")));
        assert_eq!(clip.tracks[0].timing, Timing::Foot(1));
        let written = toml::to_string(&clip).unwrap();
        assert_eq!(toml::from_str::<Clip>(&written).unwrap(), clip, "{written}");

        let rig = sized(1.0, &[]);
        let root = Transform::IDENTITY;
        let mut pose = Pose::rest();
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(root, root, &ground);
        let reaches = apply(&clip, 0.0, &rig, &mut pose, &frames, None);
        assert_eq!(reaches, [Reach::Reached], "the raptor's own leg did not reach");

        let pelvis = rig.posed_bone(&Pose::rest(), &root, rig.index_of("pelvis").unwrap());
        let wanted = pelvis.tail + pelvis.rotation * Vec3::new(0.0, -0.6, 0.1);
        let ankle = rig.posed_bone(&pose, &root, rig.index_of("metatarsus.l").unwrap()).tail;
        assert!(ankle.distance(wanted) < 1e-3, "the ankle is {} m off a target on the pelvis", ankle.distance(wanted));
    }

    /// A rig names regions of its own after every rig's six, and a claim by that name finds them.
    #[test]
    fn a_rig_names_its_own_regions() {
        let rig = sized(1.0, &[]);
        let anatomy = rig.anatomy();
        let tail = anatomy.region_named("tail").expect("the raptor names its tail");
        assert_eq!(tail, Regions::bit(Regions::FIRST_OWN));
        assert_eq!(anatomy.region_of(rig.index_of("tail.2").unwrap()), tail);
        assert_eq!(anatomy.claims(["tail", "arm.l"]), tail.union(Regions::ARM_L));
        assert_eq!(anatomy.names_of(tail).collect::<Vec<_>>(), ["tail"]);
        assert!(crate::common::skeleton::default_humanoid().anatomy().region_named("tail").is_none());
    }

    /// A chain of three bones reaches what it can, stays inside every joint's limit, comes out the
    /// same every time, and points straight at what it cannot reach.
    #[test]
    fn a_longer_limb_reaches_within_its_joints() {
        let rig = sized(1.0, &[]);
        let tail = *rig.anatomy().limb("tail").expect("the raptor's tail is a limb");
        assert_eq!(tail.chain.middle, ["tail.2"]);
        let root = Transform::IDENTITY;
        let base = rig.posed_bone(&Pose::rest(), &root, rig.index_of("tail.1").unwrap()).head;
        // The rig's own: a high target bowed the other way needs the base to rise past its joint.
        let pole = tail.pole;

        let target = base + Vec3::new(0.15, 0.25, 0.45);
        let mut pose = Pose::rest();
        assert_eq!(solve(&rig, &mut pose, &root, &tail.chain, target, pole), Reach::Reached);
        let tip = rig.posed_bone(&pose, &root, rig.index_of("tail.3").unwrap()).tail;
        assert!(tip.distance(target) < 1e-3, "the tail tip is {} m off", tip.distance(target));

        for name in tail.chain.bones() {
            let index = rig.index_of(name).unwrap();
            let bone = &rig.bones()[index];
            let parent = rig.posed_bone(&pose, &root, bone.parent.unwrap()).rotation;
            let along = (parent * bone.rest).inverse() * rig.posed_bone(&pose, &root, index).rotation * Vec3::Y;
            assert!(bone.constraint.nearest(along).distance(along) < 1e-3, "{name} is outside its joint");
        }

        let mut again = Pose::rest();
        solve(&rig, &mut again, &root, &tail.chain, target, pole);
        for name in tail.chain.bones() {
            assert_eq!(again.joint(name), pose.joint(name), "{name} came out different the second time");
        }

        let far = base + Vec3::new(0.0, 0.0, 5.0);
        let mut stretched = Pose::rest();
        assert_eq!(solve(&rig, &mut stretched, &root, &tail.chain, far, pole), Reach::Short);
        let tip = rig.posed_bone(&stretched, &root, rig.index_of("tail.3").unwrap()).tail;
        assert!(tip.is_finite() && (tip - base).normalize().dot(Vec3::Z) > 0.99, "a short tail does not point at its target");
    }

    /// Breaks if the hock bends forward with the knee, or a roll flips mid-stride.
    #[test]
    fn a_digitigrade_leg_keeps_its_knee_forward_and_its_hock_back() {
        let rig = sized(1.0, &[("thigh", 0.34), ("shin", 0.37), ("metatarsus", 0.3)]);
        let root = Transform::from_xyz(2.0, 0.0, -1.0).with_rotation(Quat::from_rotation_y(0.7));
        let forward = root.rotation * Vec3::NEG_Z;
        let at = |pose: &Pose, name: &str| rig.posed_bone(pose, &root, rig.index_of(name).unwrap());
        for (state, speed, travel) in [
            (AnimationState::Idle, 0.0, Vec2::ZERO),
            (AnimationState::RunForward, 4.5, Vec2::Y),
            (AnimationState::RunForward, 7.5, Vec2::Y),
            (AnimationState::RunBackward, 4.5, Vec2::NEG_Y),
            (AnimationState::StrafeLeft, 4.5, Vec2::NEG_X),
            (AnimationState::CrouchWalk, 3.0, Vec2::Y),
        ] {
            let mut previous: Option<Pose> = None;
            for step in 0..200 {
                let inputs = PoseInputs { stride: step as f32 / 200.0, speed, travel, ..default() };
                let pose = finish_pose(&rig, state, &inputs, &root, None);
                for side in ["l", "r"] {
                    let hip = at(&pose, &format!("thigh.{side}")).head;
                    let ankle = at(&pose, &format!("metatarsus.{side}")).tail;
                    let line = (ankle - hip).normalize();
                    // Ahead of the hip-to-ankle line; 16 mm at full stretch on this build.
                    let ahead = |point: Vec3| {
                        let off = point - hip;
                        (off - line * off.dot(line)).dot(forward)
                    };
                    let knee = ahead(at(&pose, &format!("shin.{side}")).head);
                    let hock = ahead(at(&pose, &format!("metatarsus.{side}")).head);
                    assert!(knee > 0.005, "{state:?} at {step}: the {side} knee is {knee} m ahead");
                    assert!(hock < -0.005, "{state:?} at {step}: the {side} hock is {} m behind", -hock);
                }
                if let Some(before) = &previous {
                    for bone in rig.bones() {
                        let turned = before.joint(bone.name).angle_between(pose.joint(bone.name));
                        assert!(turned < 0.2, "{} turns {turned:.2} rad in a step of {state:?}", bone.name);
                    }
                }
                previous = Some(pose);
            }
        }
    }

    /// Fails if a hinge's stops or `bends_away` is misread.
    #[test]
    fn a_rig_file_states_stops_and_which_joints_bend_away() {
        let rig = sized(1.0, &[]);
        let shin = &rig.bones()[rig.index_of("shin.l").unwrap()];
        assert_eq!(shin.constraint.flex.hard, [(-80.0f32).to_radians(), 55.0f32.to_radians()]);
        assert!(shin.constraint.abduct.is_held(), "a hinge swings sideways");
        let leg = rig.anatomy().limb("left_leg").unwrap().chain;
        assert_eq!(leg.away, 1 << 2, "the hock is the third bone's head");

        let mut file = raptor();
        file.limbs[0].bends_away = vec!["thigh.l".into()];
        assert!(build_rig(&file, &Build { rig: "raptor".into(), ..default() }).is_err());
        let mut file = raptor();
        let knee = file.constraints.iter().position(|constraint| constraint.name == "knee").unwrap();
        file.constraints[knee].flex = Some(AxisEntry { hard: [10.0, 20.0], soft: None, center: 15.0 });
        assert!(build_rig(&file, &Build { rig: "raptor".into(), ..default() }).is_err(), "stops leaving out rest built");
    }

    /// Fails if a reversed knee or a splayed digitigrade leg loads.
    #[test]
    fn a_rig_file_refuses_a_leg_it_cannot_solve() {
        let build = Build { rig: "raptor".into(), ..default() };
        let mut reversed = raptor();
        reversed.limbs[0].bends_away = vec!["shin.l".into()];
        assert!(build_rig(&reversed, &build).is_err(), "a reversed knee loaded");

        let mut splayed = raptor();
        let meta = splayed.bones.iter().position(|bone| bone.name == "metatarsus.l").unwrap();
        splayed.bones[meta].direction[0] -= 0.1;
        assert!(build_rig(&splayed, &build).is_err(), "a splayed digitigrade leg loaded");
    }

    /// Breaks if the solve passes the stops the ragdoll enforces, or the leg cannot reach its own
    /// length.
    #[test]
    fn a_digitigrade_leg_stays_inside_its_stops_and_reaches_its_length() {
        let rig = sized(1.0, &[]);
        let root = Transform::IDENTITY;
        let leg = *rig.anatomy().limb("left_leg").unwrap();
        let hip = rig.posed_bone(&Pose::rest(), &root, rig.index_of("thigh.l").unwrap()).head;
        assert!((rig.anatomy().leg - crate::common::skeleton::ik::chain_length(&rig, &leg.chain)).abs() < 1e-6);

        for step in 0..=40 {
            let turn = Quat::from_rotation_x(step as f32 / 40.0 * 2.4 - 1.2);
            for distance in [0.1, 0.3, 0.5, 0.7, rig.anatomy().leg * 0.999, 1.5] {
                let target = hip + turn * Vec3::NEG_Y * distance;
                let mut pose = Pose::rest();
                let reach = solve(&rig, &mut pose, &root, &leg.chain, target, leg.pole);
                for name in ["shin.l", "metatarsus.l"] {
                    let index = rig.index_of(name).unwrap();
                    let bone = &rig.bones()[index];
                    let parent = rig.posed_bone(&pose, &root, bone.parent.unwrap()).rotation;
                    let along = (parent * bone.rest).inverse() * rig.posed_bone(&pose, &root, index).rotation * Vec3::Y;
                    assert!(bone.constraint.nearest(along).distance(along) < 1e-3, "{name} is past its stops reaching {distance} m");
                }
                if distance < 1.0 && distance > 0.4 {
                    assert_eq!(reach, Reach::Reached, "{distance} m is within the leg's {} m", rig.anatomy().leg);
                    let ankle = rig.posed_bone(&pose, &root, rig.index_of("metatarsus.l").unwrap()).tail;
                    assert!(ankle.distance(target) < 1e-3, "the ankle is {} m off", ankle.distance(target));
                }
            }
        }
    }

    /// Fails if FABRIK stops starting from the natural posture: a target where the natural tail's
    /// tip would be, were the whole tail raised or lowered about its base, is reached in that same
    /// shape. Started from the arc bowed toward the pole, bones came out up to 0.9° off it.
    /// Swung sideways it is about 1° off, since the roll comes from the bend plane's hinge.
    #[test]
    fn a_tail_swung_about_its_base_keeps_its_natural_bend() {
        let rig = sized(1.0, &[]);
        let tail = *rig.anatomy().limb("tail").unwrap();
        let root = Transform::IDENTITY;
        let natural = RigFile::natural_pose(&rig);
        let direction = |pose: &Pose, name: &str| {
            let bone = rig.posed_bone(pose, &root, rig.index_of(name).unwrap());
            (bone.tail - bone.head).normalize()
        };
        let tip = rig.posed_bone(&natural, &root, rig.index_of("tail.3").unwrap()).tail;
        let base = rig.posed_bone(&natural, &root, rig.index_of("tail.1").unwrap()).head;
        for angle in [0.25, 0.1, -0.1, -0.25] {
            let swing = Quat::from_rotation_x(angle);
            let mut pose = Pose::rest();
            assert_eq!(solve(&rig, &mut pose, &root, &tail.chain, base + swing * (tip - base), tail.pole), Reach::Reached);
            for name in tail.chain.bones() {
                let off = direction(&pose, name).angle_between(swing * direction(&natural, name)).to_degrees();
                assert!(off < 0.2, "{name} is {off:.2} degrees off the natural tail swung {angle} rad");
            }
        }
    }

    /// Breaks if the tail rolls half a turn as its target passes over its base.
    #[test]
    fn a_tail_swept_over_its_base_does_not_roll_over() {
        let rig = sized(1.0, &[]);
        let tail = *rig.anatomy().limb("tail").unwrap();
        let root = Transform::IDENTITY;
        let base = rig.posed_bone(&Pose::rest(), &root, rig.index_of("tail.1").unwrap()).head;
        let mut previous: Option<Pose> = None;
        for step in 0..=60 {
            let along = step as f32 / 60.0 * 0.6 - 0.3;
            let target = base + Vec3::new(0.0, 0.45, along);
            let mut pose = Pose::rest();
            solve(&rig, &mut pose, &root, &tail.chain, target, Vec3::Y);
            if let Some(before) = &previous {
                for name in tail.chain.bones() {
                    let turned = before.joint(name).angle_between(pose.joint(name));
                    assert!(turned < 0.5, "{name} turns {turned:.2} rad as the target passes {along} m over the base");
                }
            }
            previous = Some(pose);
        }
    }

    /// Feet let go by a clip's plant weight are where the walk put them, not on the floor.
    #[test]
    fn feet_let_go_are_not_planted() {
        let rig = sized(1.0, &[]);
        let root = Transform::IDENTITY;
        let inputs = PoseInputs { seconds: 0.0, stride: 0.3, speed: 4.0, travel: Vec2::Y, feet_free: 0.0 };
        let planted = finish_pose(&rig, AnimationState::RunForward, &inputs, &root, None);
        let free = finish_pose(&rig, AnimationState::RunForward, &PoseInputs { feet_free: 1.0, ..inputs }, &root, None);
        assert_ne!(planted.joint("thigh.l"), free.joint("thigh.l"), "letting the feet go changed nothing");
        assert_eq!(free.joint("thigh.l"), Quat::IDENTITY, "a let-go raptor leg was posed anyway");
    }

    /// Keys in different spaces are each placed in their own and blended in world space.
    #[test]
    fn a_track_blends_between_keys_in_different_spaces() {
        use crate::common::skeleton::clip::{BoneRef, Channel, ChainRef, Clip, Key, Space, Track};
        use crate::common::skeleton::play::{apply, Frames};
        use crate::common::skeleton::Interpolation;

        let rig = sized(1.0, &[]);
        let root = Transform::IDENTITY;
        let in_body = Vec3::new(-0.12, 0.2, -0.15);
        let on_pelvis = Vec3::new(0.0, -0.55, 0.0);
        let key = |at: f32, to: Vec3, space| Key { space, ..Key::all(at, to.to_array(), Interpolation::Linear) };
        let mut track = Track::rotation("thigh.l");
        track.channel = Channel::Effector {
            chain: ChainRef::LEFT_LEG,
            pole: None,
            keys: vec![key(0.0, in_body, None), key(1.0, on_pelvis, Some(Space::Bone(BoneRef::named("pelvis"))))],
            turn: Default::default(),
        };
        let clip = Clip { length: 1.0, tracks: vec![track], ..Clip::default() };
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(root, root, &ground);
        let mut pose = Pose::rest();
        assert_eq!(apply(&clip, 0.5, &rig, &mut pose, &frames, None), [Reach::Reached]);

        let pelvis = rig.posed_bone(&Pose::rest(), &root, rig.index_of("pelvis").unwrap());
        let wanted = in_body.lerp(pelvis.tail + pelvis.rotation * on_pelvis, 0.5);
        let ankle = rig.posed_bone(&pose, &root, rig.index_of("metatarsus.l").unwrap()).tail;
        assert!(ankle.distance(wanted) < 1e-3, "the ankle is {} m off the halfway point", ankle.distance(wanted));
    }

    /// Every effector in another rig's shipped clips is within reach of its chain, through the
    /// whole clip. One short of it reaches toward the target or drops to rest, and either way
    /// the clip plays as something other than what was authored.
    #[test]
    fn every_rig_clip_reaches_its_targets() {
        use crate::common::class::{Class, ClassBuilds};
        use crate::common::skeleton::clip::Clip;
        use crate::common::skeleton::play::{apply, Frames};
        use crate::common::skeleton::Reach;
        let builds = ClassBuilds::shipped();
        let mut read = 0;
        for class in Class::known().into_iter() {
            let rig = builds.rig_for(class);
            let Ok(files) = std::fs::read_dir(format!("assets/default/animations/{}", rig.kind())) else { continue };
            for file in files.flatten() {
                let path = file.path();
                let clip: Clip = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
                read += 1;
                let ground = |_: Vec3| 0.0;
                for step in 0..=96 {
                    let time = clip.length * step as f32 / 96.0;
                    let mut pose = Pose::rest();
                    let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
                    let reaches = apply(&clip, time, &rig, &mut pose, &frames, None);
                    assert!(
                        reaches.iter().all(|reach| *reach == Reach::Reached),
                        "{class:?}: {} at {time:.2} s: {reaches:?}",
                        path.display()
                    );
                }
            }
        }
        assert!(read > 0, "no rig clip was found, so this checked nothing");
    }

    fn at<'a>(bones: &'a [crate::common::skeleton::rig::PosedBone], name: &str) -> &'a crate::common::skeleton::rig::PosedBone {
        bones.iter().find(|bone| bone.name == name).unwrap()
    }

    /// Fails if a center is read in the wrong frame or with the wrong sign. The humanoid floats as
    /// NASA-STD-3000's Figure 3.3.4.3-1 draws it: angles seen from the side and from the front,
    /// as the figure measures them. Forward is `-Z`.
    #[test]
    fn the_humanoids_natural_posture_is_nasas() {
        let rig = crate::common::skeleton::default_humanoid();
        let natural = rig.posed_bones(&RigFile::natural_pose(rig), &Transform::IDENTITY);
        let along = |name: &str| {
            let bone = at(&natural, name);
            (bone.tail - bone.head).normalize()
        };
        // From the body's vertical, seen from the front (outward on the right positive) and from
        // the side (forward positive).
        let front = |v: Vec3| v.x.atan2(-v.y).to_degrees();
        let side = |v: Vec3| (-v.z).atan2(-v.y).to_degrees();
        let near = |what: &str, got: f32, wanted: f32| {
            assert!((got - wanted).abs() < 2.0, "{what} is {got:.1} degrees, not {wanted}");
        };
        near("the upper arm from the side", side(along("upper_arm.r")), 36.0);
        near("the upper arm from the front", front(along("upper_arm.r")), 39.0);
        near("the elbow", 180.0 - along("upper_arm.r").angle_between(along("forearm.r")).to_degrees(), 122.0);
        near("the thigh from the side", side(along("thigh.r")), 52.0);
        near("the thigh from the front", front(along("thigh.r")), 12.0);
        near("the knee from the front", front(along("thigh.r")) - front(along("shin.r")), 20.0);
        near("the knee", 180.0 - along("thigh.r").angle_between(along("shin.r")).to_degrees(), 133.0);
        near("the head", side(-along("head")), -24.0);
        let forearm = along("forearm.r");
        assert!(forearm.y.abs() < 0.2 && forearm.x < 0.0, "the forearm is not level and across the body: {forearm}");
        for (left, right) in [("hand.l", "hand.r"), ("foot.l", "foot.r")] {
            let (l, r) = (at(&natural, left).tail, at(&natural, right).tail);
            assert!(l.distance(Vec3::new(-r.x, r.y, r.z)) < 1e-4, "{left} at {l} does not mirror {right} at {r}");
        }
    }

    /// The raptor's is the fossils': its neck an S, the base drawn back past vertical and the
    /// segments above it and the head bending forward, the head ending higher and further back, its
    /// tail raised, its legs crouched.
    #[test]
    fn the_raptors_natural_posture_is_drawn_back() {
        let rig = sized(1.0, &[]);
        let root = Transform::IDENTITY;
        let rest = rig.posed_bones(&Pose::rest(), &root);
        let natural = rig.posed_bones(&RigFile::natural_pose(&rig), &root);
        let along = |bones, name: &str| {
            let bone = at(bones, name);
            (bone.tail - bone.head).normalize()
        };
        let base = along(&natural, "neck.1");
        assert!(base.z > 0.05 && base.y > 0.0, "the neck's base does not lean back of vertical: {base}");
        // Radians forward (toward -Z) from the parent's direction to the bone's, in the side view.
        let bend = |bones, parent: &str, name: &str| -along(bones, parent).cross(along(bones, name)).x;
        let chain = [("spine", "neck.1", -1.0), ("neck.1", "neck.2", 1.0), ("neck.2", "neck.3", 1.0), ("neck.3", "head", 1.0)];
        for (parent, name, sign) in chain {
            let change = bend(&natural, parent, name) - bend(&rest, parent, name);
            assert!(change * sign > 0.05, "{name} bends {change:.3} rad from rest, the wrong way for an S");
        }
        let (head_before, head_after) = (at(&rest, "head").tail, at(&natural, "head").tail);
        assert!(head_after.z > head_before.z + 0.1, "the head is not drawn back: {head_before} to {head_after}");
        assert!(head_after.y > head_before.y, "the head is not raised: {head_before} to {head_after}");
        assert!(at(&natural, "tail.3").tail.y > at(&rest, "tail.3").tail.y + 0.1, "the tail is not raised");
        for side in ["l", "r"] {
            let foot = |bones| at(bones, &format!("foot.{side}")).tail;
            assert!(foot(&natural).y > foot(&rest).y + 0.05, "the {side} leg is not crouched");
        }
    }

    /// Every shipped rig's centers sit inside their soft stops and rest inside the hard ones, which
    /// loading refuses otherwise.
    #[test]
    fn every_shipped_constraint_is_in_order() {
        for file in [crate::common::skeleton::rig::humanoid_file().clone(), raptor()] {
            for constraint in &file.constraints {
                constraint.constraint().unwrap();
            }
        }
    }

    /// Fails if `[ragdoll]` does not reach the skeleton, a file without it does not get the
    /// defaults, or a spring that adds speed is let through.
    #[test]
    fn the_ragdolls_tuning_is_read_from_the_rig_file() {
        let shipped = crate::common::skeleton::rig::humanoid_file().clone();
        assert_eq!(build_rig(&shipped, &Build::default()).unwrap().ragdoll(), RagdollTuning::default());

        let mut bare = shipped.clone();
        bare.ragdoll = RagdollEntry::default();
        assert_eq!(build_rig(&bare, &Build::default()).unwrap().ragdoll(), RagdollTuning::default());

        let mut tuned = shipped.clone();
        tuned.ragdoll.damping = Some(0.2);
        assert_eq!(build_rig(&tuned, &Build::default()).unwrap().ragdoll().damping, 0.2);

        let mut wrong = shipped;
        wrong.ragdoll.spring = Some([0.5, 0.1]);
        assert!(build_rig(&wrong, &Build::default()).is_err(), "a spring weaker at the hard stop was built");
    }
}
