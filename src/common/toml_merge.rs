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

/// `doc`'s table at `path` (keys from the root; empty for the root) merged with `after`, where
/// `before` is what that table parsed to, then every table numbered again so arrays of tables are
/// drawn in their edited order. `false` when there is no table at `path`.
pub fn merge_at(doc: &mut toml_edit::DocumentMut, path: &[&str], before: &toml::Table, after: &toml::Table) -> bool {
    let mut table: &mut dyn TableLike = doc.as_table_mut();
    let mut headed = true;
    for key in path {
        let Some(item) = table.get_mut(key) else { return false };
        headed = item.is_table();
        match item.as_table_like_mut() {
            Some(nested) => table = nested,
            None => return false,
        }
    }
    merge(table, before, after, headed);
    renumber(doc);
    true
}

/// `before` is what `old` parsed to, so a key it has and `old` lacks was left to its default.
/// `headed` is whether `old` is written under a header rather than inline, so it may hold
/// `[[arrays of tables]]`.
fn merge(old: &mut dyn TableLike, before: &toml::Table, after: &toml::Table, headed: bool) {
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
            Some(item) => {
                let nested_headed = item.is_table();
                match (was, new, item.as_table_like_mut()) {
                    (Some(toml::Value::Table(was)), toml::Value::Table(new), Some(nested)) => merge(nested, was, new, nested_headed),
                    _ => replace(item, new),
                }
            }
            None => match new {
                toml::Value::Array(items) if headed && !items.is_empty() && items.iter().all(toml::Value::is_table) => {
                    let mut tables = ArrayOfTables::new();
                    for item in items.iter().filter_map(toml::Value::as_table) {
                        tables.push(table_of(item));
                    }
                    old.insert(key, Item::ArrayOfTables(tables));
                }
                _ => {
                    old.insert(key, Item::Value(convert(new)));
                }
            },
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

/// `[[entries]]` matched by `name` where every entry has one, else by position, and written in
/// `after`'s order. A table that moves takes its comments with it; a new one is written fresh and
/// a removed one is dropped.
fn merge_tables(old: &mut ArrayOfTables, before: &[toml::Value], after: &[toml::Value]) {
    let named = before.iter().chain(after).all(|table| name_of(table).is_some());
    let mut existing: Vec<Option<Table>> = old.iter().cloned().map(Some).collect();
    let mut written = Vec::with_capacity(after.len());
    for (index, table) in after.iter().enumerate() {
        let toml::Value::Table(new) = table else { continue };
        // By name, each original used once, so two entries sharing a name keep one each.
        let at = match named {
            true => before
                .iter()
                .enumerate()
                .position(|(at, other)| name_of(other) == name_of(table) && existing.get(at).is_some_and(Option::is_some)),
            false => (index < before.len()).then_some(index),
        };
        let matched = at.and_then(|at| Some((before.get(at)?, existing.get_mut(at)?.take()?)));
        written.push(match matched {
            Some((toml::Value::Table(was), mut kept)) => {
                merge(&mut kept, was, new, true);
                kept
            }
            _ => table_of(new),
        });
    }
    old.clear();
    for table in written {
        old.push(table);
    }
}

/// Tables are drawn in the order of their positions in the file they were parsed from, not in the
/// order they stand in, so a reordered or added `[[entry]]` is drawn where it was or at the end.
/// This numbers every table again: each where it stood, an array's entries together at its first
/// one's place and in the array's order, and a table under an entry right after that entry.
fn renumber(doc: &mut toml_edit::DocumentMut) {
    let mut keys = Vec::new();
    collect(doc.as_table(), None, &mut keys);
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by(|&a, &b| keys[a].cmp(&keys[b]).then(a.cmp(&b)));
    let mut rank = vec![0; keys.len()];
    for (place, &index) in order.iter().enumerate() {
        rank[index] = place;
    }
    let mut next = 0;
    assign(doc.as_table_mut(), &rank, &mut next);
}

/// Each table's sort key in walk order, compared element by element: its position; for an array's
/// entry, its array's first position and its index; and under an entry, the entry's key, then 1,
/// then its own, so it sorts after the entry and before the next one.
fn collect(table: &Table, entry: Option<&[usize]>, keys: &mut Vec<Vec<usize>>) {
    let under = |own: &[usize]| match entry {
        Some(entry) => [entry, &[1], own].concat(),
        None => own.to_vec(),
    };
    for (_, item) in table.iter() {
        match item {
            Item::Table(nested) => {
                let key = under(&[nested.position().unwrap_or(usize::MAX)]);
                keys.push(key.clone());
                collect(nested, entry.map(|_| key.as_slice()), keys);
            }
            Item::ArrayOfTables(tables) => {
                let anchor = tables.iter().filter_map(Table::position).min().unwrap_or(usize::MAX);
                for (index, nested) in tables.iter().enumerate() {
                    let key = under(&[anchor, index]);
                    keys.push(key.clone());
                    collect(nested, Some(&key), keys);
                }
            }
            _ => {}
        }
    }
}

/// Walks as [`collect`] does.
fn assign(table: &mut Table, rank: &[usize], next: &mut usize) {
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(nested) => {
                nested.set_position(rank[*next]);
                *next += 1;
                assign(nested, rank, next);
            }
            Item::ArrayOfTables(tables) => {
                for nested in tables.iter_mut() {
                    nested.set_position(rank[*next]);
                    *next += 1;
                    assign(nested, rank, next);
                }
            }
            _ => {}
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
        assert!(merge_at(&mut doc, &[], &before, &after));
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
        assert!(out.find("\"b\"") < out.find("\"a\""), "the order was not the edited one:\n{out}");
    }

    /// Fails if an added entry is missing or a removed one stays.
    #[test]
    fn an_array_of_tables_gains_and_loses_entries() {
        let text = "[[things]]\nname = \"a\"\n\n[[things]]\nname = \"b\"\n";
        let out = merged(text, "[[things]]\nname = \"c\"\n\n[[things]]\nname = \"b\"\n");
        let parsed: toml::Table = toml::from_str(&out).unwrap();
        let names: Vec<&str> = parsed["things"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["c", "b"]);
    }

    /// Fails if a table under an entry is left behind when its entry moves.
    #[test]
    fn a_table_under_an_entry_moves_with_it() {
        let text = "[[things]]\nname = \"a\"\n[things.extra]\nsize = 1\n\n[[things]]\nname = \"b\"\n[things.extra]\nsize = 2\n";
        let after = "[[things]]\nname = \"b\"\n[things.extra]\nsize = 2\n\n[[things]]\nname = \"new\"\n\n[[things]]\nname = \"a\"\n[things.extra]\nsize = 1\n";
        let out = merged(text, after);
        let parsed: toml::Table = toml::from_str(&out).unwrap();
        let expected: toml::Table = toml::from_str(after).unwrap();
        assert_eq!(parsed, expected, "an entry's table went to another entry:\n{out}");
    }

    /// Fails if a second entry with the same name loses its comments.
    #[test]
    fn two_entries_with_one_name_keep_one_each() {
        let text = "[[things]]\nname = \"a\" # first\n\n[[things]]\nname = \"a\" # second\nsize = 1\n";
        let out = merged(text, "[[things]]\nname = \"a\"\n\n[[things]]\nname = \"a\"\nsize = 2\n");
        assert!(out.contains("# first") && out.contains("# second"), "a comment was lost:\n{out}");
    }
}
