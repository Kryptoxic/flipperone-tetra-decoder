//! The two continuous downlink bursts, tables 9.7 and 9.9.

use super::modulator::{bits_for_step, phase_step};

/// Normal training sequence 1, equation 9.4.
pub const N: [u8; 22] = [
    1, 1, 0, 1, 0, 0, 0, 0, 1, 1, 1, 0, 1, 0, 0, 1, 1, 1, 0, 1, 0, 0,
];
/// Normal training sequence 2, equation 9.5.
pub const P: [u8; 22] = [
    0, 1, 1, 1, 1, 0, 1, 0, 0, 1, 0, 0, 0, 0, 1, 1, 0, 1, 1, 1, 1, 0,
];
/// Normal training sequence 3, equation 9.6. It spans the border between two bursts.
pub const Q: [u8; 22] = [
    1, 0, 1, 1, 0, 1, 1, 1, 0, 0, 0, 0, 0, 1, 1, 0, 1, 0, 1, 1, 0, 1,
];
/// Synchronisation training sequence, equation 9.11.
pub const Y: [u8; 38] = [
    1, 1, 0, 0, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 0, 1, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0, 1,
    1, 0, 0, 1, 1, 1,
];

/// Bits in a slot, clause 9.4.4.1.
pub const SLOT_BITS: usize = 510;

/// Which normal training sequence a burst carries, table 9.13.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NormalSequence {
    /// Sequence 1: both blocks belong to one channel.
    One,
    /// Sequence 2: each block is a channel.
    Two,
}

/// The frequency correction field, equations 9.1 to 9.3.
fn frequency_correction() -> Vec<u8> {
    [vec![1; 8], vec![0; 64], vec![1; 8]].concat()
}

/// Sets the pair of bits that symbol `at` carries so that the phase turns by nothing in all over
/// that symbol and the symbols `n1` to `n2`. Equation 9.14, symbols numbered from 1.
fn adjust_phase(bits: &mut [u8], at: usize, n1: usize, n2: usize) {
    let turned: u32 = (n1..=n2)
        .map(|n| u32::from(phase_step(bits[2 * n - 2], bits[2 * n - 1])))
        .sum();
    let step = (8 - turned % 8) as u8;
    bits[2 * at - 2..2 * at].copy_from_slice(&bits_for_step(step));
}

/// A normal continuous downlink burst, table 9.7.
pub fn normal_burst(
    block1: &[u8],
    broadcast: &[u8],
    sequence: NormalSequence,
    block2: &[u8],
) -> Vec<u8> {
    assert_eq!(
        (block1.len(), broadcast.len(), block2.len()),
        (216, 30, 216)
    );
    let training = match sequence {
        NormalSequence::One => &N,
        NormalSequence::Two => &P,
    };
    let mut bits = [
        &Q[10..],
        &[0, 0],
        block1,
        &broadcast[..14],
        training,
        &broadcast[14..],
        block2,
        &[0, 0],
        &Q[..10],
    ]
    .concat();
    assert_eq!(bits.len(), SLOT_BITS);
    // ha and hb of table 9.15.
    adjust_phase(&mut bits, 7, 8, 122);
    adjust_phase(&mut bits, 250, 123, 249);
    bits
}

/// A synchronisation continuous downlink burst, table 9.9.
pub fn sync_burst(sync_block: &[u8], broadcast: &[u8], block2: &[u8]) -> Vec<u8> {
    assert_eq!(
        (sync_block.len(), broadcast.len(), block2.len()),
        (120, 30, 216)
    );
    let mut bits = [
        &Q[10..],
        &[0, 0],
        &frequency_correction(),
        sync_block,
        &Y,
        broadcast,
        block2,
        &[0, 0],
        &Q[..10],
    ]
    .concat();
    assert_eq!(bits.len(), SLOT_BITS);
    // hc and hd of table 9.15.
    adjust_phase(&mut bits, 7, 8, 108);
    adjust_phase(&mut bits, 250, 109, 249);
    bits
}
