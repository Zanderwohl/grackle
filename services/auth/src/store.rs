//! Everything the service keeps, through SQLite.

use std::str::FromStr;

use auth_token::{Jwks, SigningKey};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

use crate::names;

pub const APP_SESSION_SECONDS: i64 = 90 * 24 * 60 * 60;
pub const CODE_SECONDS: i64 = 60;
/// The account page's sign-in; not extended by use.
pub const WEB_SESSION_SECONDS: i64 = 60 * 60;
pub const RENAME_SECONDS: i64 = 5 * 60;
/// A signing key is replaced after this long.
pub const KEY_SECONDS: i64 = 90 * 24 * 60 * 60;
/// A replaced key is published this long after, far past the last ticket it signed.
pub const RETIRED_KEY_SECONDS: i64 = 24 * 60 * 60;

pub async fn open(database: &str) -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::from_str(&format!("sqlite:{database}"))?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new().connect_with(options).await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

/// One connection, since each connection to `:memory:` is a database of its own.
pub async fn open_in_memory() -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::from_str("sqlite::memory:")?.foreign_keys(true);
    let pool = SqlitePoolOptions::new().max_connections(1).connect_with(options).await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64)
}

/// 32 random bytes, base64url: a session token or an auth code.
pub fn secret() -> String {
    B64.encode(rand::random::<[u8; 32]>())
}

fn hash(secret: &str) -> Vec<u8> {
    Sha256::digest(secret.as_bytes()).to_vec()
}

/// PKCE's S256: base64url of the verifier's SHA-256.
pub fn code_challenge(verifier: &str) -> String {
    B64.encode(Sha256::digest(verifier.as_bytes()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Google,
    Steam,
    Playtest,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::Google, Provider::Steam, Provider::Playtest];

    pub fn from_key(key: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|provider| provider.key() == key)
    }

    pub fn title(self) -> &'static str {
        match self {
            Provider::Google => "Google",
            Provider::Steam => "Steam",
            Provider::Playtest => "Playtest",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Provider::Google => "google",
            Provider::Steam => "steam",
            Provider::Playtest => "playtest",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct Account {
    pub id: String,
    pub name: String,
}

pub async fn account_for_identity(db: &SqlitePool, provider: Provider, subject: &str) -> sqlx::Result<Option<Account>> {
    sqlx::query_as(
        "SELECT accounts.id, accounts.name FROM identities JOIN accounts ON accounts.id = identities.account_id
         WHERE identities.provider = ? AND identities.subject = ?",
    )
    .bind(provider.key())
    .bind(subject)
    .fetch_optional(db)
    .await
}

pub async fn account(db: &SqlitePool, id: &str) -> sqlx::Result<Option<Account>> {
    sqlx::query_as("SELECT id, name FROM accounts WHERE id = ?").bind(id).fetch_optional(db).await
}

pub async fn account_named(db: &SqlitePool, name: &str) -> sqlx::Result<Option<Account>> {
    sqlx::query_as("SELECT id, name FROM accounts WHERE name_key = ?").bind(names::key(name)).fetch_optional(db).await
}

pub async fn name_taken(db: &SqlitePool, name: &str) -> sqlx::Result<bool> {
    Ok(account_named(db, name).await?.is_some())
}

pub enum Created {
    Account(Account),
    NameTaken,
    /// The identity got an account between the name page loading and its form arriving.
    IdentityTaken(Account),
}

/// The name must already have passed [`names::check`].
pub async fn create_account(db: &SqlitePool, provider: Provider, subject: &str, label: Option<&str>, name: &str) -> sqlx::Result<Created> {
    let mut tx = db.begin().await?;
    if let Some(account) = sqlx::query_as::<_, Account>(
        "SELECT accounts.id, accounts.name FROM identities JOIN accounts ON accounts.id = identities.account_id
         WHERE identities.provider = ? AND identities.subject = ?",
    )
    .bind(provider.key())
    .bind(subject)
    .fetch_optional(&mut *tx)
    .await?
    {
        return Ok(Created::IdentityTaken(account));
    }
    let id = uuid::Uuid::now_v7().to_string();
    let now = now();
    let inserted = sqlx::query("INSERT INTO accounts (id, name, name_key, created_at) VALUES (?, ?, ?, ?)")
        .bind(&id)
        .bind(name)
        .bind(names::key(name))
        .bind(now)
        .execute(&mut *tx)
        .await;
    match inserted {
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Ok(Created::NameTaken),
        other => other?,
    };
    sqlx::query("INSERT INTO identities (provider, subject, account_id, linked_at, label) VALUES (?, ?, ?, ?, ?)")
        .bind(provider.key())
        .bind(subject)
        .bind(&id)
        .bind(now)
        .bind(label)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Created::Account(Account { id, name: name.to_string() }))
}

/// A one-use code the browser carries to the app, which trades it with the PKCE verifier.
pub async fn issue_app_code(db: &SqlitePool, account_id: &str, challenge: &str) -> sqlx::Result<String> {
    let code = secret();
    sqlx::query("INSERT INTO auth_codes (code_hash, account_id, purpose, code_challenge, expires_at) VALUES (?, ?, 'app', ?, ?)")
        .bind(hash(&code))
        .bind(account_id)
        .bind(challenge)
        .bind(now() + CODE_SECONDS)
        .execute(db)
        .await?;
    Ok(code)
}

/// Spends the code whether or not the verifier matches, so a guessed verifier gets one try.
pub async fn redeem_app_code(db: &SqlitePool, code: &str, verifier: &str) -> sqlx::Result<Option<String>> {
    let row: Option<(String, Option<String>, i64)> = sqlx::query_as(
        "DELETE FROM auth_codes WHERE code_hash = ? AND purpose = 'app' RETURNING account_id, code_challenge, expires_at",
    )
    .bind(hash(code))
    .fetch_optional(db)
    .await?;
    Ok(row.and_then(|(account, challenge, expires_at)| {
        (expires_at > now() && challenge.is_some_and(|challenge| challenge == code_challenge(verifier))).then_some(account)
    }))
}

pub async fn create_app_session(db: &SqlitePool, account_id: &str, label: &str) -> sqlx::Result<String> {
    let token = secret();
    let now = now();
    sqlx::query(
        "INSERT INTO sessions (token_hash, account_id, kind, created_at, last_used, expires_at, label) VALUES (?, ?, 'app', ?, ?, ?, ?)",
    )
    .bind(hash(&token))
    .bind(account_id)
    .bind(now)
    .bind(now)
    .bind(now + APP_SESSION_SECONDS)
    .bind(label)
    .execute(db)
    .await?;
    Ok(token)
}

/// The account an app session belongs to, sliding its expiry forward.
pub async fn app_session_account(db: &SqlitePool, token: &str) -> sqlx::Result<Option<Account>> {
    let now = now();
    let account_id: Option<(String,)> = sqlx::query_as(
        "UPDATE sessions SET last_used = ?, expires_at = ? WHERE token_hash = ? AND kind = 'app' AND expires_at > ? RETURNING account_id",
    )
    .bind(now)
    .bind(now + APP_SESSION_SECONDS)
    .bind(hash(token))
    .bind(now)
    .fetch_optional(db)
    .await?;
    match account_id {
        Some((id,)) => account(db, &id).await,
        None => Ok(None),
    }
}

pub async fn revoke_session(db: &SqlitePool, token: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query("DELETE FROM sessions WHERE token_hash = ?").bind(hash(token)).execute(db).await?.rows_affected() > 0)
}

/// The key that signs tickets now. Keys are replaced by [`rotate_keys_if_due`] at startup and
/// hourly, not here, so concurrent requests never race to write one.
pub async fn signing_key(db: &SqlitePool) -> sqlx::Result<(String, SigningKey)> {
    let current = || sqlx::query_as("SELECT kid, private_key FROM signing_keys WHERE retired_at IS NULL ORDER BY created_at DESC LIMIT 1");
    let row: Option<(String, Vec<u8>)> = current().fetch_optional(db).await?;
    let (kid, seed) = match row {
        Some(row) => row,
        None => {
            rotate_keys_if_due(db).await?;
            current().fetch_one(db).await?
        }
    };
    Ok((kid, key_from(&seed)))
}

fn key_from(seed: &[u8]) -> SigningKey {
    let seed: [u8; 32] = seed.try_into().expect("a stored signing key is 32 bytes");
    SigningKey::from_bytes(&seed)
}

pub async fn rotate_keys_if_due(db: &SqlitePool) -> sqlx::Result<()> {
    let now = now();
    let mut tx = db.begin().await?;
    let newest: Option<(i64,)> =
        sqlx::query_as("SELECT created_at FROM signing_keys WHERE retired_at IS NULL ORDER BY created_at DESC LIMIT 1")
            .fetch_optional(&mut *tx)
            .await?;
    if newest.is_some_and(|(created,)| now - created < KEY_SECONDS) {
        return Ok(());
    }
    sqlx::query("UPDATE signing_keys SET retired_at = ? WHERE retired_at IS NULL").bind(now).execute(&mut *tx).await?;
    let suffix: String = rand::random::<[u8; 3]>().iter().map(|byte| format!("{byte:02x}")).collect();
    let kid = format!("{now}-{suffix}");
    sqlx::query("INSERT INTO signing_keys (kid, private_key, created_at) VALUES (?, ?, ?)")
        .bind(&kid)
        .bind(rand::random::<[u8; 32]>().to_vec())
        .bind(now)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM signing_keys WHERE retired_at IS NOT NULL AND retired_at < ?")
        .bind(now - RETIRED_KEY_SECONDS)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    tracing::info!("Started signing tickets with key {kid}");
    Ok(())
}

pub async fn published_keys(db: &SqlitePool) -> sqlx::Result<Jwks> {
    let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT kid, private_key FROM signing_keys WHERE retired_at IS NULL OR retired_at >= ? ORDER BY created_at DESC",
    )
    .bind(now() - RETIRED_KEY_SECONDS)
    .fetch_all(db)
    .await?;
    let keys: Vec<(String, auth_token::VerifyingKey)> = rows.iter().map(|(kid, seed)| (kid.clone(), key_from(seed).verifying_key())).collect();
    let keys: Vec<(&str, auth_token::VerifyingKey)> = keys.iter().map(|(kid, key)| (kid.as_str(), *key)).collect();
    Ok(Jwks::of(&keys))
}

/// Codes and sessions past their expiry.
pub async fn sweep(db: &SqlitePool) -> sqlx::Result<()> {
    let now = now();
    sqlx::query("DELETE FROM auth_codes WHERE expires_at <= ?").bind(now).execute(db).await?;
    sqlx::query("DELETE FROM sessions WHERE expires_at <= ?").bind(now).execute(db).await?;
    Ok(())
}

pub async fn issue_web_code(db: &SqlitePool, account_id: &str, parent_token: Option<&str>) -> sqlx::Result<String> {
    let code = secret();
    sqlx::query("INSERT INTO auth_codes (code_hash, account_id, purpose, expires_at, parent_session) VALUES (?, ?, 'web', ?, ?)")
        .bind(hash(&code))
        .bind(account_id)
        .bind(now() + CODE_SECONDS)
        .bind(parent_token.map(hash))
        .execute(db)
        .await?;
    Ok(code)
}

pub async fn redeem_web_code(db: &SqlitePool, code: &str) -> sqlx::Result<Option<(String, Option<Vec<u8>>)>> {
    let row: Option<(String, i64, Option<Vec<u8>>)> =
        sqlx::query_as("DELETE FROM auth_codes WHERE code_hash = ? AND purpose = 'web' RETURNING account_id, expires_at, parent_session")
            .bind(hash(code))
            .fetch_optional(db)
            .await?;
    Ok(row.and_then(|(account, expires_at, parent)| (expires_at > now()).then_some((account, parent))))
}

pub async fn create_web_session(db: &SqlitePool, account_id: &str, parent: Option<&[u8]>) -> sqlx::Result<String> {
    let token = secret();
    let now = now();
    sqlx::query(
        "INSERT INTO sessions (token_hash, account_id, kind, created_at, last_used, expires_at, label, parent_session) VALUES (?, ?, 'web', ?, ?, ?, 'Account page', ?)",
    )
    .bind(hash(&token))
    .bind(account_id)
    .bind(now)
    .bind(now)
    .bind(now + WEB_SESSION_SECONDS)
    .bind(parent)
    .execute(db)
    .await?;
    Ok(token)
}

pub async fn web_session_account(db: &SqlitePool, token: &str) -> sqlx::Result<Option<Account>> {
    sqlx::query_as(
        "SELECT accounts.id, accounts.name FROM sessions JOIN accounts ON accounts.id = sessions.account_id
         WHERE sessions.token_hash = ? AND sessions.kind = 'web' AND sessions.expires_at > ?",
    )
    .bind(hash(token))
    .bind(now())
    .fetch_optional(db)
    .await
}

/// When the account may next be renamed; None if it may be now.
pub async fn next_rename(db: &SqlitePool, account_id: &str) -> sqlx::Result<Option<i64>> {
    let renamed: Option<(Option<i64>,)> = sqlx::query_as("SELECT renamed_at FROM accounts WHERE id = ?").bind(account_id).fetch_optional(db).await?;
    let next = renamed.and_then(|(at,)| at).map(|at| at + RENAME_SECONDS);
    Ok(next.filter(|next| *next > now()))
}

/// Whether an account other than this one has the name.
pub async fn name_taken_by_another(db: &SqlitePool, name: &str, account_id: &str) -> sqlx::Result<bool> {
    let row: Option<(i64,)> = sqlx::query_as("SELECT 1 FROM accounts WHERE name_key = ? AND id != ?")
        .bind(names::key(name))
        .bind(account_id)
        .fetch_optional(db)
        .await?;
    Ok(row.is_some())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Renamed {
    Done,
    /// The name is the one it has; nothing changes and the cooldown does not start.
    Unchanged,
    TooSoon { until: i64 },
    NameTaken,
}

/// The caller checks the name against [`names::check`] first.
pub async fn rename(db: &SqlitePool, account_id: &str, name: &str) -> sqlx::Result<Renamed> {
    let now = now();
    let mut tx = db.begin().await?;
    let Some((old, renamed_at)): Option<(String, Option<i64>)> =
        sqlx::query_as("SELECT name, renamed_at FROM accounts WHERE id = ?").bind(account_id).fetch_optional(&mut *tx).await?
    else {
        return Ok(Renamed::NameTaken);
    };
    if old == name {
        return Ok(Renamed::Unchanged);
    }
    if let Some(until) = renamed_at.map(|at| at + RENAME_SECONDS).filter(|until| *until > now) {
        return Ok(Renamed::TooSoon { until });
    }
    let updated = sqlx::query("UPDATE accounts SET name = ?, name_key = ?, renamed_at = ? WHERE id = ?")
        .bind(name)
        .bind(names::key(name))
        .bind(now)
        .bind(account_id)
        .execute(&mut *tx)
        .await;
    match updated {
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Ok(Renamed::NameTaken),
        other => other?,
    };
    sqlx::query("INSERT INTO name_history (account_id, name, until) VALUES (?, ?, ?)").bind(account_id).bind(&old).bind(now).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Renamed::Done)
}

pub async fn refresh_identity_label(db: &SqlitePool, identity: &crate::flow::Identity) -> sqlx::Result<()> {
    if let Some(label) = &identity.label {
        sqlx::query("UPDATE identities SET label = ? WHERE provider = ? AND subject = ? AND label IS NOT ?")
            .bind(label).bind(identity.provider.key()).bind(&identity.subject).bind(label).execute(db).await?;
    }
    Ok(())
}

/// Linked identities, including the subject used for provider profile URLs.
pub async fn identities(db: &SqlitePool, account_id: &str) -> sqlx::Result<Vec<crate::flow::Identity>> {
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as("SELECT provider, subject, label FROM identities WHERE account_id = ? ORDER BY provider")
        .bind(account_id).fetch_all(db).await?;
    Ok(rows.into_iter().filter_map(|(key, subject, label)| {
        Some(crate::flow::Identity { provider: Provider::from_key(&key)?, subject, label })
    }).collect())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Linked {
    Added,
    Already,
    /// The identity belongs to another account. Which one is not said.
    Elsewhere,
    /// The account has another identity of this provider.
    ProviderTaken,
}

pub async fn link_identity(db: &SqlitePool, account_id: &str, provider: Provider, subject: &str, label: Option<&str>) -> sqlx::Result<Linked> {
    let mut tx = db.begin().await?;
    let owner: Option<(String,)> = sqlx::query_as("SELECT account_id FROM identities WHERE provider = ? AND subject = ?")
        .bind(provider.key())
        .bind(subject)
        .fetch_optional(&mut *tx)
        .await?;
    match owner {
        Some((owner,)) if owner == account_id => {
            if let Some(label) = label {
                sqlx::query("UPDATE identities SET label = ? WHERE account_id = ? AND provider = ? AND subject = ?")
                    .bind(label).bind(account_id).bind(provider.key()).bind(subject).execute(&mut *tx).await?;
                tx.commit().await?;
            }
            return Ok(Linked::Already);
        }
        Some(_) => return Ok(Linked::Elsewhere),
        None => {}
    }
    let inserted = sqlx::query("INSERT INTO identities (provider, subject, account_id, linked_at, label) VALUES (?, ?, ?, ?, ?)")
        .bind(provider.key())
        .bind(subject)
        .bind(account_id)
        .bind(now())
        .bind(label)
        .execute(&mut *tx)
        .await;
    match inserted {
        // Both unique constraints land here; the first was ruled out above, in this transaction.
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Ok(Linked::ProviderTaken),
        other => other?,
    };
    tx.commit().await?;
    Ok(Linked::Added)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Removed {
    Done,
    /// An account with no provider could never be signed in to.
    LastOne,
    NotLinked,
}

pub async fn remove_identity(db: &SqlitePool, account_id: &str, provider: Provider) -> sqlx::Result<Removed> {
    let mut tx = db.begin().await?;
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM identities WHERE account_id = ?").bind(account_id).fetch_one(&mut *tx).await?;
    let linked: Option<(i64,)> = sqlx::query_as("SELECT 1 FROM identities WHERE account_id = ? AND provider = ?")
        .bind(account_id)
        .bind(provider.key())
        .fetch_optional(&mut *tx)
        .await?;
    if linked.is_none() {
        return Ok(Removed::NotLinked);
    }
    if count <= 1 {
        return Ok(Removed::LastOne);
    }
    sqlx::query("DELETE FROM identities WHERE account_id = ? AND provider = ?").bind(account_id).bind(provider.key()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Removed::Done)
}

pub struct AppSession {
    /// Hex of the token's hash, so a page can name a session without holding its token.
    pub id: String,
    pub label: String,
    pub last_used: i64,
}

pub async fn app_sessions(db: &SqlitePool, account_id: &str) -> sqlx::Result<Vec<AppSession>> {
    let rows: Vec<(Vec<u8>, String, i64)> = sqlx::query_as(
        "SELECT token_hash, label, last_used FROM sessions WHERE account_id = ? AND kind = 'app' AND expires_at > ? ORDER BY last_used DESC",
    )
    .bind(account_id)
    .bind(now())
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(hash, label, last_used)| AppSession { id: hex(&hash), label, last_used }).collect())
}

pub async fn revoke_app_session(db: &SqlitePool, account_id: &str, id: &str) -> sqlx::Result<bool> {
    let Some(hash) = unhex(id) else { return Ok(false) };
    let deleted = sqlx::query("DELETE FROM sessions WHERE token_hash = ? AND account_id = ? AND kind = 'app'")
        .bind(hash)
        .bind(account_id)
        .execute(db)
        .await?;
    Ok(deleted.rows_affected() > 0)
}

pub async fn revoke_app_sessions(db: &SqlitePool, account_id: &str) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM sessions WHERE account_id = ? AND kind = 'app'").bind(account_id).execute(db).await?.rows_affected())
}

/// Cascades to identities, sessions, codes and name history.
pub async fn delete_account(db: &SqlitePool, account_id: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query("DELETE FROM accounts WHERE id = ?").bind(account_id).execute(db).await?.rows_affected() > 0)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod account_tests {
    use super::*;

    async fn ada() -> (SqlitePool, String) {
        let db = open_in_memory().await.unwrap();
        let Created::Account(account) = create_account(&db, Provider::Steam, "1", None, "Ada").await.unwrap() else { panic!() };
        (db, account.id)
    }

    #[tokio::test]
    async fn a_rename_starts_the_cooldown_and_frees_the_old_name() {
        let (db, id) = ada().await;
        assert_eq!(rename(&db, &id, "Ada").await.unwrap(), Renamed::Unchanged);
        assert_eq!(next_rename(&db, &id).await.unwrap(), None);
        assert_eq!(rename(&db, &id, "Grace").await.unwrap(), Renamed::Done);
        assert!(!name_taken(&db, "ada").await.unwrap());
        assert!(matches!(rename(&db, &id, "Ada").await.unwrap(), Renamed::TooSoon { .. }));
        assert!(next_rename(&db, &id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_rename_onto_another_accounts_name_is_refused() {
        let (db, id) = ada().await;
        create_account(&db, Provider::Steam, "2", None, "Grace").await.unwrap();
        assert_eq!(rename(&db, &id, "GRACE").await.unwrap(), Renamed::NameTaken);
        assert!(!name_taken_by_another(&db, "ADA", &id).await.unwrap(), "its own name in another case is free to it");
    }

    #[tokio::test]
    async fn linking_and_removing_keep_one_provider_at_least() {
        let (db, id) = ada().await;
        assert_eq!(remove_identity(&db, &id, Provider::Steam).await.unwrap(), Removed::LastOne);
        assert_eq!(link_identity(&db, &id, Provider::Google, "g", None).await.unwrap(), Linked::Added);
        assert_eq!(link_identity(&db, &id, Provider::Google, "g", None).await.unwrap(), Linked::Already);
        assert_eq!(link_identity(&db, &id, Provider::Google, "another", None).await.unwrap(), Linked::ProviderTaken);
        create_account(&db, Provider::Playtest, "grace", None, "grace").await.unwrap();
        assert_eq!(link_identity(&db, &id, Provider::Playtest, "grace", None).await.unwrap(), Linked::Elsewhere);
        assert_eq!(identities(&db, &id).await.unwrap().iter().map(|identity| identity.provider.key()).collect::<Vec<_>>(), ["google", "steam"]);
        assert_eq!(remove_identity(&db, &id, Provider::Steam).await.unwrap(), Removed::Done);
        assert_eq!(remove_identity(&db, &id, Provider::Steam).await.unwrap(), Removed::NotLinked);
    }

    #[tokio::test]
    async fn sessions_are_listed_and_revoked_by_their_hash() {
        let (db, id) = ada().await;
        let token = create_app_session(&db, &id, "Laptop").await.unwrap();
        create_app_session(&db, &id, "Desktop").await.unwrap();
        let listed = app_sessions(&db, &id).await.unwrap();
        assert_eq!(listed.len(), 2);
        let laptop = listed.iter().find(|session| session.label == "Laptop").unwrap();
        assert!(!revoke_app_session(&db, "someone-else", &laptop.id).await.unwrap());
        assert!(revoke_app_session(&db, &id, &laptop.id).await.unwrap());
        assert!(app_session_account(&db, &token).await.unwrap().is_none());
        assert_eq!(revoke_app_sessions(&db, &id).await.unwrap(), 1);
        assert!(!revoke_app_session(&db, &id, "zz").await.unwrap());
    }

    #[tokio::test]
    async fn deleting_an_account_takes_everything_with_it() {
        let (db, id) = ada().await;
        let token = create_app_session(&db, &id, "Laptop").await.unwrap();
        let code = issue_web_code(&db, &id, None).await.unwrap();
        assert!(delete_account(&db, &id).await.unwrap());
        assert!(app_session_account(&db, &token).await.unwrap().is_none());
        assert!(redeem_web_code(&db, &code).await.unwrap().is_none());
        assert!(account_for_identity(&db, Provider::Steam, "1").await.unwrap().is_none());
        assert!(!name_taken(&db, "Ada").await.unwrap());
    }

    #[tokio::test]
    async fn a_web_code_is_good_once_and_only_as_a_web_code() {
        let (db, id) = ada().await;
        let code = issue_web_code(&db, &id, None).await.unwrap();
        assert_eq!(redeem_app_code(&db, &code, "anything").await.unwrap(), None);
        let code = issue_web_code(&db, &id, None).await.unwrap();
        assert_eq!(redeem_web_code(&db, &code).await.unwrap(), Some((id.clone(), None)));
        assert_eq!(redeem_web_code(&db, &code).await.unwrap(), None);
        let session = create_web_session(&db, &id, None).await.unwrap();
        assert_eq!(web_session_account(&db, &session).await.unwrap().map(|account| account.id), Some(id));
        assert!(app_session_account(&db, &session).await.unwrap().is_none(), "a web session is no app session");
    }
}
