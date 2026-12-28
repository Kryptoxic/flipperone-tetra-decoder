//! The channel coding of speech, clauses 5.4 to 5.6 of EN 300 395-2, undone.
//!
//! Soft values are positive for 0, and 0 where nothing is known.

use crate::error::Result;
use crate::lower_mac::NDB_BLK_BITS;
use crate::lower_mac::conv::{CONV_TCH, PunctureScheme, ViterbiDecoder, rcpc_depunct_soft};
use crate::lower_mac::interleave::block_deinterleave;

/// Bits of a frame of 30 ms, clause 4.2.
pub const FRAME_BITS: usize = 137;
/// Bits of a slot, clause 5.5.
pub const SLOT_BITS: usize = 432;

/// A frame as the speech decoder wants it: one bit in each byte, in the order of table 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// Whether it passed its check.
    pub is_good: bool,
    /// The bits, or what was made of them.
    pub bits: [u8; FRAME_BITS],
}

impl Frame {
    /// One of which nothing is known.
    pub const LOST: Self = Self {
        is_good: false,
        bits: [0; FRAME_BITS],
    };
}

/// Bits of a frame in the sensitivity classes 0, 1 and 2, table 4.
const CLASSES: [usize; 3] = [51, 56, 30];
/// What the encoder sends to end in state 0.
const TAIL: usize = 4;
/// The matrix of clause 5.5.3.
const LINES: usize = 24;
const COLUMNS: usize = 18;

/// The order in which the bits of a frame are coded, numbered from 1: table 6, and table 5 for each of two frames.
#[rustfmt::skip]
const ORDER: [u8; FRAME_BITS] = [
    // Class 0: pulses, and the lowest bits of delays and gains.
    35, 36, 37, 38, 39, 40, 41, 42, 43, 47, 48, 56, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 74,
    75, 83, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 101, 102, 110, 115, 116, 117, 118, 119, 120,
    121, 122, 123, 124, 128, 129, 137,
    // Class 1.
    58, 85, 112, 54, 81, 108, 135, 50, 77, 104, 131, 45, 72, 99, 126, 55, 82, 109, 136, 5, 13, 34,
    8, 16, 17, 22, 23, 24, 25, 26, 6, 14, 7, 15, 60, 87, 114, 46, 73, 100, 127, 44, 71, 98, 125,
    33, 49, 76, 103, 130, 59, 86, 113, 57, 84, 111,
    // Class 2: the highest bits of filters, delays and gains.
    18, 19, 20, 21, 31, 32, 53, 80, 107, 134, 1, 2, 3, 4, 9, 10, 11, 12, 27, 28, 29, 30, 52, 79,
    106, 133, 51, 78, 105, 132,
];

/// Decodes slots. Each stands for itself: this only keeps memory.
#[derive(Debug, Default)]
pub struct ChannelDecoder {
    viterbi: ViterbiDecoder,
}

impl ChannelDecoder {
    /// Two frames from the values of a slot, clause 5.5. One check covers both.
    ///
    /// # Errors
    ///
    /// None in practice. The interface of the trellis decoder provides for some.
    pub fn full(&mut self, soft: &[i16; SLOT_BITS]) -> Result<[Frame; 2]> {
        let mut type3 = [0; SLOT_BITS];
        for (index, value) in soft.iter().enumerate() {
            type3[index % LINES * COLUMNS + index / LINES] = *value;
        }
        let (ordered, is_good) = self.classes(&type3, 2)?;
        let mut frames = [Frame::LOST; 2];
        for (which, frame) in frames.iter_mut().enumerate() {
            frame.is_good = is_good;
            for (index, place) in ORDER.iter().enumerate() {
                frame.bits[usize::from(*place) - 1] = ordered[2 * index + which];
            }
        }
        Ok(frames)
    }

    /// The frame beside a stolen half, clause 5.6.
    ///
    /// # Errors
    ///
    /// As [`ChannelDecoder::full`].
    pub fn half(&mut self, soft: &[i16; NDB_BLK_BITS]) -> Result<Frame> {
        let type3 = block_deinterleave(NDB_BLK_BITS, 101, soft);
        let (ordered, is_good) = self.classes(&type3, 1)?;
        let mut frame = Frame {
            is_good,
            ..Frame::LOST
        };
        for (bit, place) in ordered.iter().zip(ORDER) {
            frame.bits[usize::from(place) - 1] = *bit;
        }
        Ok(frame)
    }

    /// The bits of so many frames in the order of coding, and whether their check is right.
    fn classes(&mut self, type3: &[i16], frames: usize) -> Result<(Vec<u8>, bool)> {
        let [class_0, class_1, class_2] = CLASSES.map(|size| size * frames);
        // The rate changes between the classes, the trellis goes on: clause 5.5.2.
        let (scheme, parity): (_, &[usize]) = if frames == 2 {
            (PunctureScheme::Punct72Of162, &[0, 3, 7])
        } else {
            (PunctureScheme::Punct38Of80, &[0, 1, 4])
        };
        let degree = parity[parity.len() - 1];
        // A whole slot has one bit more, over all the others: clause 5.5.1.
        let check = degree + usize::from(frames == 2);
        let last = class_2 + check + TAIL;
        let (plain, coded) = type3.split_at(class_0);
        let (first, second) = coded.split_at(class_1 * 3 / 2);
        let mut mother = rcpc_depunct_soft(PunctureScheme::Punct112Of168, first, 3 * class_1);
        mother.extend(rcpc_depunct_soft(scheme, second, 3 * last));
        // The tail leaves the encoder in state 0. Four more zeros without a doubt rule out every other end.
        mother.extend([i16::MAX; 3 * TAIL]);
        let decoded = self.viterbi.decode(
            &CONV_TCH,
            &mother,
            class_1 + last + TAIL,
            CONV_TCH.output_order,
        )?;
        let covered = &decoded[class_1..class_1 + class_2 + check];
        let (with_parity, over_all) = covered.split_at(class_2 + degree);
        let is_even = over_all.is_empty() || covered.iter().sum::<u8>() % 2 == 0;
        let is_good = is_even && is_multiple(with_parity, parity);

        let mut ordered: Vec<u8> = plain.iter().map(|value| u8::from(*value < 0)).collect();
        ordered.extend(&decoded[..class_1 + class_2]);
        Ok((ordered, is_good))
    }
}

/// Clause 5.4.2: the bits are the powers from the degree up, and then the parity, which stands for the powers below.
/// `powers` are those of the generator.
fn is_multiple(bits: &[u8], powers: &[usize]) -> bool {
    let degree = powers[powers.len() - 1];
    let (data, parity) = bits.split_at(bits.len() - degree);
    let mut all = [parity, data].concat();
    for top in (degree..all.len()).rev() {
        if all[top] == 1 {
            for power in powers {
                all[top - degree + power] ^= 1;
            }
        }
    }
    all.iter().all(|bit| *bit == 0)
}
