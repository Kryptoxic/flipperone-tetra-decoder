//! Channel coding of speech, clauses 5.4 to 5.6 of EN 300 395-2, written from the clauses.

use super::coding::{ON_AIR, interleaved};

/// Bits of one frame of 30 ms.
pub const FRAME: usize = 137;
/// Frames in a slot.
pub type Pair = [Vec<u8>; 2];

/// Sizes of the sensitivity classes 0, 1 and 2, table 4.
pub const CLASSES: [usize; 3] = [51, 56, 30];

/// The order in which the bits of a frame, numbered from 1, are coded: table 6. Table 5 is the same with each
/// bit of frame A followed by that of frame B.
#[rustfmt::skip]
pub const ORDER: [usize; FRAME] = [
    // Class 0
    35, 36, 37, 38, 39, 40, 41, 42, 43, 47, 48, 56, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 74,
    75, 83, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 101, 102, 110, 115, 116, 117, 118, 119, 120,
    121, 122, 123, 124, 128, 129, 137,
    // Class 1
    58, 85, 112, 54, 81, 108, 135, 50, 77, 104, 131, 45, 72, 99, 126, 55, 82, 109, 136, 5, 13, 34,
    8, 16, 17, 22, 23, 24, 25, 26, 6, 14, 7, 15, 60, 87, 114, 46, 73, 100, 127, 44, 71, 98, 125,
    33, 49, 76, 103, 130, 59, 86, 113, 57, 84, 111,
    // Class 2
    18, 19, 20, 21, 31, 32, 53, 80, 107, 134, 1, 2, 3, 4, 9, 10, 11, 12, 27, 28, 29, 30, 52, 79,
    106, 133, 51, 78, 105, 132,
];

/// The puncturing of a class: which bits, from 1, of every period are sent.
type Puncturing = (usize, &'static [usize]);

/// Rate 2/3 for class 1, clause 5.5.2.1.
pub const TWO_THIRDS: Puncturing = (6, &[1, 2, 4]);
/// Rate 8/18 for class 2 of a full slot, clause 5.5.2.2.
pub const EIGHT_18: Puncturing = (12, &[1, 2, 3, 4, 5, 7, 8, 10, 11]);
/// Rate 8/17 for class 2 of half a slot, clause 5.6.2.1.
pub const EIGHT_17: Puncturing = (
    24,
    &[1, 2, 3, 4, 5, 7, 8, 10, 11, 13, 14, 16, 17, 19, 20, 22, 23],
);

/// The mother code of rate 1/3, clause 5.4.3.1. `state` holds the four bits before, the latest
/// lowest.
pub fn mother(bit: u8, state: u8) -> [u8; 3] {
    let d = |n: u8| state >> (n - 1) & 1;
    [
        bit ^ d(1) ^ d(2) ^ d(3) ^ d(4),
        bit ^ d(1) ^ d(3) ^ d(4),
        bit ^ d(2) ^ d(4),
    ]
}

/// The remainder of `X^degree I(X)`, with the first bit as the lowest power: clause 5.4.2. `taps` are the
/// powers of G below the highest. The first bit returned is f(0).
pub fn parity(bits: &[u8], degree: usize, taps: &[usize]) -> Vec<u8> {
    let mut all = vec![0; degree];
    all.extend(bits);
    for power in (degree..all.len()).rev() {
        if all[power] == 1 {
            all[power] = 0;
            for tap in taps {
                all[power - degree + tap] ^= 1;
            }
        }
    }
    all.truncate(degree);
    all
}

/// Which bits of the mother code are sent for `count` input bits, from 0.
pub fn sent_bits(count: usize, (period, kept): Puncturing) -> Vec<usize> {
    (0..3 * count)
        .filter(|i| kept.contains(&(i % period + 1)))
        .collect()
}

/// Class 0 as it is, then class 1 and class 2 with parity and tail through one encoder.
fn coded(order: &[u8], per_class: [usize; 3], parity: &[u8], class_2: Puncturing) -> Vec<u8> {
    let (class_0, coded) = order.split_at(per_class[0]);
    let input: Vec<u8> = [coded, parity, &[0; 4]].concat();
    let mut state = 0;
    let mut all = Vec::new();
    for bit in &input {
        all.extend(mother(*bit, state));
        state = (state << 1 | bit) & 15;
    }
    let (first, second) = all.split_at(3 * per_class[1]);
    let mut out = class_0.to_vec();
    out.extend(
        sent_bits(per_class[1], TWO_THIRDS)
            .iter()
            .map(|i| first[*i]),
    );
    let rest = input.len() - per_class[1];
    out.extend(sent_bits(rest, class_2).iter().map(|i| second[*i]));
    out
}

/// Two frames as the 432 bits of a slot, before scrambling: clause 5.5.
pub fn full_slot(frames: &Pair) -> Vec<u8> {
    let order: Vec<u8> = ORDER
        .iter()
        .flat_map(|bit| [frames[0][bit - 1], frames[1][bit - 1]])
        .collect();
    let class_2 = &order[order.len() - 2 * CLASSES[2]..];
    let mut check = parity(class_2, 7, &[0, 3]);
    check.push(class_2.iter().chain(&check).fold(0, |sum, bit| sum ^ bit));
    let type3 = coded(&order, CLASSES.map(|size| 2 * size), &check, EIGHT_18);
    let mut out = vec![0; 432];
    for i in 0..18 {
        for j in 0..24 {
            out[i * 24 + j] = type3[j * 18 + i];
        }
    }
    out
}

/// One frame as the 216 bits of the second half of a slot, before scrambling: clause 5.6.
pub fn half_slot(frame: &[u8]) -> Vec<u8> {
    let order: Vec<u8> = ORDER.iter().map(|bit| frame[bit - 1]).collect();
    let check = parity(&order[FRAME - CLASSES[2]..], 4, &[0, 1]);
    let type3 = coded(&order, CLASSES, &check, EIGHT_17);
    let mut out = vec![0; ON_AIR];
    for (i, bit) in type3.iter().enumerate() {
        out[interleaved(i)] = *bit;
    }
    out
}

/// Undoes the convolutional code of a full slot by trying every path. `soft` is positive for 0 and in
/// the order of [`full_slot`]. Returns the 184 coded bits, classes 1 and 2. With `restarts`, the decoder begins anew
/// at class 2, as if the encoder did.
pub fn decode_full_slot(soft: &[f32], restarts: bool) -> Vec<u8> {
    let mut type3 = [0.0; 432];
    for i in 0..18 {
        for j in 0..24 {
            type3[j * 18 + i] = soft[i * 24 + j];
        }
    }
    let mut all = vec![0.0; 3 * 184];
    let places = sent_bits(112, TWO_THIRDS)
        .into_iter()
        .chain(sent_bits(72, EIGHT_18).into_iter().map(|i| i + 336));
    for (place, value) in places.zip(&type3[102..]) {
        all[place] = *value;
    }
    if restarts {
        let mut bits = viterbi(&all[..336], false);
        bits.extend(viterbi(&all[336..], true));
        return bits;
    }
    viterbi(&all, true)
}

fn viterbi(received: &[f32], has_tail: bool) -> Vec<u8> {
    let mut best = [f32::NEG_INFINITY; 16];
    best[0] = 0.0;
    let mut from = Vec::new();
    for values in received.chunks(3) {
        let mut next = [f32::NEG_INFINITY; 16];
        let mut choice = [0_u8; 16];
        for state in 0..16_u8 {
            for bit in 0..2 {
                let sent = mother(bit, state);
                let pairs = sent.iter().zip(values);
                let gain: f32 = pairs.map(|(s, v)| if *s == 0 { *v } else { -v }).sum();
                let to = usize::from((state << 1 | bit) & 15);
                let total = best[usize::from(state)] + gain;
                if total > next[to] {
                    (next[to], choice[to]) = (total, state);
                }
            }
        }
        best = next;
        from.push(choice);
    }
    let mut state = 0;
    if !has_tail {
        state = (0..16)
            .max_by(|a, b| best[*a].total_cmp(&best[*b]))
            .unwrap() as u8;
    }
    let mut bits = Vec::new();
    for choice in from.iter().rev() {
        bits.push(state & 1);
        state = choice[usize::from(state)];
    }
    bits.reverse();
    bits
}
