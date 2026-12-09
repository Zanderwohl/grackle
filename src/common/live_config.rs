//! Lists a running server reads and writes: its operators ([`OPERATORS_FILE`]) and its bans
//! ([`BANS_FILE`]), in a folder of their own beside the server's settings. Unlike those settings,
//! these are read again whenever they are asked about (a console command, a connection) and
//! written as soon as a command changes them, so an operator can edit them while the server runs.
//!
//! A user is named by `name` for now, matched without regard to case or surrounding spaces;
//! `uuid` is kept for when accounts exist, and is not read yet.

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use serde::Deserialize;

pub const OPERATORS_FILE: &str = "server-operators.toml";
pub const BANS_FILE: &str = "server-bans.toml";

/// The level of the player at a solo game or at the window a server was hosted from: above every
/// operator, so the host may grant level 1.
pub const HOST_LEVEL: u8 = 0;
/// Operator levels run from 1, the highest, to this.
pub const LOWEST_LEVEL: u8 = 3;

const OPERATORS_TEMPLATE: &str = "\
# This server's operators. Read when a console command is typed, and written by `op` and `deop`
# as soon as they are used.
#
# Level 1 is the highest and 3 the lowest. An operator may give or take only levels below their
# own, so the first level 1 operator is written here by hand. Every operator may use every host
# command. `uuid` is not read yet.
#
# [[users]]
# name = \"Ada\"
# uuid = \"\"
# level = 1
";

const BANS_TEMPLATE: &str = "\
# This server's bans. Read when somebody connects, and written by `ban` and `unban` as soon as
# they are used. A banned user is refused before they connect.
#
# `until` is a Unix time in seconds, or \"forever\". A ban that has run out is kept and ignored.
# `by_level` is the operator level that set it (0 is the host); `unban` needs that level or a
# higher one, and a ban without it needs level 1. `uuid` is not read yet.
#
# [[users]]
# name = \"Mallory\"
# uuid = \"\"
# bans = [
#     { reason = \"Spawn camping\", until = 1798761600 },
#     { reason = \"Cheating\", until = \"forever\", by_level = 2 },
# ]
";

/// Inserted by the app binary, so a server it hosts keeps lists in the write folder; tests that
/// host insert none and write nothing.
#[derive(Resource, Default)]
pub struct KeepLiveLists;

/// Where the lists live. Present on a server (hosted or dedicated); absent in a solo game.
#[derive(Resource, Clone, Debug, PartialEq, Eq)]
pub struct LiveConfig {
    pub dir: PathBuf,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct OperatorsFile {
    pub users: Vec<Operator>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Operator {
    pub name: String,
    #[serde(default)]
    pub uuid: String,
    /// 1 to [`LOWEST_LEVEL`]; any other value is no operator at all.
    pub level: u8,
}

#[derive(Deserialize, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BansFile {
    pub users: Vec<BannedUser>,
}

#[derive(Deserialize, Debug, PartialEq)]
pub struct BannedUser {
    pub name: String,
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub bans: Vec<Ban>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Ban {
    #[serde(default)]
    pub reason: String,
    pub until: Until,
    /// The level of whoever set it ([`HOST_LEVEL`] for the host); `None` is written by hand.
    #[serde(default)]
    pub by_level: Option<u8>,
}

/// The level a ban written by hand needs to be lifted.
const HAND_WRITTEN_BAN_LEVEL: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
    Forever,
    /// Unix time, seconds.
    At(i64),
}

const FOREVER: &str = "forever";

impl<'de> Deserialize<'de> for Until {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Time(i64),
            Word(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Time(time) => Ok(Until::At(time)),
            Raw::Word(word) if word == FOREVER => Ok(Until::Forever),
            Raw::Word(word) => Err(serde::de::Error::custom(format!("until is a Unix time or \"{FOREVER}\", not {word:?}"))),
        }
    }
}

impl Ban {
    pub fn holds_at(&self, now: i64) -> bool {
        match self.until {
            Until::Forever => true,
            Until::At(until) => until > now,
        }
    }
}

pub fn same_name(a: &str, b: &str) -> bool {
    normal(a) == normal(b)
}

fn normal(name: &str) -> String {
    name.trim().to_lowercase()
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64)
}

impl OperatorsFile {
    /// The highest level any entry with this name holds.
    pub fn level_of(&self, name: &str) -> Option<u8> {
        self.users
            .iter()
            .filter(|user| same_name(&user.name, name) && (1..=LOWEST_LEVEL).contains(&user.level))
            .map(|user| user.level)
            .min()
    }
}

impl BansFile {
    pub fn ban_of(&self, name: &str, now: i64) -> Option<&Ban> {
        self.users.iter().filter(|user| same_name(&user.name, name)).flat_map(|user| &user.bans).find(|ban| ban.holds_at(now))
    }

    /// The level `unban` needs to lift every ban on `name`, in force or not: the highest of the
    /// levels that set them. `None` if they have none.
    pub fn lift_level(&self, name: &str) -> Option<u8> {
        self.users
            .iter()
            .filter(|user| same_name(&user.name, name))
            .flat_map(|user| &user.bans)
            .map(|ban| ban.by_level.unwrap_or(HAND_WRITTEN_BAN_LEVEL))
            .min()
    }

    /// The netcode name hashes ([`name_hash`]) of every user with a ban in force.
    fn banned_hashes(&self, now: i64) -> Vec<u32> {
        self.users.iter().filter(|user| user.bans.iter().any(|ban| ban.holds_at(now))).map(|user| name_hash(&user.name)).collect()
    }
}

/// A missing file is an empty list; one that will not read is an error, so it is never written over.
fn read<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> Result<T, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

impl LiveConfig {
    pub fn operators_path(&self) -> PathBuf {
        self.dir.join(OPERATORS_FILE)
    }

    pub fn bans_path(&self) -> PathBuf {
        self.dir.join(BANS_FILE)
    }

    pub fn operators(&self) -> Result<OperatorsFile, String> {
        read(&self.operators_path())
    }

    pub fn bans(&self) -> Result<BansFile, String> {
        read(&self.bans_path())
    }

    /// Writes each file that does not exist yet as its commented example, so an operator finds it.
    pub fn create_missing(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|error| format!("{}: {error}", self.dir.display()))?;
        for (path, template) in [(self.operators_path(), OPERATORS_TEMPLATE), (self.bans_path(), BANS_TEMPLATE)] {
            if !path.exists() {
                write(&path, template)?;
            }
        }
        Ok(())
    }

    /// Adds `name` at `level`, or moves them to it.
    pub fn set_operator(&self, name: &str, level: u8) -> Result<(), String> {
        edit::<OperatorsFile, _>(&self.operators_path(), OPERATORS_TEMPLATE, |users| {
            entry(users, name)["level"] = toml_edit::value(i64::from(level));
        })
    }

    /// Whether `name` was an operator.
    pub fn remove_operator(&self, name: &str) -> Result<bool, String> {
        edit::<OperatorsFile, _>(&self.operators_path(), OPERATORS_TEMPLATE, |users| take(users, name, "level"))
    }

    pub fn add_ban(&self, name: &str, ban: &Ban) -> Result<(), String> {
        edit::<BansFile, _>(&self.bans_path(), BANS_TEMPLATE, |users| {
            let user = entry(users, name);
            let mut written = toml_edit::InlineTable::new();
            written.insert("reason", ban.reason.as_str().into());
            written.insert(
                "until",
                match ban.until {
                    Until::Forever => FOREVER.into(),
                    Until::At(time) => time.into(),
                },
            );
            if let Some(level) = ban.by_level {
                written.insert("by_level", i64::from(level).into());
            }
            match user.get_mut("bans") {
                // Written by hand as `[[users.bans]]`.
                Some(toml_edit::Item::ArrayOfTables(bans)) => bans.push(written.into_table()),
                Some(toml_edit::Item::Value(toml_edit::Value::Array(bans))) => bans.push(written),
                _ => {
                    let mut bans = toml_edit::Array::new();
                    bans.push(written);
                    user["bans"] = toml_edit::value(bans);
                }
            }
        })
    }

    /// Whether `name` had any ban, in force or not. Every one of theirs is taken out.
    pub fn remove_bans(&self, name: &str) -> Result<bool, String> {
        edit::<BansFile, _>(&self.bans_path(), BANS_TEMPLATE, |users| take(users, name, "bans"))
    }
}

/// The first table naming `name`, made at the end if there is none.
fn entry<'a>(users: &'a mut toml_edit::ArrayOfTables, name: &str) -> &'a mut toml_edit::Table {
    let found = users.iter().position(|user| user.get("name").and_then(|item| item.as_str()).is_some_and(|named| same_name(named, name)));
    let index = found.unwrap_or_else(|| {
        let mut user = toml_edit::Table::new();
        user["name"] = toml_edit::value(name.trim());
        user["uuid"] = toml_edit::value("");
        users.push(user);
        users.len() - 1
    });
    users.get_mut(index).expect("an entry just found or made")
}

/// Removes `key` from every table naming `name`, and each table left with only a name and uuid.
fn take(users: &mut toml_edit::ArrayOfTables, name: &str, key: &str) -> bool {
    let mut had = false;
    let mut index = 0;
    while index < users.len() {
        let user = users.get_mut(index).expect("in range");
        let named = user.get("name").and_then(|item| item.as_str()).is_some_and(|named| same_name(named, name));
        if named && user.remove(key).is_some() {
            had = true;
            if user.iter().all(|(key, _)| key == "name" || key == "uuid") {
                users.remove(index);
                continue;
            }
        }
        index += 1;
    }
    had
}

/// Edits `users` in place, so comments and keys this does not know survive, and writes the file
/// at once. Refuses a file that does not read as `F`, rather than writing over what somebody typed.
fn edit<F, T>(path: &Path, template: &str, change: impl FnOnce(&mut toml_edit::ArrayOfTables) -> T) -> Result<T, String>
where
    F: for<'de> Deserialize<'de>,
{
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    // Several servers may share the folder; the lock spans the read as well as the write.
    let _lock = Lock::take(path)?;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => template.to_owned(),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    toml::from_str::<F>(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|error| format!("{}: {error}", path.display()))?;
    match doc.get("users") {
        None => doc["users"] = toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new()),
        // `users = [{ ... }]`, written by hand, which reads the same.
        Some(toml_edit::Item::Value(toml_edit::Value::Array(inline))) => {
            let mut tables = toml_edit::ArrayOfTables::new();
            for user in inline.iter() {
                let Some(user) = user.as_inline_table() else {
                    return Err(format!("{}: users must be a list of tables", path.display()));
                };
                tables.push(user.clone().into_table());
            }
            doc["users"] = toml_edit::Item::ArrayOfTables(tables);
        }
        Some(_) => {}
    }
    // The header comments belong to the first table, or trail the document while there is none;
    // carried across by hand so a table added or removed first keeps them on top.
    let trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
    let Some(users) = doc["users"].as_array_of_tables_mut() else {
        return Err(format!("{}: users must be a list of [[users]] tables", path.display()));
    };
    let had_tables = !users.is_empty();
    let header = match users.get_mut(0) {
        Some(first) => {
            let prefix = first.decor().prefix().and_then(|prefix| prefix.as_str()).unwrap_or_default().to_owned();
            first.decor_mut().set_prefix("");
            prefix
        }
        None => trailing,
    };
    let result = change(users);
    let first_now = users.get_mut(0).map(|first| first.decor_mut().set_prefix(header.clone())).is_some();
    match (first_now, had_tables) {
        (true, false) => doc.set_trailing(""),
        (false, true) => doc.set_trailing(header),
        _ => {}
    }
    write(path, &doc.to_string())?;
    Ok(result)
}

/// How long [`Lock::take`] waits for another server, in tries of [`LOCK_WAIT`].
const LOCK_TRIES: u32 = 50;
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(10);
/// A lock this old was left by a server that stopped while holding it.
const LOCK_STALE: std::time::Duration = std::time::Duration::from_secs(10);

/// `{file}.lock` beside a list while one server edits it, removed when dropped.
struct Lock(PathBuf);

impl Lock {
    fn take(path: &Path) -> Result<Lock, String> {
        let lock = path.with_extension("toml.lock");
        for _ in 0..LOCK_TRIES {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
                Ok(_) => return Ok(Lock(lock)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&lock)
                        .and_then(|meta| meta.modified())
                        .is_ok_and(|made| made.elapsed().is_ok_and(|age| age > LOCK_STALE));
                    match stale {
                        true => {
                            let _ = std::fs::remove_file(&lock);
                        }
                        false => std::thread::sleep(LOCK_WAIT),
                    }
                }
                Err(error) => return Err(format!("{}: {error}", lock.display())),
            }
        }
        Err(format!("{} is held by another server", lock.display()))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Through a file beside it, named for this process and write, so a crash never leaves half a
/// list and two writers never share one.
fn write(path: &Path, text: &str) -> Result<(), String> {
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let write = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut beside = path.as_os_str().to_owned();
    beside.push(format!(".{}.{write}.new", std::process::id()));
    let beside = PathBuf::from(beside);
    std::fs::write(&beside, text)
        .and_then(|()| std::fs::rename(&beside, path))
        .map_err(|error| {
            let _ = std::fs::remove_file(&beside);
            format!("{}: {error}", path.display())
        })
}

/// Warns the first time a list will not read, and not again until it has read once more.
#[derive(Default, Debug)]
pub struct WarnOnce(bool);

impl WarnOnce {
    pub fn read<T>(&mut self, result: Result<T, String>, instead: &str) -> Option<T> {
        match result {
            Ok(value) => {
                if std::mem::take(&mut self.0) {
                    info!("The list reads again");
                }
                Some(value)
            }
            Err(error) => {
                if !std::mem::replace(&mut self.0, true) {
                    warn!("{instead}: {error}");
                }
                None
            }
        }
    }
}

/// The top half of a client's netcode id, so a banned name can be refused before netcode lets it
/// connect: Lightyear's connection request hook sees only the id. Two names may share a hash,
/// one in about four billion, which would refuse an unbanned name.
pub fn name_hash(name: &str) -> u32 {
    (crate::common::stable_hash::of_text(&normal(name)) >> 32) as u32
}

/// A netcode client id for somebody named `name`: their [`name_hash`] over random bits, so two
/// clients of one name still differ.
pub fn client_id_for(name: &str) -> u64 {
    (u64::from(name_hash(name)) << 32) | u64::from(rand::random::<u32>())
}

/// Refuses a connection request whose id carries a banned name's hash. Looks at the bans file
/// on each request, so a ban written by hand holds from the next attempt, but parses it again
/// only when its modified time or size has changed: requests can come as fast as anybody sends
/// them, on the server's tick.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct BanGate {
    live: LiveConfig,
    /// In a `Mutex` because Lightyear's hook takes `&self`.
    seen: std::sync::Mutex<GateSeen>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
struct GateSeen {
    /// The file's modified time and size when `bans` was read; `None` for a missing file.
    stamp: Option<Option<(std::time::SystemTime, u64)>>,
    bans: BansFile,
    warned: WarnOnce,
}

#[cfg(not(target_arch = "wasm32"))]
impl BanGate {
    pub fn new(live: LiveConfig) -> Self {
        BanGate { live, seen: default() }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl lightyear::connection::shared::ConnectionRequestHandler for BanGate {
    fn handle_request(&self, client_id: lightyear::prelude::PeerId) -> Option<lightyear::connection::shared::DeniedReason> {
        let lightyear::prelude::PeerId::Netcode(id) = client_id else { return None };
        let mut seen = self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let stamp = std::fs::metadata(self.live.bans_path()).ok().and_then(|meta| Some((meta.modified().ok()?, meta.len())));
        if seen.stamp != Some(stamp) {
            let read = seen.warned.read(self.live.bans(), "Letting clients in without checking the bans");
            // A file that will not read is tried again on the next request.
            seen.stamp = read.is_some().then_some(stamp);
            seen.bans = read.unwrap_or_default();
        }
        let hash = (id >> 32) as u32;
        if seen.bans.banned_hashes(now()).contains(&hash) {
            info!("Refused a connection from a banned name");
            return Some(lightyear::connection::shared::DeniedReason::Banned);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(test: &str) -> LiveConfig {
        let dir = std::env::temp_dir().join(format!("grackle_live_config_{test}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        LiveConfig { dir }
    }

    /// Fails if the examples in the templates stop reading as the structs they illustrate.
    #[test]
    fn the_commented_examples_read_as_entries() {
        fn example(template: &str) -> String {
            let lines = template.lines().map(|line| line.strip_prefix("# ").unwrap_or(line)).filter(|line| !line.starts_with('#'));
            lines.skip_while(|line| !line.starts_with("[[")).collect::<Vec<_>>().join("\n")
        }
        let operators: OperatorsFile = toml::from_str(&example(OPERATORS_TEMPLATE)).unwrap();
        assert_eq!(operators.level_of("ada"), Some(1));
        let bans: BansFile = toml::from_str(&example(BANS_TEMPLATE)).unwrap();
        assert_eq!(bans.users[0].bans[1].until, Until::Forever);
        assert_eq!(bans.lift_level("mallory"), Some(1), "a hand-written ban needs level 1");
        assert_eq!(bans.ban_of("MALLORY", 0).map(|ban| ban.reason.as_str()), Some("Spawn camping"));
        assert_eq!(bans.ban_of("mallory", 1_798_761_600).map(|ban| ban.reason.as_str()), Some("Cheating"));
    }

    #[test]
    fn op_and_deop_edit_the_file_in_place() {
        let live = live("ops");
        live.create_missing().unwrap();
        live.set_operator("Ada", 2).unwrap();
        live.set_operator(" ada ", 1).unwrap();
        live.set_operator("Grace", 3).unwrap();
        let operators = live.operators().unwrap();
        assert_eq!(operators.users.len(), 2, "{operators:?}");
        assert_eq!((operators.level_of("ADA"), operators.level_of("grace")), (Some(1), Some(3)));
        assert!(live.remove_operator("grace").unwrap());
        assert!(!live.remove_operator("grace").unwrap());
        let text = std::fs::read_to_string(live.operators_path()).unwrap();
        assert!(text.starts_with("# This server's operators."), "the comments were lost:\n{text}");
        assert!(!text.contains("Grace"), "{text}");
        assert!(live.remove_operator("Ada").unwrap());
        let text = std::fs::read_to_string(live.operators_path()).unwrap();
        assert!(text.starts_with("# This server's operators.") && !text.contains("level = 1\n[["), "the comments were lost:\n{text}");
        assert_eq!(live.operators().unwrap(), OperatorsFile::default());
        live.set_operator("Ada", 2).unwrap();
        let text = std::fs::read_to_string(live.operators_path()).unwrap();
        assert!(text.starts_with("# This server's operators."), "the comments were lost:\n{text}");
        let _ = std::fs::remove_dir_all(&live.dir);
    }

    #[test]
    fn a_ban_holds_until_it_runs_out_or_is_lifted() {
        let live = live("bans");
        live.add_ban("Mallory", &Ban { reason: "rude".into(), until: Until::At(100), by_level: Some(3) }).unwrap();
        live.add_ban("mallory", &Ban { reason: "worse".into(), until: Until::Forever, by_level: Some(2) }).unwrap();
        assert_eq!(live.bans().unwrap().lift_level("MALLORY"), Some(2));
        let bans = live.bans().unwrap();
        assert_eq!(bans.users.len(), 1);
        assert_eq!(bans.ban_of("Mallory", 50).unwrap().reason, "rude");
        assert_eq!(bans.ban_of("Mallory", 150).unwrap().reason, "worse");
        assert!(bans.banned_hashes(150).contains(&name_hash(" MALLORY")));
        assert!(live.remove_bans("MALLORY").unwrap());
        assert_eq!(live.bans().unwrap(), BansFile::default());
        let _ = std::fs::remove_dir_all(&live.dir);
    }

    #[test]
    fn a_file_that_will_not_read_is_never_written_over() {
        let live = live("broken");
        std::fs::create_dir_all(&live.dir).unwrap();
        std::fs::write(live.operators_path(), "users = \"nope\"").unwrap();
        assert!(live.set_operator("Ada", 1).is_err());
        assert_eq!(std::fs::read_to_string(live.operators_path()).unwrap(), "users = \"nope\"");
        let _ = std::fs::remove_dir_all(&live.dir);
    }

    /// Fails if a list written by hand as an inline array cannot be edited.
    #[test]
    fn an_inline_list_is_edited_as_tables() {
        let live = live("inline");
        std::fs::create_dir_all(&live.dir).unwrap();
        std::fs::write(live.operators_path(), "users = [{ name = \"Ada\", level = 1 }]\n").unwrap();
        live.set_operator("Bob", 2).unwrap();
        let operators = live.operators().unwrap();
        assert_eq!((operators.level_of("ada"), operators.level_of("bob")), (Some(1), Some(2)));
        let _ = std::fs::remove_dir_all(&live.dir);
    }

    /// Fails if an edit leaves its lock or a temporary file behind, or waits forever on a lock a
    /// stopped server left.
    #[test]
    fn an_edit_cleans_up_and_steps_past_a_stale_lock() {
        let live = live("lock");
        std::fs::create_dir_all(&live.dir).unwrap();
        let lock = live.bans_path().with_extension("toml.lock");
        std::fs::write(&lock, "").unwrap();
        let old = std::time::SystemTime::now() - LOCK_STALE * 2;
        std::fs::File::options().write(true).open(&lock).unwrap().set_modified(old).unwrap();
        live.add_ban("Mallory", &Ban { reason: String::new(), until: Until::Forever, by_level: None }).unwrap();
        let left: Vec<_> = std::fs::read_dir(&live.dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from(BANS_FILE)]);
        let _ = std::fs::remove_dir_all(&live.dir);
    }

    /// Fails if the gate lets a banned name's id in, refuses anybody else's, or misses a ban
    /// written after it first read the file.
    #[test]
    fn the_gate_refuses_a_banned_names_id() {
        use lightyear::connection::shared::ConnectionRequestHandler;
        use lightyear::prelude::PeerId;
        let live = live("gate");
        let gate = BanGate::new(live.clone());
        assert!(gate.handle_request(PeerId::Netcode(client_id_for("Mallory"))).is_none());
        live.add_ban("mallory", &Ban { reason: String::new(), until: Until::Forever, by_level: None }).unwrap();
        assert!(gate.handle_request(PeerId::Netcode(client_id_for(" MALLORY"))).is_some());
        assert!(gate.handle_request(PeerId::Netcode(client_id_for("Ada"))).is_none());
        let _ = std::fs::remove_dir_all(&live.dir);
    }

    #[test]
    fn a_client_id_carries_its_names_hash() {
        let id = client_id_for("Ada");
        assert_eq!((id >> 32) as u32, name_hash(" ada"));
        assert_ne!(client_id_for("Ada"), id, "two clients of one name share an id");
        assert_ne!(name_hash("Ada"), name_hash("Grace"));
    }
}
