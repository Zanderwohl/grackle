//! Writing an edited value back into a TOML file in place with `toml_edit`, so comments, order and
//! spacing survive a save.
//!
//! A value is merged three ways: the file's own tree, what the file parsed to, and the value as
//! edited. Only fields whose value changed are touched, which keeps a field a file left to its
//! serde default out of the file, keeps keys serde does not know (and so ignores), and keeps each
//! value's spacing.

use serde::Serialize;
use toml_edit::{Array, ArrayOfTables, InlineTable, Item, Table, TableLike, Value};

pub fn to_table<T: Serialize>(value: &T) -> Result<toml::Table, String> {
    match toml::Value::try_from(value).map_err(|e| e.to_string())? {
        toml::Value::Table(table) => Ok(table),
        _ => Err("did not serialize as a table".into()),
    }
}

/// `before` is what `old` parsed to, so a key it has and `old` lacks was left to its default.
pub fn merge(old: &mut dyn TableLike, before: &toml::Table, after: &toml::Table) {
    for (key, new) in after {
        let was = before.get(key);
        if was == Some(new) {
            continue;
        }
        if matches!(old.get(key), Some(Item::ArrayOfTables(_))) {
            match (was, new, old.get_mut(key)) {
                (Some(toml::Value::Array(was)), toml::Value::Array(new), Some(Item::ArrayOfTables(tables))) => {
                    merge_tables(tables, was, new)
                }
                _ => {
                    old.insert(key, Item::Value(convert(new)));
                }
            }
            continue;
        }
        match old.get_mut(key) {
            Some(item) => match (was, new, item.as_table_like_mut()) {
                (Some(toml::Value::Table(was)), toml::Value::Table(new), Some(nested)) => merge(nested, was, new),
                _ => replace(item, new),
            },
            None => {
                old.insert(key, Item::Value(convert(new)));
            }
        }
    }
    // Only keys serde knows: one it ignores is somebody's, not ours to drop.
    for key in before.keys().filter(|key| !after.contains_key(*key)) {
        old.remove(key);
    }
}

/// The `name` a table in an array of tables is matched by, so reordering the file or the list
/// does not send one entry's edit to another.
fn name_of(table: &toml::Value) -> Option<&str> {
    table.get("name").and_then(toml::Value::as_str)
}

/// `[[entries]]` matched by `name` where every entry has one, else by position. A new entry goes
/// at the end; a removed one is taken out.
fn merge_tables(old: &mut ArrayOfTables, before: &[toml::Value], after: &[toml::Value]) {
    let named = before.iter().chain(after).all(|table| name_of(table).is_some());
    let find = |list: &[toml::Value], table: &toml::Value, index: usize| match named {
        true => list.iter().position(|other| name_of(other) == name_of(table)),
        false => (index < list.len()).then_some(index),
    };

    let gone: Vec<usize> = before.iter().enumerate().filter(|&(index, table)| find(after, table, index).is_none()).map(|(index, _)| index).collect();
    // Back to front, so the indices still point where they did.
    for &index in gone.iter().rev() {
        old.remove(index);
    }
    let kept: Vec<&toml::Value> = before.iter().enumerate().filter(|(index, _)| !gone.contains(index)).map(|(_, table)| table).collect();

    for (index, table) in after.iter().enumerate() {
        let toml::Value::Table(new) = table else { continue };
        let at = match named {
            true => kept.iter().position(|other| name_of(other) == name_of(table)),
            false => (index < kept.len()).then_some(index),
        };
        match at {
            Some(at) => {
                if let (Some(toml::Value::Table(was)), Some(existing)) = (kept.get(at).copied(), old.get_mut(at)) {
                    merge(existing, was, new);
                }
            }
            None => old.push(table_of(new)),
        }
    }
}

/// A whole table written out fresh, its nested tables inline.
pub fn table_of(table: &toml::Table) -> Table {
    let mut written = Table::new();
    for (key, value) in table {
        written.insert(key, Item::Value(convert(value)));
    }
    written
}

/// Keeps the spacing around the value it replaces.
fn replace(item: &mut Item, new: &toml::Value) {
    match item.as_value_mut() {
        Some(value) => {
            let decor = value.decor().clone();
            *value = convert(new);
            *value.decor_mut() = decor;
        }
        None => *item = Item::Value(convert(new)),
    }
}

/// Nested tables become inline, the shipped style.
pub fn convert(value: &toml::Value) -> Value {
    match value {
        toml::Value::String(s) => Value::from(s.as_str()),
        toml::Value::Integer(i) => Value::from(*i),
        // Every float in a pack file is an `f32`, widened on the way through serde.
        toml::Value::Float(f) => Value::from(crate::prop::nice_f32::widen(*f as f32)),
        toml::Value::Boolean(b) => Value::from(*b),
        toml::Value::Datetime(d) => Value::from(d.to_string()),
        toml::Value::Array(items) => Value::Array(items.iter().map(convert).collect::<Array>()),
        toml::Value::Table(table) => {
            let mut inline = InlineTable::new();
            for (key, value) in table {
                inline.insert(key, convert(value));
            }
            Value::InlineTable(inline)
        }
    }
}

/// Written beside and renamed over, so a failed write cannot leave half a file. Authoring side.
pub fn write_atomically(path: &std::path::Path, text: &str) -> Result<(), String> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    let partial = path.with_extension("toml.partial");
    std::fs::write(&partial, text).map_err(|e| format!("{}: {e}", partial.display()))?;
    std::fs::rename(&partial, path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use toml_edit::DocumentMut;

    fn merged(text: &str, after: &str) -> String {
        let mut doc: DocumentMut = text.parse().unwrap();
        let before: toml::Table = toml::from_str(text).unwrap();
        let after: toml::Table = toml::from_str(after).unwrap();
        merge(doc.as_table_mut(), &before, &after);
        doc.to_string()
    }

    /// Fails if an entry in an array of tables is matched by position rather than by name.
    #[test]
    fn an_array_of_tables_is_merged_by_name() {
        let text = "# keep\n[[things]]\nname = \"a\"\nsize = 1 # a's\n\n[[things]]\nname = \"b\"\nsize = 2\n";
        let after = "[[things]]\nname = \"b\"\nsize = 5\n\n[[things]]\nname = \"a\"\nsize = 1\n";
        let out = merged(text, after);
        assert!(out.contains("# keep") && out.contains("size = 1 # a's"), "comments were lost:\n{out}");
        assert!(out.contains("name = \"b\"\nsize = 5"), "b's edit went elsewhere:\n{out}");
    }

    /// Fails if a new entry is not added at the end or a removed one stays.
    #[test]
    fn an_array_of_tables_gains_and_loses_entries() {
        let text = "[[things]]\nname = \"a\"\n\n[[things]]\nname = \"b\"\n";
        let out = merged(text, "[[things]]\nname = \"b\"\n\n[[things]]\nname = \"c\"\n");
        let parsed: toml::Table = toml::from_str(&out).unwrap();
        let names: Vec<&str> = parsed["things"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["b", "c"]);
    }
}
