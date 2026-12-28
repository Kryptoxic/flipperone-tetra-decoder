// Ported from Rust-TETRA-Decoder 12780f6, tests/lower_mac_conv.rs.
//! Golden-vector parity and property coverage for `lower_mac::conv` (RCPC
//! puncturing/depuncturing and Viterbi decoding), through the public API
//! only.
//!
//! Two independent oracles are replayed here:
//!
//! 1. The shared `lower_mac_vectors.json` fixture's `rcpc_depunct` /
//!    `viterbi_cch` / `viterbi_tch` categories (produced by
//!    `python_oracle_lower_mac.py`, driving the Python original with
//!    `numpy`/`scipy` present).
//! 2. `conv_golden.txt`, a **second, independently produced** oracle
//!    (`oracle.py` + `npshim.py`, a dependency-free `numpy` shim — see
//!    `tests/fixtures/m3/README.md`), covering the same functions plus the
//!    raw trellis/puncturing tables and the `Puncturer::mother_index`
//!    formula's `i_func` values for `j = 1..500`.
//!
//! `src/lower_mac/conv.rs`'s own inline suite already covers, exhaustively
//! or with a fixed LCG seed: the trellis tables against the generator
//! polynomials, hand-checkable tiny encodes, every real `(type2, type3,
//! scheme)` puncturing combination round-tripped once, isolated bit-error
//! correction, extra-erasure tolerance on a BSCH-shaped block, an
//! all-erasure decode, and the short-input/malformed-trellis error paths.
//! This file complements it with: bit-exact replay of *two* independent
//! Python oracles (nothing inline touches either fixture), a `proptest`
//! generalization of the encode → puncture → depuncture → decode round trip
//! across *every* real TETRA `(scheme, type2_len, type3_len)` combination
//! with random data (not one fixed seed), a below-capability error-injection
//! sweep, an erasure-tolerance case built independently of the inline one,
//! and a fresh set of malformed-input `Err` checks.

mod common;

use common::m3_vectors::M3Vectors;
use proptest::prelude::*;
use tetra::lower_mac::conv::{
    CONV_CCH_NEXT_OUTPUT, CONV_CCH_NEXT_STATE, CONV_N_STATES, CONV_TCH_NEXT_OUTPUT,
    CONV_TCH_NEXT_STATE, ERASURE, P_RATE1_3, P_RATE2_3, P_RATE8_12, P_RATE8_17, P_RATE8_18,
    PunctureScheme, Trellis, conv_encode_cch, conv_encode_tch, rcpc_depunct, rcpc_depunct_soft,
    rcpc_punct, viterbi_decode, viterbi_decode_cch_hard, viterbi_decode_cch_soft,
    viterbi_decode_tch_hard,
};

// ---------------------------------------------------------------------------
// Oracle 1: shared `lower_mac_vectors.json`
// ---------------------------------------------------------------------------

#[test]
fn every_rcpc_depunct_vector_matches_bit_for_bit() {
    let vectors = M3Vectors::load();
    let cases = vectors.rcpc_depunct();
    assert_eq!(cases.len(), 10, "unexpected rcpc_depunct vector count");
    for (i, v) in cases.iter().enumerate() {
        let scheme = PunctureScheme::from_name(&v.scheme)
            .unwrap_or_else(|| panic!("rcpc_depunct vector {i}: unknown scheme {}", v.scheme));
        assert_eq!(v.hard_in.len(), v.in_len, "vector {i}: hard_in length");
        assert_eq!(v.hard_out.len(), v.out_len, "vector {i}: hard_out length");

        let hard = rcpc_depunct(scheme, &v.hard_in, v.out_len);
        assert_eq!(hard, v.hard_out, "rcpc_depunct vector {i} ({})", v.scheme);

        let soft = rcpc_depunct_soft(scheme, &v.soft_in, v.out_len);
        assert_eq!(
            soft, v.soft_out,
            "rcpc_depunct_soft vector {i} ({})",
            v.scheme
        );
    }
}

#[test]
fn every_viterbi_cch_vector_matches_bit_for_bit() {
    let vectors = M3Vectors::load();
    let cases = vectors.viterbi_cch();
    assert_eq!(cases.len(), 3, "unexpected viterbi_cch vector count");
    for (i, v) in cases.iter().enumerate() {
        let hard = viterbi_decode_cch_hard(&v.hard_in, v.sym_count)
            .unwrap_or_else(|e| panic!("viterbi_cch vector {i} hard: {e}"));
        assert_eq!(
            hard, v.hard_out,
            "viterbi_cch vector {i} hard (n={})",
            v.sym_count
        );

        let soft = viterbi_decode_cch_soft(&v.soft_in, v.sym_count)
            .unwrap_or_else(|e| panic!("viterbi_cch vector {i} soft: {e}"));
        assert_eq!(
            soft, v.soft_out,
            "viterbi_cch vector {i} soft (n={})",
            v.sym_count
        );
    }
}

#[test]
fn every_viterbi_tch_vector_matches_bit_for_bit() {
    let vectors = M3Vectors::load();
    let cases = vectors.viterbi_tch();
    assert_eq!(cases.len(), 2, "unexpected viterbi_tch vector count");
    for (i, v) in cases.iter().enumerate() {
        let hard = viterbi_decode_tch_hard(&v.hard_in, v.sym_count)
            .unwrap_or_else(|e| panic!("viterbi_tch vector {i}: {e}"));
        assert_eq!(
            hard, v.hard_out,
            "viterbi_tch vector {i} (n={})",
            v.sym_count
        );
    }
}

// ---------------------------------------------------------------------------
// Oracle 2: `conv_golden.txt` — a second, independently produced oracle
// ---------------------------------------------------------------------------

/// Parses a comma-separated list of (possibly negative, for soft values)
/// integers. Empty string yields an empty vector.
fn nums(s: &str) -> Vec<i64> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(',')
        .map(|v| {
            v.parse::<i64>()
                .unwrap_or_else(|e| panic!("bad number {v:?}: {e}"))
        })
        .collect()
}

#[test]
fn conv_golden_txt_matches_the_independent_oracle_bit_for_bit() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/m3/conv_golden.txt");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));

    let mut checked = 0usize;
    for line in text.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        match f[0] {
            "DEPUNCT" => {
                let scheme = PunctureScheme::from_name(f[1])
                    .unwrap_or_else(|| panic!("unknown scheme {}", f[1]));
                let out_len: usize = f[2].parse().expect("out_len");
                let input: Vec<u8> = nums(f[3]).iter().map(|&v| v as u8).collect();
                let expect: Vec<u8> = nums(f[4]).iter().map(|&v| v as u8).collect();
                assert_eq!(
                    rcpc_depunct(scheme, &input, out_len),
                    expect,
                    "{:.60}",
                    line
                );
            }
            "DEPUNCTSOFT" => {
                let scheme = PunctureScheme::from_name(f[1])
                    .unwrap_or_else(|| panic!("unknown scheme {}", f[1]));
                let out_len: usize = f[2].parse().expect("out_len");
                let input: Vec<i16> = nums(f[3]).iter().map(|&v| v as i16).collect();
                let expect: Vec<i16> = nums(f[4]).iter().map(|&v| v as i16).collect();
                assert_eq!(
                    rcpc_depunct_soft(scheme, &input, out_len),
                    expect,
                    "{:.60}",
                    line
                );
            }
            "VITCCH" => {
                let n: usize = f[1].parse().expect("n");
                let soft = f[2] == "1";
                let expect: Vec<u8> = nums(f[4]).iter().map(|&v| v as u8).collect();
                let got = if soft {
                    let input: Vec<i16> = nums(f[3]).iter().map(|&v| v as i16).collect();
                    viterbi_decode_cch_soft(&input, n).expect("soft decode")
                } else {
                    let input: Vec<u8> = nums(f[3]).iter().map(|&v| v as u8).collect();
                    viterbi_decode_cch_hard(&input, n).expect("hard decode")
                };
                assert_eq!(got, expect, "VITCCH n={n} soft={soft}");
            }
            "VITTCH" => {
                let n: usize = f[1].parse().expect("n");
                let input: Vec<u8> = nums(f[2]).iter().map(|&v| v as u8).collect();
                let expect: Vec<u8> = nums(f[3]).iter().map(|&v| v as u8).collect();
                assert_eq!(
                    viterbi_decode_tch_hard(&input, n).expect("tch decode"),
                    expect,
                    "VITTCH n={n}"
                );
            }
            "TABLE" => {
                let vals: Vec<u8> = nums(f[2]).iter().map(|&v| v as u8).collect();
                let mine: Vec<u8> = match f[1] {
                    "cch_next_output" => CONV_CCH_NEXT_OUTPUT.iter().flatten().copied().collect(),
                    "cch_next_state" => CONV_CCH_NEXT_STATE.iter().flatten().copied().collect(),
                    "tch_next_output" => CONV_TCH_NEXT_OUTPUT.iter().flatten().copied().collect(),
                    "tch_next_state" => CONV_TCH_NEXT_STATE.iter().flatten().copied().collect(),
                    "p_rate2_3" => P_RATE2_3.to_vec(),
                    "p_rate1_3" => P_RATE1_3.to_vec(),
                    "p_rate8_12" => P_RATE8_12.to_vec(),
                    "p_rate8_18" => P_RATE8_18.to_vec(),
                    "p_rate8_17" => P_RATE8_17.to_vec(),
                    other => panic!("unknown table {other}"),
                };
                assert_eq!(mine, vals, "table {}", f[1]);
            }
            "PUNCT" => {
                let scheme = PunctureScheme::from_name(f[1])
                    .unwrap_or_else(|| panic!("unknown scheme {}", f[1]));
                let p = scheme.puncturer();
                assert_eq!(p.t, f[2].parse::<usize>().expect("t"), "{} t", f[1]);
                assert_eq!(
                    p.period,
                    f[3].parse::<usize>().expect("period"),
                    "{} period",
                    f[1]
                );
                let table: Vec<u8> = nums(f[4]).iter().map(|&v| v as u8).collect();
                assert_eq!(p.p, table.as_slice(), "{} P table", f[1]);
                // `Puncturer::i_func` (public field) applies exactly the
                // mapping the Python `_Puncturer.i_func(j)` method computes;
                // `IFunc::apply` (public method) evaluates it.
                for (idx, &want) in nums(f[5]).iter().enumerate() {
                    let j = idx + 1;
                    assert_eq!(p.i_func.apply(j) as i64, want, "{} i_func({j})", f[1]);
                }
            }
            other => panic!("unknown record type {other}"),
        }
        checked += 1;
    }
    assert_eq!(checked, 47, "conv_golden.txt record count");
}

// ---------------------------------------------------------------------------
// Black-box round trip: encode -> puncture -> depuncture -> decode, for
// every real TETRA (scheme, type2_len, type3_len) combination, random data
// via proptest.
// ---------------------------------------------------------------------------

/// `(type2_len, type3_len, rate, scheme)` for every real TETRA/TETRA-speech
/// logical channel, from EN 300 392-2 table 8.7-ish / EN 300 395-2 — the
/// same combinations `conv.rs`'s own inline `PUNCT_PARAMS` table lists (not
/// copied from it; independently transcribed from the module's own doc
/// comments, which name the logical channel for each).
const REAL_PARAMS: &[(usize, usize, usize, PunctureScheme)] = &[
    (80, 120, 4, PunctureScheme::Rate2Of3),       // BSCH
    (292, 432, 4, PunctureScheme::Punct292Of432), // TCH/4,8
    (148, 432, 4, PunctureScheme::Punct148Of432), // TCH/2,4
    (144, 216, 4, PunctureScheme::Rate2Of3),      // SCH/HD, BNCH, STCH
    (112, 168, 4, PunctureScheme::Rate2Of3),      // SCH/HU
    (288, 432, 4, PunctureScheme::Rate2Of3),      // SCH/F
    (80, 240, 4, PunctureScheme::Rate1Of3),       // rate-1/3 control
    (112, 168, 3, PunctureScheme::Punct112Of168), // speech class 1
    (72, 162, 3, PunctureScheme::Punct72Of162),   // speech class 2
    (38, 80, 3, PunctureScheme::Punct38Of80),     // speech class 2 in STCH
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// For every real `(scheme, type2_len, type3_len)`, random type-2 data
    /// (with 4 trailing zero tail bits, as a real TETRA block has) survives
    /// encode -> puncture -> depuncture -> Viterbi-decode unchanged.
    #[test]
    fn round_trip_every_real_scheme_with_random_data(
        choice in 0usize..REAL_PARAMS.len(),
        seed in any::<u64>(),
    ) {
        let (type2_len, type3_len, rate, scheme) = REAL_PARAMS[choice];
        let mut state = seed | 1;
        let mut next_bit = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state & 1) as u8
        };
        let mut bits: Vec<u8> = (0..type2_len).map(|_| next_bit()).collect();
        for b in bits.iter_mut().rev().take(4) {
            *b = 0;
        }

        let mother = if rate == 4 {
            conv_encode_cch(&bits)
        } else {
            conv_encode_tch(&bits)
        };
        prop_assert_eq!(mother.len(), type2_len * rate);

        let type3 = rcpc_punct(scheme, &mother, type3_len)
            .unwrap_or_else(|e| panic!("punct {}: {e}", scheme.name()));
        let depunct = rcpc_depunct(scheme, &type3, mother.len());

        let decoded = if rate == 4 {
            viterbi_decode_cch_hard(&depunct, type2_len)
        } else {
            viterbi_decode_tch_hard(&depunct, type2_len)
        }
        .unwrap_or_else(|e| panic!("decode {}: {e}", scheme.name()));

        prop_assert_eq!(decoded, bits);
    }
}

// ---------------------------------------------------------------------------
// Error injection below capability, and erasure tolerance
// ---------------------------------------------------------------------------

#[test]
fn corrects_a_sweep_of_below_capability_error_counts() {
    // The rate-1/4 CCH mother code has dfree = 7 (documented in conv.rs and
    // exercised there at a fixed pattern); sweep 1..=3 *isolated* errors
    // (well inside the correction capability for well-separated flips) at
    // several different, freshly chosen positions and confirm every count
    // still decodes exactly.
    let mut state = 0x1357_9BDF_2468_ACE0u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let bits: Vec<u8> = (0..176).map(|_| (next() & 1) as u8).collect();
    let clean = conv_encode_cch(&bits);

    for error_count in 1..=3usize {
        let mut coded = clean.clone();
        // Spread the flips out so they stay isolated (roughly one flip per
        // 176*4/error_count-bit window).
        let span = coded.len() / error_count;
        for k in 0..error_count {
            let pos = k * span + span / 2;
            coded[pos] ^= 1;
        }
        let decoded = viterbi_decode_cch_hard(&coded, 176)
            .unwrap_or_else(|e| panic!("{error_count} errors: {e}"));
        assert_eq!(
            decoded, bits,
            "{error_count} isolated errors should still decode cleanly"
        );
    }
}

#[test]
fn erasures_scattered_across_a_full_slot_block_still_decode() {
    // SCH/F: 288 type-2 bits, rate 2/3 (432 type-3 bits), a different shape
    // and erasure pattern from the inline suite's BSCH-shaped case.
    let mut state = 0xFEED_FACE_0000_0001u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut bits: Vec<u8> = (0..288).map(|_| (next() & 1) as u8).collect();
    for b in bits.iter_mut().rev().take(4) {
        *b = 0;
    }
    let mother = conv_encode_cch(&bits);
    let type3 = rcpc_punct(PunctureScheme::Rate2Of3, &mother, 432).expect("punct");
    let mut depunct = rcpc_depunct(PunctureScheme::Rate2Of3, &type3, mother.len());

    // Erase every 23rd surviving (non-erasure) position: a different modulus
    // and starting phase from the inline suite's `% 37`.
    let mut erased = 0usize;
    for (idx, cell) in depunct.iter_mut().enumerate() {
        if *cell != ERASURE && idx % 23 == 5 {
            *cell = ERASURE;
            erased += 1;
        }
    }
    assert!(
        erased > 5,
        "expected a meaningful number of extra erasures, got {erased}"
    );
    let decoded = viterbi_decode_cch_hard(&depunct, 288).expect("decode with erasures");
    assert_eq!(decoded, bits);
}

// ---------------------------------------------------------------------------
// Malformed-input `Err` paths
// ---------------------------------------------------------------------------

#[test]
fn viterbi_decode_rejects_undersized_input_and_malformed_trellis() {
    assert!(
        viterbi_decode_cch_hard(&[0u8; 39], 10).is_err(),
        "1 short of 4*10"
    );
    assert!(
        viterbi_decode_tch_hard(&[0u8; 29], 10).is_err(),
        "1 short of 3*10"
    );
    assert!(viterbi_decode_cch_soft(&[0i16; 39], 10).is_err());

    // An empty output_order and one with an out-of-range bit index are both
    // rejected before any indexing happens.
    assert!(viterbi_decode(&trellis_with_output_order(&[]), &[0i16; 40], 10, &[]).is_err());
    assert!(
        viterbi_decode(
            &trellis_with_output_order(&[8, 0]),
            &[0i16; 40],
            10,
            &[8, 0]
        )
        .is_err(),
        "bit index 8 is out of range for an 8-bit symbol"
    );

    // A `next_state` table that points outside the 16 valid states.
    let bad_states = Trellis {
        next_state: [[CONV_N_STATES as u8, CONV_N_STATES as u8]; CONV_N_STATES],
        next_output: CONV_CCH_NEXT_OUTPUT,
        output_order: &[3, 2, 1, 0],
    };
    assert!(viterbi_decode(&bad_states, &[0i16; 40], 10, bad_states.output_order).is_err());
}

#[test]
fn rcpc_punct_rejects_a_mother_block_too_short_for_the_requested_length() {
    // BSCH needs a 320-bit mother block to produce 120 type-3 bits; hand it
    // far fewer.
    let short_mother = vec![0u8; 10];
    assert!(rcpc_punct(PunctureScheme::Rate2Of3, &short_mother, 120).is_err());
}

#[test]
fn puncture_scheme_from_name_rejects_unknown_names() {
    assert!(PunctureScheme::from_name("not_a_real_scheme").is_none());
    assert!(PunctureScheme::from_name("").is_none());
    // Round trip for every real scheme.
    for scheme in PunctureScheme::ALL {
        assert_eq!(PunctureScheme::from_name(scheme.name()), Some(scheme));
    }
}

/// A `CONV_CCH`-shaped trellis with a caller-chosen `output_order`, for
/// exercising `viterbi_decode`'s own `output_order` validation without
/// reaching into the crate for a private constructor.
fn trellis_with_output_order(order: &'static [u8]) -> Trellis {
    Trellis {
        next_state: CONV_CCH_NEXT_STATE,
        next_output: CONV_CCH_NEXT_OUTPUT,
        output_order: order,
    }
}
