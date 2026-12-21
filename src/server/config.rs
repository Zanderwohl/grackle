//! A dedicated server's settings: [`CONFIG_FILE`] in the working directory, each key overridden
//! by its environment variable, and that by its command-line flag. One table ([`KEYS`]) names
//! every key, so a key cannot have a flag and no variable.

use std::path::{Path, PathBuf};

use clap::{Arg, Command};
use serde::Deserialize;

use crate::common::round_settings::ServerConfig;
use crate::common::settings::LogLevel;
use crate::constants::{BLUEPRINTS_DIR, DEFAULT_PORT};

/// Read from the working directory, so a dedicated server never shares the Server tab's file.
pub const CONFIG_FILE: &str = "server-config.toml";

/// `GRACKLE_SLOTS` is `slots`; `GRACKLE_MAPS_ALLOW` is `maps.allow`.
pub const ENV_PREFIX: &str = "GRACKLE_";

const BLUEPRINT_EXTENSION: &str = "gmb";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Int,
    Float,
    Bool,
    Text,
    /// Comma-separated in a flag or a variable.
    List,
}

pub struct Key {
    /// The key in the file, dotted for one inside a table.
    pub path: &'static str,
    pub kind: Kind,
    pub help: &'static str,
}

impl Key {
    pub fn flag(&self) -> String {
        self.path.replace(['.', '_'], "-")
    }

    pub fn env(&self) -> String {
        format!("{ENV_PREFIX}{}", self.path.replace('.', "_").to_uppercase())
    }

    fn parse(&self, text: &str) -> Result<toml::Value, String> {
        let text = text.trim();
        let bad = |wanted: &str| format!("{} wants {wanted}, not {text:?}", self.path);
        Ok(match self.kind {
            Kind::Int => toml::Value::Integer(text.parse().map_err(|_| bad("a whole number"))?),
            Kind::Float => toml::Value::Float(text.parse().map_err(|_| bad("a number"))?),
            Kind::Bool => toml::Value::Boolean(match text {
                "true" | "1" | "yes" | "on" => true,
                "false" | "0" | "no" | "off" => false,
                _ => return Err(bad("true or false")),
            }),
            Kind::Text => toml::Value::String(text.to_owned()),
            Kind::List => toml::Value::Array(
                text.split(',').map(str::trim).filter(|entry| !entry.is_empty()).map(|entry| toml::Value::String(entry.to_owned())).collect(),
            ),
        })
    }
}

const fn key(path: &'static str, kind: Kind, help: &'static str) -> Key {
    Key { path, kind, help }
}

/// [`ServerConfig`]'s keys are documented in `assets/default/servers/bot_arena.toml`.
pub const KEYS: &[Key] = &[
    key("port", Kind::Int, "UDP port to listen on."),
    key("map", Kind::Text, "The first map: a blueprint's name in any pack, or a path to one. Without it, the first map of the rotation."),
    key("write_dir", Kind::Text, "Folder for cache/, logs/ and downloads/. Without it, the working directory."),
    key("auth", Kind::Text, "The auth service whose join tickets the server accepts, by its URL, or inactive to believe players' names. Without it, the packs' auth.toml."),
    key("live_dir", Kind::Text, "Folder for server-operators.toml and server-bans.toml, which the server writes to while it runs. Without it, write_dir."),
    key("rounds", Kind::Int, "Quit once this many rounds have ended."),
    key("class", Kind::Text, "Everybody plays as this class, by its key."),
    key("log_level", Kind::Text, "error, warn, info, debug or trace."),
    key("log_days", Kind::Int, "Days a log file is kept."),
    key("record_rounds", Kind::Bool, "Write each round's events to cache/rounds/."),
    key("round_days", Kind::Int, "Days a round file is kept."),
    key("slots", Kind::Int, "Players in a round, bots included."),
    key("bots_enabled", Kind::Bool, "Whether any bot is seated."),
    key("bot_fill", Kind::Bool, "Keep the slots nobody has taken filled with bots."),
    key("bot_skill", Kind::Text, "easy, normal, hard or varied."),
    key("bots", Kind::Int, "Bots seated at startup, which stay across rounds."),
    key("time_limit", Kind::Float, "Seconds before a round ends; 0 is no limit."),
    key("frag_limit", Kind::Int, "Frags that end a round; 0 is no limit."),
    key("bot_only_matches", Kind::Bool, "Run matches with no person playing."),
    key("pre_game_length", Kind::Float, "Seconds of countdown before each match."),
    key("post_game_length", Kind::Float, "The most seconds of humiliation after each match."),
    key("between_rounds_length", Kind::Float, "Seconds of the scoreboard after the post-game."),
    key("respawn_time", Kind::Float, "Seconds a player waits after dying."),
    key("name", Kind::Text, "The server's name in the server browser."),
    key("motd", Kind::Text, "The message of the day."),
    key("listed", Kind::Bool, "Publish the game in the directory."),
    key("relayed", Kind::Bool, "Accept joins through the directory relay."),
    key("discoverable", Kind::Bool, "Answer LAN discovery."),
    key("maps.allow", Kind::List, "Maps the rotation may play, in order, each a name or pack:name."),
    key("maps.deny", Kind::List, "Maps the rotation never plays, each a name or pack:name."),
    key("maps.rotation_mode", Kind::Text, "allowed: play maps.allow in order. not_denied: play every map in every pack that maps.deny does not list."),
];

/// The top-level keys that are the dedicated server's own; every other key is [`ServerConfig`]'s.
const OWN: [&str; 12] = ["port", "map", "write_dir", "auth", "live_dir", "rounds", "class", "log_level", "log_days", "record_rounds", "round_days", "maps"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationMode {
    /// `maps.allow`, in its order, less `maps.deny`.
    #[default]
    Allowed,
    /// Every blueprint in every pack, by name, less `maps.deny`.
    NotDenied,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Maps {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub rotation_mode: RotationMode,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Own {
    port: u16,
    map: Option<String>,
    write_dir: Option<PathBuf>,
    auth: Option<String>,
    live_dir: Option<PathBuf>,
    rounds: Option<u32>,
    class: Option<String>,
    log_level: LogLevel,
    log_days: u32,
    record_rounds: bool,
    round_days: u32,
    maps: Maps,
}

impl Default for Own {
    fn default() -> Self {
        Own {
            port: DEFAULT_PORT,
            map: None,
            write_dir: None,
            auth: None,
            live_dir: None,
            rounds: None,
            class: None,
            log_level: LogLevel::default(),
            log_days: crate::common::settings::DEFAULT_LOG_DAYS,
            record_rounds: true,
            round_days: DEFAULT_ROUND_DAYS,
            maps: Maps::default(),
        }
    }
}

pub const DEFAULT_ROUND_DAYS: u32 = 7;

#[derive(Debug, PartialEq)]
pub struct DedicatedConfig {
    pub port: u16,
    pub map: Option<String>,
    pub write_dir: Option<PathBuf>,
    /// `None` leaves it to the packs' `auth.toml`.
    pub auth: Option<auth_token::AuthConfig>,
    pub live_dir: Option<PathBuf>,
    pub rounds: Option<u32>,
    pub class: Option<String>,
    pub log_level: LogLevel,
    pub log_days: u32,
    pub record_rounds: bool,
    pub round_days: u32,
    pub maps: Maps,
    pub server: ServerConfig,
}

impl DedicatedConfig {
    /// Refuses rather than defaults, as [`ServerConfig::parse`] does: nobody watches an unattended
    /// server to notice settings it was not asked for.
    pub fn from_table(mut table: toml::Table) -> Result<Self, String> {
        let mut own = toml::Table::new();
        for key in OWN {
            if let Some(value) = table.remove(key) {
                own.insert(key.to_owned(), value);
            }
        }
        let own: Own = own.try_into().map_err(|error: toml::de::Error| error.to_string())?;
        if own.port == 0 {
            return Err("port must be 1 to 65535".to_owned());
        }
        if own.rounds == Some(0) {
            return Err("rounds must be 1 or more".to_owned());
        }
        for name in own.maps.allow.iter().chain(&own.maps.deny) {
            if MapId::parse(name).is_none() {
                return Err(format!("maps: {name:?} is not a map's name; a map is named by its file's name without .{BLUEPRINT_EXTENSION}, or as pack:name"));
            }
        }
        let auth = match own.auth.as_deref().map(str::trim).filter(|auth| !auth.is_empty()) {
            Some(text) => Some(auth_token::AuthConfig::from_arg(text).map_err(|error| format!("auth: {error}"))?),
            None => None,
        };
        let rest = toml::to_string(&table).map_err(|error| error.to_string())?;
        let server = ServerConfig::parse(&rest)?;
        Ok(DedicatedConfig {
            port: own.port,
            map: own.map.filter(|map| !map.trim().is_empty()),
            write_dir: own.write_dir.filter(|dir| !dir.as_os_str().is_empty()),
            auth,
            live_dir: own.live_dir.filter(|dir| !dir.as_os_str().is_empty()),
            rounds: own.rounds,
            class: own.class.filter(|class| !class.trim().is_empty()),
            log_level: own.log_level,
            log_days: own.log_days,
            record_rounds: own.record_rounds,
            round_days: own.round_days,
            maps: own.maps,
            server,
        })
    }
}

fn set(table: &mut toml::Table, path: &str, value: toml::Value) -> Result<(), String> {
    match path.split_once('.') {
        None => {
            table.insert(path.to_owned(), value);
        }
        Some((head, rest)) => {
            let inner = table.entry(head.to_owned()).or_insert_with(|| toml::Value::Table(toml::Table::new()));
            let toml::Value::Table(inner) = inner else { return Err(format!("{head} must be a table")) };
            set(inner, rest, value)?;
        }
    }
    Ok(())
}

/// A blank variable is unset: Docker Compose passes a variable it has no value for as blank.
pub fn layered(
    mut file: toml::Table,
    env: impl Fn(&str) -> Option<String>,
    flag: impl Fn(&Key) -> Option<String>,
) -> Result<toml::Table, String> {
    for key in KEYS {
        let from_env = env(&key.env()).filter(|value| !value.trim().is_empty());
        let (text, source) = match (flag(key), from_env) {
            (Some(text), _) => (text, format!("--{}", key.flag())),
            (None, Some(text)) => (text, key.env()),
            (None, None) => continue,
        };
        let value = key.parse(&text).map_err(|error| format!("{source}: {error}"))?;
        set(&mut file, key.path, value)?;
    }
    Ok(file)
}

fn command() -> Command {
    let mut command = Command::new("grackle_server")
        .about("A Grackle server with no window. Each setting is read from server-config.toml in the working directory, then its GRACKLE_ environment variable, then its flag.")
        .arg(
            Arg::new("config")
                .long("config")
                .value_name("PATH")
                .value_parser(clap::value_parser!(PathBuf))
                .help(format!("Read this file rather than {CONFIG_FILE}. Without it, {ENV_PREFIX}CONFIG.")),
        );
    for key in KEYS {
        let value = match key.kind {
            Kind::Int | Kind::Float => "N",
            Kind::Bool => "true|false",
            Kind::Text => "TEXT",
            Kind::List => "A,B",
        };
        command = command.arg(Arg::new(key.path).long(key.flag()).value_name(value).help(format!("{} [{}]", key.help, key.env())));
    }
    command
}

/// A config file named by flag or variable must exist; [`CONFIG_FILE`] may be absent, which is
/// every key at its default.
pub fn read<I, T>(args: I, env: impl Fn(&str) -> Option<String>) -> Result<DedicatedConfig, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let matches = command().try_get_matches_from(args).map_err(|error| match error.kind() {
        clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => error.exit(),
        _ => error.to_string(),
    })?;
    let named = matches
        .get_one::<PathBuf>("config")
        .cloned()
        .or_else(|| env(&format!("{ENV_PREFIX}CONFIG")).filter(|value| !value.trim().is_empty()).map(PathBuf::from));
    let path = named.clone().unwrap_or_else(|| PathBuf::from(CONFIG_FILE));
    let file = match std::fs::read_to_string(&path) {
        Ok(text) => text.parse::<toml::Table>().map_err(|error| format!("{}: {error}", path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && named.is_none() => toml::Table::new(),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let table = layered(file, env, |key| matches.get_one::<String>(key.path).cloned())?;
    // Not blamed on the file: the value may have come from a flag or a variable.
    DedicatedConfig::from_table(table)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RotationMap {
    /// The pack's folder name.
    pub pack: String,
    /// The file's stem.
    pub name: String,
    pub path: PathBuf,
}

/// A map as typed in `maps.allow`, `maps.deny` or the console: `pack:name`, or `name` for the
/// highest pack that has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapId {
    pub pack: Option<String>,
    pub name: String,
}

impl MapId {
    pub fn parse(text: &str) -> Option<MapId> {
        let text = text.trim();
        let (pack, name) = match text.split_once(':') {
            Some((pack, name)) => (Some(pack), name),
            None => (None, text),
        };
        let pack_name = |pack: &str| !pack.is_empty() && !pack.starts_with('.') && pack.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
        let fits = crate::common::round_settings::is_profile_name(name) && pack.is_none_or(pack_name);
        fits.then(|| MapId { pack: pack.map(str::to_owned), name: name.to_owned() })
    }

    /// Whether this names `map`: by name alone, or by pack and name.
    pub fn names(&self, map: &RotationMap) -> bool {
        self.name == map.name && self.pack.as_ref().is_none_or(|pack| *pack == map.pack)
    }

    /// Without a pack, the highest pack's map of that name.
    pub fn find<'a>(&self, available: &'a [RotationMap]) -> Option<&'a RotationMap> {
        available.iter().rev().find(|map| self.names(map))
    }
}

impl std::fmt::Display for MapId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.pack {
            Some(pack) => write!(f, "{pack}:{}", self.name),
            None => f.write_str(&self.name),
        }
    }
}

/// Every blueprint in every pack, lowest pack first, so a later one of a name outranks an earlier.
pub fn maps_in(packs: &[PathBuf]) -> Vec<RotationMap> {
    let mut maps = Vec::new();
    for pack in packs {
        let Some(pack_name) = pack.file_name().and_then(|name| name.to_str()) else { continue };
        let Ok(entries) = std::fs::read_dir(pack.join(BLUEPRINTS_DIR)) else { continue };
        let mut found: Vec<RotationMap> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == BLUEPRINT_EXTENSION))
            .filter_map(|path| {
                let name = path.file_stem()?.to_str()?.to_owned();
                Some(RotationMap { pack: pack_name.to_owned(), name, path })
            })
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        maps.extend(found);
    }
    maps
}

/// The maps to play, in order, and why any named map was left out. A denied map is never
/// played, whichever list also names it.
pub fn rotation(maps: &Maps, available: &[RotationMap]) -> (Vec<RotationMap>, Vec<String>) {
    let mut problems = Vec::new();
    let deny: Vec<MapId> = maps.deny.iter().filter_map(|entry| MapId::parse(entry)).collect();
    let denied = |map: &RotationMap| deny.iter().any(|entry| entry.names(map));
    let mut order: Vec<RotationMap> = Vec::new();
    match maps.rotation_mode {
        RotationMode::Allowed => {
            for entry in &maps.allow {
                let Some(id) = MapId::parse(entry) else {
                    problems.push(format!("maps.allow: {entry:?} is not a map's name; left out of the rotation"));
                    continue;
                };
                // The highest pack's copy that is not denied, as in `NotDenied`.
                match available.iter().rev().find(|map| id.names(map) && !denied(map)) {
                    Some(map) if order.iter().any(|played| played.path == map.path) => {}
                    Some(map) => order.push(map.clone()),
                    None if id.find(available).is_some() => {}
                    None => problems.push(format!("maps.allow: no pack has {BLUEPRINTS_DIR}/{}.{BLUEPRINT_EXTENSION}; left out of the rotation", id)),
                }
            }
        }
        RotationMode::NotDenied => {
            // Of each name, the highest pack's map that is not denied.
            let mut names: Vec<&str> = available.iter().map(|map| map.name.as_str()).collect();
            names.sort();
            names.dedup();
            for name in names {
                order.extend(available.iter().rev().find(|map| map.name == name && !denied(map)).cloned());
            }
        }
    }
    (order, problems)
}

/// The map to open first: `asked` as a map's name, else as a path, else the rotation's first.
pub fn first_map(asked: Option<&str>, order: &[RotationMap], available: &[RotationMap]) -> Result<PathBuf, String> {
    match asked {
        Some(asked) => match MapId::parse(asked).and_then(|id| id.find(available).cloned()) {
            Some(map) => Ok(map.path),
            None if Path::new(asked).is_file() => Ok(PathBuf::from(asked)),
            None => Err(format!("map: {asked:?} is neither a map in a pack nor a file")),
        },
        None => order.first().map(|map| map.path.clone()).ok_or_else(|| {
            "no map to play: set map, or list maps in maps.allow, or set maps.rotation_mode to \"not_denied\"".to_owned()
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> toml::Table {
        text.parse().unwrap()
    }

    fn nothing(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn a_flag_outranks_a_variable_which_outranks_the_file() {
        let file = "slots = 4\nfrag_limit = 5\nname = \"file\"";
        let env = |name: &str| match name {
            "GRACKLE_SLOTS" => Some("12".to_owned()),
            "GRACKLE_FRAG_LIMIT" => Some("30".to_owned()),
            _ => None,
        };
        let flag = |key: &Key| (key.path == "slots").then(|| "16".to_owned());
        let config = DedicatedConfig::from_table(layered(table(file), env, flag).unwrap()).unwrap();
        assert_eq!((config.server.slots, config.server.frag_limit, config.server.name.as_str()), (16, 30, "file"));
    }

    #[test]
    fn a_blank_variable_is_unset() {
        let env = |name: &str| (name == "GRACKLE_SLOTS").then(String::new);
        let config = DedicatedConfig::from_table(layered(table("slots = 4"), env, |_| None).unwrap()).unwrap();
        assert_eq!(config.server.slots, 4);
    }

    #[test]
    fn lists_and_nested_keys_layer_too() {
        let env = |name: &str| match name {
            "GRACKLE_MAPS_ALLOW" => Some("arena, cloister".to_owned()),
            "GRACKLE_MAPS_ROTATION_MODE" => Some("not_denied".to_owned()),
            _ => None,
        };
        let config = DedicatedConfig::from_table(layered(table("[maps]\nallow = [\"waterworks\"]\ndeny = [\"new\"]"), env, |_| None).unwrap()).unwrap();
        assert_eq!(config.maps, Maps { allow: vec!["arena".into(), "cloister".into()], deny: vec!["new".into()], rotation_mode: RotationMode::NotDenied });
    }

    #[test]
    fn a_bad_value_names_where_it_came_from() {
        let env = |name: &str| (name == "GRACKLE_SLOTS").then(|| "many".to_owned());
        assert!(layered(toml::Table::new(), env, |_| None).unwrap_err().starts_with("GRACKLE_SLOTS"));
        let flag = |key: &Key| (key.path == "bots_enabled").then(|| "maybe".to_owned());
        assert!(layered(toml::Table::new(), nothing, flag).unwrap_err().starts_with("--bots-enabled"));
    }

    #[test]
    fn unknown_keys_and_bad_values_are_refused() {
        assert!(DedicatedConfig::from_table(table("slotz = 4")).is_err());
        assert!(DedicatedConfig::from_table(table("slots = 99")).is_err());
        assert!(DedicatedConfig::from_table(table("port = 0")).is_err());
        assert!(DedicatedConfig::from_table(table("auth = \"http://example.com\"")).is_err(), "http is for loopback only");
        assert_eq!(DedicatedConfig::from_table(table("auth = \"inactive\"")).unwrap().auth, Some(auth_token::AuthConfig::Inactive));
        assert_eq!(DedicatedConfig::from_table(table("auth = \"\"")).unwrap().auth, None);
        assert!(DedicatedConfig::from_table(table("[maps]\nrotation_mode = \"vote\"")).is_err());
        assert!(DedicatedConfig::from_table(table("[maps]\nallow = [\"../arena\"]")).is_err());
    }

    /// A key missing from either struct is a flag that parses and then is refused as unknown.
    #[test]
    fn every_key_is_read_by_the_config() {
        for key in KEYS {
            let text = match key.kind {
                Kind::Int => "3",
                Kind::Float => "3.5",
                Kind::Bool => "true",
                Kind::List => "arena",
                Kind::Text => match key.path {
                    "bot_skill" => "hard",
                    "log_level" => "warn",
                    "maps.rotation_mode" => "allowed",
                    "auth" => "inactive",
                    _ => "text",
                },
            };
            let flag = |asked: &Key| (asked.path == key.path).then(|| text.to_owned());
            let layered = layered(toml::Table::new(), nothing, flag).unwrap();
            assert!(DedicatedConfig::from_table(layered).is_ok(), "{} is not read", key.path);
        }
    }

    #[test]
    fn the_command_line_parses_every_flag() {
        command().debug_assert();
        let config = read(["grackle_server", "--config", "deploy/server-config.toml", "--port", "27099", "--maps-deny", "arena"], nothing).unwrap();
        assert_eq!(config.port, 27099);
        assert_eq!(config.maps.deny, vec!["arena".to_owned()]);
        assert!(read(["grackle_server", "--config", "no_such_file.toml"], nothing).is_err());
    }

    fn map(pack: &str, name: &str) -> RotationMap {
        RotationMap { pack: pack.into(), name: name.into(), path: PathBuf::from(format!("{pack}/{name}.gmb")) }
    }

    #[test]
    fn the_rotation_follows_its_mode_and_never_plays_a_denied_map() {
        let available = vec![map("default", "arena"), map("default", "cloister"), map("default", "new")];
        let names = |maps: &Maps| rotation(maps, &available).0.into_iter().map(|map| map.name).collect::<Vec<_>>();
        let allowed = Maps { allow: vec!["cloister".into(), "arena".into(), "lost".into(), "cloister".into()], deny: vec!["arena".into()], ..default() };
        assert_eq!(names(&allowed), ["cloister"]);
        assert_eq!(rotation(&allowed, &available).1.len(), 1, "a map no pack has was not reported");
        let not_denied = Maps { deny: vec!["new".into()], rotation_mode: RotationMode::NotDenied, ..default() };
        assert_eq!(names(&not_denied), ["arena", "cloister"]);
        assert!(names(&Maps::default()).is_empty());
    }

    /// Fails if a bare name does not reach the highest pack's map, a pack's name does not reach
    /// that pack's, or a deny naming one pack keeps the other's out.
    #[test]
    fn a_map_is_named_by_name_or_by_pack_and_name() {
        let available = vec![map("default", "arena"), map("default", "cloister"), map("user", "arena")];
        let id = |text: &str| MapId::parse(text).unwrap_or_else(|| panic!("{text}"));
        assert_eq!(id("arena").find(&available), Some(&available[2]));
        assert_eq!(id("default:arena").find(&available), Some(&available[0]));
        assert_eq!(id("user:cloister").find(&available), None);
        assert_eq!(id("host-2026.12.09:arena").to_string(), "host-2026.12.09:arena");
        for bad in ["", ":arena", "default:", "a:b:c", "../x", ".hidden:arena", "with space"] {
            assert_eq!(MapId::parse(bad), None, "{bad}");
        }
        let paths = |maps: &Maps| rotation(maps, &available).0.into_iter().map(|map| map.path).collect::<Vec<_>>();
        let both = Maps { allow: vec!["default:arena".into(), "arena".into()], ..default() };
        assert_eq!(paths(&both), [available[0].path.clone(), available[2].path.clone()]);
        let deny_user = Maps { deny: vec!["user:arena".into()], rotation_mode: RotationMode::NotDenied, ..default() };
        assert_eq!(paths(&deny_user), [available[0].path.clone(), available[1].path.clone()], "denying the user pack's arena kept the default pack's out too");
        assert_eq!(paths(&Maps { deny: vec!["default:arena".into()], ..both }), [available[2].path.clone()]);
        let allow_bare = Maps { allow: vec!["arena".into()], deny: vec!["user:arena".into()], ..default() };
        assert_eq!(paths(&allow_bare), [available[0].path.clone()], "allowed mode did not fall back to the default pack's arena");
    }

    #[test]
    fn the_first_map_is_the_one_asked_for_else_the_rotations() {
        let available = maps_in(&[PathBuf::from("assets/default")]);
        let (order, _) = rotation(&Maps { allow: vec!["cloister".into()], ..default() }, &available);
        assert_eq!(first_map(None, &order, &available).unwrap(), PathBuf::from("assets/default/blueprints/cloister.gmb"));
        assert_eq!(first_map(Some("arena"), &order, &available).unwrap(), PathBuf::from("assets/default/blueprints/arena.gmb"));
        assert_eq!(first_map(Some("default:arena"), &order, &available).unwrap(), PathBuf::from("assets/default/blueprints/arena.gmb"));
        assert!(first_map(Some("assets/default/blueprints/arena.gmb"), &order, &available).is_ok());
        assert!(first_map(Some("no_such_map"), &order, &available).is_err());
        assert!(first_map(None, &[], &available).is_err());
    }

    fn default<T: Default>() -> T {
        T::default()
    }
}
