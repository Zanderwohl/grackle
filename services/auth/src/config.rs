//! Each setting is a variable in [`SETTINGS`], read from its command-line flag, else the
//! environment, else `.env` in the working directory. The flag is the variable in lower case with
//! hyphens: `ENABLE_AUTH_QA` is `--enable-auth-qa`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;

use auth_token::AuthUrl;
use axum_extra::extract::cookie::Key;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

pub struct Setting {
    pub var: &'static str,
    pub boolean: bool,
    pub help: &'static str,
}

const fn text(var: &'static str, help: &'static str) -> Setting {
    Setting { var, boolean: false, help }
}

const fn switch(var: &'static str, help: &'static str) -> Setting {
    Setting { var, boolean: true, help }
}

pub const SETTINGS: &[Setting] = &[
    text("AUTH_PUBLIC_URL", "Where browsers reach the service, and tickets' issuer (required)"),
    text("AUTH_LISTEN", "The address to bind (default 127.0.0.1:8080)"),
    text("AUTH_DATABASE", "The SQLite file, made if missing (default auth.sqlite3)"),
    text("AUTH_COOKIE_KEY", "Base64 of at least 64 bytes; random per start if unset"),
    text("AUTH_GOOGLE_CLIENT_ID", "The Google OAuth client's id"),
    text("AUTH_GOOGLE_CLIENT_SECRET", "The Google OAuth client's secret"),
    text("AUTH_RESERVED_NAMES", "Comma-separated names nobody may take, besides the built-in list"),
    switch("ENABLE_AUTH_GOOGLE", "Offer Google sign-in (default false)"),
    switch("ENABLE_AUTH_STEAM", "Offer Steam sign-in (default false)"),
    switch("ENABLE_AUTH_QA", "Offer Playtest sign-in: any free name, no provider (default false)"),
];

pub fn flag_of(var: &str) -> String {
    format!("--{}", var.to_ascii_lowercase().replace('_', "-"))
}

pub fn usage() -> String {
    let mut text = String::from("grackle_auth: the Grackle auth service\n\nEach setting is a flag, else an environment variable, else a line in ./.env.\n\n");
    for setting in SETTINGS {
        let value = if setting.boolean { "=true|false" } else { "=VALUE" };
        text.push_str(&format!("  {}{value}\n      {}: {}\n", flag_of(setting.var), setting.var, setting.help));
    }
    text
}

pub enum Args {
    Run(BTreeMap<String, String>),
    Help,
}

/// Reads `--flag=value` and `--flag value`; a switch given alone is true. Keyed by variable.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut found = BTreeMap::new();
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(Args::Help);
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (arg.clone(), None),
        };
        let setting = SETTINGS.iter().find(|setting| flag_of(setting.var) == name).ok_or_else(|| format!("Unknown argument {arg:?}; see --help"))?;
        let value = match inline {
            Some(value) => value,
            None => match args.peek() {
                Some(next) if !next.starts_with("--") => args.next().unwrap(),
                _ if setting.boolean => "true".to_string(),
                _ => return Err(format!("{name} needs a value")),
            },
        };
        found.insert(setting.var.to_string(), value);
    }
    Ok(Args::Run(found))
}

/// `.env`'s lines, without putting them in the environment; no file is no lines.
pub fn read_dotenv(path: &Path) -> Result<BTreeMap<String, String>, String> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let lines = dotenvy::from_path_iter(path).map_err(|error| format!("{}: {error}", path.display()))?;
    lines.map(|line| line.map_err(|error| format!("{}: {error}", path.display()))).collect()
}

#[derive(Clone)]
pub struct Config {
    /// Where players' browsers reach the service; tickets name it as their issuer.
    pub public_url: AuthUrl,
    pub listen: SocketAddr,
    pub database: String,
    pub cookie_key: Key,
    /// Some exactly when Google sign-in is enabled.
    pub google: Option<GoogleClient>,
    pub steam: bool,
    /// Playtest sign-in: anybody may sign in as any playtest name, so it proves nothing.
    pub playtest: bool,
    /// Name keys nobody may take, besides [`crate::names::RESERVED`].
    pub reserved: Vec<String>,
    pub google_endpoints: GoogleEndpoints,
    pub steam_endpoint: String,
}

#[derive(Clone)]
pub struct GoogleClient {
    pub id: String,
    pub secret: String,
}

#[derive(Clone)]
pub struct GoogleEndpoints {
    pub authorize: String,
    pub token: String,
}

impl Default for GoogleEndpoints {
    fn default() -> Self {
        GoogleEndpoints {
            authorize: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            token: "https://oauth2.googleapis.com/token".to_string(),
        }
    }
}

pub const STEAM_ENDPOINT: &str = "https://steamcommunity.com/openid/login";

impl Config {
    /// Flags over the environment over `.env`.
    pub fn load(flags: &BTreeMap<String, String>, env: impl Fn(&str) -> Option<String>, dotenv: &BTreeMap<String, String>) -> Result<Self, String> {
        Config::from_lookup(|var| flags.get(var).cloned().or_else(|| env(var)).or_else(|| dotenv.get(var).cloned()))
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let get = |var: &str| lookup(var).filter(|value| !value.trim().is_empty());
        let switch = |var: &str| -> Result<bool, String> {
            match get(var).map(|value| value.trim().to_ascii_lowercase()).as_deref() {
                None | Some("false" | "0") => Ok(false),
                Some("true" | "1") => Ok(true),
                Some(other) => Err(format!("{var} ({}) is true or false, not {other:?}", flag_of(var))),
            }
        };

        let public_url = get("AUTH_PUBLIC_URL").ok_or("AUTH_PUBLIC_URL is required")?;
        let public_url = AuthUrl::parse(&public_url).map_err(|error| format!("AUTH_PUBLIC_URL: {error}"))?;
        let listen = get("AUTH_LISTEN").unwrap_or_else(|| "127.0.0.1:8080".to_string());
        let listen = listen.parse().map_err(|error| format!("AUTH_LISTEN {listen:?}: {error}"))?;
        let database = get("AUTH_DATABASE").unwrap_or_else(|| "auth.sqlite3".to_string());

        let cookie_key = match get("AUTH_COOKIE_KEY") {
            Some(text) => {
                let bytes = STANDARD.decode(text.trim()).map_err(|error| format!("AUTH_COOKIE_KEY is base64: {error}"))?;
                Key::try_from(bytes.as_slice()).map_err(|_| "AUTH_COOKIE_KEY is at least 64 bytes".to_string())?
            }
            None => {
                tracing::warn!("AUTH_COOKIE_KEY is not set; sign-ins in progress will not survive a restart");
                Key::generate()
            }
        };

        let google = match (switch("ENABLE_AUTH_GOOGLE")?, get("AUTH_GOOGLE_CLIENT_ID"), get("AUTH_GOOGLE_CLIENT_SECRET")) {
            (true, Some(id), Some(secret)) => Some(GoogleClient { id, secret }),
            (true, _, _) => return Err("ENABLE_AUTH_GOOGLE needs AUTH_GOOGLE_CLIENT_ID and AUTH_GOOGLE_CLIENT_SECRET".to_string()),
            (false, _, _) => None,
        };
        let steam = switch("ENABLE_AUTH_STEAM")?;
        let playtest = switch("ENABLE_AUTH_QA")?;
        if google.is_none() && !steam && !playtest {
            return Err("No sign-in is enabled; set ENABLE_AUTH_GOOGLE, ENABLE_AUTH_STEAM or ENABLE_AUTH_QA".to_string());
        }
        if playtest {
            tracing::warn!("Playtest sign-in is enabled: anybody can sign in as any playtest name");
        }

        let reserved = get("AUTH_RESERVED_NAMES")
            .map(|list| list.split(',').map(|name| crate::names::key(name.trim())).filter(|key| !key.is_empty()).collect())
            .unwrap_or_default();

        Ok(Config {
            public_url,
            listen,
            database,
            cookie_key,
            google,
            steam,
            playtest,
            reserved,
            google_endpoints: GoogleEndpoints::default(),
            steam_endpoint: STEAM_ENDPOINT.to_string(),
        })
    }

    /// Cookies are marked `Secure` only over https; a local service runs on plain http.
    pub fn secure_cookies(&self) -> bool {
        self.public_url.as_str().starts_with("https://")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    fn from(pairs: &[(&str, &str)]) -> Result<Config, String> {
        let pairs = map(pairs);
        Config::from_lookup(|var| pairs.get(var).cloned())
    }

    const URL: (&str, &str) = ("AUTH_PUBLIC_URL", "https://accounts.dev.grackle.pikaia.space");

    #[test]
    fn a_public_url_and_one_sign_in_are_all_that_is_required() {
        let config = from(&[URL, ("ENABLE_AUTH_STEAM", "true")]).unwrap();
        assert_eq!(config.listen.to_string(), "127.0.0.1:8080");
        assert!(config.steam && config.google.is_none() && !config.playtest);
        assert!(config.secure_cookies());
        assert!(from(&[URL]).is_err(), "no sign-in enabled");
        assert!(from(&[("ENABLE_AUTH_STEAM", "true")]).is_err(), "no public URL");
    }

    #[test]
    fn a_switch_is_true_or_false() {
        assert!(from(&[URL, ("ENABLE_AUTH_QA", "TRUE")]).unwrap().playtest);
        assert!(!from(&[URL, ("ENABLE_AUTH_QA", "false"), ("ENABLE_AUTH_STEAM", "1")]).unwrap().playtest);
        assert!(from(&[URL, ("ENABLE_AUTH_QA", "maybe")]).is_err());
    }

    #[test]
    fn google_needs_its_client_only_when_enabled() {
        assert!(from(&[URL, ("ENABLE_AUTH_GOOGLE", "true"), ("AUTH_GOOGLE_CLIENT_ID", "x")]).is_err());
        let both = [URL, ("ENABLE_AUTH_GOOGLE", "true"), ("AUTH_GOOGLE_CLIENT_ID", "x"), ("AUTH_GOOGLE_CLIENT_SECRET", "y")];
        assert!(from(&both).unwrap().google.is_some());
        let off = [URL, ("ENABLE_AUTH_STEAM", "true"), ("AUTH_GOOGLE_CLIENT_ID", "x"), ("AUTH_GOOGLE_CLIENT_SECRET", "y")];
        assert!(from(&off).unwrap().google.is_none());
    }

    #[test]
    fn a_short_cookie_key_is_refused() {
        let steam = ("ENABLE_AUTH_STEAM", "true");
        assert!(from(&[URL, steam, ("AUTH_COOKIE_KEY", &STANDARD.encode([1u8; 32]))]).is_err());
        assert!(from(&[URL, steam, ("AUTH_COOKIE_KEY", &STANDARD.encode([1u8; 64]))]).is_ok());
    }

    #[test]
    fn flags_beat_the_environment_which_beats_dotenv() {
        let dotenv = map(&[URL, ("ENABLE_AUTH_STEAM", "true"), ("ENABLE_AUTH_QA", "true"), ("AUTH_LISTEN", "127.0.0.1:1")]);
        let env = map(&[("ENABLE_AUTH_QA", "false"), ("AUTH_LISTEN", "127.0.0.1:2")]);
        let flags = map(&[("AUTH_LISTEN", "127.0.0.1:3")]);
        let config = Config::load(&flags, |var| env.get(var).cloned(), &dotenv).unwrap();
        assert_eq!(config.listen.to_string(), "127.0.0.1:3");
        assert!(!config.playtest, "the environment's false beats .env's true");
        assert!(config.steam, ".env fills what nothing else sets");
    }

    #[test]
    fn flags_are_the_variables_in_lower_case() {
        let Ok(Args::Run(found)) = parse_args(["--enable-auth-google=false", "--auth-listen", "0.0.0.0:80", "--enable-auth-qa"].map(String::from)) else {
            panic!()
        };
        assert_eq!(found, map(&[("ENABLE_AUTH_GOOGLE", "false"), ("AUTH_LISTEN", "0.0.0.0:80"), ("ENABLE_AUTH_QA", "true")]));
        assert!(parse_args(["--auth-listen".to_string()]).is_err());
        assert!(parse_args(["--nonsense=1".to_string()]).is_err());
        assert!(matches!(parse_args(["--help".to_string()]), Ok(Args::Help)));
    }

    #[test]
    fn dotenv_is_read_without_setting_the_environment() {
        let dir = std::env::temp_dir().join(format!("grackle-auth-dotenv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".env");
        std::fs::write(&path, "# a comment\nENABLE_AUTH_QA=true\nAUTH_PUBLIC_URL=\"http://127.0.0.1:8080\"\n").unwrap();
        let read = read_dotenv(&path).unwrap();
        assert_eq!(read, map(&[("ENABLE_AUTH_QA", "true"), ("AUTH_PUBLIC_URL", "http://127.0.0.1:8080")]));
        assert!(std::env::var("ENABLE_AUTH_QA").is_err());
        assert!(read_dotenv(&dir.join("missing")).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
