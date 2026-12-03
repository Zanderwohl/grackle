//! Which pickers offer a material: a room slot's (maps), a prop material's texture (props), or
//! both. A `.tgraph` says so in its metadata's `tags`, as `"maps"` and `"props"`; a file with
//! neither is for maps, which is what every material was before props could take one. Other tags
//! are kept and ignored.
//!
//! A higher pack's file replaces a lower one's of the same name, tags and all. Only the pickers
//! read them: a map or a prop that already names a material draws it whatever it is tagged.
//! Authoring side only, read from disk, as the pickers' listings are.

use std::collections::HashMap;
use std::path::Path;

use bevy::tasks::{IoTaskPool, Task};

use crate::common::assets::default_packs;

use super::{FILE_EXTENSION, MATERIALS_DIR};

pub const MAPS: &str = "maps";
pub const PROPS: &str = "props";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Uses {
    pub maps: bool,
    pub props: bool,
}

impl Default for Uses {
    fn default() -> Self {
        Uses { maps: true, props: false }
    }
}

impl Uses {
    pub fn of(tags: &[String]) -> Uses {
        let uses = Uses { maps: tags.iter().any(|t| t == MAPS), props: tags.iter().any(|t| t == PROPS) };
        if uses.maps || uses.props { uses } else { Uses::default() }
    }

    /// Sets this in `tags`, keeping every other tag where it was.
    pub fn write_into(self, tags: &mut Vec<String>) {
        for (on, word) in [(self.maps, MAPS), (self.props, PROPS)] {
            let has = tags.iter().any(|t| t == word);
            if on && !has {
                tags.push(word.to_owned());
            } else if !on {
                tags.retain(|t| t != word);
            }
        }
    }
}

/// The names of every pack's materials offered where `wanted` says, sorted, listed on the IO pool
/// since it reads every file.
pub fn list_offered(wanted: fn(Uses) -> bool) -> Task<Vec<String>> {
    IoTaskPool::get().spawn(async move {
        let uses = every_use();
        let mut names: Vec<String> = uses.into_iter().filter(|(_, uses)| wanted(*uses)).map(|(name, _)| name).collect();
        names.sort();
        names
    })
}

/// Every pack's materials by name, lowest pack first so a higher one's file replaces it.
pub fn every_use() -> HashMap<String, Uses> {
    let mut uses = HashMap::new();
    for pack in default_packs() {
        uses.extend(read(&pack.join(MATERIALS_DIR)));
    }
    uses
}

pub fn uses_of(every: &HashMap<String, Uses>, name: &str) -> Uses {
    every.get(name).copied().unwrap_or_default()
}

/// One folder's materials. A file that will not read is warned about and left out.
pub fn read(folder: &Path) -> HashMap<String, Uses> {
    let Ok(entries) = std::fs::read_dir(folder) else { return HashMap::new() };
    let mut uses = HashMap::new();
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.extension().and_then(|e| e.to_str()) != Some(FILE_EXTENSION) {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else { continue };
        match read_tags(&path) {
            Ok(tags) => {
                uses.insert(name.to_owned(), Uses::of(&tags));
            }
            Err(e) => bevy::log::warn!("Reading which pickers offer {}: {e}", path.display()),
        }
    }
    uses
}

/// Only the metadata: serde skips the graph rather than building it.
fn read_tags(path: &Path) -> Result<Vec<String>, String> {
    #[derive(serde::Deserialize)]
    #[serde(rename = "TextureGraphFile")]
    struct Head {
        metadata: texture_graph_core::FileMetadata,
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str::<Head>(&text)
        .map(|head| head.metadata.tags)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn an_untagged_material_is_for_maps() {
        assert_eq!(Uses::of(&[]), Uses { maps: true, props: false });
        assert_eq!(Uses::of(&tags(&["brick"])), Uses { maps: true, props: false });
        assert_eq!(uses_of(&HashMap::new(), "anything"), Uses { maps: true, props: false });
    }

    #[test]
    fn writing_keeps_other_tags() {
        let mut written = tags(&["brick", "maps"]);
        Uses { maps: false, props: true }.write_into(&mut written);
        assert_eq!(written, tags(&["brick", "props"]));
        Uses { maps: true, props: true }.write_into(&mut written);
        assert_eq!(Uses::of(&written), Uses { maps: true, props: true });
        assert_eq!(written.iter().filter(|t| *t == PROPS).count(), 1);
    }

    #[test]
    fn tags_are_read_without_the_graph() {
        let path = Path::new("assets/default").join(MATERIALS_DIR).join(format!("red_brick.{FILE_EXTENSION}"));
        assert_eq!(read_tags(&path).unwrap(), tags(&[MAPS, PROPS]));
        let path = Path::new("assets/default").join(MATERIALS_DIR).join(format!("orange.{FILE_EXTENSION}"));
        assert!(read_tags(&path).unwrap().is_empty());
    }

    #[test]
    fn some_shipped_materials_are_for_props() {
        let uses = read(&Path::new("assets/default").join(MATERIALS_DIR));
        assert!(uses.values().any(|u| u.props), "no shipped material is offered for props");
        assert!(uses.values().all(|u| u.maps || u.props));
    }
}
