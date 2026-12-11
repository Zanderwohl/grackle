//! The numbers a weapon's formulas draw, on the authority only
//! ([documentation/weapon-formulas.md](../../documentation/weapon-formulas.md)).
//!
//! Each player has a stream: BLAKE3 keyed by a secret rolled at startup, over the player and a
//! count of their draws. No client knows the secret, so none can predict where its next shot
//! strays and aim to cancel it; an invertible mix would let a client recover the secret from a few
//! tracers. A stream per player keeps one body's draws independent of the order other shots are
//! handled in.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use crate::common::damage::PlayerId;

#[derive(Resource, Clone, Debug)]
pub struct ShotRandom {
    secret: [u8; 32],
    drawn: HashMap<u64, u64>,
}

impl Default for ShotRandom {
    fn default() -> Self {
        ShotRandom { secret: rand::random(), drawn: HashMap::default() }
    }
}

impl ShotRandom {
    /// For tests, which need the same numbers each run.
    pub fn with_secret(seed: u64) -> Self {
        let mut secret = [0; 32];
        secret[..8].copy_from_slice(&seed.to_le_bytes());
        ShotRandom { secret, drawn: HashMap::default() }
    }

    /// A player's id, or for a body without one, its entity bits.
    pub fn stream(&mut self, shooter: u64) -> impl FnMut() -> f64 + '_ {
        let secret = self.secret;
        let drawn = self.drawn.entry(shooter).or_default();
        move || {
            let n = *drawn;
            *drawn += 1;
            let mut message = [0; 16];
            message[..8].copy_from_slice(&shooter.to_le_bytes());
            message[8..].copy_from_slice(&n.to_le_bytes());
            let hash = blake3::keyed_hash(&secret, &message);
            unit(u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("a hash is 32 bytes")))
        }
    }

    pub fn shooter(id: Option<&PlayerId>, entity: Entity) -> u64 {
        id.map_or(entity.to_bits() | 1 << 63, |id| id.0)
    }
}

/// The top 53 bits, so every value is exact and below 1.
fn unit(bits: u64) -> f64 {
    (bits >> 11) as f64 / (1u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_player_has_a_stream_of_their_own() {
        let mut random = ShotRandom::with_secret(7);
        let first: Vec<f64> = (0..4).map(|_| random.stream(1)()).collect();
        let _ = random.stream(2)();
        let mut again = ShotRandom::with_secret(7);
        let replayed: Vec<f64> = (0..4).map(|_| again.stream(1)()).collect();
        assert_eq!(first, replayed, "another player's draw moved this one's stream");
        assert!(first.iter().all(|n| (0.0..1.0).contains(n)));
        assert_ne!(first[0], first[1]);
        assert_ne!(ShotRandom::with_secret(8).stream(1)(), first[0], "the secret changes nothing");
    }

    /// Fails if any quarter of the range gets more than 10% more or fewer draws than its share.
    #[test]
    fn the_draws_spread_evenly() {
        let mut random = ShotRandom::with_secret(3);
        let mut stream = random.stream(9);
        let mut quarters = [0; 4];
        for _ in 0..4000 {
            quarters[(stream() * 4.0) as usize] += 1;
        }
        assert!(quarters.iter().all(|&n| (900..1100).contains(&n)), "{quarters:?}");
    }
}
