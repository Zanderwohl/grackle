//! A game server's Ed25519 key, which join tickets name as their audience, so a ticket taken by
//! one server cannot be played on another. Kept as `server-key.toml` in the live config folder;
//! a server with no such folder makes one for the run.

use std::path::Path;

use auth_token::{SigningKey, VerifyingKey};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

pub const FILE: &str = "server-key.toml";

#[derive(Resource, Clone)]
pub struct ServerKey(pub SigningKey);

impl ServerKey {
    pub fn fresh() -> Self {
        ServerKey(SigningKey::from_bytes(&rand::random()))
    }

    pub fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    /// Reads the folder's key, or writes a new one there. A file that will not read is an error,
    /// not replaced, since replacing it would turn away every ticket fetched for the old key.
    pub fn in_folder(dir: &Path) -> Result<Self, String> {
        let path = dir.join(FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let file: KeyFile = toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
                let seed: [u8; 32] = B64
                    .decode(file.seed.trim())
                    .ok()
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or_else(|| format!("{}: the seed is not 32 bytes of base64url", path.display()))?;
                Ok(ServerKey(SigningKey::from_bytes(&seed)))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let key = ServerKey::fresh();
                std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
                let text = format!(
                    "# This server's private key. Join tickets are fetched for its public half, so replacing it\n\
                     # turns away nobody but players mid-join. Keep it private.\n{}",
                    toml::to_string(&KeyFile { seed: B64.encode(key.0.to_bytes()) }).expect("a key file serializes")
                );
                write_private(&path, &text).map_err(|error| format!("{}: {error}", path.display()))?;
                info!("Made a new server key in {}", path.display());
                Ok(key)
            }
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct KeyFile {
    seed: String,
}

#[cfg(unix)]
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(text.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    std::fs::write(path, text)
}

/// What a server signs to show it holds the key it claims: the client's nonce, then the key.
pub fn signed_bytes(nonce: &[u8; 32], key: &[u8; 32]) -> Vec<u8> {
    [&b"grackle-server-hello:"[..], nonce, key].concat()
}

/// The client's check of a server's hello.
pub fn holds_key(nonce: &[u8; 32], key: &[u8; 32], signature: &[u8]) -> bool {
    let (Ok(public), Ok(signature)) = (VerifyingKey::from_bytes(key), auth_token::Signature::from_slice(signature)) else { return false };
    public.verify_strict(&signed_bytes(nonce, key), &signature).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use auth_token::Signer;

    #[test]
    fn a_folder_keeps_its_key_and_refuses_a_bad_one() {
        let dir = std::env::temp_dir().join(format!("grackle-server-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = ServerKey::in_folder(&dir).unwrap();
        assert_eq!(ServerKey::in_folder(&dir).unwrap().public(), first.public());
        std::fs::write(dir.join(FILE), "seed = \"short\"\n").unwrap();
        assert!(ServerKey::in_folder(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_hello_proves_the_key_only_for_its_own_nonce() {
        let (key, other) = (ServerKey::fresh(), ServerKey::fresh());
        let nonce = [7u8; 32];
        let signature = key.0.sign(&signed_bytes(&nonce, &key.public())).to_bytes();
        assert!(holds_key(&nonce, &key.public(), &signature));
        assert!(!holds_key(&[8u8; 32], &key.public(), &signature), "another nonce");
        assert!(!holds_key(&nonce, &other.public(), &signature), "a key the server does not hold");
    }
}
