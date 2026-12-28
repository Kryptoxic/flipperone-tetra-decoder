// Ported from Rust-TETRA-Decoder 12780f6, tests/lower_mac_scramble.rs.
//! Golden-vector parity and property coverage for `lower_mac::scramble`,
//! through the public API only.
//!
//! `src/lower_mac/scramble.rs`'s own inline suite already checks a hand
//! workable two-bit LFSR trace, the full 32-bit keystream against the Python
//! reference, the first shared golden vector, involution + soft/hard
//! agreement over every real block length, and a couple of edge cases. This
//! file replays **every** `scramb_get_init` / `scramb_bits` / `scramb_soft`
//! vector in the shared fixture (the inline suite only spot-checks one), and
//! generalizes involution / soft-hard consistency into `proptest` properties
//! over arbitrary seeds and lengths rather than the fixed block lengths the
//! inline suite uses.

mod common;

use common::m3_vectors::M3Vectors;
use proptest::prelude::*;
use tetra::lower_mac::hard_decide;
use tetra::lower_mac::scramble::{scramb_get_init, scrambled_bits, scrambled_soft};

// ---------------------------------------------------------------------------
// Golden vectors: every entry of each category
// ---------------------------------------------------------------------------

#[test]
fn every_scramb_get_init_vector_matches_bit_for_bit() {
    let vectors = M3Vectors::load();
    let cases = vectors.scramb_get_init();
    assert_eq!(cases.len(), 5, "unexpected scramb_get_init vector count");
    for (i, v) in cases.iter().enumerate() {
        assert_eq!(
            scramb_get_init(v.mcc, v.mnc, v.colour),
            v.init,
            "scramb_get_init vector {i}: mcc={} mnc={} colour={}",
            v.mcc,
            v.mnc,
            v.colour
        );
    }
}

#[test]
fn every_scramb_bits_vector_matches_bit_for_bit() {
    let vectors = M3Vectors::load();
    let cases = vectors.scramb_bits();
    assert_eq!(cases.len(), 16, "unexpected scramb_bits vector count");
    for (i, v) in cases.iter().enumerate() {
        assert_eq!(
            scrambled_bits(v.init, &v.bits),
            v.out,
            "scramb_bits vector {i} (init {:#x}, len {})",
            v.init,
            v.bits.len()
        );
    }
}

#[test]
fn every_scramb_soft_vector_matches_bit_for_bit() {
    let vectors = M3Vectors::load();
    let cases = vectors.scramb_soft();
    assert_eq!(cases.len(), 16, "unexpected scramb_soft vector count");
    for (i, v) in cases.iter().enumerate() {
        assert_eq!(
            scrambled_soft(v.init, &v.soft),
            v.out,
            "scramb_soft vector {i} (init {:#x}, len {})",
            v.init,
            v.soft.len()
        );
    }
}

// ---------------------------------------------------------------------------
// Property tests
// ---------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Hard scrambling is an involution for *any* seed and bit length, not
    /// just the real TETRA block lengths the inline suite checks.
    #[test]
    fn hard_scrambling_is_an_involution_for_any_seed_and_length(
        init in any::<u32>(),
        bits in proptest::collection::vec(0u8..=1, 0..600),
    ) {
        let scrambled = scrambled_bits(init, &bits);
        prop_assert_eq!(scrambled.len(), bits.len());
        let restored = scrambled_bits(init, &scrambled);
        prop_assert_eq!(restored, bits);
    }

    /// Soft scrambling is likewise an involution for any seed/length, and its
    /// hard decision agrees with scrambling the already-hard-decided input —
    /// generalizing the inline suite's fixed 216-bit, fixed-seed check.
    #[test]
    fn soft_hard_consistency_for_any_seed_and_length(
        init in any::<u32>(),
        hard_bits in proptest::collection::vec(0u8..=1, 0..600),
    ) {
        // Confidently-signed soft values with no erasures, so the hard
        // decision of the *unscrambled* soft form reproduces `hard_bits`
        // exactly (an erasure's hard decision is defined as 0 regardless of
        // the original bit, which would break that reproduction and is not
        // what this property is about).
        let soft: Vec<i16> = hard_bits
            .iter()
            .map(|&b| if b == 0 { 100 } else { -100 })
            .collect();

        // Involution.
        let scrambled_soft_bits = scrambled_soft(init, &soft);
        prop_assert_eq!(scrambled_soft(init, &scrambled_soft_bits), soft.clone());

        // Soft/hard consistency: hard-deciding the scrambled soft bits
        // equals hard-scrambling the hard-decided input.
        let decided: Vec<u8> = scrambled_soft_bits.iter().copied().map(hard_decide).collect();
        let scrambled_hard = scrambled_bits(init, &hard_bits);
        prop_assert_eq!(decided, scrambled_hard);
    }
}
