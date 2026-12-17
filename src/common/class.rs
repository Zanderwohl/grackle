use std::collections::BTreeMap;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::skeleton::rig::{humanoid, Build, Skeleton, HUMANOID};
use crate::common::skeleton::rig_file::{build_rig, RigFile};

/// Meters. The moving body, spawn clearance and the editor's spawn gizmo all
/// read these constants, so they cannot drift apart. Must stay at least the
/// maximum [`Class`] height; a test checks it.
pub const TALLEST_CLASS_HEIGHT: f32 = 2.0;

/// From the feet.
pub const TALLEST_CLASS_EYE_HEIGHT: f32 = 1.8;

/// Half-extent on the two ground axes.
pub const CLASS_RADIUS: f32 = 0.35;

pub const CLASS_HALF_EXTENTS: Vec3 =
    Vec3::new(CLASS_RADIUS, TALLEST_CLASS_HEIGHT * 0.5, CLASS_RADIUS);

/// Both the gap a body fits through only by ducking and the height of the
/// shootable box.
pub const CROUCH_HEIGHT: f32 = 1.5;

/// From the feet.
pub const CROUCH_EYE_HEIGHT: f32 = 1.2;

/// What the body is, not what it asked for (that is
/// [`crate::common::skeleton::BodyRequests`]): under a low ceiling a body stays
/// crouched whether it wants to or not.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Reflect, Serialize, Deserialize)]
pub enum Stance {
    #[default]
    Standing,
    Crouched,
}

impl Stance {
    pub fn height(&self) -> f32 {
        match self {
            Stance::Standing => TALLEST_CLASS_HEIGHT,
            Stance::Crouched => CROUCH_HEIGHT,
        }
    }

    pub fn eye_height(&self) -> f32 {
        match self {
            Stance::Standing => TALLEST_CLASS_EYE_HEIGHT,
            Stance::Crouched => CROUCH_EYE_HEIGHT,
        }
    }

    pub fn half_extents(&self) -> Vec3 {
        Vec3::new(CLASS_RADIUS, self.height() * 0.5, CLASS_RADIUS)
    }

    /// Relative to the body's center, which is what its transform is.
    pub fn eye_offset(&self) -> f32 {
        self.eye_height() - self.height() * 0.5
    }

    /// The sign is the caller's: down keeping the feet still on the ground,
    /// up keeping the head still in the air.
    pub fn center_shift() -> f32 {
        (Stance::Standing.height() - Stance::Crouched.height()) * 0.5
    }
}

/// Spawn points mark the feet; collision works in centers.
pub fn body_center_from_feet(feet: Vec3) -> Vec3 {
    feet + Vec3::Y * (TALLEST_CLASS_HEIGHT * 0.5)
}

/// A class, by the key its pack files name it with (`loadouts.toml`, `bodies/<key>.toml`,
/// `modes.toml`). The shipped classes are named constants; a pack declares another by giving it a
/// loadout ([`Class::declare`]). A component because a viewer builds a remote body's rig from it,
/// and sent as its key, so a class only the server's pack has still arrives.
#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Class(&'static str);

#[allow(non_upper_case_globals)]
impl Class {
    pub const Scout: Class = Class("scout");
    pub const Soldier: Class = Class("soldier");
    pub const Pyro: Class = Class("pyro");
    pub const Demoman: Class = Class("demoman");
    pub const Heavy: Class = Class("heavy");
    pub const Engineer: Class = Class("engineer");
    pub const Medic: Class = Class("medic");
    pub const Sniper: Class = Class("sniper");
    pub const Spy: Class = Class("spy");
    /// The one being escorted.
    pub const Civilian: Class = Class("civilian");
    /// The placeholder everybody plays as until a class can be picked. Its loadout carries one of
    /// every kind of action.
    ///
    /// A corpse's build is read off its rig, never keyed on a class; a body need not have one.
    pub const Mercenary: Class = Class("mercenary");
    /// Two legs, a long neck, a tail and two short arms that grip a weapon: the first class built
    /// on a rig file (`rigs/raptor.toml`).
    pub const Raptor: Class = Class("raptor");

    pub const Cowboy: Class = Class("cowboy");
    pub const SocietyLady: Class = Class("society_lady");
    pub const Strongman: Class = Class("strongman");

    /// In display order.
    pub const SHIPPED: [Class; 15] = [
        Class::Scout,
        Class::Soldier,
        Class::Pyro,
        Class::Demoman,
        Class::Heavy,
        Class::Engineer,
        Class::Medic,
        Class::Sniper,
        Class::Spy,
        Class::Civilian,
        Class::Mercenary,
        Class::Raptor,
        Class::Cowboy,
        Class::SocietyLady,
        Class::Strongman,
    ];
}

/// Classes packs have declared beyond [`Class::SHIPPED`], in the order they were first named.
static DECLARED: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

/// The most classes a process declares. Each is leaked for the process's life and a server's keys
/// arrive off the wire, so a server sending endless new ones cannot grow a client without bound.
const MOST_DECLARED: usize = 256;

impl Default for Class {
    fn default() -> Self {
        Class::Scout
    }
}

impl std::fmt::Debug for Class {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl Serialize for Class {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0)
    }
}

impl<'de> Deserialize<'de> for Class {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let key = String::deserialize(deserializer)?;
        Class::declare(&key).ok_or_else(|| serde::de::Error::custom(format!("`{key}` is not a class key")))
    }
}

impl Class {
    pub fn key(class: Class) -> String {
        class.0.to_owned()
    }

    pub fn as_str(self) -> &'static str {
        self.0
    }

    /// Whether `key` can name a class: lowercase letters, digits and underscores, which keeps it a
    /// TOML bare key and a lang key in every pack.
    pub fn is_key(key: &str) -> bool {
        !key.is_empty() && key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    }

    /// A class already shipped or declared.
    pub fn named(key: &str) -> Option<Class> {
        if let Some(shipped) = Class::SHIPPED.into_iter().find(|class| class.0 == key) {
            return Some(shipped);
        }
        let declared = DECLARED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        declared.iter().find(|known| **known == key).map(|known| Class(known))
    }

    /// The class `key` names, declaring it if no pack has yet; `None` for a key that cannot be one.
    pub fn declare(key: &str) -> Option<Class> {
        if let Some(class) = Class::named(key) {
            return Some(class);
        }
        if !Class::is_key(key) {
            return None;
        }
        let mut declared = DECLARED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(&known) = declared.iter().find(|known| **known == key) {
            return Some(Class(known));
        }
        if declared.len() >= MOST_DECLARED {
            warn!("`{key}` is not declared as a class: {MOST_DECLARED} already are");
            return None;
        }
        // Leaked once per class for the process, which is what lets a class stay `Copy`.
        let key: &'static str = Box::leak(key.to_owned().into_boxed_str());
        declared.push(key);
        Some(Class(key))
    }

    /// Every class: the shipped ones in display order, then those packs declared.
    pub fn known() -> Vec<Class> {
        let declared = DECLARED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Class::SHIPPED.into_iter().chain(declared.iter().map(|key| Class(key))).collect()
    }

    /// The lang file's name for it, else its key read as words.
    pub fn name(&self) -> String {
        crate::common::lang::get_maybe(&["class", "names", self.0]).unwrap_or_else(|| {
            let words = self.0.replace('_', " ");
            let mut letters = words.chars();
            letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
        })
    }
}

/// What each class is built like, read from the packs' body files by
/// [`crate::common::class_file`]. A client builds it from the server's
/// body files and rigs once they are mounted, so every machine builds the same rigs.
///
/// Keyed by [`Class::key`] in a `BTreeMap` so two equal tables compare equal.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ClassBuilds {
    pub builds: BTreeMap<String, Build>,
    /// The rig files the builds name, by name, each already checked.
    pub rigs: BTreeMap<String, RigFile>,
    /// The pack each build was read from, for the character editor to save it back there.
    #[serde(skip)]
    pub build_packs: BTreeMap<String, std::path::PathBuf>,
    /// The pack each rig file was read from.
    #[serde(skip)]
    pub rig_packs: BTreeMap<String, std::path::PathBuf>,
}

impl ClassBuilds {
    pub fn clip_rigs(&self) -> Vec<String> {
        let mut rigs: Vec<String> =
            self.rigs.iter().flat_map(|(name, file)| std::iter::once(name.clone()).chain(file.clips_from.clone())).collect();
        rigs.sort();
        rigs.dedup();
        rigs
    }

    /// A class the pack does not describe is built as the default build rather than not at all.
    pub fn of(&self, class: Class) -> Build {
        self.builds.get(&Class::key(class)).cloned().unwrap_or_default()
    }

    /// The classes built as the humanoid, which the humanoid's own tests are about.
    pub fn humanoids(&self) -> impl Iterator<Item = Class> + '_ {
        Class::known().into_iter().filter(|class| self.builds.get(&Class::key(*class)).is_some_and(|build| build.rig == HUMANOID))
    }

    pub fn rig_for(&self, class: Class) -> Skeleton {
        self.skeleton(&self.of(class))
    }

    /// A rig this table does not hold is drawn as the built-in humanoid rather than not at all,
    /// as a missing build is.
    pub fn skeleton(&self, build: &Build) -> Skeleton {
        let Some(file) = self.rigs.get(&build.rig) else {
            return humanoid(build.clone());
        };
        build_rig(file, build).unwrap_or_else(|why| {
            warn!("The {} rig will not build: {why}", build.kind());
            humanoid(build.clone())
        })
    }

    /// The default pack's builds. What tests and tools use; there is
    /// deliberately no table written in Rust to drift from the file.
    pub fn shipped() -> Self {
        crate::common::class_file::load_builds(
            &crate::common::assets::Assets::default(),
            &crate::common::assets::default_packs(),
        )
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    
    /// Fails if a class is taller than spawn clearance is checked for, which
    /// would pass the editor and wedge a head in the ceiling at runtime.
    #[test]
    fn no_class_is_taller_than_the_clearance_a_spawn_is_checked_for() {
        for class in Class::SHIPPED {
            let height = ClassBuilds::shipped().rig_for(class).height();
            assert!(
                height <= TALLEST_CLASS_HEIGHT + 1.0e-4,
                "{class:?} is {height} m tall, taller than the {TALLEST_CLASS_HEIGHT} m a spawn point is checked for"
            );
        }
    }

    /// Ten, the `Mercenary` placeholder, which is in the iterator on purpose so the animation
    /// grid shows it, and the raptor.
    #[test]
    fn shipped_classes_include_fourteen_humanoids_and_the_raptor() {
        assert_eq!(Class::SHIPPED.len(), 15);
        assert_eq!(ClassBuilds::shipped().humanoids().count(), 14);
    }

    /// Fails if two classes share a build or the extremes are too close to
    /// tell apart at a glance.
    #[test]
    fn every_class_has_a_silhouette_of_its_own() {
        let builds = ClassBuilds::shipped();
        let all: Vec<Build> = Class::SHIPPED.into_iter().map(|class| builds.of(class)).collect();
        for (index, build) in all.iter().enumerate() {
            for other in &all[index + 1..] {
                assert_ne!(build, other, "two classes are built identically");
            }
        }

        let rigs: Vec<Skeleton> = builds.humanoids().map(|class| builds.rig_for(class)).collect();
        let spread = |of: &dyn Fn(&Skeleton) -> f32| {
            let values: Vec<f32> = rigs.iter().map(of).collect();
            let low = values.iter().copied().fold(f32::MAX, f32::min);
            let high = values.iter().copied().fold(f32::MIN, f32::max);
            high / low
        };
        let at = |rig: &Skeleton, name: &str| rig.posed_bone(&crate::common::skeleton::Pose::rest(), &Transform::IDENTITY, rig.index_of(name).unwrap());
        assert!(spread(&|rig| rig.anatomy().leg) > 1.2, "the legs are all alike");
        assert!(spread(&|rig| at(rig, crate::common::skeleton::bone::UPPER_ARM_R).head.x) > 1.4, "the shoulders are all alike");
        assert!(spread(&|rig| at(rig, crate::common::skeleton::bone::THIGH_R).thickness.x) > 2.0, "the builds are all alike");
    }

    /// Fails if the Civilian stops being wider at the middle than the Heavy
    /// while smaller overall, which needs `belly` separate from `girth`.
    #[test]
    fn the_civilian_is_rotund_rather_than_merely_large() {
        let civilian = ClassBuilds::shipped().of(Class::Civilian);
        let heavy = ClassBuilds::shipped().of(Class::Heavy);

        let height = |build: &Build| ClassBuilds::shipped().skeleton(build).height();
        assert!(height(&civilian) < height(&heavy), "the Civilian is not the smaller of the two");
        assert!(civilian.girth < heavy.girth, "the Civilian is built bigger than the Heavy");

        // Measured off the built rig: on a build this wide
        // `shoulder_half_width` is only a floor.
        let belly = |p: &Build| {
            let skeleton = crate::common::skeleton::humanoid(p.clone());
            skeleton.bones()[skeleton.index_of(crate::common::skeleton::bone::PELVIS).unwrap()].thickness.x
        };
        let shoulders = |p: &Build| {
            let skeleton = crate::common::skeleton::humanoid(p.clone());
            let bones = skeleton.posed_bones(
                &crate::common::skeleton::Pose::rest(),
                &bevy::prelude::Transform::IDENTITY,
            );
            let shoulder = bones
                .iter()
                .find(|bone| bone.name == crate::common::skeleton::bone::UPPER_ARM_R)
                .expect("the rig has an arm");
            shoulder.head.x * 2.0
        };
        assert!(
            belly(&civilian) > shoulders(&civilian),
            "the Civilian's shoulders are {:.2} m across and his middle {:.2} m",
            shoulders(&civilian),
            belly(&civilian),
        );
        assert!(
            belly(&civilian) > belly(&heavy),
            "the Civilian's middle is {:.2} m against the Heavy's {:.2} m",
            belly(&civilian),
            belly(&heavy)
        );
    }

    /// Fails if a class only a pack declares does not cross the wire as its key, or a key that
    /// could not name a class is let in.
    #[test]
    fn a_declared_class_crosses_the_wire_by_its_key() {
        let class = Class::declare("wire_test_class").unwrap();
        assert_eq!(Class::named("wire_test_class"), Some(class));
        let bytes = postcard::to_allocvec(&class).unwrap();
        assert_eq!(postcard::from_bytes::<Class>(&bytes).unwrap(), class);
        assert_eq!(Class::declare("Not A Key"), None);
        assert_eq!(Class::Raptor.name(), crate::get!("class.names.raptor"));
        assert_eq!(class.name(), "Wire test class");
    }
}
