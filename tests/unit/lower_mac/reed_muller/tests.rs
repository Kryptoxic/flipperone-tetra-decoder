// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/lower_mac/reed_muller/tests.rs.
use super::*;

/// Deterministic LCG (Numerical Recipes constants) so the sampled tests are
/// reproducible without pulling in a dependency.
struct Lcg(u32);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0
    }

    /// A random error pattern of exactly `weight` distinct bit positions.
    fn error_pattern(&mut self, weight: u32) -> u32 {
        let mut mask = 0u32;
        while mask.count_ones() < weight {
            mask |= 1u32 << (self.next() % RM3014_CODE_BITS as u32);
        }
        mask
    }
}

/// Independent transcription of `tetra_rm3014_compute()` straight from the
/// generator matrix, bypassing `RM_30_14_ROWS`.
fn encode_reference(data14: u16) -> u32 {
    let mut val = 0u32;
    for (i, row) in RM_30_14_GEN.iter().enumerate() {
        if (data14 >> (RM3014_DATA_BITS - 1 - i)) & 1 == 1 {
            // Identity part.
            val ^= 1u32 << (RM3014_CODE_BITS - 1 - i);
            // Parity part, `gen[i][0]` at bit 15.
            for (j, &g) in row.iter().enumerate() {
                val ^= u32::from(g) << (RM3014_PARITY_BITS - 1 - j);
            }
        }
    }
    val
}

/// Exactly the values printed by osmo-tetra's `tetra_rm3014_init()`
/// (`rm_30_14_rows[i] = 0x...`) for the generator matrix in
/// <https://raw.githubusercontent.com/osmocom/osmo-tetra/master/src/lower_mac/tetra_rm3014.c>.
const OSMO_TETRA_ROWS: [u32; RM3014_DATA_BITS] = [
    0x2000_9b60,
    0x1000_2de0,
    0x0800_fc20,
    0x0400_e03c,
    0x0200_983a,
    0x0100_5436,
    0x0080_2c2e,
    0x0040_ffdf,
    0x0020_8339,
    0x0010_42b5,
    0x0008_21ad,
    0x0004_1273,
    0x0002_096b,
    0x0001_04e7,
];

#[test]
fn generator_rows_match_osmo_tetra_init() {
    assert_eq!(RM_30_14_ROWS, OSMO_TETRA_ROWS);
    // Row 7 is the only weight-16 row; every other row has weight 8.
    for (i, row) in RM_30_14_ROWS.iter().enumerate() {
        assert_eq!(row & !CODE_MASK, 0, "row {i} must fit in 30 bits");
        let expected = if i == 7 { 16 } else { 8 };
        assert_eq!(row.count_ones(), expected, "row {i} weight");
    }
}

#[test]
fn encode_matches_reference_transcription() {
    for data in 0..CODEBOOK_LEN {
        let data = data as u16;
        assert_eq!(
            rm3014_encode(data),
            encode_reference(data),
            "data {data:#06x}"
        );
    }
}

#[test]
fn encode_ignores_bits_above_the_information_word() {
    // `tetra_rm3014_compute()` only ever reads `(in >> (13 - i)) & 1`.
    for data in [0u16, 1, 0x1234, 0x3fff] {
        assert_eq!(rm3014_encode(data), rm3014_encode(data | 0xc000));
    }
}

#[test]
fn codewords_fit_in_thirty_bits() {
    for data in 0..CODEBOOK_LEN {
        assert_eq!(rm3014_encode(data as u16) & !CODE_MASK, 0);
    }
}

/// The load-bearing property behind osmo-tetra's `inp >> 16` and the Python
/// original's `type1 = type2[:14]`: the code is systematic in the leading
/// 14 coded bits.
#[test]
fn code_is_systematic_in_the_top_14_bits() {
    for data in 0..CODEBOOK_LEN {
        let data = data as u16;
        let codeword = rm3014_encode(data);
        assert_eq!(codeword >> RM3014_PARITY_BITS, u32::from(data));
        assert_eq!(rm3014_extract_systematic(codeword), data);
        assert_eq!(
            &encode_bits(&unpack_data(data))[..RM3014_DATA_BITS],
            &unpack_data(data)
        );
    }
}

#[test]
fn minimum_distance_is_eight() {
    // The code is linear, so the minimum distance is the minimum non-zero
    // codeword weight. Also pin the full weight distribution.
    let mut histogram = [0u32; RM3014_CODE_BITS + 1];
    for data in 0..CODEBOOK_LEN {
        histogram[rm3014_encode(data as u16).count_ones() as usize] += 1;
    }
    let mut nonzero: Vec<(usize, u32)> = histogram
        .iter()
        .enumerate()
        .filter(|&(_, &count)| count != 0)
        .map(|(weight, &count)| (weight, count))
        .collect();
    nonzero.sort_unstable();
    assert_eq!(
        nonzero,
        vec![
            (0, 1),
            (8, 345),
            (12, 5320),
            (16, 8835),
            (20, 1848),
            (24, 35)
        ]
    );

    let min = nonzero
        .iter()
        .map(|&(w, _)| w)
        .find(|&w| w != 0)
        .expect("non-zero codewords");
    assert_eq!(min as u32, RM3014_MIN_DISTANCE);
    assert_eq!(RM3014_CORRECTABLE_ERRORS, 3);
    assert_eq!(RM3014_DETECTABLE_ERRORS, 7);
    assert_eq!(RM3014_DETECTED_WHILE_CORRECTING, 4);
}

#[test]
fn encode_decode_identity_for_all_data_words() {
    for data in 0..CODEBOOK_LEN {
        let data = data as u16;
        assert_eq!(rm3014_decode(rm3014_encode(data)), Some((data, 0)));
    }
}

#[test]
fn corrects_all_single_bit_errors() {
    for data in [0u16, 1, 0x1234, 0x2aaa, 0x3fff] {
        let codeword = rm3014_encode(data);
        for bit in 0..RM3014_CODE_BITS {
            let received = codeword ^ (1u32 << bit);
            assert_eq!(
                rm3014_decode(received),
                Some((data, 1)),
                "{data:#06x} bit {bit}"
            );
        }
    }
}

#[test]
fn corrects_all_double_bit_errors() {
    for data in [0u16, 1, 0x1234, 0x2aaa, 0x3fff] {
        let codeword = rm3014_encode(data);
        for i in 0..RM3014_CODE_BITS {
            for j in (i + 1)..RM3014_CODE_BITS {
                let received = codeword ^ (1u32 << i) ^ (1u32 << j);
                assert_eq!(
                    rm3014_decode(received),
                    Some((data, 2)),
                    "{data:#06x} {i},{j}"
                );
            }
        }
    }
}

#[test]
fn corrects_all_triple_bit_errors() {
    // d = 8 means every weight-3 pattern has a unique nearest codeword.
    for data in [0x1234u16, 0x2aaa] {
        let codeword = rm3014_encode(data);
        for i in 0..RM3014_CODE_BITS {
            for j in (i + 1)..RM3014_CODE_BITS {
                for k in (j + 1)..RM3014_CODE_BITS {
                    let received = codeword ^ (1u32 << i) ^ (1u32 << j) ^ (1u32 << k);
                    assert_eq!(
                        rm3014_decode(received),
                        Some((data, 3)),
                        "{data:#06x} {i},{j},{k}"
                    );
                }
            }
        }
    }
}

#[test]
fn detects_every_four_bit_error() {
    // d = 8 forces the nearest codeword of a weight-4 pattern to sit at
    // distance exactly 4: a codeword at distance <= 3 would put two
    // codewords within 4 + 3 = 7 < 8 of each other. So bounded-distance
    // decoding at t = 3 always refuses. Exhaustive over one codeword.
    let data = 0x1234u16;
    let codeword = rm3014_encode(data);
    for i in 0..RM3014_CODE_BITS {
        for j in (i + 1)..RM3014_CODE_BITS {
            for k in (j + 1)..RM3014_CODE_BITS {
                for l in (k + 1)..RM3014_CODE_BITS {
                    let received = codeword ^ (1u32 << i) ^ (1u32 << j) ^ (1u32 << k) ^ (1u32 << l);
                    let nearest = rm3014_decode_nearest(received);
                    assert_eq!(nearest.distance, 4, "{i},{j},{k},{l}");
                    // Never uniquely wrong: ties, or the right answer.
                    if nearest.unique {
                        assert_eq!(nearest.data, data);
                    }
                }
            }
        }
    }
    // Distance 4 > t, so the correcting entry point refuses.
    assert_eq!(rm3014_decode(codeword ^ 0b1111), None);
}

#[test]
fn errors_beyond_the_detection_guarantee_may_miscorrect() {
    // Documented bounded-distance behaviour: a weight-5 pattern can land at
    // distance 3 from a different codeword (5 + 3 = 8 = d), so decoding
    // succeeds with the wrong data. Pin that this happens rather than
    // pretending the code detects 7 errors while also correcting 3.
    let mut rng = Lcg(0x1234_5678);
    let mut miscorrections = 0u32;
    for data in [0x1234u16, 0x0555] {
        let codeword = rm3014_encode(data);
        for weight in 5..=RM3014_CODE_BITS as u32 {
            for _ in 0..64 {
                let received = codeword ^ rng.error_pattern(weight);
                if let Some((decoded, corrected)) = rm3014_decode(received) {
                    // Whatever comes out is a real codeword at the reported
                    // distance.
                    assert!(u32::from(corrected) <= RM3014_CORRECTABLE_ERRORS);
                    assert_eq!(
                        (rm3014_encode(decoded) ^ received).count_ones(),
                        u32::from(corrected)
                    );
                    if decoded != data {
                        miscorrections += 1;
                    }
                }
            }
        }
    }
    assert!(
        miscorrections > 0,
        "expected miscorrections beyond t + 1 errors"
    );
}

#[test]
fn decode_rejects_words_wider_than_thirty_bits() {
    assert_eq!(rm3014_decode(1u32 << 30), None);
    assert_eq!(rm3014_decode(u32::MAX), None);
    // `rm3014_decode_nearest` masks instead of rejecting.
    assert_eq!(rm3014_decode_nearest(1u32 << 30).distance, 0);
}

#[test]
fn nearest_reports_zero_distance_and_uniqueness_on_clean_codewords() {
    for data in [0u16, 0x2aaa, 0x3fff] {
        let nearest = rm3014_decode_nearest(rm3014_encode(data));
        assert_eq!(
            nearest,
            Rm3014Nearest {
                data,
                distance: 0,
                unique: true
            }
        );
    }
}

#[test]
fn extract_systematic_matches_osmo_tetra_and_ignores_errors() {
    // `tetra_rm3014_decode()` is `*out = inp >> 16`: parity bit errors are
    // invisible to it, information bit errors pass straight through.
    let data = 0x1234u16;
    let codeword = rm3014_encode(data);
    assert_eq!(rm3014_extract_systematic(codeword ^ 1), data);
    assert_eq!(
        rm3014_extract_systematic(codeword ^ (1 << 29)),
        data ^ (1 << 13)
    );
}

#[test]
fn bit_slice_round_trip() {
    for data in [0u16, 1, 0x1234, 0x2aaa, 0x3fff] {
        let data_bits = unpack_data(data);
        let coded = encode_bits(&data_bits);
        assert_eq!(coded.len(), RM3014_CODE_BITS);
        assert!(coded.iter().all(|&b| b <= 1));
        assert_eq!(decode_bits(&coded), Some((data_bits, 0)));

        // One flipped coded bit is still corrected through the slice API.
        let mut damaged = coded;
        damaged[7] ^= 1;
        assert_eq!(decode_bits(&damaged), Some((data_bits, 1)));
    }
}

#[test]
fn decode_bits_rejects_bad_lengths_and_treats_non_zero_as_one() {
    assert_eq!(decode_bits(&[]), None);
    assert_eq!(decode_bits(&[0u8; 29]), None);
    assert_eq!(decode_bits(&[0u8; 31]), None);

    let coded = encode_bits(&unpack_data(0x1234));
    let lenient: Vec<u8> = coded
        .iter()
        .map(|&b| if b == 1 { 0xff } else { 0 })
        .collect();
    assert_eq!(decode_bits(&lenient), decode_bits(&coded));
}

/// Reference convention: negative soft value means `1`, positive means `0`
/// (`viterbi_decode_cch` / `decode_access_assign` in `lower_mac.py`).
fn soft_from_bits(bits: &[u8; RM3014_CODE_BITS], confidence: i16) -> [i16; RM3014_CODE_BITS] {
    let mut soft = [0i16; RM3014_CODE_BITS];
    for (slot, &b) in soft.iter_mut().zip(bits.iter()) {
        *slot = if b != 0 { -confidence } else { confidence };
    }
    soft
}

#[test]
fn decode_soft_agrees_with_hard_decoding_on_clean_blocks() {
    for data in [0u16, 1, 0x1234, 0x2aaa, 0x3fff] {
        let data_bits = unpack_data(data);
        let coded = encode_bits(&data_bits);
        let soft = soft_from_bits(&coded, 127);
        let (decoded, metric) = decode_soft(&soft).expect("30 soft bits");
        assert_eq!(decoded, data_bits);
        // A clean block scores the sum of the confidences.
        assert_eq!(metric, (RM3014_CODE_BITS as f32) * 127.0);
    }
}

#[test]
fn decode_soft_corrects_hard_errors_and_exploits_confidence() {
    let data = 0x1234u16;
    let data_bits = unpack_data(data);
    let coded = encode_bits(&data_bits);

    // Three sign flips at full confidence: still within t = 3.
    let mut soft = soft_from_bits(&coded, 127);
    for &i in &[0usize, 11, 29] {
        soft[i] = -soft[i];
    }
    assert_eq!(decode_soft(&soft).expect("30 soft bits").0, data_bits);

    // Five *low-confidence* sign flips: hard decoding gives up, soft
    // decoding still recovers the block because the flips are weak.
    let mut soft = soft_from_bits(&coded, 127);
    let mut damaged = coded;
    for &i in &[2usize, 5, 13, 21, 28] {
        soft[i] = -soft[i] / 127; // ±1
        damaged[i] ^= 1;
    }
    assert_eq!(decode_bits(&damaged), None);
    assert_eq!(decode_soft(&soft).expect("30 soft bits").0, data_bits);
}

#[test]
fn decode_soft_treats_zero_as_an_erasure() {
    let data_bits = unpack_data(0x2aaa);
    let coded = encode_bits(&data_bits);
    let mut soft = soft_from_bits(&coded, 127);
    for &i in &[1usize, 4, 17] {
        soft[i] = 0;
    }
    let (decoded, metric) = decode_soft(&soft).expect("30 soft bits");
    assert_eq!(decoded, data_bits);
    assert_eq!(metric, ((RM3014_CODE_BITS - 3) as f32) * 127.0);
}

#[test]
fn decode_soft_rejects_bad_lengths() {
    assert_eq!(decode_soft(&[]), None);
    assert_eq!(decode_soft(&[0i16; 29]), None);
    assert_eq!(decode_soft(&[0i16; 31]), None);
}

#[test]
fn aach_field_layout_covers_the_information_block() {
    assert_eq!(AACH_HEADER_OFFSET + AACH_HEADER_BITS, AACH_FIELD1_OFFSET);
    assert_eq!(AACH_FIELD1_OFFSET + AACH_FIELD_BITS, AACH_FIELD2_OFFSET);
    assert_eq!(AACH_FIELD2_OFFSET + AACH_FIELD_BITS, RM3014_DATA_BITS);
}

#[test]
fn pack_and_unpack_are_inverse() {
    for data in 0..CODEBOOK_LEN {
        let data = data as u16;
        assert_eq!(pack_data(&unpack_data(data)), data);
    }
    for data in [0u16, 0x1234, 0x3fff] {
        let codeword = rm3014_encode(data);
        assert_eq!(pack_code(&unpack_code(codeword)), Some(codeword));
    }
}
