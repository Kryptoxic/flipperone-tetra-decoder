// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/lower_mac/scramble/tests.rs.
use super::*;
use crate::lower_mac::{BlockType, hard_decide, soft_from_hard};

/// First 32 keystream bits for seed [`SCRAMB_INIT`], computed with the
/// Python reference `_next_lfsr_bit()`. The first two are hand-checkable:
/// seed 3 has only tap 0 set (→ 1); the next state 0x8000_0001 has taps 0
/// and 31 set (→ 0).
const KEYSTREAM_INIT3: [u8; 32] = [
    1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 0, 0, 1, 1, 1, 1, 0, 0, 0, 1, 1, 0, 0, 1, 1, 0, 1, 0,
];

#[test]
fn tap_shifts_match_osmo_tetra_st_macro() {
    // osmo-tetra: ST(x, y) == x >> (32 - y), taps 32,26,23,22,16,12,11,10,
    // 8,7,5,4,2,1.
    let taps = [32u32, 26, 23, 22, 16, 12, 11, 10, 8, 7, 5, 4, 2, 1];
    let shifts: Vec<u32> = taps.iter().map(|t| 32 - t).collect();
    assert_eq!(shifts, LFSR_TAP_SHIFTS.to_vec());
}

#[test]
fn first_two_keystream_bits_are_hand_computable() {
    let mut lfsr = SCRAMB_INIT;
    assert_eq!(next_lfsr_bit(&mut lfsr), 1);
    assert_eq!(lfsr, 0x8000_0001);
    // Taps 0 and 31 are both set now, and they cancel.
    assert_eq!(next_lfsr_bit(&mut lfsr), 0);
    assert_eq!(lfsr, 0x4000_0000);
}

#[test]
fn keystream_matches_the_python_reference() {
    let mut ks = [0u8; 32];
    scramb_get_bits(SCRAMB_INIT, &mut ks);
    assert_eq!(ks, KEYSTREAM_INIT3);
}

#[test]
fn scrambling_all_zeros_reveals_the_keystream() {
    let out = scrambled_bits(SCRAMB_INIT, &[0u8; 32]);
    assert_eq!(out, KEYSTREAM_INIT3.to_vec());
    // ... and scrambling all ones gives its complement.
    let ones = scrambled_bits(SCRAMB_INIT, &[1u8; 32]);
    let expected: Vec<u8> = KEYSTREAM_INIT3.iter().map(|b| b ^ 1).collect();
    assert_eq!(ones, expected);
}

#[test]
fn matches_the_first_shared_golden_vector() {
    // tests/fixtures/m3/lower_mac_vectors.json, scramb_bits[0] (init = 3).
    let input = [
        1u8, 1, 0, 0, 0, 0, 1, 1, 0, 1, 0, 0, 1, 0, 1, 0, 1, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1, 0, 1, 1,
    ];
    let expected = [
        0u8, 1, 1, 1, 1, 1, 0, 0, 1, 0, 1, 1, 1, 1, 1, 0, 0, 0, 0, 1, 0, 1, 1, 0, 0, 1, 1, 1, 0, 1,
    ];
    assert_eq!(scrambled_bits(SCRAMB_INIT, &input), expected.to_vec());
}

#[test]
fn get_init_matches_the_shared_golden_vectors() {
    // (mcc, mnc, colour, expected) from lower_mac_vectors.json.
    let cases: [(u16, u16, u8, u32); 5] = [
        (0, 0, 0, 3),
        (260, 1, 1, 1_090_519_303),
        (1023, 16383, 63, 4_294_967_295),
        (234, 30, 7, 981_474_847),
        // Over-wide inputs are masked away entirely.
        (1024, 16384, 64, 3),
    ];
    for (mcc, mnc, colour, expected) in cases {
        assert_eq!(
            scramb_get_init(mcc, mnc, colour),
            expected,
            "{mcc}/{mnc}/{colour}"
        );
    }
}

#[test]
fn get_init_packs_the_fields_where_the_spec_says() {
    // colour occupies bits 2..8, MNC bits 8..22, MCC bits 22..32.
    assert_eq!(scramb_get_init(0, 0, 0x3F), (0x3F << 2) | SCRAMB_INIT);
    assert_eq!(scramb_get_init(0, 0x3FFF, 0), 0x3FFF << 8 | SCRAMB_INIT);
    assert_eq!(scramb_get_init(0x3FF, 0, 0), 0x3FF << 22 | SCRAMB_INIT);
    // The two low bits are always SCRAMB_INIT.
    assert_eq!(scramb_get_init(234, 30, 7) & 0x3, SCRAMB_INIT);
}

#[test]
fn hard_scrambling_is_an_involution_for_every_block_length() {
    let seed = scramb_get_init(234, 30, 7);
    for bt in BlockType::ALL {
        let len = bt.params().type345_bits;
        let original: Vec<u8> = (0..len)
            .map(|i| u8::from(i.count_ones() % 3 == 0))
            .collect();
        let mut bits = original.clone();
        scramb_bits(seed, &mut bits);
        assert_ne!(bits, original, "{bt:?}: scrambling changed nothing");
        scramb_bits(seed, &mut bits);
        assert_eq!(bits, original, "{bt:?}: not an involution");
    }
}

#[test]
fn soft_scrambling_is_an_involution_and_agrees_with_the_hard_path() {
    let seed = scramb_get_init(260, 1, 1);
    let hard: Vec<u8> = (0..216).map(|i| u8::from(i % 5 < 2)).collect();
    let soft: Vec<i16> = hard.iter().copied().map(soft_from_hard).collect();

    let scrambled_hard = scrambled_bits(seed, &hard);
    let scrambled_soft_bits = scrambled_soft(seed, &soft);

    // Hard-deciding the scrambled soft bits must reproduce the hard path.
    let decided: Vec<u8> = scrambled_soft_bits
        .iter()
        .copied()
        .map(hard_decide)
        .collect();
    assert_eq!(decided, scrambled_hard);
    // Magnitudes are untouched; only signs move.
    for (s, o) in scrambled_soft_bits.iter().zip(soft.iter()) {
        assert_eq!(s.abs(), o.abs());
    }
    // Involution.
    assert_eq!(scrambled_soft(seed, &scrambled_soft_bits), soft);
}

#[test]
fn soft_scrambling_preserves_erasures() {
    // A zero soft value carries no information; negating it is still zero.
    let soft = vec![0i16; 64];
    assert_eq!(scrambled_soft(SCRAMB_INIT, &soft), soft);
}

#[test]
fn soft_negation_saturates_gracefully_on_i16_min() {
    // Pathological input must not panic in a debug build.
    let out = scrambled_soft(SCRAMB_INIT, &[i16::MIN]);
    assert_eq!(out, vec![i16::MIN]);
}

#[test]
fn keystream_depends_on_the_whole_seed() {
    let a = scrambled_bits(scramb_get_init(234, 30, 7), &[0u8; 64]);
    let b = scrambled_bits(scramb_get_init(234, 30, 8), &[0u8; 64]);
    assert_ne!(a, b, "colour code must change the keystream");
}

#[test]
fn empty_input_is_a_no_op() {
    let mut none: [u8; 0] = [];
    scramb_bits(SCRAMB_INIT, &mut none);
    let mut none_soft: [i16; 0] = [];
    scramb_soft(SCRAMB_INIT, &mut none_soft);
}
