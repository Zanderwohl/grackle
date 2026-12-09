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
pub async fn create_account(db: &SqlitePool, provider: Provider, subject: &str, name: &str) -> sqlx::Result<Created> {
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
    sqlx::query("INSERT INTO identities (provider, subject, account_id, linked_at) VALUES (?, ?, ?, ?)")
        .bind(provider.key())
        .bind(subject)
        .bind(&id)
        .bind(now)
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
