//! The Rig tab: the rig file the build names, which classes share it, and the picked joint's
//! constraint, edited as the file states it. See `documentation/character-editing.md`.
//!
//! A constraint is named and shared by every bone naming it, and stated once for the left side:
//! a bone on the right is built with it mirrored (`JointConstraint::mirrored`), so the numbers here
//! are the file's whichever side was picked.

use bevy_egui::egui::{self, Ui};

use super::CharacterEditor;
use crate::common::class::{Class, ClassBuilds};
use crate::common::skeleton::rig_file::{AxisEntry, ConstraintEntry, RagdollEntry, RigFile};
use crate::get;

/// Degrees: a stop past half a turn is refused by the loader.
const DEGREES: std::ops::RangeInclusive<f32> = -180.0..=180.0;
/// What an axis starts as when it is first allowed to move, degrees.
const NEW_AXIS: AxisEntry = AxisEntry { hard: [-10.0, 10.0], soft: None, center: 0.0 };

pub fn bones_sharing<'a>(rig: &'a RigFile, constraint: &str) -> Vec<&'a str> {
    rig.bones.iter().filter(|bone| bone.constraint == constraint).map(|bone| bone.name.as_str()).collect()
}

/// `bone` given its own copy of its constraint, put after the original. The copy's name, or
/// `None` for a bone the file lacks.
pub fn duplicate_constraint(rig: &mut RigFile, bone: &str) -> Option<String> {
    let current = rig.bones.iter().find(|entry| entry.name == bone)?.constraint.clone();
    let at = rig.constraints.iter().position(|entry| entry.name == current)?;
    let name = (2..).map(|n| format!("{current}_{n}")).find(|name| rig.constraints.iter().all(|entry| &entry.name != name))?;
    let copy = ConstraintEntry { name: name.clone(), ..rig.constraints[at].clone() };
    rig.constraints.insert(at + 1, copy);
    rig.bones.iter_mut().find(|entry| entry.name == bone)?.constraint = name.clone();
    Some(name)
}

pub fn rig_ui(ui: &mut Ui, editor: &mut CharacterEditor, builds: &ClassBuilds, clips: &crate::anim::body::BodyClips, report: Option<super::drop::Report>) {
    let name = editor.build.rig.clone();
    match editor.rig_file() {
        Some(path) => ui.label(get!("character_editor.rig.file", "path", path.display().to_string())),
        None => ui.label(name.as_str()),
    };
    clips_from_ui(ui, editor, clips);
    // The loader's own words for what failed; there are too many kinds to name each.
    if let Some(problem) = editor.rig_problem() {
        ui.colored_label(ui.visuals().error_fg_color, get!("character_editor.rig.problems.rig", "why", problem));
    }
    let names = super::clips_for_rig(&clips.names(), editor.build.kind());
    let played = names.iter().filter_map(|name| {
        let clip = clips.get(name).or_else(|| clips.get(&crate::anim::body::variant_name(name, 0)))?;
        Some((super::shown_name(name), clip))
    });
    for (clip, missing) in super::bones::clips_missing_bones(&editor.rig, played) {
        ui.colored_label(ui.visuals().warn_fg_color, get!("character_editor.bones.clip_misses", "clip", clip, "bones", missing.join(", ")));
    }
    // A borrowed clip may name bones this rig never had, so only the ones a rename took are listed.
    let gone = editor.renamed_away();
    if !gone.is_empty() {
        let borrowed = super::clips_played_by(&clips.names(), editor.clip_rigs()).into_iter().filter(|name| !names.contains(name));
        for name in borrowed {
            let Some(clip) = clips.get(&name).or_else(|| clips.get(&crate::anim::body::variant_name(&name, 0))) else { continue };
            let missing: Vec<&str> = super::bones::bones_in(clip).into_iter().filter(|bone| gone.contains(bone)).collect();
            if !missing.is_empty() {
                let shown = super::shown_name(&name);
                ui.colored_label(ui.visuals().warn_fg_color, get!("character_editor.bones.borrowed_clip_misses", "clip", shown, "bones", missing.join(", ")));
            }
        }
    }
    ui.separator();

    ui.label(get!("character_editor.constraints.title"));
    ui.label(get!("character_editor.constraints.show"));
    for view in super::ConstraintView::ALL {
        ui.radio_value(&mut editor.constraint_view, view, get!(view.name_key()));
    }
    ui.separator();

    let none = get!("character_editor.constraints.none");
    egui::ComboBox::from_label(get!("character_editor.bones.bone"))
        .selected_text(editor.joint.as_deref().map_or_else(|| none.clone(), super::ui::bone_label))
        .show_ui(ui, |ui| {
            if ui.selectable_label(editor.joint.is_none(), none).clicked() {
                editor.joint = None;
            }
            let every: Vec<String> = editor.rig.bones.iter().map(|bone| bone.name.clone()).collect();
            for bone in every {
                let chosen = editor.joint.as_deref() == Some(bone.as_str());
                if ui.selectable_label(chosen, super::ui::bone_label(&bone)).clicked() {
                    editor.joint = Some(bone);
                }
            }
        });
    if let Some(bone) = editor.joint.clone() {
        bone_ui(ui, editor, &bone);
        joint_ui(ui, editor, &bone);
    }
    ui.separator();
    ragdoll_ui(ui, &mut editor.rig.ragdoll);
    ui.separator();
    drop_ui(ui, editor, report);

    ui.separator();
    let mut classes: Vec<String> = builds
        .builds
        .iter()
        .filter(|(_, build)| build.rig == name)
        .filter_map(|(key, _)| Class::named(key).map(|class| class.name()))
        .collect();
    classes.sort();
    ui.label(get!("character_editor.rig.built_on"));
    for class in classes {
        ui.label(class);
    }
}

/// The picked bone's constraint, as the file states it.
fn joint_ui(ui: &mut Ui, editor: &mut CharacterEditor, bone: &str) {
    let bone = bone.to_owned();
    let Some(current) = editor.rig.bones.iter().find(|entry| entry.name == bone).map(|entry| entry.constraint.clone()) else { return };
    ui.separator();
    ui.horizontal(|ui| {
        egui::ComboBox::from_label(get!("character_editor.rig.constraint")).selected_text(current.as_str()).show_ui(ui, |ui| {
            let names: Vec<String> = editor.rig.constraints.iter().map(|entry| entry.name.clone()).collect();
            for other in names {
                if ui.selectable_label(other == current, other.as_str()).clicked()
                    && let Some(entry) = editor.rig.bones.iter_mut().find(|entry| entry.name == bone)
                {
                    entry.constraint = other;
                }
            }
        });
        if ui.button(get!("character_editor.rig.duplicate")).clicked() {
            duplicate_constraint(&mut editor.rig, &bone);
        }
    });
    let sharing: Vec<String> = bones_sharing(&editor.rig, &current).into_iter().map(super::ui::bone_label).collect();
    ui.label(get!("character_editor.rig.used_by", "bones", sharing.join(", ")));

    let Some(entry) = editor.rig.constraints.iter_mut().find(|entry| entry.name == current) else { return };
    for (key, axis) in [("flex", &mut entry.flex), ("abduct", &mut entry.abduct), ("twist", &mut entry.twist)] {
        ui.separator();
        axis_ui(ui, key, axis);
    }
}

fn clips_from_ui(ui: &mut Ui, editor: &mut CharacterEditor, clips: &crate::anim::body::BodyClips) {
    let own = editor.build.rig.clone();
    let mut rigs: Vec<String> = std::iter::once(crate::common::skeleton::rig::HUMANOID.to_owned())
        .chain(clips.rigs().keys().cloned())
        .filter(|rig| *rig != own)
        .collect();
    rigs.sort();
    rigs.dedup();
    let none = get!("character_editor.rig.clips_from_none");
    let mut chosen = editor.rig.clips_from.clone();
    egui::ComboBox::from_label(get!("character_editor.rig.clips_from"))
        .selected_text(chosen.clone().unwrap_or_else(|| none.clone()))
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut chosen, None, none);
            for rig in rigs {
                ui.selectable_value(&mut chosen, Some(rig.clone()), rig);
            }
        });
    if chosen != editor.rig.clips_from {
        editor.rig.clips_from = chosen;
    }
}

fn bone_ui(ui: &mut Ui, editor: &mut CharacterEditor, bone: &str) {
    use super::bones;
    use crate::common::skeleton::rig_file::LengthRef;
    let Some(entry) = editor.rig.bones.iter().find(|entry| entry.name == bone).cloned() else { return };

    // The name is renamed as the field is left, so each letter is not a rename.
    let id = ui.make_persistent_id(("character_bone_name", bone));
    let mut typed = ui.data_mut(|data| data.get_temp::<String>(id)).unwrap_or_else(|| bone.to_owned());
    let mut problem = None;
    ui.horizontal(|ui| {
        ui.label(get!("character_editor.bones.name"));
        let field = ui.text_edit_singleline(&mut typed);
        if typed != bone {
            problem = bones::name_problem(&editor.rig, &typed);
        }
        if field.lost_focus() && typed != bone {
            if editor.rename_bone(bone, &typed).is_err() {
                typed = bone.to_owned();
            }
        }
    });
    ui.data_mut(|data| data.insert_temp(id, typed));
    if let Some(problem) = problem {
        ui.colored_label(ui.visuals().error_fg_color, problem);
    }
    let bone = editor.joint.clone().unwrap_or_else(|| bone.to_owned());

    if let Some(parent) = entry.parent.clone() {
        let mut chosen = parent.clone();
        egui::ComboBox::from_label(get!("character_editor.bones.parent")).selected_text(super::ui::bone_label(&chosen)).show_ui(ui, |ui| {
            for other in editor.rig.bones.iter().map(|other| other.name.clone()).filter(|other| *other != bone) {
                ui.selectable_value(&mut chosen, other.clone(), super::ui::bone_label(&other));
            }
        });
        if chosen != parent
            && let Err(why) = bones::reparent(&mut editor.rig, &bone, &chosen)
        {
            ui.colored_label(ui.visuals().error_fg_color, why);
        }
    }

    let Some(entry) = editor.rig.bones.iter_mut().find(|entry| entry.name == bone) else { return };
    egui::Grid::new("character_bone").num_columns(4).show(ui, |ui| {
        if entry.parent.is_some() {
            ui.label(get!("character_editor.bones.at"));
            ui.add(egui::DragValue::new(&mut entry.at).range(0.0..=1.0).speed(0.005).max_decimals(3));
            ui.end_row();
        }
        ui.label(get!("character_editor.bones.direction"));
        for component in &mut entry.direction {
            ui.add(egui::DragValue::new(component).range(-1.0..=1.0).speed(0.005).max_decimals(3));
        }
        ui.end_row();
        ui.label(get!("character_editor.bones.thickness"));
        for width in &mut entry.thickness {
            let mut cm = *width * 100.0;
            if ui.add(egui::DragValue::new(&mut cm).range(0.1..=100.0).speed(0.1).max_decimals(1).suffix(get!("character_editor.units.cm"))).changed() {
                *width = cm / 100.0;
            }
        }
        ui.end_row();
    });

    let names: Vec<String> = editor.rig.lengths.iter().map(|length| length.name.clone()).collect();
    let mut length = entry.length.clone();
    ui.horizontal(|ui| {
        let mut name = length.name().to_owned();
        egui::ComboBox::from_label(get!("character_editor.bones.length")).selected_text(super::ui::length_label(&name)).show_ui(ui, |ui| {
            for other in &names {
                ui.selectable_value(&mut name, other.clone(), super::ui::length_label(other));
            }
        });
        length = match length.clone() {
            LengthRef::Named(_) => LengthRef::Named(name),
            LengthRef::Share { share, .. } => LengthRef::Share { of: name, share },
        };
        let mut share = match &length {
            LengthRef::Named(_) => 1.0,
            LengthRef::Share { share, .. } => *share,
        };
        ui.label(get!("character_editor.bones.share"));
        if ui.add(egui::DragValue::new(&mut share).range(0.01..=4.0).speed(0.005).max_decimals(3)).changed() {
            let of = length.name().to_owned();
            length = if (share - 1.0).abs() < 1e-6 { LengthRef::Named(of) } else { LengthRef::Share { of, share } };
        }
    });
    if length != entry.length {
        entry.length = length;
    }
    let sharing: Vec<String> = editor
        .rig
        .bones
        .iter()
        .filter(|other| other.name != bone && other.length.name() == editor.rig.bones.iter().find(|entry| entry.name == bone).map_or("", |entry| entry.length.name()))
        .map(|other| super::ui::bone_label(&other.name))
        .collect();
    if !sharing.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(get!("character_editor.bones.length_shared", "bones", sharing.join(", ")));
            if ui.small_button(get!("character_editor.bones.own_length")).clicked() {
                bones::own_length(&mut editor.rig, &editor.build, &bone);
            }
        });
    }

    let named = bones::named_by(&editor.rig, &bone);
    if !named.is_empty() {
        ui.label(get!("character_editor.bones.named_by.title", "by", named.join(", ")));
    }
    ui.horizontal(|ui| {
        if ui.button(get!("character_editor.bones.add")).clicked()
            && let Some(added) = bones::add(&mut editor.rig, &bone)
        {
            editor.joint = Some(added);
        }
        let removable = named.is_empty() && editor.rig.bones.iter().any(|entry| entry.name == bone && entry.parent.is_some());
        if ui.add_enabled(removable, egui::Button::new(get!("character_editor.bones.remove"))).clicked() {
            let parent = editor.rig.bones.iter().find(|entry| entry.name == bone).and_then(|entry| entry.parent.clone());
            if bones::remove(&mut editor.rig, &mut editor.build, &bone).is_ok() {
                editor.joint = parent;
            }
        }
    });
}

/// `[ragdoll]`, shown as it is in force: a value the file leaves out reads as the default, and is
/// written only once it is edited.
fn ragdoll_ui(ui: &mut Ui, entry: &mut RagdollEntry) {
    ui.label(get!("character_editor.ragdoll.title"));
    let tuning = entry.tuning();
    let share = |ui: &mut Ui, value: &mut f32| ui.add(egui::DragValue::new(value).range(0.0..=1.0).speed(0.005).max_decimals(3)).changed();
    egui::Grid::new("character_ragdoll").num_columns(2).show(ui, |ui| {
        let mut spring = tuning.spring;
        ui.label(get!("character_editor.ragdoll.spring_soft"));
        let soft = share(ui, &mut spring[0]);
        ui.end_row();
        ui.label(get!("character_editor.ragdoll.spring_hard"));
        let hard = share(ui, &mut spring[1]);
        ui.end_row();
        if soft || hard {
            entry.spring = Some(spring);
        }
        let mut damping = tuning.damping;
        ui.label(get!("character_editor.ragdoll.damping"));
        if share(ui, &mut damping) {
            entry.damping = Some(damping);
        }
        ui.end_row();
        let mut spring_damping = tuning.spring_damping;
        ui.label(get!("character_editor.ragdoll.spring_damping"));
        if ui.add(egui::DragValue::new(&mut spring_damping).range(0.0..=4.0).speed(0.01).max_decimals(2)).changed() {
            entry.spring_damping = Some(spring_damping);
        }
        ui.end_row();
    });
    if entry.problem().is_some() {
        ui.colored_label(ui.visuals().error_fg_color, get!("character_editor.ragdoll.problem"));
    }
}

/// The Drop button, what throws the body, and how the last drop went.
fn drop_ui(ui: &mut Ui, editor: &mut CharacterEditor, report: Option<super::drop::Report>) {
    ui.horizontal(|ui| {
        let label = if editor.dropping { get!("character_editor.drop.stand_up") } else { get!("character_editor.drop.drop") };
        if ui.button(label).clicked() {
            editor.dropping = !editor.dropping;
        }
        egui::ComboBox::from_label(get!("character_editor.drop.shove")).selected_text(get!(editor.shove.name_key())).show_ui(ui, |ui| {
            for shove in super::drop::Shove::ALL {
                ui.selectable_value(&mut editor.shove, shove, get!(shove.name_key()));
            }
        });
    });
    let Some(report) = report else { return };
    let seconds = format!("{:.1}", report.seconds);
    let turns = format!("{:.2}", report.spin);
    let line = match report.asleep_after {
        Some(after) => get!("character_editor.drop.asleep", "seconds", format!("{after:.1}"), "turns", turns),
        None if report.gave_up => get!("character_editor.drop.gave_up", "seconds", seconds, "turns", turns),
        None => get!("character_editor.drop.falling", "seconds", seconds, "turns", turns),
    };
    ui.label(line);
}

/// One axis's stops, in degrees. Soft stops left out of the file read as the hard ones and are
/// written only once they differ.
fn axis_ui(ui: &mut Ui, key: &str, axis: &mut Option<AxisEntry>) {
    let mut moves = axis.is_some();
    if ui.checkbox(&mut moves, get!(&format!("character_editor.rig.axes.{key}"))).changed() {
        *axis = moves.then_some(NEW_AXIS);
    }
    let Some(entry) = axis.as_mut() else { return };
    egui::Grid::new(("character_rig_axis", key)).num_columns(3).show(ui, |ui| {
        ui.label(get!("character_editor.rig.hard"));
        degrees(ui, &mut entry.hard[0]);
        degrees(ui, &mut entry.hard[1]);
        ui.end_row();

        ui.label(get!("character_editor.rig.soft"));
        let mut soft = entry.soft.unwrap_or(entry.hard);
        let changed = degrees(ui, &mut soft[0]) | degrees(ui, &mut soft[1]);
        if changed {
            entry.soft = Some(soft);
        }
        ui.end_row();

        ui.label(get!("character_editor.rig.center"));
        degrees(ui, &mut entry.center);
        ui.end_row();
    });
    if let Some(problem) = axis_problem(entry) {
        ui.colored_label(ui.visuals().error_fg_color, problem);
    }
}

/// What `JointAxis::problem` refuses, in the reader's language, checked in the same order.
pub fn axis_problem(entry: &AxisEntry) -> Option<String> {
    let [hard_min, hard_max] = entry.hard;
    let [soft_min, soft_max] = entry.soft.unwrap_or(entry.hard);
    if !(hard_min <= soft_min && soft_min <= entry.center && entry.center <= soft_max && soft_max <= hard_max) {
        return Some(get!("character_editor.rig.problems.order"));
    }
    if hard_min > 0.0 || hard_max < 0.0 {
        return Some(get!("character_editor.rig.problems.rest"));
    }
    if hard_min < -180.0 || hard_max > 180.0 {
        return Some(get!("character_editor.rig.problems.half_turn"));
    }
    None
}

fn degrees(ui: &mut Ui, value: &mut f32) -> bool {
    ui.add(egui::DragValue::new(value).range(DEGREES).speed(0.5).max_decimals(1).suffix("°")).changed()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn humanoid() -> RigFile {
        crate::common::skeleton::rig::humanoid_file().clone()
    }

    /// Fails if a shared constraint's edit misses a bone, or is not mirrored on the right.
    #[test]
    fn an_edit_to_a_shared_constraint_reaches_both_sides() {
        let mut rig = humanoid();
        let shared = rig.bones.iter().find(|bone| bone.name == "thigh.l").unwrap().constraint.clone();
        assert!(bones_sharing(&rig, &shared).contains(&"thigh.r"), "the hips do not share a constraint");
        rig.constraints.iter_mut().find(|entry| entry.name == shared).unwrap().abduct.as_mut().unwrap().center = 20.0;
        let skeleton = crate::common::skeleton::rig_file::build_rig(&rig, &crate::common::skeleton::rig::Build::default()).unwrap();
        let abduct = |name: &str| skeleton.bones()[skeleton.index_of(name).unwrap()].constraint.abduct.center.to_degrees();
        assert!((abduct("thigh.l") - 20.0).abs() < 1.0e-3 && (abduct("thigh.r") + 20.0).abs() < 1.0e-3, "{} and {}", abduct("thigh.l"), abduct("thigh.r"));
    }

    /// Fails if a duplicate is not the original's copy, named apart, or reaches another bone.
    #[test]
    fn a_duplicate_constraint_gives_one_bone_its_own() {
        let mut rig = humanoid();
        let shared = rig.bones.iter().find(|bone| bone.name == "thigh.l").unwrap().constraint.clone();
        let copy = duplicate_constraint(&mut rig, "thigh.l").unwrap();
        assert_ne!(copy, shared);
        assert_eq!(bones_sharing(&rig, &copy), ["thigh.l"]);
        assert!(bones_sharing(&rig, &shared).contains(&"thigh.r"));
        let constraint = |name: &str| rig.constraints.iter().find(|entry| entry.name == name).unwrap().clone();
        assert_eq!(ConstraintEntry { name: shared.clone(), ..constraint(&copy) }, constraint(&shared));
        assert!(rig.check("humanoid").is_ok());
        assert_ne!(duplicate_constraint(&mut rig, "thigh.l").unwrap(), copy, "a second copy took the first's name");
    }

    /// Fails if the tab's problems and the loader's disagree about what is refused.
    #[test]
    fn the_tabs_problems_are_the_loaders() {
        let cases = [
            AxisEntry { hard: [-10.0, 10.0], soft: None, center: 0.0 },
            AxisEntry { hard: [-10.0, 10.0], soft: Some([-12.0, 5.0]), center: 0.0 },
            AxisEntry { hard: [-10.0, 10.0], soft: Some([-5.0, 5.0]), center: 8.0 },
            AxisEntry { hard: [5.0, 10.0], soft: None, center: 6.0 },
            AxisEntry { hard: [-190.0, 10.0], soft: None, center: 0.0 },
        ];
        for entry in cases {
            assert_eq!(axis_problem(&entry).is_some(), entry.radians().problem().is_some(), "{entry:?}");
        }
    }

    /// Fails if an edited constraint does not survive a save and a load.
    #[test]
    fn an_edited_constraint_survives_a_save_and_load() {
        let text = std::fs::read_to_string("assets/default/rigs/humanoid.toml").unwrap();
        let mut rig = humanoid();
        duplicate_constraint(&mut rig, "shin.l");
        let knee = rig.bones.iter().find(|bone| bone.name == "shin.l").unwrap().constraint.clone();
        rig.constraints.iter_mut().find(|entry| entry.name == knee).unwrap().flex.as_mut().unwrap().soft = Some([-100.0, -5.0]);
        let saved = super::super::save::rewrite_rig(&text, &rig).unwrap();
        let loaded: RigFile = toml::from_str(&saved).unwrap();
        assert_eq!(loaded, rig);
    }
}
