// Ported from Rust-TETRA-Decoder 12780f6, tests/lower_mac_crc.rs.
//! Golden-vector parity and round-trip coverage for `lower_mac::crc`, through
//! the public API only.
//!
//! `src/lower_mac/crc.rs` already carries an extensive inline suite (single
//! hand-computed values, an independent Python-formula transcription cross
//! checked on pseudorandom data, per-block-type CRC placement, every
//! single-bit-flip on one 60-bit block). This file adds the one thing that
//! suite cannot do without a fixture: replaying **every** `crc16` vector
//! recorded from the actual Python original
//! (`tests/fixtures/m3/lower_mac_vectors.json`), plus a `proptest`
//! generalization of the single-bit-flip-detection property across random
//! data and two independent random lengths.

mod common;

use common::m3_vectors::M3Vectors;
use proptest::prelude::*;
use tetra::lower_mac::crc::{append_crc, check, crc16_ccitt_bits};

/// Deterministic LCG (Numerical Recipes constants), independent of every
/// other test file's copy and of `crc.rs`'s own inline one.
struct Lcg(u32);

impl Lcg {
    fn new(seed: u32) -> Self {
        Self(seed)
    }

    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0
    }

    fn bit(&mut self) -> u8 {
        u8::try_from(self.next_u32() & 1).expect("1 bit fits in u8")
    }
}

// ---------------------------------------------------------------------------
// Golden vectors: every `crc16` entry
// ---------------------------------------------------------------------------

#[test]
fn every_crc16_golden_vector_matches_bit_for_bit() {
    let vectors = M3Vectors::load();
    let cases = vectors.crc16();
    assert_eq!(cases.len(), 6, "unexpected crc16 vector count");
    for (i, v) in cases.iter().enumerate() {
        assert_eq!(
            crc16_ccitt_bits(&v.bits),
            v.crc,
            "crc16 vector {i} (len {}) disagrees with the Python original",
            v.bits.len()
        );
    }
}

// ---------------------------------------------------------------------------
// append_crc -> check round-trip at the real TETRA type-1 lengths
// ---------------------------------------------------------------------------

#[test]
fn append_crc_then_check_round_trips_at_every_real_type1_length() {
    // The four block types with a CRC-16, per `BlockParams::type1_bits`
    // (BSCH/SB1 = 60, SB2/NDB = 124, SCH/HU = 92, SCH/F = 268).
    let mut rng = Lcg::new(0xC0FF_EE01);
    for &len in &[60usize, 124, 92, 268] {
        let data: Vec<u8> = (0..len).map(|_| rng.bit()).collect();
        let block = append_crc(&data);
        assert_eq!(block.len(), len + 16, "len {len}");
        assert!(
            check(&block, len),
            "len {len}: freshly appended CRC must check out"
        );
    }
}

// ---------------------------------------------------------------------------
// Property tests
// ---------------------------------------------------------------------------

/// Strategy for a random bit vector of bounded length.
fn bits_strategy(
    len: impl Into<proptest::collection::SizeRange>,
) -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(0u8..=1, len)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Any single-bit flip anywhere in an `append_crc` output — payload or
    /// CRC field — must be detected.
    #[test]
    fn any_single_bit_flip_in_append_crc_output_is_detected(
        data in bits_strategy(0..300),
    ) {
        let block = append_crc(&data);
        prop_assert!(check(&block, data.len()), "clean block must check out");
        for i in 0..block.len() {
            let mut bad = block.clone();
            bad[i] ^= 1;
            prop_assert!(!check(&bad, data.len()), "flip at bit {i} went undetected");
        }
    }

    /// Two independently random, distinct-length inputs each round-trip
    /// through `append_crc` -> `check` correctly, so the code path is
    /// exercised at more than one length per property-test case (rather than
    /// only ever checking a single length in isolation).
    #[test]
    fn two_random_length_inputs_round_trip_independently(
        len_a in 1usize..400,
        len_b in 1usize..400,
        seed in any::<u32>(),
    ) {
        prop_assume!(len_a != len_b);
        let mut rng = Lcg::new(seed);
        let data_a: Vec<u8> = (0..len_a).map(|_| rng.bit()).collect();
        let data_b: Vec<u8> = (0..len_b).map(|_| rng.bit()).collect();

        let block_a = append_crc(&data_a);
        let block_b = append_crc(&data_b);
        prop_assert!(check(&block_a, len_a), "block A must check out at its own length");
        prop_assert!(check(&block_b, len_b), "block B must check out at its own length");
    }
}
