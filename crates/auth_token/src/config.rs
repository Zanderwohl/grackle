use serde::Deserialize;

use crate::url::{AuthUrl, AuthUrlError};

/// A pack's `auth.toml`. On a server, which tickets it accepts; on a client, its home service.
///
/// Read through [`RawConfig`] because serde's internal tagging lets a unit variant ignore unknown
/// fields, so `url` beside `mode = "inactive"` would be dropped without a word. Never sent with
/// postcard: across the wire a service is an `Option<String>`.
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(try_from = "RawConfig")]
pub enum AuthConfig {
    /// Believe the name a player claims.
    Inactive,
    Active { url: AuthUrl },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    mode: String,
    url: Option<String>,
}

impl TryFrom<RawConfig> for AuthConfig {
    type Error = String;

    fn try_from(raw: RawConfig) -> Result<Self, Self::Error> {
        match (raw.mode.as_str(), raw.url) {
            (INACTIVE, None) => Ok(AuthConfig::Inactive),
            (INACTIVE, Some(_)) => Err("an inactive auth config has no url".to_string()),
            (ACTIVE, Some(url)) => AuthUrl::parse(&url).map(|url| AuthConfig::Active { url }).map_err(|error| error.to_string()),
            (ACTIVE, None) => Err("an active auth config has a url".to_string()),
            (other, _) => Err(format!("mode is \"{INACTIVE}\" or \"{ACTIVE}\", not {other:?}")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Url(#[from] AuthUrlError),
    #[error("{0}")]
    File(String),
}

const INACTIVE: &str = "inactive";
const ACTIVE: &str = "active";

impl AuthConfig {
    /// The text of an `auth.toml`.
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        toml::from_str(text).map_err(|error| ConfigError::File(error.message().to_string()))
    }

    /// A command-line or environment value: `inactive`, or a service's URL.
    pub fn from_arg(text: &str) -> Result<Self, ConfigError> {
        match text.trim() {
            word if word.eq_ignore_ascii_case(INACTIVE) => Ok(AuthConfig::Inactive),
            url => Ok(AuthConfig::Active { url: AuthUrl::parse(url)? }),
        }
    }

    pub fn url(&self) -> Option<&AuthUrl> {
        match self {
            AuthConfig::Inactive => None,
            AuthConfig::Active { url } => Some(url),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT: &str = "# The service this pack signs in to.\nmode = \"active\"\nurl = \"https://accounts.dev.grackle.pikaia.space\"\n";

    #[test]
    fn both_modes_read() {
        let active = AuthConfig::from_toml(DEFAULT).unwrap();
        assert_eq!(active.url().map(AuthUrl::as_str), Some("https://accounts.dev.grackle.pikaia.space"));
        assert_eq!(AuthConfig::from_toml("mode = \"inactive\"  # no accounts").unwrap(), AuthConfig::Inactive);
    }

    #[test]
    fn a_config_that_does_not_fit_either_mode_is_refused() {
        for text in [
            "mode = \"active\"\n",
            "mode = \"inactive\"\nurl = \"https://a.org\"\n",
            "mode = \"on\"\n",
            "url = \"https://a.org\"\n",
            "mode = \"active\"\nurl = \"http://a.org\"\n",
        ] {
            assert!(AuthConfig::from_toml(text).is_err(), "{text}");
        }
    }

    #[test]
    fn an_argument_is_inactive_or_a_url() {
        assert_eq!(AuthConfig::from_arg("Inactive").unwrap(), AuthConfig::Inactive);
        assert_eq!(AuthConfig::from_arg("https://example.org/").unwrap().url().unwrap().as_str(), "https://example.org");
        assert!(AuthConfig::from_arg("off").is_err());
    }
}
