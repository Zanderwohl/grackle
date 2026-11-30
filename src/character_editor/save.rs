//! Writing a class's build into a pack's `classes.toml` and a rig into its `rigs/<name>.toml`, in
//! place through [`crate::common::toml_merge`], so their comments survive. See
//! `documentation/character-editing.md`.
//!
//! Authoring side, so `std::fs`. A file is refused when it no longer holds what the editor read
//! from it, since the merge would drop what was added there and undo what was edited.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, TableLike};

use crate::common::class_file::{BuildEntry, ClassFile, CLASSES_FILE, RIGS_DIR};
use crate::common::skeleton::rig::Build;
use crate::common::skeleton::rig_file::RigFile;
use crate::common::toml_merge::{merge, renumber, to_table, write_atomically};

pub fn classes_path(pack: &Path) -> PathBuf {
    pack.join(CLASSES_FILE)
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

/// `key`'s build in a `classes.toml`'s text; `None` when the file or the entry is absent.
fn build_in(text: &str, key: &str) -> Result<Option<Build>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let file: ClassFile = toml::from_str(text).map_err(|e| e.to_string())?;
    Ok(file.builds.get(key).cloned().map(Build::from))
}

/// `original` as it would read with `key` built as `build`.
pub fn rewrite_build(original: &str, key: &str, build: &Build) -> Result<String, String> {
    let before = build_in(original, key)?;
    if before.as_ref() == Some(build) {
        return Ok(original.to_owned());
    }
    let mut doc: DocumentMut = original.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
    let after = to_table(&BuildEntry::from(build))?;
    let entry = doc.get_mut("builds").and_then(Item::as_table_like_mut).and_then(|builds| builds.get_mut(key)).and_then(Item::as_table_like_mut);
    match (before, entry) {
        (Some(before), Some(entry)) => merge(entry, &to_table(&BuildEntry::from(&before))?, &after),
        _ => insert_build(&mut doc, key, after)?,
    }
    Ok(doc.to_string())
}

/// A build the file does not have, written as the shipped ones are: `[builds.key]` and
/// `[builds.key.lengths]`.
fn insert_build(doc: &mut DocumentMut, key: &str, entry: toml::Table) -> Result<(), String> {
    let mut builds = toml::Table::new();
    builds.insert(key.to_owned(), toml::Value::Table(entry));
    let mut wrapper = toml::Table::new();
    wrapper.insert("builds".into(), toml::Value::Table(builds));
    let written: DocumentMut = toml::to_string(&wrapper).map_err(|e| e.to_string())?.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
    let new = written["builds"][key].clone();
    if doc.get("builds").and_then(Item::as_table_like).is_none() {
        let mut table = toml_edit::Table::new();
        table.set_implicit(true);
        doc.insert("builds", Item::Table(table));
    }
    let builds = doc["builds"].as_table_like_mut().ok_or("`builds` is not a table")?;
    builds.insert(key, new);
    Ok(())
}

/// `expected` is what the editor read from this file for `key`, `None` for none.
pub fn save_build(pack: &Path, key: &str, build: &Build, expected: Option<&Build>) -> Result<(), String> {
    let path = classes_path(pack);
    let original = read_or_empty(&path)?;
    if build_in(&original, key).ok().flatten().as_ref() != expected {
        return Err(changed(&path));
    }
    let text = rewrite_build(&original, key, build).map_err(|e| format!("{}: {e}", path.display()))?;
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
    merge(doc.as_table_mut() as &mut dyn TableLike, &to_table(&before)?, &to_table(rig)?);
    renumber(&mut doc);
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
        let text = std::fs::read_to_string(classes_path(Path::new(DEFAULT))).unwrap();
        let builds = crate::common::class::ClassBuilds::shipped();
        for (key, build) in &builds.builds {
            assert_eq!(rewrite_build(&text, key, build).unwrap(), text, "{key}'s build changed");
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
        let text = std::fs::read_to_string(classes_path(Path::new(DEFAULT))).unwrap();
        let mut scout = crate::common::class::ClassBuilds::shipped().builds["scout"].clone();
        scout.girth = 0.8;
        let out = rewrite_build(&text, "scout", &scout).unwrap();
        assert_eq!(changed_lines(&text, &out), ["girth = 0.8"]);

        let added = rewrite_build("", "scout", &scout).unwrap();
        assert_eq!(build_in(&added, "scout").unwrap(), Some(scout));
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
}
