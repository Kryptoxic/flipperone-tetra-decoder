//! The codes of the lower MAC against EN 300 392-2 V3.8.1, clause 8.2.
//!
//! Expected values are worked out here or by hand, never with the code under test. The module was
//! ported with vectors that come from other decoders; this is the check that they agree with the
//! standard as well.

mod support;

use rand_chacha::rand_core::RngCore;
use support::rng;
use support::tx::coding::{Cell, PARITY, encode_block, reed_muller as reference_code};
use support::tx::random_bits;
use tetra::lower_mac::conv::{PunctureScheme, conv_encode_cch, rcpc_punct};
use tetra::lower_mac::encode;
use tetra::lower_mac::interleave::{block_interl_func, block_interleave};
use tetra::lower_mac::reed_muller::{
    RM_30_14_GEN, decode_bits, decode_soft_checked, encode_bits, rm3014_encode,
};
use tetra::lower_mac::scramble::{scramb_get_bits, scramb_get_init};
use tetra::lower_mac::{BlockType, SCRAMB_INIT, crc};

const CELL: Cell = Cell {
    mcc: 901,
    mnc: 9999,
    colour: 37,
};

/// Every block with a convolutional code: its information bits, and the interleaver's K and a.
/// Tables 8.2 to 8.8, clause 8.3.1.
const BLOCKS: [(BlockType, usize, usize, usize); 5] = [
    (BlockType::Sb1, 60, 120, 11),
    (BlockType::Sb2, 124, 216, 101),
    (BlockType::Ndb, 124, 216, 101),
    (BlockType::SchHu, 92, 168, 13),
    (BlockType::SchF, 268, 432, 103),
];

/// The sequence p(1) to p(count) of clause 8.2.5.2, straight from the recurrence.
fn sequence(e: &dyn Fn(i32) -> u8, count: i32) -> Vec<u8> {
    fn p(k: i32, e: &dyn Fn(i32) -> u8, known: &[u8]) -> u8 {
        match k {
            ..=-30 => 1,
            -29..=0 => e(1 - k),
            _ => known[k as usize - 1],
        }
    }
    let mut known = Vec::new();
    for k in 1..=count {
        let taps = [1, 2, 4, 5, 7, 8, 10, 11, 12, 16, 22, 23, 26, 32];
        let bit = taps.iter().fold(0, |sum, i| sum ^ p(k - i, e, &known));
        known.push(bit);
    }
    known
}

#[test]
fn the_scrambling_sequence_follows_the_recurrence() {
    // e(1) to e(30): country, network, colour code, each with its highest bit first.
    let code = format!("{:010b}{:014b}{:06b}", CELL.mcc, CELL.mnc, CELL.colour);
    let e = |i: i32| code.as_bytes()[i as usize - 1] - b'0';
    let mut got = vec![0; 432];
    scramb_get_bits(scramb_get_init(CELL.mcc, CELL.mnc, CELL.colour), &mut got);
    assert_eq!(got, sequence(&e, 432));

    // The synchronisation block has thirty zeros for a code.
    scramb_get_bits(SCRAMB_INIT, &mut got);
    assert_eq!(got, sequence(&|_| 0, 432));
}

#[test]
fn the_interleaver_is_the_formula_and_a_permutation() {
    for (kind, _, k, a) in BLOCKS {
        let params = kind.params();
        assert_eq!((params.type345_bits, params.interleave_a as usize), (k, a));
        let numbers: Vec<usize> = (1..=k).collect();
        let sent = block_interleave(k, a as u32, &numbers);
        for i in 1..=k {
            // b4(k) = b3(i), k = 1 + ((a * i) mod K)
            let to = 1 + a * i % k;
            assert_eq!(sent[to - 1], i, "{kind:?}");
            assert_eq!(block_interl_func(k, a as u32, i), to, "{kind:?}");
        }
        let mut sorted = sent;
        sorted.sort_unstable();
        assert_eq!(sorted, numbers, "{kind:?} loses bits");
    }
}

#[test]
fn a_single_one_gives_the_generators() {
    // The register holds nothing but the 1 on its way through, so output i at time t is the
    // coefficient of D^t in G_i:
    //   G1 = 1 + D + D^4, G2 = 1 + D^2 + D^3 + D^4, G3 = 1 + D + D^2 + D^4, G4 = 1 + D + D^3 + D^4
    let mother = conv_encode_cch(&[1, 0, 0, 0, 0, 0]);
    #[rustfmt::skip]
    let expected = [
        1, 1, 1, 1,
        1, 0, 1, 1,
        0, 1, 1, 0,
        0, 1, 0, 1,
        1, 1, 1, 1,
        0, 0, 0, 0,
    ];
    assert_eq!(mother, expected);
    // Of every eight, numbers 1, 2 and 5 are sent.
    let sent = rcpc_punct(PunctureScheme::Rate2Of3, &mother, 9).unwrap();
    assert_eq!(sent, [1, 1, 1, 0, 1, 0, 1, 1, 0]);
}

#[test]
fn the_block_check_is_that_of_x25() {
    // The check value everybody publishes for this code (register all ones, inverted at the end)
    // with the highest bit of each byte first is D64E for the text "123456789".
    let text: Vec<u8> = b"123456789"
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |i| byte >> i & 1))
        .collect();
    let checked = crc::append_crc(&text);
    let value = checked[72..].iter().fold(0, |v, b| v << 1 | u32::from(*b));
    assert_eq!(value, 0xD64E);

    // And as the division it is defined by, clause 8.2.3.3, on lengths that fill no byte. The
    // remainder of X^16 M(X) + X^K1 (X^15 + ... + 1), inverted.
    for len in [1, 5, 60, 92, 124, 268] {
        let bits = random_bits(&mut rng(len as u64), len);
        let mut dividend = bits.clone();
        dividend.extend([0; 16]);
        for bit in &mut dividend[..16] {
            *bit ^= 1;
        }
        for i in 0..len {
            if dividend[i] == 1 {
                for term in [0, 4, 11, 16] {
                    dividend[i + term] ^= 1;
                }
            }
        }
        let remainder: Vec<u8> = dividend[len..].iter().map(|bit| 1 - bit).collect();
        let checked = crc::append_crc(&bits);
        assert_eq!(checked[len..], remainder, "{len} bits");
        assert!(crc::check(&checked, len));
    }
}

#[test]
fn the_reed_muller_matrix_is_the_printed_one() {
    for (row, (ours, printed)) in RM_30_14_GEN.iter().zip(PARITY).enumerate() {
        let ours: String = ours.iter().map(|bit| char::from(b'0' + bit)).collect();
        assert_eq!(ours, printed, "row {}", row + 1);
    }
    let data = random_bits(&mut rng(1), 14);
    let ours = encode_bits(&data.clone().try_into().unwrap());
    assert_eq!(ours[..], reference_code(&data));
}

#[test]
fn the_reed_muller_code_has_distance_eight_and_corrects_three_errors() {
    let weight = (1..1 << 14).map(|data| rm3014_encode(data).count_ones());
    assert_eq!(weight.min(), Some(8));

    // The code is linear, so what holds for one word holds for all.
    let data: [u8; 14] = random_bits(&mut rng(2), 14).try_into().unwrap();
    let sent = encode_bits(&data);
    for a in 0..30 {
        for b in a..30 {
            for c in b..30 {
                let mut word = sent;
                let mut wrong = 0;
                for (place, repeated) in [(a, false), (b, b == a), (c, c == b)] {
                    if !repeated {
                        word[place] ^= 1;
                        wrong += 1;
                    }
                }
                assert_eq!(decode_bits(&word), Some((data, wrong)), "{a} {b} {c}");
                // The search over soft values is slow, and a tenth of them has every kind.
                if (a + b + c) % 10 != 0 {
                    continue;
                }
                let soft = word.map(|bit| if bit == 0 { 90 } else { -90 });
                assert_eq!(decode_soft_checked(&soft), Some((data, wrong)));
            }
        }
    }
}

#[test]
fn a_whole_block_comes_out_as_the_standard_says() {
    let e = CELL.extended_colour_code();
    let init = scramb_get_init(CELL.mcc, CELL.mnc, CELL.colour);
    for (kind, len, k, a) in BLOCKS {
        assert_eq!(kind.params().type1_bits, len);
        let bits = random_bits(&mut rng(3), len);
        let ours = encode::encode_block(kind, &bits, init).unwrap();
        assert_eq!(ours, encode_block(&bits, k, a, &e), "{kind:?}");
    }
}

#[test]
fn the_slot_use_is_not_guessed_from_noise() {
    let mut random = rng(4);
    let tries = 20_000;
    let taken = (0..tries)
        .filter(|_| {
            // Two values of equal spread for each bit's sign and size.
            let soft: [i16; 30] = std::array::from_fn(|_| {
                (random.next_u32() % 128) as i16 - (random.next_u32() % 128) as i16
            });
            decode_soft_checked(&soft).is_some()
        })
        .count();
    let share = taken as f64 / f64::from(tries);
    println!("{:.2} % of noise is taken for a slot use", 100.0 * share);
    assert!(share < 0.03, "{share}");
    assert_eq!(decode_soft_checked(&[0; 30]), None);
}
