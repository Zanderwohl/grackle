//! The home service: the auth service onboarding signs in to and a hosted server uses, from the
//! highest pack's `auth.toml` or `--auth`. Read with the local packs only, so a server's session
//! pack cannot change it.

use std::path::{Path, PathBuf};

use auth_token::AuthConfig;
use bevy::prelude::*;

use crate::common::assets::USER_PACK;

pub const FILE: &str = "auth.toml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeSource {
    /// `--auth`, for this run.
    Flag,
    /// `--offline`, for this run. `home` is the service the packs name, whose account's name is
    /// played under first.
    Offline { home: Option<auth_token::AuthUrl> },
    Pack(PathBuf),
    /// No pack has the file.
    Nothing,
}

#[derive(Resource, Clone, Debug, PartialEq, Eq)]
pub struct HomeService {
    pub config: AuthConfig,
    pub source: HomeSource,
}

impl HomeService {
    /// `packs` lowest first, as [`crate::common::assets::default_packs`] lists them.
    pub fn load(flag: Option<AuthConfig>, offline: bool, packs: &[PathBuf]) -> Self {
        if offline {
            let home = Self::load(None, false, packs).config.url().cloned();
            return HomeService { config: AuthConfig::Inactive, source: HomeSource::Offline { home } };
        }
        if let Some(config) = flag {
            return HomeService { config, source: HomeSource::Flag };
        }
        for pack in packs.iter().rev() {
            let path = pack.join(FILE);
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            match AuthConfig::from_toml(&text) {
                Ok(config) => return HomeService { config, source: HomeSource::Pack(pack.clone()) },
                Err(error) => warn!("{} will not read, so a lower pack's is used: {error}", path.display()),
            }
        }
        HomeService { config: AuthConfig::Inactive, source: HomeSource::Nothing }
    }
}

/// Writes the user pack's `auth.toml` in place, so its comments and other keys survive.
pub fn write_user(config: &AuthConfig) -> Result<(), String> {
    write_to(&Path::new(USER_PACK).join(FILE), config)
}

fn write_to(path: &Path, config: &AuthConfig) -> Result<(), String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|error| format!("{}: {error}", path.display()))?;
    match config {
        AuthConfig::Inactive => {
            doc["mode"] = toml_edit::value("inactive");
            doc.remove("url");
        }
        AuthConfig::Active { url } => {
            doc["mode"] = toml_edit::value("active");
            doc["url"] = toml_edit::value(url.as_str());
        }
    }
    std::fs::write(path, doc.to_string()).map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use auth_token::AuthUrl;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("grackle-home-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_highest_pack_with_a_readable_file_decides() {
        let dir = scratch("packs");
        let (low, middle, high) = (dir.join("default"), dir.join("middle"), dir.join("user"));
        for pack in [&low, &middle, &high] {
            std::fs::create_dir_all(pack).unwrap();
        }
        std::fs::write(low.join(FILE), "mode = \"active\"\nurl = \"https://a.example\"\n").unwrap();
        std::fs::write(high.join(FILE), "mode = \"sideways\"\n").unwrap();
        let packs = [low.clone(), middle.clone(), high.clone()];
        let home = HomeService::load(None, false, &packs);
        assert_eq!(home.source, HomeSource::Pack(low.clone()), "an unreadable file is passed over");
        assert_eq!(home.config.url(), Some(&AuthUrl::parse("https://a.example").unwrap()));

        std::fs::write(middle.join(FILE), "mode = \"inactive\"\n").unwrap();
        assert_eq!(HomeService::load(None, false, &packs).config, AuthConfig::Inactive);
        assert_eq!(HomeService::load(Some(AuthConfig::Inactive), false, std::slice::from_ref(&low)).source, HomeSource::Flag);
        assert_eq!(HomeService::load(None, false, &[dir.join("none")]).source, HomeSource::Nothing);
        std::fs::write(middle.join(FILE), "mode = \"active\"\nurl = \"https://b.example\"\n").unwrap();
        let home = Some(AuthUrl::parse("https://b.example").unwrap());
        assert_eq!(HomeService::load(None, true, &packs), HomeService { config: AuthConfig::Inactive, source: HomeSource::Offline { home } });
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn writing_keeps_comments_and_drops_the_url_when_inactive() {
        let dir = scratch("write");
        let path = dir.join(FILE);
        std::fs::write(&path, "# mine\nmode = \"inactive\"\n").unwrap();
        let url = AuthUrl::parse("https://accounts.example").unwrap();
        write_to(&path, &AuthConfig::Active { url: url.clone() }).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\n"), "{text}");
        assert_eq!(AuthConfig::from_toml(&text).unwrap(), AuthConfig::Active { url });
        write_to(&path, &AuthConfig::Inactive).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("url"), "{text}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
