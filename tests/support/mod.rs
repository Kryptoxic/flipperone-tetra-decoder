//! Helpers shared by the test binaries, each of which includes this with `mod support;`.

// Every test binary compiles its own copy and uses only part of it.
#![allow(dead_code, unused_imports)]

pub mod air;
pub mod follow;
pub mod panel;
pub mod receive;
pub mod scratch;
pub mod source;
#[cfg(feature = "voice")]
pub mod tones;
pub mod tunable;
pub mod tx;

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::SeedableRng;

/// A random generator that gives the same numbers on every machine and in every run. The seed is
/// printed, and the test harness shows it when the test fails.
pub fn rng(seed: u64) -> ChaCha8Rng {
    println!("random seed: {seed}");
    ChaCha8Rng::seed_from_u64(seed)
}

/// Fails unless `actual` is within `tolerance` of `expected`. Not-a-number is never close.
#[track_caller]
pub fn assert_close(actual: f64, expected: f64, tolerance: f64) {
    let difference = (actual - expected).abs();
    assert!(
        difference <= tolerance,
        "{actual} is not within {tolerance} of {expected}: off by {difference}"
    );
}
