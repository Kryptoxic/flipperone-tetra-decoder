// Ported from Rust-TETRA-Decoder 12780f6, tests/lower_mac_interleave.rs.
//! Golden-vector parity and property coverage for `lower_mac::interleave`,
//! through the public API only.
//!
//! `src/lower_mac/interleave.rs`'s own inline suite already spot-checks a
//! handful of entries from each `(K, a)` permutation, an inverse relationship
//! for every real block shape, a hand-worked tiny example, and several
//! malformed-input cases. This file replays the **full** recorded permutation
//! (not just the first several entries) for every `block_deinterleave` vector
//! in the shared fixture, for every block type, and adds a `proptest`
//! generalization of interleave-deinterleave identity across arbitrary
//! `(k, a)` pairs (not just the ones TETRA actually uses).

mod common;

use common::m3_vectors::M3Vectors;
use proptest::prelude::*;
use tetra::lower_mac::BlockType;
use tetra::lower_mac::interleave::{block_deinterleave, block_deinterleave_into, block_interleave};

// ---------------------------------------------------------------------------
// Golden vectors: the full recorded permutation, every block type
// ---------------------------------------------------------------------------

#[test]
fn every_block_deinterleave_vector_matches_bit_for_bit_in_full() {
    let vectors = M3Vectors::load();
    let cases = vectors.block_deinterleave();
    assert_eq!(cases.len(), 5, "unexpected block_deinterleave vector count");

    // Every interleaved block type (BBK/AACH has `a == 0`, "not
    // interleaved", and — matching the Python, which never calls
    // `block_deinterleave` for it — carries no vector here) is covered.
    let mut seen_block_types: Vec<String> = Vec::new();

    for v in cases {
        assert_eq!(v.identity_in.len(), v.k, "{}: identity_in length", v.block);
        assert_eq!(v.out.len(), v.k, "{}: out length", v.block);
        assert_eq!(
            v.identity_in,
            (0..v.k as u32).collect::<Vec<u32>>(),
            "{}: identity_in is not the plain ramp the README describes",
            v.block
        );

        let got = block_deinterleave(v.k, v.a, &v.identity_in);
        assert_eq!(
            got, v.out,
            "{} (k={}, a={}): full permutation disagrees with the Python original",
            v.block, v.k, v.a
        );
        seen_block_types.push(v.block.clone());
    }

    // Cross-check against the block types the Rust `BLOCK_PARAMS` table
    // itself marks as interleaved, by Python name.
    let expected_interleaved: Vec<&str> = BlockType::ALL
        .iter()
        .filter(|bt| bt.params().interleave_a != 0)
        .map(|bt| bt.python_name())
        .collect();
    for name in &expected_interleaved {
        assert!(
            seen_block_types.iter().any(|b| b == name),
            "no block_deinterleave vector recorded for {name}"
        );
    }
    // BBK/AACH (a == 0) must NOT have a vector: the Python never calls
    // `block_deinterleave` for it.
    assert!(!seen_block_types.iter().any(|b| b == "BBK"));
}

// ---------------------------------------------------------------------------
// Property tests
// ---------------------------------------------------------------------------

/// A strategy for `(k, a)` pairs where `a` is coprime with `k` — the
/// condition under which the block interleaver's index function is a
/// bijection (see `interleave.rs`'s module docs) and interleave/deinterleave
/// are genuine inverses. Built by rejecting non-coprime samples rather than
/// by construction, so the search space is not artificially narrowed to a
/// particular family of `a` values.
fn coprime_k_a_strategy() -> impl Strategy<Value = (usize, u32)> {
    (2usize..=500, 1u32..500).prop_filter("a and k must be coprime", |&(k, a)| {
        gcd(u64::from(a), k as u64) == 1
    })
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// `interleave` then `deinterleave` (and the reverse order) is the
    /// identity for *any* coprime `(k, a)` pair, not just the four TETRA uses
    /// the inline suite checks.
    #[test]
    fn interleave_deinterleave_is_the_identity_for_any_coprime_k_a(
        (k, a) in coprime_k_a_strategy(),
        seed in any::<u64>(),
    ) {
        // Deterministic pseudo-data derived from `seed`, independent of every
        // other test file's LCG.
        let mut state = seed | 1;
        let data: Vec<u8> = (0..k)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state & 1) as u8
            })
            .collect();

        let coded = block_interleave(k, a, &data);
        prop_assert_eq!(coded.len(), k);
        prop_assert_eq!(block_deinterleave(k, a, &coded), data.clone());

        let received = block_deinterleave(k, a, &data);
        prop_assert_eq!(block_interleave(k, a, &received), data.clone());

        // The allocation-free variant agrees with the allocating one.
        let mut out = vec![0u8; k];
        prop_assert!(block_deinterleave_into(k, a, &data, &mut out));
        prop_assert_eq!(out, block_deinterleave(k, a, &data));
    }

    /// Malformed lengths never panic: a `data` slice shorter than `k` yields
    /// an empty result (allocating form) or `false` (allocation-free form),
    /// for arbitrary `(k, a, shortfall)`.
    #[test]
    fn malformed_length_yields_empty_or_false_never_panics(
        k in 1usize..500,
        a in 0u32..500,
        shortfall in 1usize..50,
    ) {
        let short_len = k.saturating_sub(shortfall);
        let data = vec![0u8; short_len];
        prop_assert!(block_deinterleave(k, a, &data).is_empty());
        prop_assert!(block_interleave(k, a, &data).is_empty());
        let mut out = vec![0u8; k];
        prop_assert!(!block_deinterleave_into(k, a, &data, &mut out));
    }
}
