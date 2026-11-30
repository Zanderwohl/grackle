//! Writing a class's body into a pack's `bodies/<class>.toml` and a rig into its
//! `rigs/<name>.toml`, in place through [`crate::common::toml_merge`], so their comments survive.
//! See `documentation/character-editing.md`.
//!
//! Authoring side, so `std::fs`. A file is refused when it no longer holds what the editor read
//! from it, since the merge would drop what was added there and undo what was edited.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item};

use crate::common::class_file::{body_in, body_path, BuildEntry, RIGS_DIR};
use crate::common::skeleton::rig::Build;
use crate::common::skeleton::rig_file::RigFile;
use crate::common::toml_merge::{merge_at, to_table, write_atomically};

pub fn body_file(pack: &Path, class: &str) -> PathBuf {
    pack.join(body_path(class))
}

pub fn rig_path(pack: &Path, name: &str) -> PathBuf {
    pack.join(RIGS_DIR).join(format!("{name}.toml"))
}

fn read_or_empty(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// A body file's build; `None` for an empty or missing one.
fn build_in(text: &str) -> Result<Option<Build>, String> {
    match text.trim().is_empty() {
        true => Ok(None),
        false => body_in(text).map(Some),
    }
}

/// `original`, a body file's text, as it would read holding `build`.
pub fn rewrite_build(original: &str, build: &Build) -> Result<String, String> {
    let Some(before) = build_in(original)? else {
        return toml::to_string(&BuildEntry::from(build)).map_err(|e| e.to_string());
    };
    if &before == build {
        return Ok(original.to_owned());
    }
    let mut doc: DocumentMut = original.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
    merge_at(&mut doc, &[], &to_table(&BuildEntry::from(&before))?, &to_table(&BuildEntry::from(build))?);
    Ok(doc.to_string())
}

/// `entry` written as a table of its own at `key`, under `parent` if given, nested tables as
/// headers of their own. Written out by `toml` and read back, so it reads as a hand-written file.
fn insert_table(doc: &mut DocumentMut, parent: Option<&str>, key: &str, entry: toml::Table) -> Result<(), String> {
    let mut inner = toml::Table::new();
    inner.insert(key.to_owned(), toml::Value::Table(entry));
    let wrapper = match parent {
        Some(parent) => {
            let mut outer = toml::Table::new();
            outer.insert(parent.to_owned(), toml::Value::Table(inner));
            outer
        }
        None => inner,
    };
    let written: DocumentMut = toml::to_string(&wrapper).map_err(|e| e.to_string())?.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
    match parent {
        Some(parent) => {
            if doc.get(parent).and_then(Item::as_table_like).is_none() {
                let mut table = toml_edit::Table::new();
                table.set_implicit(true);
                doc.insert(parent, Item::Table(table));
            }
            let new = written[parent][key].clone();
            doc[parent].as_table_like_mut().ok_or_else(|| format!("`{parent}` is not a table"))?.insert(key, new);
        }
        None => {
            doc.insert(key, written[key].clone());
        }
    }
    Ok(())
}

/// `expected` is what the editor read from `key`'s body file, `None` for none.
pub fn save_build(pack: &Path, key: &str, build: &Build, expected: Option<&Build>) -> Result<(), String> {
    let path = body_file(pack, key);
    let original = read_or_empty(&path)?;
    if build_in(&original).ok().flatten().as_ref() != expected {
        return Err(changed(&path));
    }
    let text = rewrite_build(&original, build).map_err(|e| format!("{}: {e}", path.display()))?;
    if text != original {
        write_atomically(&path, &text)?;
    }
    Ok(())
}

fn rig_in(text: &str) -> Result<Option<RigFile>, String> {
    match text.trim().is_empty() {
        true => Ok(None),
        false => toml::from_str(text).map(Some).map_err(|e| e.to_string()),
    }
}

/// `original` as it would read holding `rig`.
pub fn rewrite_rig(original: &str, rig: &RigFile) -> Result<String, String> {
    let Some(before) = rig_in(original)? else {
        return toml::to_string(rig).map_err(|e| e.to_string());
    };
    if &before == rig {
        return Ok(original.to_owned());
    }
    let mut doc: DocumentMut = original.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
    merge_at(&mut doc, &[], &to_table(&before)?, &to_table(rig)?);
    Ok(doc.to_string())
}

/// `rig` written to `pack`'s `rigs/<name>.toml`, which the editor read as `expected`.
pub fn save_rig(pack: &Path, name: &str, rig: &RigFile, expected: &RigFile) -> Result<(), String> {
    let path = rig_path(pack, name);
    let original = read_or_empty(&path)?;
    if rig_in(&original).ok().flatten().as_ref() != Some(expected) {
        return Err(changed(&path));
    }
    let text = rewrite_rig(&original, rig).map_err(|e| format!("{}: {e}", path.display()))?;
    if text != original {
        write_atomically(&path, &text)?;
    }
    Ok(())
}

/// `rig` written as a new file, `rigs/<name>.toml` in `pack`, starting from the text of the file
/// it was copied from so its comments carry over. Refused if the file is there already.
pub fn save_rig_as_new(pack: &Path, name: &str, rig: &RigFile, copied_from: &Path) -> Result<(), String> {
    let path = rig_path(pack, name);
    if path.exists() {
        return Err(format!("{} is there already", path.display()));
    }
    let start = read_or_empty(copied_from)?;
    let text = rewrite_rig(&start, rig).map_err(|e| format!("{}: {e}", path.display()))?;
    write_atomically(&path, &text)
}

/// `from`'s build (as edited, `build`), loadout and place in every mode copied as a new class `to`,
/// all into the `user` pack: a body file, written from the original's text so its comments carry
/// over, and an entry in its `loadouts.toml`; and each
/// mode allowing `from` is written into its `modes.toml` with `to` after `from`. A later pack
/// replaces a mode's whole entry, so a mode the user pack lacks is copied whole from the highest
/// pack that has it. `packs` lowest priority first.
pub fn copy_class(packs: &[PathBuf], user: &Path, from: &str, to: &str, build: &Build) -> Result<(), String> {
    use crate::common::game_rules::MODES_FILE;
    use crate::common::weapon_file::LOADOUTS_FILE;
    let read = |pack: &Path, file: &str| toml::from_str::<toml::Table>(&std::fs::read_to_string(pack.join(file)).ok()?).ok();
    let highest = |file: &str, outer: Option<&str>, key: &str| -> Option<toml::Table> {
        packs.iter().rev().find_map(|pack| {
            let table = read(pack, file)?;
            let holder = match outer {
                Some(outer) => table.get(outer)?.as_table()?.clone(),
                None => table,
            };
            holder.get(key)?.as_table().cloned()
        })
    };

    // Every file's text is made before any is written, so a refusal leaves the pack as it was.
    let body = body_file(user, to);
    if body.exists() {
        return Err(format!("{} is there already", body.display()));
    }
    let start = packs.iter().rev().find_map(|pack| std::fs::read_to_string(body_file(pack, from)).ok()).unwrap_or_default();
    let body_text = rewrite_build(&start, build).map_err(|e| format!("{}: {e}", body.display()))?;

    let loadouts = user.join(LOADOUTS_FILE);
    let original = read_or_empty(&loadouts)?;
    let mut doc: DocumentMut = original.parse().map_err(|e: toml_edit::TomlError| format!("{}: {e}", loadouts.display()))?;
    if doc.get("loadouts").and_then(|table| table.get(to)).is_some() {
        return Err(format!("{} already has a loadout for {to}", loadouts.display()));
    }
    insert_table(&mut doc, Some("loadouts"), to, highest(LOADOUTS_FILE, Some("loadouts"), from).unwrap_or_default())?;
    let loadouts_text = doc.to_string();

    let modes = user.join(MODES_FILE);
    let original = read_or_empty(&modes)?;
    let mut doc: DocumentMut = original.parse().map_err(|e: toml_edit::TomlError| format!("{}: {e}", modes.display()))?;
    let names: std::collections::BTreeSet<String> =
        packs.iter().filter_map(|pack| read(pack, MODES_FILE)).flat_map(|table| table.keys().cloned().collect::<Vec<_>>()).collect();
    let mut touched = false;
    for mode in names {
        let Some(mut entry) = highest(MODES_FILE, None, &mode) else { continue };
        let Some(classes) = entry.get_mut("classes").and_then(toml::Value::as_array_mut) else { continue };
        let Some(at) = classes.iter().position(|class| class.as_str() == Some(from)) else { continue };
        if classes.iter().any(|class| class.as_str() == Some(to)) {
            continue;
        }
        classes.insert(at + 1, toml::Value::String(to.to_owned()));
        let listed = entry["classes"].clone();
        match doc.get_mut(&mode).and_then(Item::as_table_like_mut) {
            Some(existing) => {
                existing.insert("classes", Item::Value(crate::common::toml_merge::convert(&listed)));
            }
            None => insert_table(&mut doc, None, &mode, entry)?,
        }
        touched = true;
    }

    write_atomically(&body, &body_text)?;
    write_atomically(&loadouts, &loadouts_text)?;
    if touched {
        write_atomically(&modes, &doc.to_string())?;
    }
    Ok(())
}

/// Whether any pack has a body file for `key` or gives `key` a loadout in its `loadouts.toml`.
pub fn class_in_packs(packs: &[PathBuf], key: &str) -> bool {
    use crate::common::weapon_file::LOADOUTS_FILE;
    packs.iter().any(|pack| {
        body_file(pack, key).exists()
            || std::fs::read_to_string(pack.join(LOADOUTS_FILE))
                .ok()
                .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
                .is_some_and(|parsed| parsed.get("loadouts").and_then(|entries| entries.get(key)).is_some())
    })
}

fn changed(path: &Path) -> String {
    format!("{} changed on disk since it was read; revert to pick it up", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT: &str = "assets/default";

    fn changed_lines(a: &str, b: &str) -> Vec<String> {
        assert_eq!(a.lines().count(), b.lines().count(), "lines were added or removed:\n{b}");
        a.lines().zip(b.lines()).filter(|(x, y)| x != y).map(|(_, y)| y.to_owned()).collect()
    }

    fn shipped_rig(name: &str) -> (String, RigFile) {
        let text = std::fs::read_to_string(rig_path(Path::new(DEFAULT), name)).expect("the default pack ships it");
        let rig = rig_in(&text).unwrap().unwrap();
        (text, rig)
    }

    #[test]
    fn saving_an_untouched_rig_or_build_changes_no_bytes() {
        for name in ["humanoid", "raptor"] {
            let (text, rig) = shipped_rig(name);
            assert_eq!(rewrite_rig(&text, &rig).unwrap(), text, "{name} changed");
        }
        let builds = crate::common::class::ClassBuilds::shipped();
        for (key, build) in &builds.builds {
            let text = std::fs::read_to_string(body_file(Path::new(DEFAULT), key)).unwrap();
            assert_eq!(rewrite_build(&text, build).unwrap(), text, "{key}'s body changed");
        }
    }

    /// Fails if an edited stop moves anything but its own line, or reaches another constraint.
    #[test]
    fn an_edited_constraint_changes_only_its_line() {
        let (text, mut rig) = shipped_rig("humanoid");
        let knee = rig.constraints.iter_mut().find(|entry| entry.name == "knee").unwrap();
        knee.flex.as_mut().unwrap().center = -50.0;
        let out = rewrite_rig(&text, &rig).unwrap();
        let lines = changed_lines(&text, &out);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("flex") && lines[0].contains("center = -50"), "{lines:?}");
        assert_eq!(rig_in(&out).unwrap().unwrap(), rig);
    }

    #[test]
    fn an_edited_build_changes_only_its_line_and_a_new_one_reads_back() {
        let text = std::fs::read_to_string(body_file(Path::new(DEFAULT), "scout")).unwrap();
        let mut scout = crate::common::class::ClassBuilds::shipped().builds["scout"].clone();
        scout.girth = 0.8;
        let out = rewrite_build(&text, &scout).unwrap();
        assert_eq!(changed_lines(&text, &out), ["girth = 0.8"]);

        let added = rewrite_build("", &scout).unwrap();
        assert_eq!(build_in(&added).unwrap(), Some(scout));
    }

    /// Fails if a model and its parts are not written into a body file in place, or do not read
    /// back, or rebinding one part rewrites another.
    #[test]
    fn a_model_and_its_parts_are_written_in_place() {
        use crate::common::skeleton::rig::Part;
        let text = std::fs::read_to_string(body_file(Path::new(DEFAULT), "scout")).unwrap();
        let mut scout = crate::common::class::ClassBuilds::shipped().builds["scout"].clone();
        scout.model = Some("knight".into());
        scout.parts = vec![
            Part { feature: 3, index: 0, of: 1, bone: "head".into() },
            Part { feature: 5, index: 1, of: 2, bone: "chest".into() },
        ];
        let out = rewrite_build(&text, &scout).unwrap();
        assert!(out.starts_with(text.lines().next().unwrap()), "the comments went:\n{out}");
        assert_eq!(build_in(&out).unwrap(), Some(scout.clone()), "{out}");

        scout.parts[1].bone = "spine".into();
        let again = rewrite_build(&out, &scout).unwrap();
        assert_eq!(changed_lines(&out, &again), ["bone = \"spine\""], "{again}");
    }

    /// Fails if a file edited since it was read is written over.
    #[test]
    fn a_file_changed_on_disk_is_refused() {
        let folder = std::env::temp_dir().join(format!("grackle_character_save_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let scout = crate::common::class::ClassBuilds::shipped().builds["scout"].clone();
        save_build(&folder, "scout", &scout, None).unwrap();
        let mut edited = scout.clone();
        edited.scale = 0.5;
        assert!(save_build(&folder, "scout", &edited, None).is_err(), "a file the editor did not read was written over");
        save_build(&folder, "scout", &edited, Some(&scout)).unwrap();
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Fails if a copied class does not read back through the game's own loaders: a build, the
    /// original's loadout and a place in every mode that allowed the original.
    #[test]
    fn a_copied_class_has_a_build_a_loadout_and_its_modes() {
        let root = std::env::temp_dir().join(format!("grackle_copy_class_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (lower, user) = (root.join("default"), root.join("user"));
        std::fs::create_dir_all(lower.join("rigs")).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        for file in ["loadouts.toml", "modes.toml", "rigs/humanoid.toml"] {
            std::fs::copy(Path::new(DEFAULT).join(file), lower.join(file)).unwrap();
        }
        for folder in ["weapons", "bodies"] {
            std::fs::create_dir_all(lower.join(folder)).unwrap();
            for entry in std::fs::read_dir(Path::new(DEFAULT).join(folder)).unwrap().flatten() {
                std::fs::copy(entry.path(), lower.join(folder).join(entry.file_name())).unwrap();
            }
        }
        let packs = vec![lower, user.clone()];
        let mut build = crate::common::class::ClassBuilds::shipped().builds["scout"].clone();
        build.girth = 0.7;

        copy_class(&packs, &user, "scout", "scout_two", &build).unwrap();
        let assets = crate::common::assets::Assets::default();
        let copy = crate::common::class::Class::declare("scout_two").unwrap();
        assert_eq!(crate::common::class_file::load_builds(&assets, &packs).builds["scout_two"], build);
        let catalog = crate::common::weapon_file::load_catalog(&assets, &packs);
        let (loadout, original) = (catalog.loadout(copy), catalog.loadout(crate::common::class::Class::Scout));
        assert!(loadout.is_some() && loadout.map(|l| l.health) == original.map(|l| l.health), "the loadout did not come across");
        let modes = crate::common::game_rules::load_modes(&assets, &packs);
        let arena = &modes.0["arena"];
        let scout = arena.classes.iter().position(|class| *class == crate::common::class::Class::Scout).unwrap();
        assert_eq!(arena.classes.get(scout + 1), Some(&copy), "{:?}", arena.classes);
        assert!(!arena.teams, "the arena's other settings were not copied with it");
        assert!(copy_class(&packs, &user, "scout", "scout_two", &build).is_err(), "a second copy under the same key was written");

        // A build with no loadout takes its key, and a copy refused for it writes nothing.
        let copied = std::fs::read_to_string(body_file(&user, "scout_two")).unwrap();
        assert!(copied.starts_with("# What the Scout is built like"), "the copy lost the original's comments:\n{copied}");
        std::fs::write(body_file(&user, "half_made"), "scale = 0.9\n").unwrap();
        assert!(class_in_packs(&packs, "half_made") && !class_in_packs(&packs, "never_named"));
        let loadouts = std::fs::read_to_string(user.join("loadouts.toml")).unwrap();
        assert!(copy_class(&packs, &user, "scout", "half_made", &build).is_err());
        assert_eq!(std::fs::read_to_string(user.join("loadouts.toml")).unwrap(), loadouts, "a refused copy wrote a loadout");
        let _ = std::fs::remove_dir_all(&root);
    }
}
