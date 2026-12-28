// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/lower_mac/conv/tests.rs.
use super::*;

/// Deterministic 64-bit LCG (Knuth/MMIX constants) so the random round-trip
/// vectors are reproducible without a dependency.
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn bits(&mut self, n: usize) -> Vec<u8> {
        (0..n)
            .map(|_| ((self.next_u64() >> 33) & 1) as u8)
            .collect()
    }
}

// -- Generator-polynomial verification -----------------------------------

/// Rate 1/4 mother code, EN 300 392-2 §8.2.3.1.1, straight from
/// osmo-tetra `conv_enc_in_bit()`. `delayed[i]` is `D^(i+1)`.
fn cch_generators(bit: u8, d: [u8; 4]) -> [u8; 4] {
    [
        (bit + d[0] + d[3]) % 2,        // G1 = 1 + D + D4
        (bit + d[1] + d[2] + d[3]) % 2, // G2 = 1 + D2 + D3 + D4
        (bit + d[0] + d[1] + d[3]) % 2, // G3 = 1 + D + D2 + D4
        (bit + d[0] + d[2] + d[3]) % 2, // G4 = 1 + D + D3 + D4
    ]
}

/// Rate 1/3 speech mother code, EN 300 395-2 §5.5.1 (osmo-tetra
/// `viterbi_tch.c` header comment).
fn tch_generators(bit: u8, d: [u8; 4]) -> [u8; 3] {
    [
        (bit + d[0] + d[1] + d[2] + d[3]) % 2, // G1 = 1 + D + D2 + D3 + D4
        (bit + d[0] + d[2] + d[3]) % 2,        // G2 = 1 + D + D3 + D4
        (bit + d[1] + d[3]) % 2,               // G3 = 1 + D2 + D4
    ]
}

/// State `s` encodes the shift register as `d[0] | d[1]<<1 | d[2]<<2 | d[3]<<3`
/// (so `next_state = ((s << 1) | bit) & 15`, which the tables confirm).
fn state_to_delayed(s: usize) -> [u8; 4] {
    [
        (s & 1) as u8,
        ((s >> 1) & 1) as u8,
        ((s >> 2) & 1) as u8,
        ((s >> 3) & 1) as u8,
    ]
}

#[test]
fn cch_table_matches_generator_polynomials() {
    for s in 0..CONV_N_STATES {
        let d = state_to_delayed(s);
        for bit in 0..2u8 {
            let g = cch_generators(bit, d);
            // Output symbol packs G1..G4 MSB-first (bit 3 = G1).
            let expected = (g[0] << 3) | (g[1] << 2) | (g[2] << 1) | g[3];
            assert_eq!(
                CONV_CCH_NEXT_OUTPUT[s][usize::from(bit)],
                expected,
                "next_output[{s}][{bit}]"
            );
            // Shift register: d3←d2, d2←d1, d1←d0, d0←bit.
            let nd = [bit, d[0], d[1], d[2]];
            let ns = usize::from(nd[0])
                | (usize::from(nd[1]) << 1)
                | (usize::from(nd[2]) << 2)
                | (usize::from(nd[3]) << 3);
            assert_eq!(
                usize::from(CONV_CCH_NEXT_STATE[s][usize::from(bit)]),
                ns,
                "next_state[{s}][{bit}]"
            );
            assert_eq!(ns, ((s << 1) | usize::from(bit)) & 0x0F);
        }
    }
}

#[test]
fn tch_table_matches_generator_polynomials() {
    for (s, row) in CONV_TCH_NEXT_OUTPUT.iter().enumerate() {
        let d = state_to_delayed(s);
        for bit in 0..2u8 {
            let g = tch_generators(bit, d);
            let expected = (g[0] << 2) | (g[1] << 1) | g[2];
            assert_eq!(
                row[usize::from(bit)],
                expected,
                "tch next_output[{s}][{bit}]"
            );
        }
    }
}

#[test]
fn output_symmetry_flipping_input_flips_every_generator() {
    // Every generator contains the "1" term, so complementing the input bit
    // complements all N output bits.
    for s in 0..CONV_N_STATES {
        assert_eq!(
            CONV_CCH_NEXT_OUTPUT[s][0] ^ CONV_CCH_NEXT_OUTPUT[s][1],
            0x0F,
            "cch state {s}"
        );
        assert_eq!(
            CONV_TCH_NEXT_OUTPUT[s][0] ^ CONV_TCH_NEXT_OUTPUT[s][1],
            0x07,
            "tch state {s}"
        );
    }
}

#[test]
fn next_state_rows_are_a_shift_register() {
    for s in 0..CONV_N_STATES {
        for bit in 0..2usize {
            let expected = ((s << 1) | bit) & 0x0F;
            assert_eq!(usize::from(CONV_CCH_NEXT_STATE[s][bit]), expected);
            assert_eq!(usize::from(CONV_TCH_NEXT_STATE[s][bit]), expected);
        }
    }
    // Each state must be reachable from exactly two predecessors.
    let mut hits = [0u8; CONV_N_STATES];
    for row in CONV_CCH_NEXT_STATE {
        for s in row {
            hits[usize::from(s)] += 1;
        }
    }
    assert!(hits.iter().all(|&h| h == 2));
}

// -- Hand-checkable encoder examples -------------------------------------

#[test]
fn tiny_cch_encode_is_hand_checkable() {
    // Input 1,0,0,0 from the all-zero state:
    //   b=1 d=0000 -> G=1,1,1,1  (sym 15) state 1
    //   b=0 d=1000 -> G=1,0,1,1  (sym 11) state 2
    //   b=0 d=0100 -> G=0,1,1,0  (sym  6) state 4
    //   b=0 d=0010 -> G=0,1,0,1  (sym  5) state 8
    let coded = conv_encode_cch(&[1, 0, 0, 0]);
    assert_eq!(coded, vec![1, 1, 1, 1, 1, 0, 1, 1, 0, 1, 1, 0, 0, 1, 0, 1]);

    let hard: Vec<u8> = coded.clone();
    let decoded = viterbi_decode_cch_hard(&hard, 4).expect("decode");
    assert_eq!(decoded, vec![1, 0, 0, 0]);
}

#[test]
fn tiny_tch_encode_is_hand_checkable() {
    //   b=1 d=0000 -> G=1,1,1 (sym 7) state 1
    //   b=0 d=1000 -> G=1,1,0 (sym 6) state 2
    //   b=0 d=0100 -> G=1,0,1 (sym 5) state 4
    let coded = conv_encode_tch(&[1, 0, 0]);
    assert_eq!(coded, vec![1, 1, 1, 1, 1, 0, 1, 0, 1]);
    assert_eq!(
        viterbi_decode_tch_hard(&coded, 3).expect("decode"),
        vec![1, 0, 0]
    );
}

#[test]
fn encoder_agrees_with_the_generator_polynomials_on_random_input() {
    let mut rng = Lcg::new(0x5EED_1234);
    let bits = rng.bits(200);

    let mut d = [0u8; 4];
    let mut expected = Vec::with_capacity(bits.len() * 4);
    for &b in &bits {
        expected.extend_from_slice(&cch_generators(b, d));
        d = [b, d[0], d[1], d[2]];
    }
    assert_eq!(conv_encode_cch(&bits), expected);

    let mut d = [0u8; 4];
    let mut expected3 = Vec::with_capacity(bits.len() * 3);
    for &b in &bits {
        expected3.extend_from_slice(&tch_generators(b, d));
        d = [b, d[0], d[1], d[2]];
    }
    assert_eq!(conv_encode_tch(&bits), expected3);
}

// -- Puncturing ----------------------------------------------------------

#[test]
fn scheme_names_round_trip() {
    for s in PunctureScheme::ALL {
        assert_eq!(PunctureScheme::from_name(s.name()), Some(s));
    }
    assert_eq!(PunctureScheme::from_name("nope"), None);
}

#[test]
fn i_funcs_match_the_reference() {
    assert_eq!(IFunc::Equals.apply(1), 1);
    assert_eq!(IFunc::Equals.apply(432), 432);
    // j + (j-1)/65
    assert_eq!(IFunc::Div65.apply(1), 1);
    assert_eq!(IFunc::Div65.apply(65), 65);
    assert_eq!(IFunc::Div65.apply(66), 67);
    assert_eq!(IFunc::Div65.apply(432), 438);
    // j + (j-1)/35
    assert_eq!(IFunc::Div35.apply(35), 35);
    assert_eq!(IFunc::Div35.apply(36), 37);
    assert_eq!(IFunc::Div35.apply(432), 444);
}

#[test]
fn puncture_formula_matches_hand_worked_indices() {
    // Rate 2/3: k = 8*((j-1)/3) + P[j - 3*((j-1)/3)], P = [_,1,2,5].
    let p = PunctureScheme::Rate2Of3.puncturer();
    assert_eq!(p.mother_index(1), Some(1));
    assert_eq!(p.mother_index(2), Some(2));
    assert_eq!(p.mother_index(3), Some(5));
    assert_eq!(p.mother_index(4), Some(9));
    assert_eq!(p.mother_index(120), Some(317));

    // 292/432 skips one mother position every 65 type-3 bits.
    let p = PunctureScheme::Punct292Of432.puncturer();
    assert_eq!(p.mother_index(432), Some(1165));

    // 148/432 skips one every 35.
    let p = PunctureScheme::Punct148Of432.puncturer();
    assert_eq!(p.mother_index(432), Some(591));

    let p = PunctureScheme::Punct38Of80.puncturer();
    assert_eq!(p.mother_index(80), Some(112));
}

/// The `(type-2, type-3, mother rate, scheme)` table from osmo-tetra
/// `tetra_conv_enc.c::punct_test_params[]`.
const PUNCT_PARAMS: &[(usize, usize, usize, PunctureScheme)] = &[
    (80, 120, 4, PunctureScheme::Rate2Of3),       // BSCH
    (292, 432, 4, PunctureScheme::Punct292Of432), // TCH/4,8
    (148, 432, 4, PunctureScheme::Punct148Of432), // TCH/2,4
    (144, 216, 4, PunctureScheme::Rate2Of3),      // SCH/HD, BNCH, STCH
    (112, 168, 4, PunctureScheme::Rate2Of3),      // SCH/HU
    (288, 432, 4, PunctureScheme::Rate2Of3),      // SCH/F
    (80, 240, 4, PunctureScheme::Rate1Of3),       // rate 1/3 control
    (112, 168, 3, PunctureScheme::Punct112Of168), // speech class 1
    (72, 162, 3, PunctureScheme::Punct72Of162),   // speech class 2
    (38, 80, 3, PunctureScheme::Punct38Of80),     // speech class 2 in STCH
];

#[test]
fn osmo_tetra_punct_self_test() {
    // Byte-for-byte port of osmo-tetra `test_one_punct()`: fill the mother
    // buffer with 0,1,...,254,0,1,... (0xFF is reserved as the erasure
    // marker), puncture, de-puncture, and require that every non-erased
    // position matches and that exactly `type3_len` positions are filled.
    for &(type2_len, type3_len, rate, scheme) in PUNCT_PARAMS {
        let mother_len = type2_len * rate;
        let mother: Vec<u8> = (0..mother_len).map(|i| (i % 255) as u8).collect();

        let type3 = rcpc_punct(scheme, &mother, type3_len)
            .unwrap_or_else(|e| panic!("punct {}: {e}", scheme.name()));
        let depunct = rcpc_depunct(scheme, &type3, mother_len);

        let mut equal = 0usize;
        for (i, (&m, &d)) in mother.iter().zip(depunct.iter()).enumerate() {
            if d == ERASURE {
                continue;
            }
            assert_eq!(d, m, "{} position {i}", scheme.name());
            equal += 1;
        }
        assert_eq!(
            equal,
            type3_len,
            "{}: depunctured {equal} distinct positions, expected {type3_len}",
            scheme.name()
        );
    }
}

#[test]
fn depuncture_fills_unsent_positions_with_erasures() {
    // Rate 2/3 keeps mother positions 1,2,5 of every 8.
    let out = rcpc_depunct(PunctureScheme::Rate2Of3, &[1, 0, 1], 8);
    assert_eq!(
        out,
        vec![1, 0, ERASURE, ERASURE, 1, ERASURE, ERASURE, ERASURE]
    );

    let soft = rcpc_depunct_soft(PunctureScheme::Rate2Of3, &[-127, 127, -127], 8);
    assert_eq!(soft, vec![-127, 127, 0, 0, -127, 0, 0, 0]);
}

#[test]
fn depuncture_drops_out_of_range_positions_instead_of_panicking() {
    // out_len far too small: the `0 < k <= out_len` guard must swallow it.
    let out = rcpc_depunct(PunctureScheme::Rate2Of3, &[1; 120], 4);
    assert_eq!(out.len(), 4);
    assert_eq!(out, vec![1, 1, ERASURE, ERASURE]);
    assert!(rcpc_depunct(PunctureScheme::Punct38Of80, &[1; 80], 0).is_empty());
}

#[test]
fn puncture_rejects_a_short_mother_block() {
    let err = rcpc_punct(PunctureScheme::Rate2Of3, &[0; 10], 120);
    assert!(err.is_err());
}

// -- Round trips ---------------------------------------------------------

/// encode → puncture → depuncture → Viterbi, for one scheme.
fn round_trip(scheme: PunctureScheme, type2_len: usize, type3_len: usize, rate: usize) {
    let mut rng = Lcg::new(0xC0FF_EE00 ^ (type3_len as u64));
    let mut bits = rng.bits(type2_len);
    // TETRA carries four zero tail bits at the end of the type-2 block
    // (EN 300 392-2 §8.2.3.1.1); mirroring that makes the trellis terminate.
    for b in bits.iter_mut().rev().take(4) {
        *b = 0;
    }

    let mother = if rate == 4 {
        conv_encode_cch(&bits)
    } else {
        conv_encode_tch(&bits)
    };
    assert_eq!(mother.len(), type2_len * rate);

    let type3 = rcpc_punct(scheme, &mother, type3_len)
        .unwrap_or_else(|e| panic!("punct {}: {e}", scheme.name()));

    let depunct = rcpc_depunct(scheme, &type3, mother.len());
    let hard = if rate == 4 {
        viterbi_decode_cch_hard(&depunct, type2_len)
    } else {
        viterbi_decode_tch_hard(&depunct, type2_len)
    }
    .unwrap_or_else(|e| panic!("viterbi {}: {e}", scheme.name()));
    assert_eq!(hard, bits, "hard round-trip failed for {}", scheme.name());

    // Soft path: same content, expressed as +/-127 with 0 for erasures.
    let soft_type3: Vec<i16> = type3.iter().copied().map(hard_to_soft).collect();
    let soft_depunct = rcpc_depunct_soft(scheme, &soft_type3, mother.len());
    assert_eq!(
        soft_depunct,
        depunct
            .iter()
            .copied()
            .map(hard_to_soft)
            .collect::<Vec<_>>(),
        "soft/hard depuncture disagree for {}",
        scheme.name()
    );
    let soft_out = if rate == 4 {
        viterbi_decode_cch_soft(&soft_depunct, type2_len)
    } else {
        viterbi_decode_tch_soft(&soft_depunct, type2_len)
    }
    .unwrap_or_else(|e| panic!("soft viterbi {}: {e}", scheme.name()));
    assert_eq!(
        soft_out,
        bits,
        "soft round-trip failed for {}",
        scheme.name()
    );
}

#[test]
fn round_trip_every_puncture_scheme() {
    for &(type2_len, type3_len, rate, scheme) in PUNCT_PARAMS {
        round_trip(scheme, type2_len, type3_len, rate);
    }
}

#[test]
fn unpunctured_round_trip_is_exact() {
    let mut rng = Lcg::new(0x1357_9BDF);
    for len in [1usize, 2, 5, 17, 64, 288] {
        let bits = rng.bits(len);
        let coded = conv_encode_cch(&bits);
        assert_eq!(viterbi_decode_cch_hard(&coded, len).expect("cch"), bits);
        let coded = conv_encode_tch(&bits);
        assert_eq!(viterbi_decode_tch_hard(&coded, len).expect("tch"), bits);
    }
}

#[test]
fn hard_and_soft_paths_agree_on_clean_input() {
    let mut rng = Lcg::new(0x0BAD_F00D);
    let bits = rng.bits(144);
    let coded = conv_encode_cch(&bits);
    let soft: Vec<i16> = coded.iter().copied().map(hard_to_soft).collect();
    assert_eq!(
        viterbi_decode_cch_hard(&coded, 144).expect("hard"),
        viterbi_decode_cch_soft(&soft, 144).expect("soft")
    );
}

#[test]
fn corrects_isolated_bit_errors_below_the_correction_capability() {
    // Unpunctured rate 1/4, dfree = 7: isolated flips spaced far apart are
    // well inside the correction capability.
    let mut rng = Lcg::new(0xDEAD_BEEF);
    let bits = rng.bits(160);
    let mut coded = conv_encode_cch(&bits);
    for pos in [7usize, 60, 133, 240, 401, 512] {
        coded[pos] ^= 1;
    }
    assert_eq!(viterbi_decode_cch_hard(&coded, 160).expect("decode"), bits);

    let mut coded = conv_encode_tch(&bits);
    for pos in [11usize, 90, 201, 333] {
        coded[pos] ^= 1;
    }
    assert_eq!(viterbi_decode_tch_hard(&coded, 160).expect("decode"), bits);
}

#[test]
fn tolerates_extra_erasures_on_top_of_puncturing() {
    // BSCH parameters: 80 type-2 bits -> 320 mother -> 120 type-3.
    let mut rng = Lcg::new(0x00C0_1D1E);
    let mut bits = rng.bits(80);
    for b in bits.iter_mut().rev().take(4) {
        *b = 0;
    }
    let mother = conv_encode_cch(&bits);
    let type3 = rcpc_punct(PunctureScheme::Rate2Of3, &mother, 120).expect("punct");
    let mut depunct = rcpc_depunct(PunctureScheme::Rate2Of3, &type3, mother.len());

    // Erase a handful of surviving positions (e.g. symbols lost to a fade).
    let mut erased = 0;
    for (idx, cell) in depunct.iter_mut().enumerate() {
        if *cell != ERASURE && idx % 37 == 0 {
            *cell = ERASURE;
            erased += 1;
        }
    }
    assert!(erased >= 3);
    assert_eq!(viterbi_decode_cch_hard(&depunct, 80).expect("decode"), bits);
}

#[test]
fn all_erasures_still_decodes_without_panicking() {
    // Every metric contribution is zero, so every path ties and the
    // first-wins tie-break must yield the all-zero survivor deterministically.
    let out = viterbi_decode_cch_hard(&[ERASURE; 40], 10).expect("decode");
    assert_eq!(out, vec![0u8; 10]);
}

// -- Error handling ------------------------------------------------------

#[test]
fn short_inputs_are_errors_not_panics() {
    assert!(viterbi_decode_cch_hard(&[0; 8], 10).is_err());
    assert!(viterbi_decode_tch_hard(&[0; 8], 10).is_err());
    assert!(viterbi_decode_cch_soft(&[0; 8], 10).is_err());
    assert!(viterbi_decode(&CONV_CCH, &[0; 40], 10, &[]).is_err());
    assert!(viterbi_decode(&CONV_CCH, &[0; 40], 10, &[9, 2, 1, 0]).is_err());

    let bad = Trellis {
        next_state: [[99, 99]; CONV_N_STATES],
        ..CONV_CCH
    };
    assert!(viterbi_decode(&bad, &[0; 40], 10, CCH_OUTPUT_ORDER).is_err());
    assert!(conv_encode(&bad, &[0, 1]).is_err());
}

#[test]
fn zero_length_decode_is_empty() {
    assert!(viterbi_decode_cch_hard(&[], 0).expect("decode").is_empty());
    assert!(conv_encode_cch(&[]).is_empty());
}

#[test]
fn reusable_decoder_matches_the_one_shot_helper() {
    let mut rng = Lcg::new(0x2468_ACE0);
    let mut dec = ViterbiDecoder::new();
    for len in [16usize, 80, 144] {
        let bits = rng.bits(len);
        let coded = conv_encode_cch(&bits);
        let soft: Vec<i16> = coded.iter().copied().map(hard_to_soft).collect();
        let reused = dec
            .decode(&CONV_CCH, &soft, len, CCH_OUTPUT_ORDER)
            .expect("reuse");
        let once = viterbi_decode(&CONV_CCH, &soft, len, CCH_OUTPUT_ORDER).expect("once");
        assert_eq!(reused, once);
        assert_eq!(reused, bits);
    }
}

#[test]
fn into_variants_match_the_allocating_ones() {
    let mut rng = Lcg::new(0x7777_1111);
    let bits = rng.bits(80);
    let mother = conv_encode_cch(&bits);
    let type3 = rcpc_punct(PunctureScheme::Rate2Of3, &mother, 120).expect("punct");

    let mut into = vec![0u8; mother.len()];
    rcpc_depunct_into(PunctureScheme::Rate2Of3, &type3, &mut into);
    assert_eq!(
        into,
        rcpc_depunct(PunctureScheme::Rate2Of3, &type3, mother.len())
    );

    let soft_type3: Vec<i16> = type3.iter().copied().map(hard_to_soft).collect();
    let mut soft_into = vec![99i16; mother.len()];
    rcpc_depunct_soft_into(PunctureScheme::Rate2Of3, &soft_type3, &mut soft_into);
    assert_eq!(
        soft_into,
        rcpc_depunct_soft(PunctureScheme::Rate2Of3, &soft_type3, mother.len())
    );

    let mut punct_into = vec![0u8; 120];
    rcpc_punct_into(PunctureScheme::Rate2Of3, &mother, &mut punct_into).expect("punct_into");
    assert_eq!(punct_into, type3);
}
