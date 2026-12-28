// Ported from Rust-TETRA-Decoder 12780f6, tests/lower_mac_reed_muller.rs.
//! Black-box coverage of `lower_mac::reed_muller` through the public API
//! only, plus the documented Python-parity equivalence.
//!
//! `src/lower_mac/reed_muller.rs`'s own inline suite is already exhaustive on
//! the algebra: encode/decode identity over all 16384 words, every 1/2/3-bit
//! error pattern corrected exactly (sampled/exhaustive per weight), every
//! 4-bit pattern detected (never uniquely wrong), the weight distribution and
//! minimum distance, soft decoding. This file does not re-derive those
//! (`proptest` versions below cover the same ground as a black-box check, not
//! a replacement for the exhaustive inline ones) and instead adds the
//! **Python-parity angle the JSON fixture actually supports**: per
//! `tests/fixtures/m3/README.md`, the Python original does no RM(30,14)
//! decoding at all — it takes the first 14 raw AACH bits — so there are no RM
//! *decode* vectors to replay. What the fixture's `decode_access_assign`
//! category *does* pin is the 14-bit field that shortcut reads; this file
//! proves the documented equivalence: that shortcut is exactly
//! [`rm3014_extract_systematic`] applied to a codeword whose systematic part
//! is those same 14 bits.

mod common;

use common::m3_vectors::M3Vectors;
use proptest::prelude::*;
use tetra::lower_mac::reed_muller::{
    RM3014_CODE_BITS, RM3014_DATA_BITS, decode_bits, encode_bits, rm3014_decode, rm3014_encode,
    rm3014_extract_systematic,
};

/// Packs 14 hard bits (first bit first) into the `u16` layout `rm3014_encode`
/// reads — the inverse of what `unpack_data` does inside the module, but
/// written independently here since that helper is private.
fn pack14(bits: &[u8]) -> u16 {
    assert_eq!(bits.len(), RM3014_DATA_BITS);
    let mut out = 0u16;
    for &b in bits {
        out = (out << 1) | u16::from(b != 0);
    }
    out
}

// ---------------------------------------------------------------------------
// encode/decode identity, black-box, over all 16384 words
// ---------------------------------------------------------------------------

#[test]
fn encode_then_decode_is_the_identity_over_every_information_word() {
    for data in 0u16..(1 << RM3014_DATA_BITS) {
        let codeword = rm3014_encode(data);
        assert_eq!(
            codeword & !((1u32 << RM3014_CODE_BITS) - 1),
            0,
            "data {data:#06x}"
        );
        assert_eq!(rm3014_decode(codeword), Some((data, 0)), "data {data:#06x}");
        assert_eq!(
            rm3014_extract_systematic(codeword),
            data,
            "data {data:#06x}"
        );
    }
}

// ---------------------------------------------------------------------------
// Weight-4 rejection, sampled (black-box)
// ---------------------------------------------------------------------------

#[test]
fn a_sample_of_weight_four_error_patterns_is_rejected() {
    // The inline suite proves this exhaustively for one codeword; this
    // black-box sample spans several different data words too.
    for &data in &[0u16, 1, 0x0F0F, 0x1234, 0x2AAA, 0x3FFF] {
        let codeword = rm3014_encode(data);
        // A handful of deterministic weight-4 patterns spread across the
        // codeword.
        let patterns: [[usize; 4]; 3] = [[0, 7, 15, 23], [1, 10, 18, 29], [3, 9, 19, 27]];
        for pattern in patterns {
            let mut received = codeword;
            for bit in pattern {
                received ^= 1 << bit;
            }
            assert_eq!(
                rm3014_decode(received),
                None,
                "data {data:#06x} pattern {pattern:?} should be rejected at t=3"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Python-parity angle: the "first 14 bits" shortcut vs. systematic extraction
// ---------------------------------------------------------------------------

#[test]
fn decode_access_assign_bits_agree_with_systematic_extraction_of_their_own_codeword() {
    let vectors = M3Vectors::load();
    let cases = vectors.decode_access_assign();
    assert!(!cases.is_empty(), "no decode_access_assign vectors loaded");

    for (i, v) in cases.iter().enumerate() {
        assert_eq!(
            v.bits.len(),
            RM3014_DATA_BITS,
            "vector {i}: not a 14-bit field"
        );

        // Build *a* codeword whose systematic (first-14-bit) part is exactly
        // this vector's 14 bits — this is what a transmitter would have sent
        // if these were genuinely RM(30,14)-coded (the Python never checks
        // parity, so it cannot tell whether they were).
        let data = pack14(&v.bits);
        let codeword = rm3014_encode(data);

        // The documented equivalence: extracting the systematic part of that
        // codeword reproduces exactly the Python's "first 14 raw bits"
        // shortcut on the same field.
        assert_eq!(
            rm3014_extract_systematic(codeword),
            data,
            "vector {i}: systematic extraction disagrees with the source bits"
        );
        let data_bits: Vec<u8> = (0..RM3014_DATA_BITS)
            .map(|i| ((data >> (RM3014_DATA_BITS - 1 - i)) & 1) as u8)
            .collect();
        assert_eq!(
            data_bits, v.bits,
            "vector {i}: round-tripped bits differ from the recorded AACH field"
        );

        // And the error-correcting decoder agrees on a clean word too (0
        // corrected errors), since the module docs describe it as a strict
        // superset of the shortcut on error-free input.
        let mut data_array = [0u8; RM3014_DATA_BITS];
        data_array.copy_from_slice(&v.bits);
        let encoded = encode_bits(&data_array);
        assert_eq!(decode_bits(&encoded), Some((data_array, 0)), "vector {i}");
    }
}

// ---------------------------------------------------------------------------
// Property tests
// ---------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Black-box encode -> decode identity for arbitrary information words
    /// (a `proptest` restatement of the exhaustive inline check, driven
    /// through the public API from outside the crate).
    #[test]
    fn encode_decode_identity_black_box(data in any::<u16>()) {
        let data = data & ((1 << RM3014_DATA_BITS) - 1);
        let codeword = rm3014_encode(data);
        prop_assert_eq!(rm3014_decode(codeword), Some((data, 0)));
    }

    /// Correction of a random pattern of at most 3 distinct bit errors,
    /// generated as a proptest strategy over (word, error positions) rather
    /// than the inline suite's fixed sample words and exhaustive position
    /// loops.
    #[test]
    fn corrects_random_patterns_of_up_to_three_errors(
        data in any::<u16>(),
        positions in proptest::collection::hash_set(0usize..RM3014_CODE_BITS, 0..=3),
    ) {
        let data = data & ((1 << RM3014_DATA_BITS) - 1);
        let codeword = rm3014_encode(data);
        let mut received = codeword;
        for bit in &positions {
            received ^= 1u32 << bit;
        }
        let expected_distance = u8::try_from(positions.len()).expect("<= 3 fits in u8");
        prop_assert_eq!(rm3014_decode(received), Some((data, expected_distance)));
    }
}
