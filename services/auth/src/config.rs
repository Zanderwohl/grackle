//! Read from the environment, so a container's env file is the whole configuration.

use std::net::SocketAddr;

use auth_token::AuthUrl;
use axum_extra::extract::cookie::Key;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

#[derive(Clone)]
pub struct Config {
    /// Where players' browsers reach the service; tickets name it as their issuer.
    pub public_url: AuthUrl,
    pub listen: SocketAddr,
    pub database: String,
    pub cookie_key: Key,
    pub google: Option<GoogleClient>,
    pub steam: bool,
    /// A sign-in that takes any typed subject, for testing the flow without a provider. Only
    /// allowed with a loopback public URL.
    pub dev_login: bool,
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

const PREFIX: &str = "GRACKLE_AUTH_";

impl Config {
    pub fn from_env() -> Result<Self, String> {
        Config::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let get = |key: &str| lookup(&format!("{PREFIX}{key}")).filter(|value| !value.trim().is_empty());
        let flag = |key: &str, default: bool| -> Result<bool, String> {
            match get(key).as_deref().map(str::trim) {
                None => Ok(default),
                Some("1" | "true" | "on" | "yes") => Ok(true),
                Some("0" | "false" | "off" | "no") => Ok(false),
                Some(other) => Err(format!("{PREFIX}{key} is on or off, not {other:?}")),
            }
        };

        let public_url = get("PUBLIC_URL").ok_or(format!("{PREFIX}PUBLIC_URL is required"))?;
        let public_url = AuthUrl::parse(&public_url).map_err(|error| format!("{PREFIX}PUBLIC_URL: {error}"))?;
        let listen = get("LISTEN").unwrap_or_else(|| "127.0.0.1:8080".to_string());
        let listen = listen.parse().map_err(|error| format!("{PREFIX}LISTEN {listen:?}: {error}"))?;
        let database = get("DATABASE").unwrap_or_else(|| "auth.sqlite3".to_string());

        let cookie_key = match get("COOKIE_KEY") {
            Some(text) => {
                let bytes = STANDARD.decode(text.trim()).map_err(|error| format!("{PREFIX}COOKIE_KEY is base64: {error}"))?;
                Key::try_from(bytes.as_slice()).map_err(|_| format!("{PREFIX}COOKIE_KEY is at least 64 bytes"))?
            }
            None => {
                tracing::warn!("{PREFIX}COOKIE_KEY is not set; sign-ins in progress will not survive a restart");
                Key::generate()
            }
        };

        let google = match (get("GOOGLE_CLIENT_ID"), get("GOOGLE_CLIENT_SECRET")) {
            (Some(id), Some(secret)) => Some(GoogleClient { id, secret }),
            (None, None) => None,
            _ => return Err(format!("{PREFIX}GOOGLE_CLIENT_ID and {PREFIX}GOOGLE_CLIENT_SECRET are set together")),
        };

        let dev_login = flag("DEV_LOGIN", false)?;
        if dev_login && !is_loopback(&public_url) {
            return Err(format!("{PREFIX}DEV_LOGIN is only for a service at a loopback address, not {public_url}"));
        }

        let reserved = get("RESERVED_NAMES")
            .map(|list| list.split(',').map(|name| crate::names::key(name.trim())).filter(|key| !key.is_empty()).collect())
            .unwrap_or_default();

        Ok(Config {
            public_url,
            listen,
            database,
            cookie_key,
            google,
            steam: flag("STEAM", true)?,
            dev_login,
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

fn is_loopback(url: &AuthUrl) -> bool {
    match url::Url::parse(url.as_str()).ok().and_then(|url| url.host().map(|host| host.to_owned())) {
        Some(url::Host::Domain(domain)) => domain == "localhost",
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(pairs: &[(&str, &str)]) -> Result<Config, String> {
        let pairs: Vec<(String, String)> = pairs.iter().map(|(key, value)| (format!("{PREFIX}{key}"), value.to_string())).collect();
        Config::from_lookup(|key| pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone()))
    }

    #[test]
    fn a_public_url_is_all_that_is_required() {
        let config = from(&[("PUBLIC_URL", "https://auth.dev.grackle.pikaia.space")]).unwrap();
        assert_eq!(config.listen.to_string(), "127.0.0.1:8080");
        assert!(config.google.is_none());
        assert!(config.steam);
        assert!(config.secure_cookies());
        assert!(from(&[]).is_err());
    }

    #[test]
    fn dev_login_needs_a_loopback_service() {
        assert!(from(&[("PUBLIC_URL", "http://127.0.0.1:8080"), ("DEV_LOGIN", "1")]).unwrap().dev_login);
        assert!(from(&[("PUBLIC_URL", "http://localhost:8080"), ("DEV_LOGIN", "on")]).unwrap().dev_login);
        assert!(from(&[("PUBLIC_URL", "https://auth.dev.grackle.pikaia.space"), ("DEV_LOGIN", "1")]).is_err());
    }

    #[test]
    fn google_needs_both_halves() {
        assert!(from(&[("PUBLIC_URL", "https://a.org"), ("GOOGLE_CLIENT_ID", "x")]).is_err());
        assert!(from(&[("PUBLIC_URL", "https://a.org"), ("GOOGLE_CLIENT_ID", "x"), ("GOOGLE_CLIENT_SECRET", "y")]).unwrap().google.is_some());
    }

    #[test]
    fn a_short_cookie_key_is_refused() {
        assert!(from(&[("PUBLIC_URL", "https://a.org"), ("COOKIE_KEY", &STANDARD.encode([1u8; 32]))]).is_err());
        assert!(from(&[("PUBLIC_URL", "https://a.org"), ("COOKIE_KEY", &STANDARD.encode([1u8; 64]))]).is_ok());
    }
}
