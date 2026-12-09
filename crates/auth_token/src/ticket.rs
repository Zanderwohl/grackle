//! Join tickets: compact JWS with EdDSA (Ed25519) only, signed by the auth service and checked by
//! a game server against the service's public keys.
//!
//! Written out rather than taken from a general JWT library, so there is one algorithm and no
//! `alg` header can talk the checker into another, and so it builds for wasm with no C.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey};
use serde::{Deserialize, Serialize};

use crate::jwks::KeySet;
use crate::url::AuthUrl;

/// How long the service makes a ticket last.
pub const TICKET_SECONDS: i64 = 5 * 60;
/// A ticket lasting longer than this is refused whoever signed it, so a misconfigured or
/// compromised service cannot hand out tickets a hostile server could replay for days.
pub const LONGEST_TICKET_SECONDS: i64 = 10 * 60;
/// How far apart the service's clock and a game server's may be.
pub const CLOCK_SKEW_SECONDS: i64 = 30;

/// Checked before any decoding; a real ticket is about 500 bytes.
const LONGEST_TICKET_BYTES: usize = 4096;

const ALGORITHM: &str = "EdDSA";
const AUDIENCE_PREFIX: &str = "grackle-server:";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TicketClaims {
    /// The service's [`AuthUrl`], as text.
    pub iss: String,
    /// The account id.
    pub sub: String,
    /// The account's name when the ticket was issued.
    pub name: String,
    /// The one game server this ticket is for: [`server_audience`] of its key.
    pub aud: String,
    /// Unix seconds.
    pub iat: i64,
    /// Unix seconds.
    pub exp: i64,
    pub jti: String,
}

#[derive(Serialize, Deserialize)]
struct Header {
    alg: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    typ: Option<String>,
    kid: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TicketError {
    #[error("the ticket is not a well-formed token")]
    Malformed,
    #[error("the ticket is signed with {0:?}, not EdDSA")]
    Algorithm(String),
    /// The caller may fetch the key set again and retry, within [`crate::KeyCache`]'s limits.
    #[error("the ticket is signed with a key the service does not publish: {kid}")]
    UnknownKey { kid: String },
    #[error("the ticket's signature does not verify")]
    Signature,
    #[error("the ticket is from {found}, not {expected}")]
    Issuer { expected: String, found: String },
    #[error("the ticket is for another server")]
    Audience,
    #[error("the ticket has expired")]
    Expired,
    #[error("the ticket is dated in the future")]
    NotYetValid,
    #[error("the ticket lasts longer than any ticket may")]
    TooLong,
}

/// The audience a ticket names for a server with this Ed25519 public key.
pub fn server_audience(server_key: &[u8; 32]) -> String {
    format!("{AUDIENCE_PREFIX}{}", B64.encode(server_key))
}

/// The service's half. `kid` is the published id of `key`.
pub fn sign_ticket(claims: &TicketClaims, kid: &str, key: &SigningKey) -> String {
    let header = Header { alg: ALGORITHM.to_string(), typ: Some("JWT".to_string()), kid: kid.to_string() };
    let header = B64.encode(serde_json::to_vec(&header).expect("a header serializes"));
    let claims = B64.encode(serde_json::to_vec(claims).expect("claims serialize"));
    let signed = format!("{header}.{claims}");
    let signature = B64.encode(key.sign(signed.as_bytes()).to_bytes());
    format!("{signed}.{signature}")
}

/// A game server's half: the ticket's claims if it was signed by a key in `keys`, by `issuer`, for
/// `audience`, and is in date at `now` (Unix seconds).
pub fn check_ticket(token: &str, keys: &KeySet, issuer: &AuthUrl, audience: &str, now: i64) -> Result<TicketClaims, TicketError> {
    if token.len() > LONGEST_TICKET_BYTES {
        return Err(TicketError::Malformed);
    }
    let mut parts = token.split('.');
    let (Some(header_part), Some(claims_part), Some(signature_part), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(TicketError::Malformed);
    };

    let header: Header = decode_json(header_part)?;
    if header.alg != ALGORITHM {
        return Err(TicketError::Algorithm(header.alg));
    }
    let key = keys.get(&header.kid).ok_or_else(|| TicketError::UnknownKey { kid: header.kid.clone() })?;
    let signature = B64.decode(signature_part).map_err(|_| TicketError::Malformed)?;
    let signature = Signature::from_slice(&signature).map_err(|_| TicketError::Malformed)?;
    // The signed bytes are the two parts as sent, not re-encoded, since JSON has many spellings.
    let signed_len = header_part.len() + 1 + claims_part.len();
    key.verify_strict(&token.as_bytes()[..signed_len], &signature).map_err(|_| TicketError::Signature)?;

    let claims: TicketClaims = decode_json(claims_part)?;
    if claims.iss != issuer.as_str() {
        return Err(TicketError::Issuer { expected: issuer.to_string(), found: claims.iss });
    }
    if claims.aud != audience {
        return Err(TicketError::Audience);
    }
    if claims.exp.saturating_sub(claims.iat) > LONGEST_TICKET_SECONDS {
        return Err(TicketError::TooLong);
    }
    if claims.iat > now.saturating_add(CLOCK_SKEW_SECONDS) {
        return Err(TicketError::NotYetValid);
    }
    if now >= claims.exp.saturating_add(CLOCK_SKEW_SECONDS) {
        return Err(TicketError::Expired);
    }
    Ok(claims)
}

fn decode_json<T: for<'de> Deserialize<'de>>(part: &str) -> Result<T, TicketError> {
    let bytes = B64.decode(part).map_err(|_| TicketError::Malformed)?;
    serde_json::from_slice(&bytes).map_err(|_| TicketError::Malformed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jwks::Jwks;

    const NOW: i64 = 1_765_300_000;
    const KID: &str = "2026-12";

    fn service_key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    fn issuer() -> AuthUrl {
        AuthUrl::parse("https://accounts.dev.grackle.pikaia.space").unwrap()
    }

    fn audience() -> String {
        server_audience(&[3; 32])
    }

    fn keys() -> KeySet {
        KeySet::from_jwks(&Jwks::of(&[(KID, service_key().verifying_key())]))
    }

    fn claims() -> TicketClaims {
        TicketClaims {
            iss: issuer().to_string(),
            sub: "0193b3f2-0000-7000-8000-000000000000".to_string(),
            name: "Ada".to_string(),
            aud: audience(),
            iat: NOW,
            exp: NOW + TICKET_SECONDS,
            jti: "j1".to_string(),
        }
    }

    fn check(token: &str, now: i64) -> Result<TicketClaims, TicketError> {
        check_ticket(token, &keys(), &issuer(), &audience(), now)
    }

    #[test]
    fn a_ticket_the_service_signed_checks_out() {
        let token = sign_ticket(&claims(), KID, &service_key());
        assert_eq!(check(&token, NOW + 1), Ok(claims()));
    }

    #[test]
    fn a_ticket_is_good_only_within_its_dates_and_the_skew() {
        let token = sign_ticket(&claims(), KID, &service_key());
        assert!(check(&token, NOW + TICKET_SECONDS + CLOCK_SKEW_SECONDS - 1).is_ok());
        assert_eq!(check(&token, NOW + TICKET_SECONDS + CLOCK_SKEW_SECONDS), Err(TicketError::Expired));
        assert!(check(&token, NOW - CLOCK_SKEW_SECONDS).is_ok());
        assert_eq!(check(&token, NOW - CLOCK_SKEW_SECONDS - 1), Err(TicketError::NotYetValid));
    }

    #[test]
    fn a_ticket_for_another_server_or_service_is_refused() {
        let token = sign_ticket(&TicketClaims { aud: server_audience(&[4; 32]), ..claims() }, KID, &service_key());
        assert_eq!(check(&token, NOW), Err(TicketError::Audience));

        let elsewhere = TicketClaims { iss: "https://auth.example.org".to_string(), ..claims() };
        let token = sign_ticket(&elsewhere, KID, &service_key());
        assert!(matches!(check(&token, NOW), Err(TicketError::Issuer { .. })));
    }

    #[test]
    fn a_ticket_signed_by_another_key_is_refused() {
        let token = sign_ticket(&claims(), KID, &SigningKey::from_bytes(&[8; 32]));
        assert_eq!(check(&token, NOW), Err(TicketError::Signature));

        let token = sign_ticket(&claims(), "rotated-away", &service_key());
        assert_eq!(check(&token, NOW), Err(TicketError::UnknownKey { kid: "rotated-away".to_string() }));
    }

    #[test]
    fn changing_any_claim_breaks_the_signature() {
        let token = sign_ticket(&claims(), KID, &service_key());
        let [header, _, signature]: [&str; 3] = token.split('.').collect::<Vec<_>>().try_into().unwrap();
        let forged = B64.encode(serde_json::to_vec(&TicketClaims { name: "Mallory".to_string(), ..claims() }).unwrap());
        assert_eq!(check(&format!("{header}.{forged}.{signature}"), NOW), Err(TicketError::Signature));
    }

    #[test]
    fn only_eddsa_is_accepted() {
        let header = B64.encode(br#"{"alg":"none","kid":"2026-12"}"#);
        let body = B64.encode(serde_json::to_vec(&claims()).unwrap());
        assert_eq!(check(&format!("{header}.{body}."), NOW), Err(TicketError::Algorithm("none".to_string())));
        let header = B64.encode(br#"{"alg":"HS256","kid":"2026-12"}"#);
        assert_eq!(check(&format!("{header}.{body}.AAAA"), NOW), Err(TicketError::Algorithm("HS256".to_string())));
    }

    #[test]
    fn a_ticket_that_lasts_too_long_is_refused_though_signed() {
        let long = TicketClaims { exp: NOW + LONGEST_TICKET_SECONDS + 1, ..claims() };
        assert_eq!(check(&sign_ticket(&long, KID, &service_key()), NOW), Err(TicketError::TooLong));
    }

    #[test]
    fn malformed_tokens_are_refused_without_panicking() {
        let token = sign_ticket(&claims(), KID, &service_key());
        for bad in [String::new(), "a.b".to_string(), "a.b.c.d".to_string(), format!("{token}."), "!!.!!.!!".to_string(), "x".repeat(5000)] {
            assert_eq!(check(&bad, NOW), Err(TicketError::Malformed), "{bad:.40}");
        }
    }
}
