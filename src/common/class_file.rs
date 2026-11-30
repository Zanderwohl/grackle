//! Reading what each class is built like from a pack's body files, `bodies/<class>.toml`, and the
//! rig files under `rigs/` those builds name. A body is read by name for each class the packs
//! declare, since nothing behind a `fetch` can list a folder.
//!
//! A bad entry is dropped with a line naming the file and the class, and that
//! class is then built as the default build: a body that looks wrong is
//! something you can see, where a panic on a listen server is not. A bad rig file
//! leaves the classes naming it built as the humanoid.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::assets::{AssetError, Assets};
use crate::common::class::{Class, ClassBuilds, TALLEST_CLASS_HEIGHT};
use crate::common::skeleton::rig::{Build, Part, HUMANOID};
use crate::common::skeleton::rig_file::RigFile;

pub const BODIES_DIR: &str = "bodies";
pub const RIGS_DIR: &str = "rigs";

/// `class`'s body file within a pack.
pub fn body_path(class: &str) -> String {
    format!("{BODIES_DIR}/{class}.toml")
}

/// A body file as written; see [`Build`]. Absent fields are the default build's.
#[derive(Deserialize, Serialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct BuildEntry {
    #[serde(default = "humanoid")]
    rig: String,
    #[serde(default = "one")]
    scale: f32,
    #[serde(default)]
    lengths: BTreeMap<String, f32>,
    #[serde(default = "one")]
    girth: f32,
    #[serde(default = "one")]
    belly: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parts: Vec<PartEntry>,
}

/// A part as written: the body as the prop writes it (a feature id, or `{ feature, index, of }`)
/// and the bone it rides.
#[derive(Deserialize, Serialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct PartEntry {
    body: crate::prop::feature::BodyRef,
    bone: String,
}

impl From<&Build> for BuildEntry {
    fn from(build: &Build) -> Self {
        let parts = build
            .parts
            .iter()
            .map(|part| PartEntry {
                body: crate::prop::feature::BodyRef {
                    feature: crate::prop::feature::PropFeatureId(part.feature),
                    index: part.index,
                    of: part.of,
                },
                bone: part.bone.clone(),
            })
            .collect();
        BuildEntry {
            rig: build.rig.clone(),
            scale: build.scale,
            lengths: build.lengths.clone(),
            girth: build.girth,
            belly: build.belly,
            model: build.model.clone(),
            parts,
        }
    }
}

impl From<BuildEntry> for Build {
    fn from(entry: BuildEntry) -> Self {
        let parts = entry
            .parts
            .into_iter()
            .map(|part| Part { feature: part.body.feature.0, index: part.body.index, of: part.body.of, bone: part.bone })
            .collect();
        Build {
            rig: entry.rig,
            scale: entry.scale,
            lengths: entry.lengths,
            girth: entry.girth,
            belly: entry.belly,
            model: entry.model,
            parts,
        }
    }
}

fn humanoid() -> String {
    HUMANOID.to_string()
}

fn one() -> f32 {
    1.0
}

/// Lowest priority first; a later pack replaces a class's whole build.
pub fn load_builds(assets: &Assets, packs: &[PathBuf]) -> ClassBuilds {
    crate::common::weapon_file::declare_classes(assets, packs);
    let mut builds = ClassBuilds::default();
    for class in Class::known() {
        for pack in packs {
            load_body(assets, pack, class.as_str(), &mut builds);
        }
    }

    load_rigs(assets, packs, &mut builds);
    drop_parts_on_no_bone(&mut builds);
    drop_the_too_tall(&mut builds);

    let missing: Vec<String> = Class::SHIPPED.into_iter()
        .map(Class::key)
        .filter(|key| !builds.builds.contains_key(key))
        .collect();
    if !missing.is_empty() {
        warn!("No build for {}; drawn with the default one", missing.join(", "));
    }
    builds
}

/// The rig a body file names, and its model if it has one, for [`crate::common::resource`].
pub fn named_in_body(text: &str) -> Result<(String, Option<String>), String> {
    toml::from_str::<BuildEntry>(text).map(|body| (body.rig, body.model)).map_err(|e| e.to_string())
}

/// A body file's build, unchecked.
pub fn body_in(text: &str) -> Result<Build, String> {
    toml::from_str::<BuildEntry>(text).map(Build::from).map_err(|e| e.to_string())
}

fn load_body(assets: &Assets, pack: &Path, class: &str, builds: &mut ClassBuilds) {
    let relative = body_path(class);
    let named = format!("{}/{relative}", pack.display());
    let text = match assets.read(pack, &relative) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(e) => return warn!("{named} is not valid UTF-8, so it is skipped: {e}"),
        },
        Err(AssetError::NotFound(_)) => return,
        Err(e) => return warn!("{e}; skipping it"),
    };
    if merge(&named, class, &text, builds) {
        builds.build_packs.insert(class.to_owned(), pack.to_path_buf());
    }
}

/// Whether it took `class`'s build from `text`; a later pack's replaces an earlier one's whole.
fn merge(named: &str, class: &str, text: &str, builds: &mut ClassBuilds) -> bool {
    if Class::named(class).is_none() {
        warn!("{named}: there is no class called `{class}`");
        return false;
    }
    let build = match body_in(text) {
        Ok(build) => build,
        Err(e) => {
            warn!("{named} will not parse, so it is skipped: {e}");
            return false;
        }
    };
    if let Err(why) = check(&build) {
        warn!("{named}: the build is dropped: {why}");
        return false;
    }
    builds.builds.insert(class.to_owned(), build);
    true
}

/// Every rig a build names, from the highest-priority pack that has it. Named rather than listed,
/// since nothing behind a `fetch` can list a directory.
fn load_rigs(assets: &Assets, packs: &[PathBuf], builds: &mut ClassBuilds) {
    let wanted: std::collections::BTreeSet<String> = builds.builds.values().map(|build| build.rig.clone()).collect();
    for name in wanted {
        match find_rig(assets, packs, &name) {
            Ok((rig, pack)) => {
                builds.rig_packs.insert(name.clone(), pack);
                builds.rigs.insert(name, rig);
            }
            Err(why) => {
                warn!("The {name} rig is dropped, and the classes built on it are the built-in humanoid: {why}");
                for build in builds.builds.values_mut().filter(|build| build.rig == name) {
                    *build = Build::default();
                }
            }
        }
    }
}

pub fn load_rig(assets: &Assets, packs: &[PathBuf], name: &str) -> Result<RigFile, String> {
    find_rig(assets, packs, name).map(|(rig, _)| rig)
}

/// A rig file from the highest-priority pack that has it, and that pack.
pub fn find_rig(assets: &Assets, packs: &[PathBuf], name: &str) -> Result<(RigFile, PathBuf), String> {
    let relative = format!("{RIGS_DIR}/{name}.toml");
    let mut found = None;
    for pack in packs {
        match assets.read(pack, &relative) {
            Ok(bytes) => found = Some((pack, bytes)),
            Err(AssetError::NotFound(_)) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    let (pack, bytes) = found.ok_or_else(|| format!("{relative} is in no pack"))?;
    let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    let rig: RigFile = toml::from_str(&text).map_err(|e| format!("{}/{relative}: {e}", pack.display()))?;
    rig.check(name).map_err(|why| format!("{}/{relative}: {why}", pack.display()))?;
    Ok((rig, pack.clone()))
}

fn check(build: &Build) -> Result<(), String> {
    let numbers = [build.scale, build.girth, build.belly].into_iter().chain(build.lengths.values().copied());
    if numbers.into_iter().any(|value| !value.is_finite() || value <= 0.0) {
        return Err("every number must be positive".into());
    }
    Ok(())
}

/// A part naming a bone its rig lacks is dropped, so the bone keeps its generated mesh. Checked
/// after the rigs are read, since a body file names its rig.
fn drop_parts_on_no_bone(builds: &mut ClassBuilds) {
    let keys: Vec<String> = builds.builds.keys().cloned().collect();
    for key in keys {
        let skeleton = builds.skeleton(&builds.builds[&key]);
        let build = builds.builds.get_mut(&key).expect("listed above");
        build.parts.retain(|part| {
            let found = skeleton.index_of(&part.bone).is_some();
            if !found {
                warn!("The `{key}` body's part on `{}` is dropped: the {} rig has no such bone", part.bone, build.rig);
            }
            found
        });
    }
}

/// A build taller than spawns are checked for passes the editor and wedges a head in the ceiling
/// at runtime. Measured off the built rig, so after the rigs are read.
fn drop_the_too_tall(builds: &mut ClassBuilds) {
    let too_tall: Vec<(String, f32)> = builds
        .builds
        .iter()
        .map(|(key, build)| (key.clone(), builds.skeleton(build).height()))
        .filter(|(_, height)| *height > TALLEST_CLASS_HEIGHT + 1.0e-4)
        .collect();
    for (key, height) in too_tall {
        warn!("The build for `{key}` is dropped: {height} m is taller than the {TALLEST_CLASS_HEIGHT} m a spawn point is checked for");
        builds.builds.remove(&key);
    }
}

/// In every process: a client's is replaced by the server's on connect.
pub fn load_builds_at_startup(assets: Res<Assets>, mut builds: ResMut<ClassBuilds>) {
    let loaded = load_builds(&assets, &assets.match_packs());
    info!("Loaded builds for {} classes and {} rigs", loaded.builds.len(), loaded.rigs.len());
    *builds = loaded;
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn parse(class: &str, text: &str) -> ClassBuilds {
        let mut builds = ClassBuilds::default();
        let _ = merge("test.toml", class, text, &mut builds);
        builds
    }

    #[test]
    fn the_default_pack_builds_every_class() {
        let builds = ClassBuilds::shipped();
        for class in Class::SHIPPED {
            assert!(builds.builds.contains_key(&Class::key(class)), "{class:?} has no build");
        }
    }

    /// Loads what `parse` read the way `load_builds` does after merging.
    fn finish(mut builds: ClassBuilds) -> ClassBuilds {
        load_rigs(&Assets::default(), &crate::common::assets::default_packs(), &mut builds);
        drop_parts_on_no_bone(&mut builds);
        drop_the_too_tall(&mut builds);
        builds
    }

    #[test]
    fn a_build_taller_than_the_clearance_is_dropped() {
        let builds = finish(parse("heavy", "scale = 1.2\n"));
        assert!(!builds.builds.contains_key("heavy"), "a 2.4 m Heavy was kept");
        assert_eq!(builds.of(Class::Heavy), Build::default());
    }

    #[test]
    fn an_unknown_class_is_dropped() {
        let builds = parse("wizard", "scale = 0.9\n");
        assert!(builds.builds.is_empty());
    }

    #[test]
    fn a_length_that_is_not_positive_is_dropped() {
        let builds = parse("scout", "[lengths]\nleg = -0.5\n");
        assert!(builds.builds.is_empty());
    }

    /// Fails if a body file's model and parts are not read, a part on no bone is kept, or a build
    /// with parts cannot cross the wire.
    #[test]
    fn a_body_names_its_model_and_which_bone_each_part_rides() {
        let text = "model = \"knight\"\n\n[[parts]]\nbody = 3\nbone = \"head\"\n\n\
                    [[parts]]\nbody = { feature = 4, index = 1, of = 2 }\nbone = \"tail\"\n";
        let builds = finish(parse("scout", text));
        let build = builds.of(Class::Scout);
        assert_eq!(build.model.as_deref(), Some("knight"));
        assert_eq!(build.parts, vec![Part { feature: 3, index: 0, of: 1, bone: "head".into() }], "the humanoid has no tail");

        let bytes = postcard::to_allocvec(&build).unwrap();
        assert_eq!(postcard::from_bytes::<Build>(&bytes).unwrap(), build);

        let written = toml::to_string(&BuildEntry::from(&build)).unwrap();
        assert_eq!(body_in(&written).unwrap(), build, "{written}");
    }

    /// The Mercenary built on the default pack's raptor.
    pub(crate) fn builds_with_a_raptor() -> ClassBuilds {
        finish(parse("mercenary", "rig = \"raptor\"\nscale = 0.9\n\n[lengths]\nthigh = 0.34\n"))
    }

    /// Fails if a class cannot name a rig file, or a missing one is not put back on the humanoid.
    #[test]
    fn a_class_may_be_built_on_a_rig_file() {
        let builds = builds_with_a_raptor();
        let rig = builds.rig_for(Class::Mercenary);
        assert_eq!(rig.kind(), "raptor");
        assert_eq!(rig.build().scale, 0.9);
        let thigh = &rig.bones()[rig.index_of("thigh.l").unwrap()];
        assert!((thigh.length - 0.34 * 0.9).abs() < 1e-5, "the thigh is {} m", thigh.length);

        let missing = finish(parse("mercenary", "rig = \"nothing_here\"\n"));
        assert_eq!(missing.of(Class::Mercenary).rig, crate::common::skeleton::rig::HUMANOID, "a missing rig was kept");
        assert_eq!(missing.rig_for(Class::Mercenary).kind(), crate::common::skeleton::rig::HUMANOID);
    }
}
