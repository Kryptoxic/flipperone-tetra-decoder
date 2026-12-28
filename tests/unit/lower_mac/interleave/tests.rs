// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/lower_mac/interleave/tests.rs.
use super::*;
use crate::lower_mac::BlockType;

/// The `(K, a)` pairs actually used on air, from `BLOCK_PARAMS`.
fn interleaved_block_shapes() -> Vec<(usize, u32)> {
    BlockType::ALL
        .iter()
        .map(|bt| bt.params())
        .filter(|p| p.interleave_a != 0)
        .map(|p| (p.type345_bits, p.interleave_a))
        .collect()
}

#[test]
fn index_function_matches_the_spec_formula() {
    // EN 300 392-2 §8.2.4.1, K = 120, a = 11 (SB1).
    assert_eq!(block_interl_func(120, 11, 1), 12);
    assert_eq!(block_interl_func(120, 11, 2), 23);
    assert_eq!(block_interl_func(120, 11, 11), 1 + (121 % 120));
    assert_eq!(block_interl_func(120, 11, 120), 1); // 11 * 120 ≡ 0 (mod 120)
    // Results are always inside 1..=K.
    for (k, a) in interleaved_block_shapes() {
        for i in 1..=k {
            let idx = block_interl_func(k, a, i);
            assert!((1..=k).contains(&idx), "k={k} a={a} i={i} -> {idx}");
        }
    }
}

#[test]
fn deinterleave_matches_the_shared_golden_identity_vectors() {
    // lower_mac_vectors.json feeds identity ramps 0..K-1 through the Python
    // `block_deinterleave`; the output is therefore the permutation itself.
    // SB1 (K = 120, a = 11): out[0..10] = 11, 22, 33, ... 110.
    let ramp: Vec<u16> = (0..120u16).collect();
    let out = block_deinterleave(120, 11, &ramp);
    assert_eq!(&out[..10], &[11u16, 22, 33, 44, 55, 66, 77, 88, 99, 110]);
    assert_eq!(&out[10..12], &[1u16, 12]);

    // SCH/HU (K = 168, a = 13).
    let ramp: Vec<u16> = (0..168u16).collect();
    let out = block_deinterleave(168, 13, &ramp);
    assert_eq!(
        &out[..13],
        &[13u16, 26, 39, 52, 65, 78, 91, 104, 117, 130, 143, 156, 1]
    );

    // SCH/F (K = 432, a = 103).
    let ramp: Vec<u16> = (0..432u16).collect();
    let out = block_deinterleave(432, 103, &ramp);
    assert_eq!(&out[..8], &[103u16, 206, 309, 412, 83, 186, 289, 392]);

    // SB2 / NDB (K = 216, a = 101).
    let ramp: Vec<u16> = (0..216u16).collect();
    let out = block_deinterleave(216, 101, &ramp);
    assert_eq!(&out[..8], &[101u16, 202, 87, 188, 73, 174, 59, 160]);
}

#[test]
fn hand_worked_small_case() {
    // K = 5, a = 2: k(i) = 1 + (2i mod 5) for i = 1..5 -> 3, 5, 2, 4, 1.
    let data = *b"abcde";
    assert_eq!(block_deinterleave(5, 2, &data), b"cebda".to_vec());
    assert_eq!(block_interleave(5, 2, &data), b"ecadb".to_vec());
}

#[test]
fn interleave_and_deinterleave_are_inverses_for_every_block_shape() {
    for (k, a) in interleaved_block_shapes() {
        let data: Vec<u8> = (0..k).map(|i| u8::from(i.count_ones() % 2 == 1)).collect();
        let coded = block_interleave(k, a, &data);
        assert_eq!(block_deinterleave(k, a, &coded), data, "k={k} a={a} hard");

        // ... and in the other order, which is the receive direction.
        let received = block_deinterleave(k, a, &data);
        assert_eq!(
            block_interleave(k, a, &received),
            data,
            "k={k} a={a} hard rev"
        );
    }
}

#[test]
fn soft_and_hard_paths_permute_identically() {
    for (k, a) in interleaved_block_shapes() {
        let hard: Vec<u8> = (0..k).map(|i| (i % 2) as u8).collect();
        let soft: Vec<i16> = hard
            .iter()
            .map(|&b| if b == 0 { 127 } else { -127 })
            .collect();
        let d_hard = block_deinterleave(k, a, &hard);
        let d_soft = block_deinterleave(k, a, &soft);
        let decided: Vec<u8> = d_soft.iter().map(|&s| u8::from(s < 0)).collect();
        assert_eq!(decided, d_hard, "k={k} a={a}");
    }
}

#[test]
fn deinterleave_is_a_permutation_of_its_input() {
    for (k, a) in interleaved_block_shapes() {
        let ramp: Vec<u32> = (0..k as u32).collect();
        let mut out = block_deinterleave(k, a, &ramp);
        assert_eq!(out.len(), k);
        out.sort_unstable();
        assert_eq!(out, ramp, "k={k} a={a} is not a bijection");
    }
}

#[test]
fn into_variants_agree_with_the_allocating_ones() {
    for (k, a) in interleaved_block_shapes() {
        let data: Vec<u8> = (0..k).map(|i| (i % 3) as u8).collect();
        let mut out = vec![0u8; k];
        assert!(block_deinterleave_into(k, a, &data, &mut out));
        assert_eq!(out, block_deinterleave(k, a, &data));
        let mut out = vec![0u8; k];
        assert!(block_interleave_into(k, a, &data, &mut out));
        assert_eq!(out, block_interleave(k, a, &data));
    }
}

#[test]
fn short_input_yields_nothing_instead_of_panicking() {
    let short = [1u8, 2, 3];
    assert!(block_deinterleave(120, 11, &short).is_empty());
    assert!(block_interleave(120, 11, &short).is_empty());
    let mut out = [0u8; 3];
    assert!(!block_deinterleave_into(120, 11, &short, &mut out));
    assert!(!block_interleave_into(120, 11, &short, &mut out));
    // A correctly sized input with an undersized output is refused too.
    let data = [1u8, 2, 3, 4, 5];
    assert!(!block_deinterleave_into(5, 2, &data, &mut out));
    assert_eq!(out, [0u8; 3]);
}

#[test]
fn degenerate_shapes_do_not_divide_by_zero() {
    let data = [7u8, 8, 9];
    assert!(block_deinterleave(0, 11, &data).is_empty());
    // a = 0 (the AACH's "not interleaved" marker) maps everything to k(i)=1.
    assert_eq!(block_deinterleave(3, 0, &data), vec![7, 7, 7]);
}
