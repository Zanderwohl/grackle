//! The accounts this machine's player has signed in to, one per service, in
//! `assets/user/auth_accounts.toml`. A token is sent only to its own entry's service.

use std::path::{Path, PathBuf};

use auth_token::AuthUrl;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::assets::USER_PACK;
use crate::common::player_settings::Profile;

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Account {
    pub url: AuthUrl,
    /// The session token; never logged.
    pub token: String,
    pub id: String,
    /// As the service last answered.
    pub name: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account").field("url", &self.url).field("id", &self.id).field("name", &self.name).finish_non_exhaustive()
    }
}

/// In the order added.
#[derive(Resource, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Accounts {
    #[serde(default)]
    pub accounts: Vec<Account>,
}

impl Accounts {
    pub fn at(&self, url: &AuthUrl) -> Option<&Account> {
        self.accounts.iter().find(|account| &account.url == url)
    }

    /// Replaces the entry for the same service where it stands, else appends.
    pub fn put(&mut self, account: Account) {
        match self.accounts.iter_mut().find(|existing| existing.url == account.url) {
            Some(existing) => *existing = account,
            None => self.accounts.push(account),
        }
    }

    /// The name to play under offline: the home service's account's, else the first account's.
    pub fn offline_name(&self, home: Option<&AuthUrl>) -> Option<&str> {
        home.and_then(|home| self.at(home)).or(self.accounts.first()).map(|account| account.name.as_str())
    }

    pub fn remove(&mut self, url: &AuthUrl) -> Option<Account> {
        let at = self.accounts.iter().position(|account| &account.url == url)?;
        Some(self.accounts.remove(at))
    }
}

#[derive(Resource, Clone, Debug)]
pub struct AccountsPath(pub PathBuf);

pub fn path(profile: Profile) -> PathBuf {
    let file = match profile.0 {
        Some(n) => format!("auth_accounts-{n}.toml"),
        None => "auth_accounts.toml".to_string(),
    };
    Path::new(USER_PACK).join(file)
}

/// A file that will not read is moved aside, so the next save does not write over the tokens in it.
pub fn load(path: &Path) -> Accounts {
    let Ok(text) = std::fs::read_to_string(path) else { return Accounts::default() };
    match toml::from_str(&text) {
        Ok(accounts) => accounts,
        Err(error) => {
            let aside = path.with_extension("toml.unreadable");
            warn!("{} will not read, so it is moved to {}: {error}", path.display(), aside.display());
            if let Err(error) = std::fs::rename(path, &aside) {
                warn!("Could not move {}: {error}", path.display());
            }
            Accounts::default()
        }
    }
}

/// Written whole through a file beside it, renamed into place, so a crash mid-write loses nothing.
pub fn save(path: &Path, accounts: &Accounts) -> Result<(), String> {
    let text = toml::to_string(accounts).map_err(|error| error.to_string())?;
    let beside = path.with_extension(format!("toml.{}", std::process::id()));
    std::fs::write(&beside, text).map_err(|error| format!("{}: {error}", beside.display()))?;
    std::fs::rename(&beside, path).map_err(|error| format!("{}: {error}", path.display()))
}

pub(super) fn save_on_change(accounts: Res<Accounts>, path: Res<AccountsPath>) {
    if accounts.is_changed()
        && !accounts.is_added()
        && let Err(error) = save(&path.0, &accounts)
    {
        error!("Could not save the account list: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(url: &str, name: &str) -> Account {
        Account { url: AuthUrl::parse(url).unwrap(), token: "secret".into(), id: format!("{name}-id"), name: name.into() }
    }

    #[test]
    fn one_entry_per_service_kept_in_the_order_added() {
        let mut accounts = Accounts::default();
        accounts.put(account("https://a.example", "Ada"));
        accounts.put(account("https://b.example", "Bea"));
        accounts.put(account("https://A.example/", "Ada Again"));
        assert_eq!(accounts.accounts.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Ada Again", "Bea"]);
        assert_eq!(accounts.remove(&AuthUrl::parse("https://b.example").unwrap()).unwrap().name, "Bea");
        assert!(accounts.at(&AuthUrl::parse("https://b.example").unwrap()).is_none());
    }

    #[test]
    fn offline_plays_under_the_home_accounts_name_first() {
        let mut accounts = Accounts::default();
        let home = AuthUrl::parse("https://b.example").unwrap();
        assert_eq!(accounts.offline_name(Some(&home)), None);
        accounts.put(account("https://a.example", "Ada"));
        assert_eq!(accounts.offline_name(Some(&home)), Some("Ada"));
        accounts.put(account("https://b.example", "Bea"));
        assert_eq!(accounts.offline_name(Some(&home)), Some("Bea"));
        assert_eq!(accounts.offline_name(None), Some("Ada"));
    }

    #[test]
    fn debug_leaves_the_token_out() {
        assert!(!format!("{:?}", account("https://a.example", "Ada")).contains("secret"));
    }

    #[test]
    fn the_file_round_trips_and_an_unreadable_one_is_moved_aside() {
        let dir = std::env::temp_dir().join(format!("grackle-accounts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("auth_accounts.toml");
        let mut accounts = Accounts::default();
        accounts.put(account("https://a.example", "Ada"));
        save(&file, &accounts).unwrap();
        assert_eq!(load(&file), accounts);
        std::fs::write(&file, "accounts = 3").unwrap();
        assert_eq!(load(&file), Accounts::default());
        assert!(!file.exists() && dir.join("auth_accounts.toml.unreadable").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
