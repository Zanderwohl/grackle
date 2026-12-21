//! The shipped pack and the current tab's downloaded game objects.
use super::assets::{AssetError, AssetSource};
use super::resource::{
    ContentHash,
    store::{ObjectStore, StoreError, object_name},
};
use bevy::asset::io::memory::Dir;
use std::path::Path;
use std::sync::LazyLock;

const DEFAULT: &[(&str, u64, Option<&[u8]>)] =
    include!(concat!(env!("OUT_DIR"), "/browser_pack.rs"));
const MEDIA: &[(&str, [u8; 32])] = include!(concat!(env!("OUT_DIR"), "/browser_media.rs"));

pub fn media_path(path: &str) -> Option<String> {
    let i = MEDIA.binary_search_by_key(&path, |e| e.0).ok()?;
    let ext = Path::new(path).extension()?.to_str()?;
    Some(format!("media/{}.{ext}", ContentHash(MEDIA[i].1)))
}

pub fn shipped_media(entry: &super::resource::ManifestEntry) -> bool {
    let path = entry.key.path.as_str();
    MEDIA
        .binary_search_by_key(&path, |e| e.0)
        .is_ok_and(|i| MEDIA[i].1 == entry.key.hash.0)
}

pub fn files_under(pack: &Path, folder: &str) -> Vec<String> {
    if pack != Path::new("assets/default") {
        return Vec::new();
    }
    let prefix = format!("{folder}/");
    DEFAULT
        .iter()
        .filter_map(|(path, _, _)| {
            path.strip_prefix(&prefix)
                .filter(|rest| rest.split('/').count() <= 3)
                .map(|_| (*path).to_owned())
        })
        .collect()
}

pub struct BrowserFiles;

impl BrowserFiles {
    fn entry(
        pack: &Path,
        relative: &str,
    ) -> Option<&'static (&'static str, u64, Option<&'static [u8]>)> {
        if pack != Path::new("assets/default") {
            return None;
        }
        DEFAULT
            .binary_search_by_key(&relative, |e| e.0)
            .ok()
            .map(|i| &DEFAULT[i])
    }
}

impl AssetSource for BrowserFiles {
    fn read(&self, pack: &Path, relative: &str) -> Result<Vec<u8>, AssetError> {
        Self::entry(pack, relative)
            .and_then(|e| e.2)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| AssetError::NotFound(pack.join(relative).display().to_string()))
    }
    fn size(&self, pack: &Path, relative: &str) -> Option<u64> {
        Self::entry(pack, relative).map(|e| e.1)
    }
    fn list(&self, pack: &Path, folder: &str) -> Vec<String> {
        if pack != Path::new("assets/default") {
            return Vec::new();
        }
        DEFAULT
            .iter()
            .filter_map(|(key, _, _)| {
                let path = Path::new(key);
                (path.parent()? == Path::new(folder))
                    .then(|| path.file_name().unwrap().to_string_lossy().into_owned())
            })
            .collect()
    }
}

pub static OBJECTS: LazyLock<Dir> = LazyLock::new(Dir::default);
// Track the keys separately because Bevy's reader owns the directory.
static STORED: LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(Default::default);

pub fn retain_objects<'a>(manifests: impl IntoIterator<Item = &'a super::resource::Manifest>) {
    let needed: std::collections::HashSet<_> = manifests.into_iter()
        .flat_map(|manifest| &manifest.entries)
        .map(|entry| object_name(entry.key.hash, entry.key.path.extension().unwrap_or_default()))
        .collect();
    STORED.lock().unwrap().retain(|name| {
        if needed.contains(name) { return true; }
        OBJECTS.remove_asset(Path::new(name));
        false
    });
}

pub struct BrowserObjects;

impl ObjectStore for BrowserObjects {
    fn put(&self, hash: ContentHash, ext: &str, bytes: &[u8]) -> Result<(), StoreError> {
        let got = ContentHash::of(bytes);
        if got != hash {
            return Err(StoreError::Mismatch {
                expected: hash,
                got,
            });
        }
        let name = object_name(hash, ext);
        let mut stored = STORED.lock().unwrap();
        OBJECTS.insert_asset(Path::new(&name), bytes.to_vec());
        stored.insert(name);
        Ok(())
    }
    fn get(&self, hash: ContentHash, ext: &str) -> Result<Vec<u8>, StoreError> {
        OBJECTS
            .get_asset(Path::new(&object_name(hash, ext)))
            .map(|data| data.value().to_vec())
            .ok_or(StoreError::Missing(hash))
    }
    fn has(&self, hash: ContentHash, ext: &str) -> bool {
        OBJECTS
            .get_asset(Path::new(&object_name(hash, ext)))
            .is_some()
    }
}
