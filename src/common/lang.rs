use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, RwLock};
use bevy::platform::collections::HashMap;
use bevy::prelude::{debug, error, warn};
use regex::{Captures, Regex};

/// The default pack's lang directory: the reference for the parity tests and
/// the seed before packs are scanned.
pub const LANG_DIR: &str = "assets/default/lang";

pub const FALLBACK_LANG: &str = "en-US";

/// The pack list until Grackle has a real one, lowest priority first: the default pack, every
/// other folder under `assets/` by name (made by the Library's New) but kept ones, then the user
/// pack. Read once
/// and kept, since it is asked every frame; [`rescan_packs`] reads it again.
pub fn default_packs() -> Vec<PathBuf> {
    PACKS.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

/// After a pack is made.
pub fn rescan_packs() {
    *PACKS.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = packs_on_disk();
}

static PACKS: LazyLock<RwLock<Vec<PathBuf>>> = LazyLock::new(|| RwLock::new(packs_on_disk()));

/// A browser cannot list a folder, so there it is the two packs every build has.
fn packs_on_disk() -> Vec<PathBuf> {
    let default = PathBuf::from("assets/default");
    let user = PathBuf::from(crate::common::assets::USER_PACK);
    #[cfg(target_arch = "wasm32")]
    let others: Vec<PathBuf> = Vec::new();
    #[cfg(not(target_arch = "wasm32"))]
    let mut others: Vec<PathBuf> = fs::read_dir(crate::common::assets::ASSET_ROOT)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && *path != default && *path != user && !crate::common::pack_info::is_kept_pack(path))
        .collect();
    #[cfg(not(target_arch = "wasm32"))]
    others.sort();
    let mut packs = vec![default];
    packs.extend(others);
    packs.push(user);
    packs
}

static LANG: LazyLock<RwLock<toml::Value>> = LazyLock::new(|| RwLock::new(
    load_lang(FALLBACK_LANG).unwrap_or_else(|e| {
        // `eprintln!` because this can run before the tracing subscriber is
        // installed. Not a panic: that would poison the `LazyLock` and every
        // later read would panic too.
        eprintln!("{}; every string will render as its key", e);
        toml::Value::Table(toml::Table::new())
    })
));

static TEMPLATE_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\s*([A-Za-z_]+)\s*\}").unwrap());

/// Filled templates keyed by [`template_pair_path`] (which contains a `|`),
/// plain lookups by the dotted key.
///
/// Only written while holding the `LANG` read lock, and cleared by
/// [`change_lang`] under the write lock, so a fill that began before a
/// language switch cannot store a stale result after it. A promotion writes
/// without `LANG`, but only moves an entry still present.
static CACHE: LazyLock<RwLock<Cache>> = LazyLock::new(|| RwLock::new(Cache::default()));

/// The key space is unbounded (arguments are ids, counts, error strings), so
/// the cache holds at most this many entries, half in each generation.
const CACHE_LIMIT: usize = 1024;
const GENERATION_SIZE: usize = CACHE_LIMIT / 2;

/// An approximate LRU: a full `young` replaces `old`, and a hit in `old` moves the entry back
/// into `young`.
#[derive(Default)]
struct Cache {
    young: HashMap<String, String>,
    old: HashMap<String, String>,
}

impl Cache {
    /// Without promoting.
    #[cfg(test)]
    fn get(&self, key: &str) -> Option<&String> {
        self.young.get(key).or_else(|| self.old.get(key))
    }

    fn insert(&mut self, key: String, value: String) {
        if self.young.len() >= GENERATION_SIZE && !self.young.contains_key(&key) {
            let dropped = std::mem::replace(&mut self.old, std::mem::take(&mut self.young));
            STATS.rotations.fetch_add(1, Relaxed);
            STATS.dropped.fetch_add(dropped.len() as u64, Relaxed);
        }
        self.old.remove(&key);
        self.young.insert(key, value);
    }

    fn promote(&mut self, key: &str) -> Option<String> {
        let (key, value) = self.old.remove_entry(key)?;
        STATS.promotions.fetch_add(1, Relaxed);
        self.insert(key, value.clone());
        Some(value)
    }

    fn clear(&mut self) {
        self.young.clear();
        self.old.clear();
        STATS.flushes.fetch_add(1, Relaxed);
    }

    fn len(&self) -> usize {
        self.young.len() + self.old.len()
    }
}

#[derive(Default)]
struct Counters {
    hits: AtomicU64,
    misses: AtomicU64,
    promotions: AtomicU64,
    rotations: AtomicU64,
    dropped: AtomicU64,
    flushes: AtomicU64,
}

static STATS: Counters = Counters {
    hits: AtomicU64::new(0),
    misses: AtomicU64::new(0),
    promotions: AtomicU64::new(0),
    rotations: AtomicU64::new(0),
    dropped: AtomicU64::new(0),
    flushes: AtomicU64::new(0),
};

/// Since the process started. A hit in the old generation is also a promotion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub promotions: u64,
    /// Times the young generation filled and the old one was dropped.
    pub rotations: u64,
    /// Entries dropped by rotations; a flush's are not counted.
    pub dropped: u64,
    /// Language changes, remerges and [`flush_cache`] calls.
    pub flushes: u64,
    pub entries: usize,
    pub capacity: usize,
}

pub fn cache_stats() -> CacheStats {
    CacheStats {
        hits: STATS.hits.load(Relaxed),
        misses: STATS.misses.load(Relaxed),
        promotions: STATS.promotions.load(Relaxed),
        rotations: STATS.rotations.load(Relaxed),
        dropped: STATS.dropped.load(Relaxed),
        flushes: STATS.flushes.load(Relaxed),
        entries: CACHE.read().map_or(0, |cache| cache.len()),
        capacity: CACHE_LIMIT,
    }
}

/// For a change of context that replaces most of the strings asked for.
pub fn flush_cache() {
    // `LANG` first, as everywhere: a fill holding it may be about to store.
    let _lang = LANG.read();
    if let Ok(mut cache) = CACHE.write() {
        cache.clear();
    }
    debug!("lang cache flushed: {:?}", cache_stats());
}

/// Takes and drops `CACHE`'s locks, so the caller must not hold `CACHE`.
fn cached(key: &str) -> Option<String> {
    let cache = CACHE.read().ok()?;
    if let Some(value) = cache.young.get(key) {
        STATS.hits.fetch_add(1, Relaxed);
        return Some(value.clone());
    }
    let in_old = cache.old.contains_key(key);
    drop(cache);
    // Taken under the write lock, so a clear between the locks cannot return an old string.
    let promoted = in_old.then(|| CACHE.write().ok()?.promote(key)).flatten();
    match promoted {
        Some(_) => STATS.hits.fetch_add(1, Relaxed),
        None => STATS.misses.fetch_add(1, Relaxed),
    };
    promoted
}

/// Call while holding the `LANG` read lock; see [`CACHE`].
fn store(key: String, value: String) {
    if let Ok(mut cache) = CACHE.write() {
        cache.insert(key, value);
    }
}

/// Flushes on leaving any `AppMode`, before the next mode's `OnEnter` systems cache their strings.
pub struct LangCachePlugin;

impl bevy::app::Plugin for LangCachePlugin {
    fn build(&self, app: &mut bevy::app::App) {
        use strum::IntoEnumIterator;
        for mode in crate::common::app_mode::AppMode::iter() {
            app.add_systems(bevy::state::state::OnExit(mode), flush_cache);
        }
    }
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Moves on every language change or remerge, so a caller holding strings it built can tell
/// when to build them again.
pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

/// So [`remerge`] can reload the same language over a new pack list.
static CURRENT_LANG: LazyLock<RwLock<String>> =
    LazyLock::new(|| RwLock::new(FALLBACK_LANG.to_string()));

/// `packs` is in priority order, highest first, default pack last.
///
/// Loads before taking the lock, so a language that fails to load changes
/// nothing.
pub fn change_lang(lang: &str, packs: &[PathBuf]) -> Result<(), String> {
    let loaded = load_merged(lang, packs)?;
    let mut lang_lock = LANG.write()
        .map_err(|_| "Could not change language; could not acquire lock.")?;
    *lang_lock = loaded;
    if let Ok(mut cache) = CACHE.write() {
        cache.clear();
    }
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    drop(lang_lock);
    if let Ok(mut current) = CURRENT_LANG.write() {
        *current = lang.to_string();
    }
    Ok(())
}

pub fn remerge(packs: &[PathBuf]) {
    let current = CURRENT_LANG
        .read()
        .map(|current| current.clone())
        .unwrap_or_else(|_| FALLBACK_LANG.to_string());
    if let Err(e) = change_lang(&current, packs) {
        warn!("{e}; keeping the previous strings");
    }
}

/// Returns the language actually in effect; callers should store that rather
/// than what they asked for.
pub fn change_lang_or_fallback(lang: &str, packs: &[PathBuf]) -> String {
    match change_lang(lang, packs) {
        Ok(()) => lang.to_string(),
        Err(e) => {
            warn!("{e}; falling back to `{FALLBACK_LANG}`");
            if let Err(e) = change_lang(FALLBACK_LANG, packs) {
                error!("{e}; the fallback language would not load either, so every string will render as its key");
            }
            FALLBACK_LANG.to_string()
        }
    }
}

/// Every pack's `en-US` as a base, then the chosen language on top, each
/// walking packs lowest priority first.
///
/// A file that will not parse is skipped with a warning. A language no pack
/// provides is an error, rather than English served under the wrong name.
fn load_merged(lang: &str, packs: &[PathBuf]) -> Result<toml::Value, String> {
    let mut merged = toml::Table::new();
    if lang != FALLBACK_LANG {
        merge_layer(&mut merged, FALLBACK_LANG, packs);
    }
    if merge_layer(&mut merged, lang, packs) == 0 {
        return Err(format!("No pack provides a lang file for `{}`", lang));
    }
    Ok(toml::Value::Table(merged))
}

/// One language across every pack, merged as the loader merges it, without the English base.
pub fn merged_layer(lang: &str, packs: &[PathBuf]) -> toml::Table {
    let mut merged = toml::Table::new();
    merge_layer(&mut merged, lang, packs);
    merged
}

/// The `{ name }` slots a template fills.
pub fn placeholders_in(text: &str) -> std::collections::BTreeSet<String> {
    TEMPLATE_REGEX.captures_iter(text).map(|found| found[1].to_string()).collect()
}

/// Returns how many files contributed.
fn merge_layer(merged: &mut toml::Table, lang: &str, packs: &[PathBuf]) -> usize {
    let mut contributed = 0;
    for pack in packs.iter().rev() {
        let path = pack.join("lang").join(format!("{lang}.toml"));
        #[cfg(not(target_arch = "wasm32"))]
        if !path.exists() {
            continue;
        }
        #[cfg(target_arch = "wasm32")]
        let Some(text) = browser_lang(pack, lang) else { continue };
        #[cfg(not(target_arch = "wasm32"))]
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => {
                warn!("{}: could not be read ({e}); skipping this lang file", path.display());
                continue;
            }
        };
        match toml::from_str::<toml::Table>(&text) {
            Ok(table) => {
                deep_merge(merged, table);
                contributed += 1;
            }
            Err(e) => {
                warn!("{}: is not valid toml; skipping this lang file ({e})", path.display());
            }
        }
    }
    contributed
}

/// Tables merge recursively, so a pack adding `[tools] foo` keeps the rest of
/// `[tools]`.
fn deep_merge(base: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        match value {
            toml::Value::Table(incoming) => match base.get_mut(&key) {
                Some(toml::Value::Table(existing)) => deep_merge(existing, incoming),
                _ => {
                    base.insert(key, toml::Value::Table(incoming));
                }
            },
            other => {
                base.insert(key, other);
            }
        }
    }
}

/// The default pack alone; runtime switching goes through [`load_merged`].
#[cfg(target_arch = "wasm32")]
fn browser_lang(pack: &Path, lang: &str) -> Option<String> {
    use super::assets::AssetSource;
    String::from_utf8(super::browser_assets::BrowserFiles.read(pack, &format!("lang/{lang}.toml")).ok()?).ok()
}

fn load_lang(lang: &str) -> Result<toml::Value, String> {
    let lang_path = lang_path(lang);
    #[cfg(target_arch = "wasm32")]
    let toml_str = browser_lang(Path::new("assets/default"), lang).ok_or_else(|| format!("Missing {lang_path}"))?;
    #[cfg(not(target_arch = "wasm32"))]
    let toml_str = fs::read_to_string(&lang_path)
        .map_err(|e| format!("Could not read lang file `{}`: {}", lang_path, e))?;

    toml::from_str(&toml_str)
        .map_err(|e| format!("Could not parse lang file `{}`: {}", lang_path, e))
}

fn lang_path(lang: &str) -> String {
    format!("{}/{}.toml", LANG_DIR, lang)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language {
    /// The file stem, e.g. `de-DE`. What settings store.
    pub code: String,
    /// From the file's own `language.name`.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LangFile {
    pub pack: PathBuf,
    pub path: PathBuf,
    /// The file stem, e.g. `de-DE`.
    pub code: String,
    /// The file's own `language.name`.
    pub name: Option<String>,
}

/// One pack's lang files, sorted by code.
pub fn lang_files(pack: &Path) -> Vec<LangFile> {
    let Ok(entries) = fs::read_dir(pack.join("lang")) else { return Vec::new() };
    let mut files: Vec<LangFile> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .filter_map(|path| {
            let code = path.file_stem()?.to_str()?.to_string();
            let name = fs::read_to_string(&path)
                .ok()
                .and_then(|text| toml::from_str::<toml::Value>(&text).ok())
                .and_then(|table| table.get("language")?.get("name")?.as_str().map(str::to_string));
            Some(LangFile { pack: pack.to_path_buf(), path, code, name })
        })
        .collect();
    files.sort_by(|a, b| a.code.cmp(&b.code));
    files
}

/// Sorted by code. A file with no readable `language.name` still appears,
/// under its code. When packs disagree on a name, the highest priority wins.
pub fn available_languages(packs: &[PathBuf]) -> Vec<Language> {
    let mut languages: Vec<Language> = Vec::new();

    for pack in packs.iter().rev() {
        for LangFile { code, name, .. } in lang_files(pack) {
            match languages.iter_mut().find(|language| language.code == code) {
                Some(language) => {
                    if let Some(name) = name {
                        language.name = name;
                    }
                }
                None => languages.push(Language {
                    name: name.unwrap_or_else(|| code.clone()),
                    code,
                }),
            }
        }
    }

    languages.sort_by(|a, b| a.code.cmp(&b.code));
    languages
}

/// Takes an already-borrowed table so [`fill_template`] can read and store
/// under one `LANG` read lock; `RwLock` is not reentrant.
///
/// An array of strings gives its first: a plain lookup is asked every frame,
/// and picking a different one each time would flicker. [`get_random!`] picks.
fn lookup<'a>(table: &'a toml::Value, keys: &[&str]) -> Option<&'a str> {
    lookup_nth(table, keys, 0)
}

fn value_at<'a>(table: &'a toml::Value, keys: &[&str]) -> Option<&'a toml::Value> {
    keys.iter().try_fold(table, |current, key| current.get(*key))
}

/// A string whatever `seed` is, or an array's entry at `seed` wrapped to its length.
fn lookup_nth<'a>(table: &'a toml::Value, keys: &[&str], seed: u64) -> Option<&'a str> {
    let value = value_at(table, keys)?;
    match value {
        toml::Value::String(text) => Some(text),
        toml::Value::Array(items) => items.get(wrap(value, seed) as usize)?.as_str(),
        _ => None,
    }
}

/// The entry `seed` picks: 0 for a string. Keys the cache, since the seed
/// itself is unbounded.
fn index_of(table: &toml::Value, keys: &[&str], seed: u64) -> u64 {
    value_at(table, keys).map_or(0, |value| wrap(value, seed))
}

fn wrap(value: &toml::Value, seed: u64) -> u64 {
    match value {
        toml::Value::Array(items) if !items.is_empty() => seed % items.len() as u64,
        _ => 0,
    }
}

pub fn get_maybe(keys: &[&str]) -> Option<String> {
    lookup(&LANG.read().unwrap(), keys).map(str::to_string)
}

pub fn get_infallible(keys: &[&str]) -> String {
    get_maybe(keys).unwrap_or(format!("<{}>", full_path(keys)))
}

/// Cached because the panels ask for every label on every frame.
pub fn get_parsed(keys: &str) -> String {
    // Lock ordering: see `fill_template`.
    if let Some(cached) = cached(keys) {
        return cached;
    }

    let path = keys.split('.').collect::<Vec<&str>>();
    // Held across the read and the store; see `CACHE`.
    let lang = LANG.read().unwrap();
    let product = lookup(&lang, &path)
        .map(str::to_string)
        .unwrap_or_else(|| format!("<{}>", full_path(&path)));

    store(keys.to_string(), product.clone());

    product
}

fn full_path(keys: &[&str]) -> String {
    let mut debug_string = "".into();
    for (idx, key) in keys.iter().enumerate() {
        debug_string += *key;
        if idx < keys.len() - 1 {
            debug_string += "."
        }
    }
    debug_string
}

fn pair_path(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}:{}", k, v)).collect::<Vec<_>>().join("::")
}

fn template_pair_path(keys: &[&str], pairs: &[(&str, &str)]) -> String {
    format!("{}|{}", full_path(keys), pair_path(pairs))
}

/// [`template_pair_path`] of `key` split at its dots, built in one allocation.
fn template_cache_key(key: &str, pairs: &[(&str, &str)]) -> String {
    let length = key.len() + 1 + pairs.iter().map(|(name, value)| name.len() + value.len() + 3).sum::<usize>();
    let mut out = String::with_capacity(length);
    out.push_str(key);
    out.push('|');
    for (index, (name, value)) in pairs.iter().enumerate() {
        if index > 0 {
            out.push_str("::");
        }
        out.push_str(name);
        out.push(':');
        out.push_str(value);
    }
    out
}

pub fn get_template_maybe(keys: &[&str], pairs: &[(&str, &str)]) -> Result<String, String> {
    fill_template(keys, pairs)
}

pub fn get_template(keys: &[&str], pairs: &[(&str, &str)]) -> String {
    fill_template(keys, pairs)
        .unwrap_or_else(|_| format!("<{}; {:?}>", full_path(keys), pairs))
}

pub fn get_template_parsed(key: &str, pairs: &[(&str, &str)]) -> String {
    let cache_key = template_cache_key(key, pairs);
    // Lock ordering: see `fill_template`.
    if let Some(cached) = cached(&cache_key) {
        return cached;
    }
    let keys = key.split('.').collect::<Vec<&str>>();
    fill_and_store(cache_key, &keys, pairs).unwrap_or_else(|_| format!("<{}; {:?}>", full_path(&keys), pairs))
}

/// As `get!` with arguments, but never stored: for strings whose arguments change all the time,
/// such as scores, which would fill the cache and force it to be cleared.
pub fn fill_uncached(key: &str, pairs: &[(&str, &str)]) -> String {
    let keys = key.split('.').collect::<Vec<&str>>();
    let lang = LANG.read().unwrap();
    fill_in(&lang, &keys, pairs).unwrap_or_else(|_| format!("<{}; {:?}>", full_path(&keys), pairs))
}

/// [`get_random!`]'s body.
pub fn get_random_parsed(key: &str, seed: u64, pairs: &[(&str, &str)]) -> String {
    let keys = key.split('.').collect::<Vec<&str>>();
    // `LANG` before `CACHE`, as everywhere; see `fill_template`.
    let lang = LANG.read().unwrap();
    let index = index_of(&lang, &keys, seed);
    let cache_key = template_cache_key(&format!("{key}#{index}"), pairs);
    if let Some(cached) = cached(&cache_key) {
        return cached;
    }
    let product = fill_in_nth(&lang, &keys, index, pairs)
        .unwrap_or_else(|_| format!("<{}; {:?}>", full_path(&keys), pairs));
    store(cache_key, product.clone());
    product
}

/// As [`fill_uncached`], picking from an array as [`get_random!`] does.
pub fn fill_uncached_random(key: &str, seed: u64, pairs: &[(&str, &str)]) -> String {
    let keys = key.split('.').collect::<Vec<&str>>();
    let lang = LANG.read().unwrap();
    fill_in_nth(&lang, &keys, seed, pairs).unwrap_or_else(|_| format!("<{}; {:?}>", full_path(&keys), pairs))
}

#[macro_export]
macro_rules! get {
    ($key:expr) => {
        $crate::common::lang::get_parsed(&$key)
    };
    ($key:expr, $($var:expr, $val:expr),*) => {
        $crate::common::lang::get_template_parsed(&$key, &[
            $(($var, &format!("{}", $val))),*
        ])
    };
}

/// As `get!`, but an array of strings gives its entry at `seed` modulo its
/// length. The caller draws the seed once and keeps it (per line, per widget),
/// so a UI redrawn every frame shows one entry.
#[macro_export]
macro_rules! get_random {
    ($key:expr, $seed:expr) => {
        $crate::common::lang::get_random_parsed(&$key, ($seed) as u64, &[])
    };
    ($key:expr, $seed:expr, $($var:expr, $val:expr),*) => {
        $crate::common::lang::get_random_parsed(&$key, ($seed) as u64, &[
            $(($var, &format!("{}", $val))),*
        ])
    };
}

/// As `get!`, formatting arguments with `{:?}`.
#[macro_export]
macro_rules! get_with_debug {
    ($key:expr) => {
        $crate::common::lang::get_parsed(&$key)
    };
    ($key:expr, $($var:expr, $val:expr),*) => {
        $crate::common::lang::get_template_parsed(&$key, &[
            $(($var, &format!("{:?}", $val))),*
        ])
    };
}

fn fill_template(keys: &[&str], pairs: &[(&str, &str)]) -> Result<String, String> {
    let cache_key = template_pair_path(keys, pairs);
    // Dropped before taking `LANG`: every other path takes `LANG` first, and
    // the reverse order can deadlock against `change_lang`.
    if let Some(cached) = cached(&cache_key) {
        return Ok(cached);
    }
    fill_and_store(cache_key, keys, pairs)
}

fn fill_and_store(cache_key: String, keys: &[&str], pairs: &[(&str, &str)]) -> Result<String, String> {
    // Held across the fill and the store; see `CACHE`.
    let lang = LANG.read().unwrap();
    let product = fill_in(&lang, keys, pairs)?;

    store(cache_key, product.clone());

    Ok(product)
}

fn fill_in(lang: &toml::Value, keys: &[&str], pairs: &[(&str, &str)]) -> Result<String, String> {
    fill_in_nth(lang, keys, 0, pairs)
}

fn fill_in_nth(lang: &toml::Value, keys: &[&str], seed: u64, pairs: &[(&str, &str)]) -> Result<String, String> {
    let template = lookup_nth(lang, keys, seed)
        .ok_or(format!("Failed to find value for key {:?}", keys))?;

    // A closure rather than a `&str` replacement: the regex crate expands `$name`
    // in a `&str`, which would eat a `$` in a path or error string. One pass
    // also means a replacement containing a slot is not rescanned. A slot no
    // argument names is left as found.
    let product = TEMPLATE_REGEX.replace_all(template, |found: &Captures| {
        pairs.iter()
            .find(|(key, _)| *key == &found[1])
            .map_or_else(|| found[0].to_string(), |(_, replacement)| replacement.to_string())
    }).into_owned();

    Ok(product)
}

/// The language is process-global and tests run in parallel, so tests that
/// switch it take this. Outside `tests` so other modules' tests can too.
#[cfg(test)]
static LANG_SWITCHING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Poisoning is ignored: every user sets the language it needs first, so there
/// is no invariant for it to protect.
#[cfg(test)]
pub(crate) fn switching_language() -> std::sync::MutexGuard<'static, ()> {
    let guard = LANG_SWITCHING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    change_lang(FALLBACK_LANG, &default_packs()).unwrap();
    guard
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn test_get_template() {
        let _guard = switching_language();
        let title = get_template(&["editor", "title_special"], &[("game", "Grackle")]);
        assert_eq!(title, "Grackle Grackle Level Editor");
    }

    #[test]
    fn a_brace_slot_is_what_actually_gets_filled() {
        let _guard = switching_language();
        assert_eq!(
            get_template(&["room", "messages", "ghost"], &[("me", "3"), ("other", "7")]),
            "Room 3 is fully inside 7 and will not appear!"
        );
    }

    /// Fails if a `&str` replacement lets the regex crate expand `$...` and
    /// drop the argument.
    #[test]
    fn a_dollar_sign_in_an_argument_survives() {
        let _guard = switching_language();

        for argument in ["$dollar_bill", "$1", "$$", "US$5", "${name}"] {
            assert_eq!(
                get_template(&["editor", "title_special"], &[("game", argument)]),
                format!("{argument} Grackle Level Editor")
            );
        }
    }

    #[test]
    fn an_argument_containing_a_slot_is_not_substituted_into() {
        let _guard = switching_language();
        assert_eq!(
            get_template(&["editor", "title_special"], &[("game", "{ game }")]),
            "{ game } Grackle Level Editor"
        );
    }

    /// Fails if `get!`'s cache key and the one built from split keys come apart, which would
    /// store one string under two keys.
    #[test]
    fn both_cache_keys_agree() {
        for pairs in [&[][..], &[("game", "Grackle")][..], &[("me", "3"), ("other", "7")][..]] {
            assert_eq!(template_cache_key("room.messages.ghost", pairs), template_pair_path(&["room", "messages", "ghost"], pairs));
        }
    }

    /// Fails if `get!` does not take an array's first entry, or a seed is not wrapped onto the array.
    #[test]
    fn an_array_is_picked_from_by_seed() {
        let table: toml::Value = toml::from_str("[a]\nlist = [\"one { x }\", \"two { x }\", \"three { x }\"]\nplain = \"just { x }\"").unwrap();
        assert_eq!(lookup(&table, &["a", "list"]), Some("one { x }"));
        assert_eq!(lookup_nth(&table, &["a", "list"], 4), Some("two { x }"));
        assert_eq!(lookup_nth(&table, &["a", "list"], u64::MAX), lookup_nth(&table, &["a", "list"], u64::MAX % 3));
        assert_eq!(lookup_nth(&table, &["a", "plain"], 7), Some("just { x }"));
        assert_eq!(fill_in_nth(&table, &["a", "list"], 5, &[("x", "!")]).unwrap(), "three !");
        assert_eq!(index_of(&table, &["a", "list"], 5), 2);
        assert_eq!(index_of(&table, &["a", "plain"], 5), 0);
    }

    #[test]
    fn get_random_is_get_on_a_plain_string() {
        let _guard = switching_language();
        assert_eq!(get_random!("editor.title_special", 12345, "game", "Grackle"), "Grackle Grackle Level Editor");
        let all: BTreeSet<String> = (0..64u64).map(|seed| get_random!("kill_feed.died", seed, "victim", "V", "icon", "")).collect();
        assert!(all.len() > 1, "every seed gave {all:?}");
        assert_eq!(get_random!("kill_feed.died", 0, "victim", "V", "icon", ""), get!("kill_feed.died", "victim", "V", "icon", ""));
    }

    #[test]
    fn an_uncached_fill_fills_as_get_does_and_stores_nothing() {
        let _guard = switching_language();
        let pairs = [("me", "3"), ("other", "7")];
        assert_eq!(fill_uncached("room.messages.ghost", &pairs), get_template_parsed("room.messages.ghost", &pairs));
        let key = template_cache_key("editor.title_special", &[("game", "uncached")]);
        fill_uncached("editor.title_special", &[("game", "uncached")]);
        assert_eq!(CACHE.read().unwrap().get(&key), None);
    }

    /// Fails if the cache is never written, or written but never read.
    #[test]
    fn a_filled_template_is_remembered() {
        let _guard = switching_language();
        let key = template_pair_path(&["editor", "title_special"], &[("game", "Grackle")]);

        assert_eq!(CACHE.read().unwrap().get(&key), None, "the switch left the cache dirty");
        get_template(&["editor", "title_special"], &[("game", "Grackle")]);
        assert_eq!(
            CACHE.read().unwrap().get(&key).map(String::as_str),
            Some("Grackle Grackle Level Editor")
        );

        CACHE.write().unwrap().insert(key, "from the cache".to_string());
        assert_eq!(
            get_template(&["editor", "title_special"], &[("game", "Grackle")]),
            "from the cache"
        );
    }

    #[test]
    fn switching_language_forgets_what_was_filled() {
        let _guard = switching_language();
        assert_eq!(get_parsed("viewport.free"), "Freecam");

        change_lang("de-DE", &default_packs()).unwrap();
        assert_eq!(get_parsed("viewport.free"), "Freie Kamera");
    }

    #[test]
    fn the_cache_does_not_grow_without_bound() {
        let _guard = switching_language();
        for i in 0..CACHE_LIMIT + 10 {
            get_template(&["editor", "title_special"], &[("game", &i.to_string())]);
        }
        assert!(CACHE.read().unwrap().len() <= CACHE_LIMIT,
            "cache grew to {}", CACHE.read().unwrap().len());
    }

    /// Fails if a string asked for between one-off fills is dropped by a rotation. Local, since
    /// other tests fill the shared cache in parallel.
    #[test]
    fn a_string_asked_for_often_survives_rotations() {
        let mut cache = Cache::default();
        let hot = "hot".to_string();
        cache.insert(hot.clone(), "value".into());
        let mut promotions = 0;
        for i in 0..CACHE_LIMIT * 3 {
            if i % 64 == 0 && !cache.young.contains_key(&hot) {
                assert!(cache.promote(&hot).is_some(), "the hot string was dropped before {i}");
                promotions += 1;
            }
            cache.insert(format!("once {i}"), String::new());
        }
        assert!(cache.get(&hot).is_some(), "the hot string was dropped");
        assert!(promotions >= 5, "promoted {promotions} times");
        assert!(cache.len() <= CACHE_LIMIT);
    }

    /// Counters only rise, so other tests running in parallel cannot fail this.
    #[test]
    fn a_hit_and_a_miss_are_counted() {
        let _guard = switching_language();
        let before = cache_stats();
        get_parsed("viewport.free");
        get_parsed("viewport.free");
        let after = cache_stats();
        assert!(after.misses > before.misses, "{before:?} -> {after:?}");
        assert!(after.hits > before.hits, "{before:?} -> {after:?}");
    }

    #[test]
    fn a_clear_empties_both_generations() {
        let mut cache = Cache::default();
        for i in 0..GENERATION_SIZE + 10 {
            cache.insert(i.to_string(), String::new());
        }
        assert!(!cache.old.is_empty());
        let before = cache_stats().flushes;
        cache.clear();
        assert_eq!(cache.len(), 0);
        assert!(cache_stats().flushes > before);
    }

    /// Fails if a promotion can put back an entry a flush removed, which after a language
    /// change would be a string in the old language.
    #[test]
    fn a_promotion_after_a_flush_brings_nothing_back() {
        let mut cache = Cache::default();
        cache.old.insert("k".into(), "v".into());
        cache.clear();
        assert_eq!(cache.promote("k"), None);
        assert_eq!(cache.len(), 0);
    }

    fn keys(value: &toml::Value, prefix: &str, into: &mut BTreeSet<String>) {
        let Some(table) = value.as_table() else { return };
        for (key, child) in table {
            let path = if prefix.is_empty() { key.clone() } else { format!("{}.{}", prefix, key) };
            if child.is_table() {
                keys(child, &path, into);
            } else {
                into.insert(path);
            }
        }
    }

    fn key_set(lang: &str) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        keys(&load_lang(lang).unwrap(), "", &mut set);
        set
    }

    fn leaf<'a>(value: &'a toml::Value, path: &str) -> Option<&'a toml::Value> {
        path.split('.').try_fold(value, |current, key| current.get(key))
    }

    fn placeholders(value: &toml::Value) -> BTreeSet<String> {
        let text = match value {
            toml::Value::String(text) => text.clone(),
            toml::Value::Array(items) => items.iter()
                .filter_map(|item| item.as_str()).collect::<Vec<_>>().join(" "),
            _ => String::new(),
        };
        placeholders_in(&text)
    }

    fn shipped_packs() -> Vec<PathBuf> {
        default_packs()
            .into_iter()
            .filter(|pack| pack.file_name().is_none_or(|name| name != crate::common::file_problem::ERROR_PACK))
            .collect()
    }

    /// Fails if a translation drops or renames a `{ slot }`. Only keys the
    /// translation covers are checked; see the coverage note in CLAUDE.md.
    #[test]
    fn every_language_keeps_its_placeholders() {
        let reference = load_lang(FALLBACK_LANG).unwrap();

        for language in available_languages(&shipped_packs()) {
            if language.code == FALLBACK_LANG {
                continue;
            }
            let translated = load_lang(&language.code).unwrap();

            for key in key_set(FALLBACK_LANG) {
                let (Some(from), Some(to)) = (leaf(&reference, &key), leaf(&translated, &key))
                    else { continue };
                assert_eq!(placeholders(from), placeholders(to),
                    "{} changed the placeholders of `{}`", language.code, key);
            }
        }
    }

    #[test]
    fn every_language_names_itself() {
        let languages = available_languages(&shipped_packs());
        assert!(languages.len() >= 2, "expected several languages, found {:?}", languages);

        for language in &languages {
            assert_ne!(language.name, language.code,
                "{} has no `language.name`, so the dropdown would show its code", language.code);
        }

        assert!(languages.iter().any(|l| l.code == FALLBACK_LANG));
        let mut sorted = languages.clone();
        sorted.sort_by(|a, b| a.code.cmp(&b.code));
        assert_eq!(languages, sorted);
    }

    #[test]
    fn a_missing_language_is_an_error_and_not_a_panic() {
        let _guard = switching_language();
        assert!(load_lang("zz-ZZ").is_err());

        assert!(change_lang("zz-ZZ", &default_packs()).is_err());
        assert_eq!(get_parsed("viewport.free"), "Freecam", "a failed switch cleared the language");
    }

    #[test]
    fn start_up_uses_the_configured_language() {
        let _guard = switching_language();

        assert_eq!(change_lang_or_fallback("de-DE", &default_packs()), "de-DE");
        assert_eq!(get_parsed("viewport.free"), "Freie Kamera");
    }

    #[test]
    fn start_up_falls_back_rather_than_giving_up() {
        let _guard = switching_language();
        change_lang("de-DE", &default_packs()).unwrap();

        let effective = change_lang_or_fallback("zz-ZZ", &default_packs());

        assert_eq!(effective, FALLBACK_LANG);
        assert_eq!(get_parsed("viewport.free"), "Freecam",
            "reported a fallback it had not actually loaded");
    }

    /// Fails if a key `de-DE` lacks renders as `<key>` rather than English.
    #[test]
    fn an_incomplete_translation_falls_back_key_by_key() {
        let _guard = switching_language();
        let english = key_set(FALLBACK_LANG);
        let german = key_set("de-DE");
        let uncovered: Vec<_> = english.difference(&german).collect();
        assert!(!uncovered.is_empty(), "de-DE has caught up; turn on a coverage test instead");

        change_lang("de-DE", &default_packs()).unwrap();
        for key in uncovered {
            let shown = get_parsed(key);
            assert!(!shown.starts_with('<'), "`{}` rendered as its key under de-DE", key);
        }
    }

    fn lang_fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("grackle-lang-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("lang")).unwrap();
        for (file, content) in files {
            fs::write(dir.join("lang").join(file), content).unwrap();
        }
        dir
    }

    fn with_default(pack: PathBuf) -> Vec<PathBuf> {
        vec![pack, PathBuf::from("assets/default")]
    }

    #[test]
    fn a_pack_can_name_its_own_strings() {
        let _guard = switching_language();
        let pack = lang_fixture("own-names", &[("en-US.toml", "[tools]\nfoo = \"Foo Tool\"")]);

        change_lang(FALLBACK_LANG, &with_default(pack)).unwrap();
        assert_eq!(get_parsed("tools.foo"), "Foo Tool");
        assert_eq!(get_parsed("tools.select"), "Select", "adding a pack must not lose the base strings");
    }

    #[test]
    fn a_higher_priority_pack_overrides_a_name() {
        let _guard = switching_language();
        let pack = lang_fixture("override", &[("en-US.toml", "[tools]\nselect = \"Pick\"")]);

        change_lang(FALLBACK_LANG, &with_default(pack)).unwrap();
        assert_eq!(get_parsed("tools.select"), "Pick");
        assert_eq!(get_parsed("tools.point"), "Point", "keys the pack does not name are untouched");
    }

    #[test]
    fn a_pack_without_the_chosen_language_still_shows_its_english_names() {
        let _guard = switching_language();
        let pack = lang_fixture("english-only", &[("en-US.toml", "[tools]\nfoo = \"Foo Tool\"")]);

        change_lang("de-DE", &with_default(pack)).unwrap();
        assert_eq!(get_parsed("viewport.free"), "Freie Kamera", "the chosen language still wins where it exists");
        assert_eq!(get_parsed("tools.foo"), "Foo Tool");
    }

    /// The loader skips broken files, so without this a bad shipped file
    /// surfaces as some unrelated test failing. The usual cause is a key used
    /// both as a string and as a table.
    #[test]
    fn every_shipped_lang_file_parses() {
        let mut checked = 0;
        let Ok(entries) = std::fs::read_dir(std::path::Path::new("assets")) else {
            // Not run from the repo root.
            return;
        };

        for pack in entries.flatten().filter(|pack| pack.file_name() != crate::common::file_problem::ERROR_PACK) {
            let Ok(files) = std::fs::read_dir(pack.path().join("lang")) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                    continue;
                }
                let text = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                toml::from_str::<toml::Value>(&text)
                    .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()));
                checked += 1;
            }
        }
        assert!(checked > 0, "no lang files were found to check");
    }

    #[test]
    fn a_broken_lang_file_in_one_pack_does_not_break_the_others() {
        let _guard = switching_language();
        let pack = lang_fixture("broken", &[("en-US.toml", "this is not [ toml")]);

        change_lang(FALLBACK_LANG, &with_default(pack)).unwrap();
        assert_eq!(get_parsed("tools.select"), "Select");
    }

    #[test]
    fn a_language_no_pack_provides_is_still_an_error() {
        let _guard = switching_language();
        let pack = lang_fixture("no-such-lang", &[("en-US.toml", "[tools]\nfoo = \"Foo\"")]);

        assert!(change_lang("zz-ZZ", &with_default(pack)).is_err());
        assert_eq!(get_parsed("tools.select"), "Select", "the failed switch must change nothing");
    }

    #[test]
    fn a_pack_can_add_a_whole_language() {
        let _guard = switching_language();
        let pack = lang_fixture(
            "new-lang",
            &[("eo-EO.toml", "[language]\nname = \"Esperanto\"\n\n[tools]\nselect = \"Elekti\"")],
        );
        let packs = with_default(pack);

        let languages = available_languages(&packs);
        assert!(languages.iter().any(|language| language.code == "eo-EO" && language.name == "Esperanto"));

        change_lang("eo-EO", &packs).unwrap();
        assert_eq!(get_parsed("tools.select"), "Elekti");
        assert_eq!(get_parsed("tools.point"), "Point",
            "keys the new language does not cover fall back to English");
    }
}
