use std::collections::BTreeMap;

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

/// At most this often a key set is fetched again for a ticket naming a key it lacks, so a flood of
/// tickets with made-up key ids cannot make a game server flood the service.
pub const REFETCH_SECONDS: i64 = 60;
/// A key set is fetched again this often anyway, so a key the service stops publishing stops being
/// trusted within the hour.
pub const REFRESH_SECONDS: i64 = 60 * 60;

/// What `/.well-known/jwks.json` serves (RFC 7517, with RFC 8037's Ed25519 keys).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Jwks {
    pub keys: Vec<Jwk>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Jwk {
    pub kty: String,
    #[serde(default)]
    pub crv: String,
    /// The public key, base64url without padding.
    #[serde(default)]
    pub x: String,
    #[serde(default)]
    pub kid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    #[serde(default, rename = "use", skip_serializing_if = "Option::is_none")]
    pub use_: Option<String>,
}

impl Jwks {
    /// The service's half: its public keys by id.
    pub fn of(keys: &[(&str, VerifyingKey)]) -> Self {
        let keys = keys
            .iter()
            .map(|(kid, key)| Jwk {
                kty: "OKP".to_string(),
                crv: "Ed25519".to_string(),
                x: B64.encode(key.as_bytes()),
                kid: kid.to_string(),
                alg: Some("EdDSA".to_string()),
                use_: Some("sig".to_string()),
            })
            .collect();
        Jwks { keys }
    }
}

/// The Ed25519 signing keys of one key set, by id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeySet {
    keys: BTreeMap<String, VerifyingKey>,
}

impl KeySet {
    /// Keeps only Ed25519 signing keys that decode. A key of another kind is not an error, since a
    /// service may publish keys for other uses beside them.
    pub fn from_jwks(jwks: &Jwks) -> Self {
        let keys = jwks
            .keys
            .iter()
            .filter(|key| key.kty == "OKP" && key.crv == "Ed25519" && !key.kid.is_empty())
            .filter(|key| key.alg.as_deref().is_none_or(|alg| alg == "EdDSA"))
            .filter(|key| key.use_.as_deref().is_none_or(|use_| use_ == "sig"))
            .filter_map(|key| {
                let bytes: [u8; 32] = B64.decode(&key.x).ok()?.try_into().ok()?;
                Some((key.kid.clone(), VerifyingKey::from_bytes(&bytes).ok()?))
            })
            .collect();
        KeySet { keys }
    }

    pub fn get(&self, kid: &str) -> Option<&VerifyingKey> {
        self.keys.get(kid)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// When a game server should fetch its auth service's key set. Holds no clock and does no I/O:
/// the caller asks [`KeyCache::should_fetch`], fetches, and reports with [`KeyCache::attempted`]
/// and [`KeyCache::store`]. Times are Unix seconds.
///
/// A failed fetch keeps the keys already stored, so a short outage of the service does not stop
/// players joining.
#[derive(Clone, Debug, Default)]
pub struct KeyCache {
    keys: KeySet,
    stored_at: Option<i64>,
    attempted_at: Option<i64>,
}

impl KeyCache {
    pub fn keys(&self) -> &KeySet {
        &self.keys
    }

    /// `missing` is the id of a key a ticket named that the set lacks, if any.
    pub fn should_fetch(&self, now: i64, missing: Option<&str>) -> bool {
        let since_attempt = self.attempted_at.map(|at| now - at);
        if since_attempt.is_some_and(|since| since < REFETCH_SECONDS) {
            return false;
        }
        match self.stored_at {
            None => true,
            Some(stored) => now - stored >= REFRESH_SECONDS || missing.is_some_and(|kid| self.keys.get(kid).is_none()),
        }
    }

    /// Call when a fetch starts, whether or not it succeeds.
    pub fn attempted(&mut self, now: i64) {
        self.attempted_at = Some(now);
    }

    pub fn store(&mut self, jwks: &Jwks, now: i64) {
        self.keys = KeySet::from_jwks(jwks);
        self.stored_at = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn key(seed: u8) -> VerifyingKey {
        SigningKey::from_bytes(&[seed; 32]).verifying_key()
    }

    #[test]
    fn a_published_key_set_reads_back() {
        let jwks = Jwks::of(&[("a", key(1)), ("b", key(2))]);
        let text = serde_json::to_string(&jwks).unwrap();
        assert!(text.contains(r#""use":"sig""#), "{text}");
        let keys = KeySet::from_jwks(&serde_json::from_str(&text).unwrap());
        assert_eq!(keys.len(), 2);
        assert_eq!(keys.get("b"), Some(&key(2)));
    }

    #[test]
    fn keys_of_other_kinds_are_passed_over() {
        let mut jwks = Jwks::of(&[("good", key(1))]);
        let rsa = Jwk { kty: "RSA".to_string(), crv: String::new(), x: String::new(), kid: "rsa".to_string(), alg: Some("RS256".to_string()), use_: None };
        let short = Jwk { x: "AAAA".to_string(), kid: "short".to_string(), ..jwks.keys[0].clone() };
        let encryption = Jwk { kid: "enc".to_string(), use_: Some("enc".to_string()), ..jwks.keys[0].clone() };
        jwks.keys.extend([rsa, short, encryption]);
        let keys = KeySet::from_jwks(&jwks);
        assert_eq!(keys.len(), 1);
        assert!(keys.get("good").is_some());
    }

    #[test]
    fn the_cache_fetches_first_then_on_a_missing_key_then_hourly() {
        let mut cache = KeyCache::default();
        assert!(cache.should_fetch(0, None));
        cache.attempted(0);
        cache.store(&Jwks::of(&[("a", key(1))]), 0);

        assert!(!cache.should_fetch(10, None));
        assert!(!cache.should_fetch(10, Some("b")), "not within a minute of the last attempt");
        assert!(!cache.should_fetch(REFETCH_SECONDS, Some("a")), "a key it has is not missing");
        assert!(cache.should_fetch(REFETCH_SECONDS, Some("b")));
        assert!(!cache.should_fetch(REFRESH_SECONDS - 1, None));
        assert!(cache.should_fetch(REFRESH_SECONDS, None));
    }

    #[test]
    fn a_failed_fetch_keeps_the_keys_and_waits_to_try_again() {
        let mut cache = KeyCache::default();
        cache.attempted(0);
        cache.store(&Jwks::of(&[("a", key(1))]), 0);
        cache.attempted(REFRESH_SECONDS);
        assert!(cache.keys().get("a").is_some());
        assert!(!cache.should_fetch(REFRESH_SECONDS + 1, Some("b")));
        assert!(cache.should_fetch(REFRESH_SECONDS + REFETCH_SECONDS, None));
    }

    #[test]
    fn a_service_that_never_answered_is_tried_once_a_minute() {
        let mut cache = KeyCache::default();
        cache.attempted(0);
        assert!(!cache.should_fetch(REFETCH_SECONDS - 1, None));
        assert!(cache.should_fetch(REFETCH_SECONDS, None));
    }
}
