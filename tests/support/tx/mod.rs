//! A synthetic TETRA transmitter, and the channel between it and the receiver.
//!
//! Everything here is written from EN 300 392-2 and uses **nothing from `src/`**. A receiver tested
//! with its own constants proves only that a mistake is consistent.
//!
//! It makes numbers in memory. Nothing in this project can send them anywhere.

pub mod burst;
pub mod channel;
pub mod coding;
pub mod messages;
pub mod modulator;
pub mod network;
pub mod script;
pub mod speech;
pub mod stories;
pub mod theory;

pub use burst::{NormalSequence, normal_burst, sync_burst};
pub use channel::{Carrier, Fading, Scene, Stream};
pub use modulator::Modulator;
pub use network::{Downlink, Site, SlotContent};

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::RngCore;

/// Symbols per second, clause 5.3.
pub const SYMBOL_RATE: f64 = 18_000.0;

/// Random bits, one per byte.
pub fn random_bits(rng: &mut ChaCha8Rng, count: usize) -> Vec<u8> {
    let mut bits = Vec::with_capacity(count);
    while bits.len() < count {
        let word = rng.next_u64();
        let take = (count - bits.len()).min(64);
        bits.extend((0..take).map(|i| (word >> i & 1) as u8));
    }
    bits
}

/// A uniform number in `[0, 1)`.
pub fn uniform(rng: &mut ChaCha8Rng) -> f64 {
    (rng.next_u64() >> 11) as f64 / (1_u64 << 53) as f64
}
