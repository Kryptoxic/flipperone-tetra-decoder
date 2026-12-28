// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Contains code derived from osmo-tetra (`tetra_scramb.c`),
// (C) 2011 Harald Welte <laforge@gnumonks.org>
// Ported to Rust and modified in 2026. See NOTICE.md.
// Ported from Rust-TETRA-Decoder 12780f6, src/lower_mac/scramble.rs.

//! Scrambling / descrambling (EN 300 392-2 §8.2.5; osmo-tetra `tetra_scramb.c`).
//!
//! The last step of the TETRA channel coder XORs the type-4 bits with the
//! output of a 32-bit linear feedback shift register, producing the type-5 bits
//! that go on air. Scrambling is a pure XOR with a keystream that depends only
//! on the seed, so it is an **involution**: applying it twice with the same
//! seed is the identity, and a receiver descrambles by calling exactly the same
//! function it would use to scramble.
//!
//! The seed is the network's *extended colour code* — colour code, MNC and MCC
//! packed together and shifted up by two, with the two low bits set
//! ([`SCRAMB_INIT`] = 3, §8.2.5.2). Until a receiver has decoded the SYNC PDU
//! out of an SB1 block it does not know the network identity, so the SB1 block
//! itself is scrambled with the bare [`SCRAMB_INIT`] — that is the bootstrap
//! that makes cold synchronization possible.
//!
//! # Feedback polynomial
//!
//! EN 300 392-2 §8.2.5.1 defines
//! `1 + x + x^2 + x^4 + x^5 + x^7 + x^8 + x^10 + x^11 + x^12 + x^16 + x^22 +
//! x^23 + x^26 + x^32`.
//! osmo-tetra spells the taps with `#define ST(x, y) ((x) >> (32 - y))` and
//! taps `32, 26, 23, 22, 16, 12, 11, 10, 8, 7, 5, 4, 2, 1`, i.e. right shifts
//! of `0, 6, 9, 10, 16, 20, 21, 22, 24, 25, 27, 28, 30, 31` — the form
//! `lower_mac.py` and [`LFSR_TAP_SHIFTS`] use.
//!
//! # Soft-decision variant
//!
//! `tetra_scramb_soft()` in `lower_mac.py` negates a soft value where the
//! keystream bit is 1 and leaves it alone where it is 0. Under the sign
//! convention pinned in [`crate::lower_mac`] (positive → 0, negative → 1),
//! negation is precisely "XOR with 1" while preserving the magnitude, so the
//! soft path stays an involution too.

use super::SCRAMB_INIT;

/// Right shifts of the 32-bit LFSR that feed the XOR, in osmo-tetra's order.
///
/// `ST(lfsr, n)` is `lfsr >> (32 - n)`, so osmo-tetra's tap list
/// `32, 26, 23, 22, 16, 12, 11, 10, 8, 7, 5, 4, 2, 1` becomes these shifts.
pub const LFSR_TAP_SHIFTS: [u32; 14] = [0, 6, 9, 10, 16, 20, 21, 22, 24, 25, 27, 28, 30, 31];

/// Width of the MCC field in the scrambling seed: 10 bits (§8.2.5.2).
const MCC_MASK: u32 = 0x3FF;
/// Width of the MNC field in the scrambling seed: 14 bits (§8.2.5.2).
const MNC_MASK: u32 = 0x3FFF;
/// Width of the colour-code field in the scrambling seed: 6 bits (§8.2.5.2).
const COLOUR_MASK: u32 = 0x3F;

/// Clocks the scrambling LFSR once, returning the keystream bit it produced.
///
/// Port of `next_lfsr_bit()` in osmo-tetra `tetra_scramb.c` (and of
/// `_next_lfsr_bit()` in `lower_mac.py`, which returns the new state as a tuple
/// instead of mutating in place). The XOR of the [`LFSR_TAP_SHIFTS`] taps is
/// reduced to one bit, the register shifts right, and the new bit enters at the
/// top.
///
/// ```
/// use tetra::lower_mac::scramble::next_lfsr_bit;
/// // Seed 3: only tap 0 sees a set bit, so the first keystream bit is 1 and
/// // the register becomes 0x8000_0001.
/// let mut lfsr = 3u32;
/// assert_eq!(next_lfsr_bit(&mut lfsr), 1);
/// assert_eq!(lfsr, 0x8000_0001);
/// ```
pub fn next_lfsr_bit(lfsr: &mut u32) -> u8 {
    let state = *lfsr;
    let mut bit = 0u32;
    for shift in LFSR_TAP_SHIFTS {
        bit ^= state >> shift;
    }
    let bit = bit & 1;
    *lfsr = (state >> 1) | (bit << 31);
    bit as u8
}

/// Builds the scrambling LFSR seed from the network identity.
///
/// Exact port of `tetra_scramb_get_init()` (osmo-tetra `tetra_scramb.c`,
/// `tetra_scramb_get_init()` in `lower_mac.py`). EN 300 392-2 §8.2.5.2: the
/// 30-bit extended colour code is `colour | (mnc << 6) | (mcc << 20)`, shifted
/// left by two with [`SCRAMB_INIT`] in the low bits.
///
/// Over-wide arguments are masked to their field widths (10/14/6 bits) exactly
/// as the C and the Python do — `mcc = 1024` therefore contributes nothing.
///
/// ```
/// use tetra::lower_mac::scramble::scramb_get_init;
/// use tetra::lower_mac::SCRAMB_INIT;
/// // No network known yet: the seed degenerates to SCRAMB_INIT.
/// assert_eq!(scramb_get_init(0, 0, 0), SCRAMB_INIT);
/// // MCC 260 (Poland), MNC 1, colour code 1.
/// assert_eq!(scramb_get_init(260, 1, 1), 0x4100_0107);
/// ```
#[must_use]
pub fn scramb_get_init(mcc: u16, mnc: u16, colour: u8) -> u32 {
    let mcc = u32::from(mcc) & MCC_MASK;
    let mnc = u32::from(mnc) & MNC_MASK;
    let colour = u32::from(colour) & COLOUR_MASK;

    let scramb_init = colour | (mnc << 6) | (mcc << 20);
    (scramb_init << 2) | SCRAMB_INIT
}

/// Writes `out.len()` raw keystream bits (`0`/`1`) for the given seed.
///
/// Port of `tetra_scramb_get_bits()` in osmo-tetra. Mostly useful for tests and
/// diagnostics; the decode path uses [`scramb_bits`] / [`scramb_soft`].
pub fn scramb_get_bits(lfsr_init: u32, out: &mut [u8]) {
    let mut lfsr = lfsr_init;
    for slot in out.iter_mut() {
        *slot = next_lfsr_bit(&mut lfsr);
    }
}

/// (De)scrambles hard bits in place: `bits[i] ^= keystream[i]`.
///
/// Exact port of `tetra_scramb_bits()` (osmo-tetra) / `tetra_scramb_bits()` in
/// `lower_mac.py`. Being a plain XOR this is an involution — calling it twice
/// with the same seed restores the input — so the same function scrambles
/// (type-4 → type-5) and descrambles (type-5 → type-4).
///
/// Note that the XOR is applied to the whole byte, so an erasure sentinel
/// ([`crate::lower_mac::HARD_ERASURE`]) would be corrupted; scrambling always
/// happens before depuncturing, where no erasures exist yet.
pub fn scramb_bits(lfsr_init: u32, bits: &mut [u8]) {
    let mut lfsr = lfsr_init;
    for bit in bits.iter_mut() {
        *bit ^= next_lfsr_bit(&mut lfsr);
    }
}

/// Owned variant of [`scramb_bits`].
#[must_use]
pub fn scrambled_bits(lfsr_init: u32, bits: &[u8]) -> Vec<u8> {
    let mut out = bits.to_vec();
    scramb_bits(lfsr_init, &mut out);
    out
}

/// (De)scrambles soft bits in place, negating where the keystream bit is 1.
///
/// Exact port of `tetra_scramb_soft()` in `lower_mac.py`. Under the sign
/// convention of [`crate::lower_mac`] (positive → 0, negative → 1, zero →
/// erasure) negation is the soft analogue of XOR-with-1: it flips the decided
/// bit while preserving the confidence, and leaves erasures at zero. Like the
/// hard variant it is an involution.
///
/// `i16::MIN` has no positive counterpart in `i16`; it is negated with
/// `wrapping_neg` (staying `i16::MIN`) rather than panicking, matching numpy's
/// wrapping `int16` arithmetic. Real soft values are ±127-scaled, so this is a
/// pathological-input guard, not a live path.
pub fn scramb_soft(lfsr_init: u32, bits: &mut [i16]) {
    let mut lfsr = lfsr_init;
    for value in bits.iter_mut() {
        if next_lfsr_bit(&mut lfsr) != 0 {
            *value = value.wrapping_neg();
        }
    }
}

/// Owned variant of [`scramb_soft`].
#[must_use]
pub fn scrambled_soft(lfsr_init: u32, bits: &[i16]) -> Vec<i16> {
    let mut out = bits.to_vec();
    scramb_soft(lfsr_init, &mut out);
    out
}

#[cfg(test)]
#[path = "../../tests/unit/lower_mac/scramble/tests.rs"]
mod tests;
