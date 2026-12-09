//! What the auth service, game servers and clients agree on: which service is in force
//! ([`AuthConfig`], [`AuthUrl`]), join tickets ([`TicketClaims`], [`sign_ticket`],
//! [`check_ticket`]) and the service's public keys ([`Jwks`], [`KeySet`], [`KeyCache`]).
//!
//! No HTTP and no async: whoever fetches a key set hands it in. Builds for wasm, though only a
//! server checks tickets. The design is [documentation/auth.md](../../../documentation/auth.md).

mod config;
mod jwks;
mod ticket;
mod url;

pub use config::{AuthConfig, ConfigError};
pub use jwks::{Jwk, Jwks, KeyCache, KeySet, REFETCH_SECONDS, REFRESH_SECONDS};
pub use ticket::{
    check_ticket, server_audience, sign_ticket, TicketClaims, TicketError, CLOCK_SKEW_SECONDS, LONGEST_TICKET_SECONDS,
    TICKET_SECONDS,
};
pub use url::{AuthUrl, AuthUrlError};

pub use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
