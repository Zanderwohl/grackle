//! Reading the body animations a pack ships.
//!
//! One file per [`AnimationState`], named by the state, so nothing has to list
//! a directory (see `common::assets`). A missing file is the ordinary case:
//! that state stays on its Rust function. A file that is present and will not
//! parse is logged and the state also stays on its function, so a bad file on
//! a listen server does not panic.

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use strum::IntoEnumIterator;

use crate::common::assets::{AssetError, Assets};
use crate::common::skeleton::clip::{Clip, StateAnimation};
use crate::common::skeleton::state::{AnimationState, ClipLibrary};

pub const CLIPS_DIR: &str = "animations";
pub const CLIP_EXTENSION: &str = "gpa";

pub fn read_clip(
    assets: &Assets,
    pack: &Path,
    state: AnimationState,
) -> Result<Option<StateAnimation>, String> {
    read_state_clip(assets, pack, CLIPS_DIR, state)
}

/// Another rig's state clips are under `animations/<rig>/`, since they name other bones.
pub fn rig_clips_dir(rig: &str) -> String {
    format!("{CLIPS_DIR}/{rig}")
}

fn read_state_clip(
    assets: &Assets,
    pack: &Path,
    dir: &str,
    state: AnimationState,
) -> Result<Option<StateAnimation>, String> {
    let relative = format!("{dir}/{}.{CLIP_EXTENSION}", state.clip_name());
    let bytes = match assets.read(pack, &relative) {
        Ok(bytes) => bytes,
        Err(AssetError::NotFound(_)) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };

    let text = String::from_utf8(bytes).map_err(|error| error.to_string())?;
    // `from_toml` sorts keys here so the sampler, which runs in a match, need not.
    let animation = StateAnimation::from_toml(&text).map_err(|error| error.to_string())?;
    Ok(Some(animation))
}

/// Every body clip the packs provide, lowest priority first. A later pack
/// replaces a state's clip outright rather than merging tracks: half of two
/// authors' idles is a motion neither authored.
pub fn load_body_clips(assets: &Assets, packs: &[PathBuf]) -> ClipLibrary {
    let mut library = ClipLibrary::default();

    for pack in packs {
        for state in AnimationState::iter() {
            match read_clip(assets, pack, state) {
                Ok(Some(clip)) => library.insert(state, clip),
                Ok(None) => {}
                Err(why) => warn!(
                    "{}/{CLIPS_DIR}/{}.{CLIP_EXTENSION}: {why}; {state:?} keeps its built-in pose",
                    pack.display(),
                    state.clip_name(),
                ),
            }
        }
    }

    library
}

/// A clip named outright rather than by state, as a condition's is: the
/// highest-priority pack that has it wins, and a file that will not parse is
/// logged and skipped.
pub fn load_named_clip(assets: &Assets, packs: &[PathBuf], name: &str) -> Option<Clip> {
    let relative = format!("{CLIPS_DIR}/{name}.{CLIP_EXTENSION}");
    let mut found = None;
    for pack in packs {
        let bytes = match assets.read(pack, &relative) {
            Ok(bytes) => bytes,
            Err(AssetError::NotFound(_)) => continue,
            Err(error) => {
                warn!("{}/{relative}: {error}", pack.display());
                continue;
            }
        };
        let parsed = String::from_utf8(bytes)
            .map_err(|error| error.to_string())
            .and_then(|text| toml::from_str::<Clip>(&text).map_err(|error| error.to_string()));
        match parsed {
            Ok(mut clip) => {
                clip.normalize();
                found = Some(clip);
            }
            Err(why) => warn!("{}/{relative}: {why}", pack.display()),
        }
    }
    found
}

/// One handle per named clip, so an edit in the animation editor refills it under every system
/// holding it. A miss is cached too.
#[derive(Resource, Default)]
pub struct NamedClips(std::collections::BTreeMap<String, Option<Handle<Clip>>>);

impl NamedClips {
    pub fn load(
        &mut self,
        assets: &Assets,
        clips: &mut bevy::asset::Assets<Clip>,
        name: &str,
    ) -> Option<Handle<Clip>> {
        self.0
            .entry(name.to_string())
            .or_insert_with(|| load_named_clip(assets, &assets.match_packs(), name).map(|clip| clips.add(clip)))
            .clone()
    }

    /// Reads every clip asked for again, into the handles already given out.
    pub fn reload(&mut self, assets: &Assets, clips: &mut bevy::asset::Assets<Clip>) {
        let packs = assets.match_packs();
        for (name, handle) in self.0.iter_mut() {
            match (load_named_clip(assets, &packs, name), handle.as_ref()) {
                (Some(clip), Some(held)) => crate::common::skeleton::play::refill(clips, held, &clip),
                (Some(clip), None) => *handle = Some(clips.add(clip)),
                (None, _) => *handle = None,
            }
        }
    }

    pub fn publish(&mut self, clips: &mut bevy::asset::Assets<Clip>, name: &str, clip: &Clip) {
        match self.0.get(name) {
            Some(Some(handle)) => crate::common::skeleton::play::refill(clips, handle, clip),
            _ => {
                self.0.insert(name.to_string(), Some(clips.add(clip.clone())));
            }
        }
    }
}

/// Each rig the class builds name that the library has not read yet, as the builds arrive: at
/// startup, and on a client when the server's builds replace its own.
pub fn load_clips_for_new_rigs(
    assets: Res<Assets>,
    builds: Res<crate::common::class::ClassBuilds>,
    library: Option<ResMut<ClipLibrary>>,
) {
    let Some(mut library) = library else { return };
    if !builds.is_changed() && !library.is_added() {
        return;
    }
    for rig in builds.clip_rigs() {
        let rig = &rig;
        if library.has_rig(rig) {
            continue;
        }
        library.add_rig(rig);
        let dir = rig_clips_dir(rig);
        for pack in assets.match_packs() {
            for state in AnimationState::iter() {
                match read_state_clip(&assets, &pack, &dir, state) {
                    Ok(Some(clip)) => library.insert_for(rig, state, clip),
                    Ok(None) => {}
                    Err(why) => warn!("{}/{dir}/{}.{CLIP_EXTENSION}: {why}", pack.display(), state.clip_name()),
                }
            }
        }
    }
}

pub fn reload_named_clips(assets: Res<Assets>, mut named: ResMut<NamedClips>, mut clips: ResMut<bevy::asset::Assets<Clip>>) {
    named.reload(&assets, &mut clips);
}

pub fn load_body_clips_at_startup(mut commands: Commands, assets: Res<Assets>) {
    let library = load_body_clips(&assets, &assets.match_packs());
    if library.is_empty() {
        info!("No body animations on disk; every state is a built-in pose");
    } else {
        info!("Loaded {} body animation(s)", library.len());
    }
    commands.insert_resource(library);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::skeleton::rig::humanoid;
    use crate::common::skeleton::state::PoseInputs;
    use crate::common::class::Class;
    use crate::common::skeleton::seed;

    /// A fifth of a degree: a baked clip is a sampling of a function, so it
    /// cannot be exact.
    const TOLERANCE: f32 = 0.2_f32.to_radians();

    fn shipped(state: AnimationState) -> Option<StateAnimation> {
        let path = Path::new("assets/default")
            .join(CLIPS_DIR)
            .join(format!("{}.{CLIP_EXTENSION}", state.clip_name()));
        let text = std::fs::read_to_string(path).ok()?;
        Some(StateAnimation::from_toml(&text).expect("a shipped clip should parse"))
    }

    /// Tolerance between a blend's headings. Looser than [`TOLERANCE`]: a blend
    /// lerps two poses and a diagonal is not quite their average. Measured worst:
    /// 1.35° upright at five headings, 1.51° crouched at three.
    const BETWEEN: f32 = 2.0_f32.to_radians();

    /// A body traveling at `heading` from the way its state faces.
    fn traveling(state: AnimationState, heading: f32) -> Vec2 {
        let facing = crate::common::skeleton::gait::direction_of(state);
        let (sin, cos) = heading.sin_cos();
        Vec2::new(facing.x * cos - facing.y * sin, facing.x * sin + facing.y * cos)
    }

    /// Seeded clips must move as the functions they replace, sampled across the
    /// whole cycle through `animation_pose`. Bakes in memory rather than reading
    /// `assets/default`, because the shipped clips are meant to be hand-edited.
    #[test]
    fn every_baked_clip_still_matches_its_function() {
        assert!(
            !seed::SEEDS.is_empty(),
            "no states are seeded — if the table moved, this test is passing \
             by not looking at anything",
        );

        // Through `animation_pose`, so foot timing and blends are read as a
        // match reads them.
        let root = Transform::IDENTITY;

        for entry in seed::SEEDS {
            let state = entry.state;
            let rig = match entry.rig {
                crate::common::skeleton::rig::HUMANOID => {
                    humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Mercenary))
                }
                _ => seed::rig_of(entry),
            };
            let animation = seed::bake(*entry);
            let clip = animation.clips()[0].clone();
            let gait = state.uses_gait();

            // A clip has one speed.
            let speeds: &[f32] = if gait { &[seed::SEED_SPEED] } else { &[0.0] };
            let headings: Vec<(f32, f32)> = match entry.headings {
                [] => vec![(0.0, TOLERANCE)],
                authored => {
                    let (low, high) = (authored[0], authored[authored.len() - 1]);
                    (0..=12)
                        .map(|step| {
                            let heading = low + (high - low) * step as f32 / 12.0;
                            let on_a_variant =
                                authored.iter().any(|at| (at - heading).abs() < 1e-4);
                            (heading, if on_a_variant { TOLERANCE } else { BETWEEN })
                        })
                        .collect()
                }
            };

            for &speed in speeds {
                for &(heading, tolerance) in &headings {
                    for step in 0..=200 {
                        let at = clip.length * step as f32 / 200.0;
                        let inputs = PoseInputs {
                            speed,
                            travel: if gait { traveling(state, heading) } else { Vec2::ZERO },
                            ..seed::inputs_at(clip.clock, at, clip.length)
                        };

                        let was = seed::sample(entry, &rig, &inputs);
                        let now = crate::common::skeleton::ik::animation_pose(
                            &animation, state, &inputs, &rig, &root,
                        );

                        assert!(
                            (now.root_offset - was.root_offset).length() < 0.001,
                            "{state:?} at {at:.3}: the root moved to {:?}, not {:?}",
                            now.root_offset,
                            was.root_offset,
                        );
                        for (bone, wanted) in was.posed_joints() {
                            let apart = now.joint(bone).angle_between(wanted);
                            assert!(
                                apart < tolerance,
                                "{state:?} at {at:.3}, speed {speed}, heading {:.1}°: \
                                 '{bone}' is {:.3}° from where the function put it",
                                heading.to_degrees(),
                                apart.to_degrees(),
                            );
                        }
                    }
                }
            }
        }
    }

    /// A shipped clip with a problem (say, a track naming a bone the rig lacks)
    /// silently does nothing at runtime.
    #[test]
    fn every_shipped_body_clip_is_one_the_editor_would_not_flag() {
        let rig = humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Mercenary));
        let known = |name: &str| rig.bones().iter().any(|bone| bone.name == name);

        let mut found = 0;
        for state in AnimationState::iter() {
            let Some(clip) = shipped(state) else { continue };
            let problems = clip.problems(known);
            assert!(
                problems.is_empty(),
                "{}.{CLIP_EXTENSION}: {problems:?}",
                state.clip_name(),
            );
            found += 1;
        }
        assert!(found > 0, "no shipped body clips were found");
    }

    /// Keyframes can jump at a segment boundary, and at the loop seam if the
    /// first and last keys disagree; the walk wraps round to include the seam.
    #[test]
    fn no_migrated_clip_lurches_anywhere_including_its_seam() {
        
        const STEPS: usize = 400;
        // Same budget as `a_solved_limb_never_lurches`.
        const MOST: f32 = 0.2;

        for proportions in [crate::common::skeleton::rig::Build::default(), crate::common::class::ClassBuilds::shipped().of(Class::Heavy)] {
            let rig = humanoid(proportions.clone());
            let root = Transform::IDENTITY;

            for state in AnimationState::iter() {
                let Some(animation) = shipped(state) else { continue };
                let clip = animation.clips()[0].clone();
                if !clip.looping {
                    continue;
                }

                // At a sprint: the most a foot-timed track covers in one step.
                let at = |step: usize| {
                    let time = clip.length * step as f32 / STEPS as f32;
                    let inputs = PoseInputs {
                        speed: 7.5,
                        ..seed::inputs_at(clip.clock, time, clip.length)
                    };
                    crate::common::skeleton::ik::animation_pose(&animation, state, &inputs, &rig, &root)
                };

                // `..=STEPS`: the last step is the seam.
                let mut previous = at(0);
                for step in 1..=STEPS {
                    let pose = at(step);
                    for bone in rig.bones() {
                        let turned = previous
                            .joint(bone.name)
                            .angle_between(pose.joint(bone.name));
                        assert!(
                            turned < MOST,
                            "{state:?}: '{}' turns {turned:.3} rad in a four-hundredth \
                             of a cycle at step {step} on {proportions:?}",
                            bone.name,
                        );
                    }
                    let moved = (pose.root_offset - previous.root_offset).length();
                    assert!(
                        moved < MOST,
                        "{state:?}: the root moves {moved:.3} hip-heights in a \
                         four-hundredth of a cycle at step {step}",
                    );
                    previous = pose;
                }
            }
        }
    }

    /// A pack with no animations leaves every state on its function.
    #[test]
    fn a_pack_with_no_animations_says_nothing() {
        let library = load_body_clips(&Assets::default(), &[PathBuf::from("assets/nonexistent")]);
        assert!(library.is_empty());
    }

    /// A named clip that will not parse plays nothing and logs only a warning.
    #[test]
    fn every_clip_the_default_pack_ships_parses() {
        let directory = Path::new("assets/default").join(CLIPS_DIR);
        let mut read = 0;
        // Another rig's clips are a directory down.
        let paths: Vec<std::path::PathBuf> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .flat_map(|path| match path.is_dir() {
                true => std::fs::read_dir(&path).unwrap().map(|entry| entry.unwrap().path()).collect(),
                false => vec![path],
            })
            .collect();
        for path in paths {
            if path.extension().is_none_or(|extension| extension != CLIP_EXTENSION) {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            if let Err(why) = StateAnimation::from_toml(&text) {
                panic!("{} will not parse: {why}", path.display());
            }
            read += 1;
        }
        assert!(read > 13, "only {read} clips were read");
    }
}
