//! Editing a rig's bones as its file states them: renaming, re-parenting, adding and removing, each
//! carried to everything in the file that names the bone. See `documentation/character-editing.md`.

use bevy::prelude::*;

use crate::common::skeleton::clip::{Channel, Clip, Space};
use crate::common::skeleton::rig::Build;
use crate::common::skeleton::rig_file::{BoneEntry, LengthEntry, LengthRef, RigFile};

/// Every place in `rig` besides the bone list that names `bone`, as the lang keys of what names it.
pub fn named_by(rig: &RigFile, bone: &str) -> Vec<String> {
    let mut found = Vec::new();
    for limb in &rig.limbs {
        let names = std::iter::once(&limb.upper).chain(&limb.between).chain(std::iter::once(&limb.lower)).chain(&limb.tip);
        if names.into_iter().any(|name| name == bone) {
            found.push(crate::get!("character_editor.bones.named_by.limb", "name", &limb.name));
        }
    }
    let mut add = |named: bool, key: &str| {
        if named {
            found.push(crate::get!(&format!("character_editor.bones.named_by.{key}")));
        }
    };
    add(rig.hands.iter().any(|name| name == bone), "hands");
    add(rig.carry.as_deref() == Some(bone), "carry");
    add(rig.head.as_deref() == Some(bone), "head");
    add(rig.mount.as_ref().is_some_and(|mount| mount.bone == bone), "mount");
    add(rig.look.iter().any(|entry| entry.bone == bone), "look");
    add(rig.twist.iter().any(|entry| entry.bone == bone), "twist");
    add(rig.viewmodel.iter().any(|entry| entry.bone == bone), "viewmodel");
    add(rig.measures.hip == bone, "hip");
    add(rig.measures.eye.as_deref() == Some(bone), "eye");
    found
}

/// Whether `name` may name a bone: what a clip or a part can write, and not already taken.
pub fn name_problem(rig: &RigFile, name: &str) -> Option<String> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
        return Some(crate::get!("character_editor.bones.problems.characters"));
    }
    rig.bones.iter().any(|bone| bone.name == name).then(|| crate::get!("character_editor.bones.problems.taken"))
}

/// Renames `from` to `to` everywhere the file names it, and in the parts of `build`.
pub fn rename(rig: &mut RigFile, build: &mut Build, from: &str, to: &str) -> Result<(), String> {
    if let Some(problem) = name_problem(rig, to) {
        return Err(problem);
    }
    let swap = |name: &mut String| {
        if name == from {
            *name = to.to_owned();
        }
    };
    for bone in &mut rig.bones {
        swap(&mut bone.name);
        if let Some(parent) = &mut bone.parent {
            swap(parent);
        }
    }
    for limb in &mut rig.limbs {
        swap(&mut limb.upper);
        swap(&mut limb.lower);
        limb.between.iter_mut().chain(&mut limb.tip).chain(&mut limb.bends_away).for_each(swap);
    }
    rig.hands.iter_mut().chain(&mut rig.carry).chain(&mut rig.head).chain(&mut rig.measures.eye).for_each(swap);
    swap(&mut rig.measures.hip);
    if let Some(mount) = &mut rig.mount {
        swap(&mut mount.bone);
    }
    rig.look.iter_mut().chain(&mut rig.twist).for_each(|entry| swap(&mut entry.bone));
    rig.viewmodel.iter_mut().for_each(|entry| swap(&mut entry.bone));
    build.parts.iter_mut().for_each(|part| swap(&mut part.bone));
    Ok(())
}

/// The bones under `bone`, itself included.
fn subtree(rig: &RigFile, bone: &str) -> Vec<String> {
    let mut found = vec![bone.to_owned()];
    let mut at = 0;
    while at < found.len() {
        let parent = found[at].clone();
        found.extend(rig.bones.iter().filter(|entry| entry.parent.as_deref() == Some(parent.as_str())).map(|entry| entry.name.clone()));
        at += 1;
    }
    found
}

/// Hangs `bone` from `parent`. Refused for the root, or for a parent hanging from `bone`. The list
/// is put back in order, parents first, moving as little as it can.
pub fn reparent(rig: &mut RigFile, bone: &str, parent: &str) -> Result<(), String> {
    let index = rig.bones.iter().position(|entry| entry.name == bone).ok_or_else(|| format!("no bone called {bone}"))?;
    if rig.bones[index].parent.is_none() {
        return Err(crate::get!("character_editor.bones.problems.root"));
    }
    if subtree(rig, bone).iter().any(|under| under == parent) {
        return Err(crate::get!("character_editor.bones.problems.loop"));
    }
    if !rig.bones.iter().any(|entry| entry.name == parent) {
        return Err(format!("no bone called {parent}"));
    }
    rig.bones[index].parent = Some(parent.to_owned());
    parents_first(rig);
    Ok(())
}

/// A stable order with every bone after its parent.
fn parents_first(rig: &mut RigFile) {
    let mut left = std::mem::take(&mut rig.bones);
    while !left.is_empty() {
        let ready = left
            .iter()
            .position(|entry| entry.parent.as_ref().is_none_or(|parent| rig.bones.iter().any(|placed| &placed.name == parent)))
            // A parent no bone has: the loader reports it, so keep the rest as they were.
            .unwrap_or(0);
        rig.bones.push(left.remove(ready));
    }
}

/// A new bone at `parent`'s tail, pointing on as it does, half as long and a little thinner, with
/// its constraint. Its name, `bone`, `bone_2`, ….
pub fn add(rig: &mut RigFile, parent: &str) -> Option<String> {
    let at = rig.bones.iter().position(|entry| entry.name == parent)?;
    let from = rig.bones[at].clone();
    let name = std::iter::once("bone".to_owned())
        .chain((2..).map(|n| format!("bone_{n}")))
        .find(|name| rig.bones.iter().all(|entry| &entry.name != name))?;
    let share = match &from.length {
        LengthRef::Named(_) => 0.5,
        LengthRef::Share { share, .. } => share * 0.5,
    };
    let bone = BoneEntry {
        name: name.clone(),
        parent: Some(parent.to_owned()),
        at: 1.0,
        offset: None,
        direction: from.direction,
        length: LengthRef::Share { of: from.length.name().to_owned(), share },
        thickness: from.thickness.map(|width| width * 0.8),
        region: from.region.clone(),
        ..from
    };
    let after = subtree(rig, parent).len();
    rig.bones.insert((at + after).min(rig.bones.len()), bone);
    parents_first(rig);
    Some(name)
}

/// Takes `bone` out, hanging its children from its parent where it hung. Refused for the root, or
/// for a bone something else in the file names.
pub fn remove(rig: &mut RigFile, build: &mut Build, bone: &str) -> Result<(), String> {
    let index = rig.bones.iter().position(|entry| entry.name == bone).ok_or_else(|| format!("no bone called {bone}"))?;
    let Some(parent) = rig.bones[index].parent.clone() else {
        return Err(crate::get!("character_editor.bones.problems.root"));
    };
    let named = named_by(rig, bone);
    if !named.is_empty() {
        return Err(crate::get!("character_editor.bones.problems.named", "by", named.join(", ")));
    }
    let at = rig.bones[index].at;
    rig.bones.remove(index);
    for child in rig.bones.iter_mut().filter(|entry| entry.parent.as_deref() == Some(bone)) {
        child.parent = Some(parent.clone());
        child.at = at;
    }
    build.parts.retain(|part| part.bone != bone);
    Ok(())
}

/// Gives `bone` a length of its own, named for it, as long as it is now.
pub fn own_length(rig: &mut RigFile, build: &Build, bone: &str) -> Option<String> {
    let entry = rig.bones.iter().find(|entry| entry.name == bone)?;
    let meters = rig.length(build, entry.length.name())?
        * match &entry.length {
            LengthRef::Named(_) => 1.0,
            LengthRef::Share { share, .. } => *share,
        };
    let base = bone.replace('.', "_");
    let name = std::iter::once(base.clone())
        .chain((2..).map(|n| format!("{base}_{n}")))
        .find(|name| rig.lengths.iter().all(|entry| &entry.name != name))?;
    rig.lengths.push(LengthEntry { name: name.clone(), length: meters });
    rig.bones.iter_mut().find(|entry| entry.name == bone)?.length = LengthRef::Named(name.clone());
    Some(name)
}

/// Renames `from` to `to` in every track and key of `clip` that names it. Whether it named it.
pub fn rename_in_clip(clip: &mut Clip, from: &str, to: &str) -> bool {
    let space = |space: &mut Space| match space {
        Space::Bone(bone) if bone.0 == from => {
            *space = Space::Bone(crate::common::skeleton::clip::BoneRef::named(to));
            true
        }
        _ => false,
    };
    let mut renamed = false;
    for track in &mut clip.tracks {
        renamed |= space(&mut track.space);
        for key in track.channel.keys_mut() {
            if let Some(key_space) = &mut key.space {
                renamed |= space(key_space);
            }
        }
        if let Channel::Rotation { bone, .. } | Channel::LookAt { bone, .. } = &mut track.channel
            && bone == from
        {
            *bone = to.to_owned();
            renamed = true;
        }
    }
    renamed
}

/// Renames `from` to `to` in every clip of the rig `kind`, as one step of their undo.
pub fn rename_in_clips(clips: &mut crate::anim::body::BodyClips, kind: &str, from: &str, to: &str) -> usize {
    let ours: Vec<String> = super::clips_for_rig(&clips.names(), kind);
    clips.edit(|animations| {
        let mut count = 0;
        for (state, animation) in animations.iter_mut() {
            if !ours.iter().any(|name| name == state) {
                continue;
            }
            let variants: Vec<Option<usize>> = match animation {
                crate::common::skeleton::clip::StateAnimation::Single(_) => vec![None],
                crate::common::skeleton::clip::StateAnimation::Blend(variants) => (0..variants.len()).map(Some).collect(),
            };
            for variant in variants {
                if let Some(clip) = animation.clip_mut(variant)
                    && rename_in_clip(clip, from, to)
                {
                    count += 1;
                }
            }
        }
        count
    })
}

/// The bones `clip` names, by rotation, look-at and space.
pub fn bones_in(clip: &Clip) -> Vec<&'static str> {
    let mut names = Vec::new();
    for track in &clip.tracks {
        let mut space = |space: Space| {
            if let Space::Bone(bone) = space {
                names.push(bone.0);
            }
        };
        space(track.space);
        track.channel.keys().iter().filter_map(|key| key.space).for_each(&mut space);
        if let Channel::Rotation { bone, .. } | Channel::LookAt { bone, .. } = &track.channel {
            names.push(crate::common::skeleton::rig::intern(bone));
        }
    }
    names.sort_unstable();
    names.dedup();
    names
}

/// The clips among `clips` that name a bone `rig` lacks, each with the bones.
pub fn clips_missing_bones<'a>(rig: &RigFile, clips: impl IntoIterator<Item = (&'a str, &'a Clip)>) -> Vec<(&'a str, Vec<&'static str>)> {
    clips
        .into_iter()
        .filter_map(|(name, clip)| {
            let missing: Vec<&'static str> =
                bones_in(clip).into_iter().filter(|bone| !rig.bones.iter().any(|entry| entry.name == *bone)).collect();
            (!missing.is_empty()).then_some((name, missing))
        })
        .collect()
}

/// Where a bone's tail would sit for `direction`, for the handle: its head and length at rest.
pub fn direction_toward(head: Vec3, tail: Vec3) -> Option<[f32; 3]> {
    (tail - head).try_normalize().map(|direction| {
        // Rounded to a thousandth, so a dragged direction reads in the file.
        direction.to_array().map(|component| (component * 1000.0).round() / 1000.0)
    })
}

/// Points from the picked bone's tail that the pointer grabs its handle.
const HANDLE_POINTS: f32 = 10.0;
const HANDLE: Color = Color::srgb(1.0, 0.55, 0.1);
const HANDLE_LIT: Color = Color::srgb(1.0, 0.9, 0.4);

/// The pointer over the View, written by the panels each frame: where it is, and whether it is
/// dragging the handle.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ViewPointer {
    pub over: Option<super::model::ViewClick>,
    pub dragging: bool,
}

/// While the body stands in its rest pose, the picked bone's tail is a handle: dragged across the
/// View, it turns the bone's rest direction. Its length and where it hangs stay as they are.
pub fn drag_the_handle(
    mut editor: ResMut<super::CharacterEditor>,
    cameras: Query<(&super::CharacterCamera, &GlobalTransform, &bevy::camera::visibility::RenderLayers)>,
    bodies: Query<(&crate::common::skeleton::rig::Skeleton, &Transform), With<super::CharacterBody>>,
    mut held: Local<Option<Vec3>>,
    mut gizmos: Gizmos<super::constraints::ConstraintGizmos>,
) {
    let resting = editor.editing_rig && editor.clip.is_none() && !editor.natural && !editor.dropping;
    let bone = editor.joint.clone().filter(|_| resting);
    let found = bone.as_deref().and_then(|bone| {
        let (skeleton, root) = bodies.iter().next()?;
        let index = skeleton.index_of(bone)?;
        let camera = cameras
            .iter()
            .find(|(super::CharacterCamera(pane), _, layers)| {
                *pane == super::Pane::View && layers.intersects(&bevy::camera::visibility::RenderLayers::layer(crate::common::render_layers::CHARACTER_VIEW))
            })
            .map(|(_, at, _)| at.compute_transform())?;
        Some((skeleton.posed_bone(&crate::common::skeleton::rig::Pose::rest(), root, index), camera))
    });
    let Some((posed, camera)) = found else {
        editor.handle_hovered = false;
        *held = None;
        return;
    };
    let reach = (super::FOV * 0.5).tan();
    let pointer = editor.pointer;

    let hovered = pointer.over.is_some_and(|at| {
        let seen = camera.compute_affine().inverse().transform_point3(posed.tail);
        if seen.z >= 0.0 {
            return false;
        }
        let on_screen = Vec2::new(seen.x / (-seen.z * reach * at.aspect), seen.y / (-seen.z * reach));
        let points = (on_screen - at.at) * Vec2::new(at.aspect, 1.0) * at.points_high * 0.5;
        points.length() < HANDLE_POINTS
    });
    editor.handle_hovered = hovered;

    match (pointer.dragging, pointer.over) {
        (true, Some(at)) => {
            let plane_at = *held.get_or_insert(posed.tail);
            let direction = (camera.rotation * Vec3::new(at.at.x * reach * at.aspect, at.at.y * reach, -1.0)).normalize();
            let facing = camera.rotation * Vec3::NEG_Z;
            let along = direction.dot(facing);
            if along.abs() > 1e-4 {
                let crossing = camera.translation + direction * ((plane_at - camera.translation).dot(facing) / along);
                if let (Some(pointing), Some(name)) = (direction_toward(posed.head, crossing), editor.joint.clone())
                    && let Some(entry) = editor.rig.bones.iter_mut().find(|entry| entry.name == name)
                    && entry.direction != pointing
                {
                    entry.direction = pointing;
                }
            }
        }
        _ => *held = None,
    }
    let lit = hovered || held.is_some();
    gizmos.sphere(Isometry3d::from_translation(posed.tail), 0.025, if lit { HANDLE_LIT } else { HANDLE });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::skeleton::rig::Part;

    fn humanoid() -> RigFile {
        crate::common::skeleton::rig::humanoid_file().clone()
    }

    /// Fails if a rename misses a place the file names the bone, so the rig stops building.
    #[test]
    fn a_renamed_bone_is_renamed_everywhere() {
        let mut rig = humanoid();
        let mut build = Build { parts: vec![Part { feature: 1, index: 0, of: 1, bone: "shin.l".into() }], ..default() };
        for (from, to) in [("shin.l", "calf.l"), ("head", "skull"), ("pelvis", "hips"), ("hand.r", "paw.r")] {
            rename(&mut rig, &mut build, from, to).unwrap();
            assert!(rig.check("humanoid").is_ok(), "after {from} → {to}: {:?}", rig.check("humanoid"));
        }
        assert_eq!(build.parts[0].bone, "calf.l");
        assert!(rename(&mut rig, &mut build, "calf.l", "skull").is_err(), "a taken name was given");
        assert!(rename(&mut rig, &mut build, "calf.l", "has space").is_err());
    }

    /// Fails if a bone hung from its own child is allowed, or a re-parented bone ends up before
    /// its new parent.
    #[test]
    fn a_bone_is_hung_from_another_and_never_from_itself() {
        let mut rig = humanoid();
        assert!(reparent(&mut rig, "chest", "head").is_err(), "the chest hung from its own head");
        assert!(reparent(&mut rig, "pelvis", "chest").is_err(), "the root was given a parent");
        reparent(&mut rig, "hand.l", "head").unwrap();
        let at = |name: &str| rig.bones.iter().position(|entry| entry.name == name).unwrap();
        assert!(at("head") < at("hand.l"));
        assert!(crate::common::skeleton::rig_file::build_rig(&rig, &Build::default()).is_ok());
    }

    /// Fails if an added bone does not build, or a removed one leaves its children hanging from
    /// nothing, or a bone the anatomy names can be removed.
    #[test]
    fn bones_are_added_and_removed() {
        let mut rig = humanoid();
        let mut build = Build::default();
        let added = add(&mut rig, "head").unwrap();
        assert_eq!(added, "bone");
        assert_eq!(add(&mut rig, "head").unwrap(), "bone_2");
        let child = add(&mut rig, &added).unwrap();
        assert!(rig.check("humanoid").is_ok(), "{:?}", rig.check("humanoid"));

        remove(&mut rig, &mut build, &added).unwrap();
        let orphan = rig.bones.iter().find(|entry| entry.name == child).unwrap();
        assert_eq!(orphan.parent.as_deref(), Some("head"));
        assert!(rig.check("humanoid").is_ok());

        assert!(remove(&mut rig, &mut build, "head").is_err(), "the anatomy's head was removed");
        assert!(remove(&mut rig, &mut build, "pelvis").is_err(), "the root was removed");
        assert!(!named_by(&rig, "shin.l").is_empty());
    }

    /// Fails if a bone given its own length changes size, or still shares its old one.
    #[test]
    fn a_bone_given_its_own_length_keeps_its_size() {
        let mut rig = humanoid();
        let build = Build::default();
        let before = crate::common::skeleton::rig_file::build_rig(&rig, &build).unwrap();
        let name = own_length(&mut rig, &build, "forearm.l").unwrap();
        assert_eq!(rig.bones.iter().find(|entry| entry.name == "forearm.l").unwrap().length, LengthRef::Named(name));
        let after = crate::common::skeleton::rig_file::build_rig(&rig, &build).unwrap();
        let length = |skeleton: &crate::common::skeleton::rig::Skeleton, name: &str| skeleton.bones()[skeleton.index_of(name).unwrap()].length;
        assert!((length(&before, "forearm.l") - length(&after, "forearm.l")).abs() < 1e-5);
        assert!((length(&before, "forearm.r") - length(&after, "forearm.r")).abs() < 1e-5);
    }

    /// Fails if a rename misses a track or a key's space, or touches another bone.
    #[test]
    fn a_rename_reaches_every_track_naming_the_bone() {
        use crate::common::skeleton::clip::{BoneRef, Key, Track};
        let mut track = Track::rotation("shin.l");
        track.space = Space::Bone(BoneRef::named("shin.l"));
        let mut point = Track::of(Channel::LookAt { bone: "head".into(), keys: vec![Key { space: Some(Space::Bone(BoneRef::named("shin.l"))), ..Key::all(0.0, [0.0; 3], default()) }] });
        point.enabled = true;
        let mut clip = Clip { tracks: vec![track, point], ..default() };
        assert!(rename_in_clip(&mut clip, "shin.l", "calf.l"));
        assert_eq!(bones_in(&clip), ["calf.l", "head"]);
        assert!(!rename_in_clip(&mut clip, "shin.l", "calf.l"), "a second rename found the old name");
    }

    /// Fails if a clip keying a bone the rig lacks is not caught.
    #[test]
    fn a_clip_naming_a_missing_bone_is_listed() {
        let mut rig = humanoid();
        let clip = Clip { tracks: vec![crate::common::skeleton::clip::Track::rotation("shin.l")], ..default() };
        assert!(clips_missing_bones(&rig, [("walk", &clip)]).is_empty());
        rename(&mut rig, &mut Build::default(), "shin.l", "calf.l").unwrap();
        assert_eq!(clips_missing_bones(&rig, [("walk", &clip)]), [("walk", vec!["shin.l"])]);
    }
}
