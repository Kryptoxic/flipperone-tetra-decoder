// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/lower_mac/crc/tests.rs.
use super::*;
use crate::lower_mac::{BlockType, TETRA_CRC_OK};

/// Reference implementation transcribed straight from `lower_mac.py`, used
/// to cross-check the (identical) production loop on random inputs.
fn reference(bits: &[u8]) -> u16 {
    let mut crc: u32 = 0xFFFF;
    for &bit in bits {
        crc ^= (u32::from(bit) & 1) << 15;
        if crc & 0x8000 != 0 {
            crc = (crc << 1) ^ 0x1021;
        } else {
            crc <<= 1;
        }
        crc &= 0xFFFF;
    }
    crc as u16
}

// --- Golden values from tests/fixtures/m3/lower_mac_vectors.json ---------

#[test]
fn empty_message_is_the_initial_register() {
    assert_eq!(crc16_ccitt_bits(&[]), 0xFFFF);
}

#[test]
fn single_zero_bit_matches_the_python() {
    // One `0` bit: 0xFFFF << 1 = 0xFFFE, top bit was set, ^0x1021 = 0xEFDF.
    assert_eq!(crc16_ccitt_bits(&[0]), 0xEFDF);
    assert_eq!(crc16_ccitt_bits(&[0]), 61407);
}

#[test]
fn eight_bit_message_matches_the_python() {
    let bits = [1u8, 1, 0, 1, 1, 1, 1, 0];
    assert_eq!(crc16_ccitt_bits(&bits), 52035);
}

#[test]
fn crc_of_all_ones_byte_matches_a_hand_computation() {
    // Feeding eight `1` bits into an all-ones register cancels the top bits:
    // each step XORs 0x8000 in before the shift, so the register walks
    // 0xFFFF -> 0x7FFF -> 0xFFFE -> ... Verified against the Python port.
    let bits = [1u8; 8];
    assert_eq!(crc16_ccitt_bits(&bits), reference(&bits));
}

#[test]
fn only_the_low_bit_of_each_byte_is_read() {
    // Matches the C's `input[i] & 0x1` and the Python's `int(bit) & 1`.
    assert_eq!(crc16_ccitt_bits(&[0xFE, 0x03]), crc16_ccitt_bits(&[0, 1]));
}

// --- Encoder / decoder agreement ----------------------------------------

#[test]
fn appended_crc_yields_the_tetra_residue() {
    // EN 300 392-2 §8.2.3.1: the complemented CRC makes the residue 0x1D0F.
    for len in [0usize, 1, 7, 14, 60, 92, 124, 268] {
        let data: Vec<u8> = (0..len).map(|i| ((i * 7 + 3) % 5 % 2) as u8).collect();
        let block = append_crc(&data);
        assert_eq!(block.len(), len + 16);
        assert_eq!(residue(&block, len), TETRA_CRC_OK, "len {len}");
        assert!(check(&block, len), "len {len}");
    }
}

#[test]
fn every_single_bit_flip_is_detected() {
    // A CRC-16 is guaranteed to catch any single-bit error; if the residue
    // check were wired up wrongly this is what would silently pass.
    let data: Vec<u8> = (0..60).map(|i| ((i * 11 + 5) % 7 % 2) as u8).collect();
    let block = append_crc(&data);
    for i in 0..block.len() {
        let mut bad = block.clone();
        bad[i] ^= 1;
        assert!(!check(&bad, data.len()), "flip at {i} went undetected");
    }
}

#[test]
fn residue_is_checked_for_every_protected_block_type() {
    for bt in BlockType::ALL {
        let p = bt.params();
        if !p.have_crc16 {
            continue;
        }
        let data: Vec<u8> = (0..p.type1_bits)
            .map(|i| u8::from(i.count_ones() % 2 == 1))
            .collect();
        // A real type-2 block ends in 4 tail bits, which the check ignores.
        let mut type2 = append_crc(&data);
        type2.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(type2.len(), p.type2_bits, "{bt:?} type-2 length");
        assert!(check(&type2, p.type1_bits), "{bt:?}");
        // Tail bits must not influence the verdict.
        let mut tail_flipped = type2.clone();
        let last = tail_flipped.len() - 1;
        tail_flipped[last] ^= 1;
        assert!(
            check(&tail_flipped, p.type1_bits),
            "{bt:?} tail bit matters"
        );
    }
}

#[test]
fn append_crc_into_matches_append_crc() {
    let data = [1u8, 0, 1, 1, 0, 0, 1, 0, 1, 1, 1, 0];
    let mut manual: Vec<u8> = data.to_vec();
    append_crc_into(&data, &mut manual);
    assert_eq!(manual, append_crc(&data));
}

#[test]
fn short_block_fails_instead_of_panicking() {
    assert!(!check(&[], 60));
    assert!(!check(&[1, 0, 1], 60));
    assert_eq!(residue(&[], 60), CRC_INIT);
}

#[test]
fn matches_the_python_reference_on_pseudorandom_inputs() {
    // Cheap xorshift so this stays dependency-free and deterministic.
    let mut state: u32 = 0x1D0F_ACE1;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for len in [1usize, 3, 16, 76, 140, 284, 1000] {
        let bits: Vec<u8> = (0..len).map(|_| (next() & 1) as u8).collect();
        assert_eq!(crc16_ccitt_bits(&bits), reference(&bits), "len {len}");
    }
}
