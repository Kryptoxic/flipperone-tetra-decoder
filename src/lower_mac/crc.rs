// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Contains code derived from osmo-tetra (`crc_simple.c`),
// (C) 2011 Holger Hans Peter Freyther
// Ported to Rust and modified in 2026. See NOTICE.md.
// Ported from Rust-TETRA-Decoder 12780f6, src/lower_mac/crc.rs.

//! TETRA CRC-16 (CCITT polynomial `0x1021`, init `0xFFFF`; `TETRA_CRC_OK = 0x1D0F`).
//!
//! EN 300 392-2 §8.2.3.1 protects the type-1 bits of every RCPC-coded block
//! with a 16-bit CRC before convolutional encoding, using the CCITT generator
//! `g(x) = x^16 + x^12 + x^5 + 1` (`0x1021`) with an all-ones initial register.
//! The **ones-complement** of the resulting remainder is appended, which makes
//! the CRC of `data ‖ crc` a constant: [`TETRA_CRC_OK`] = `0x1D0F`, the
//! MSB-first counterpart of the X.25 "good FCS" magic `0xF0B8`. A receiver
//! therefore never compares CRCs — it just checks the residue.
//!
//! Oracles: osmo-tetra `src/lower_mac/crc_simple.c` (`crc16_ccitt_bits()`,
//! which forwards to `crc16_itut_bits(0xffff, …)`) and `crc16_ccitt_bits()` in
//! `tetraear/core/lower_mac.py`. All three agree bit for bit.
//!
//! Bits are **unpacked**: one bit per `u8`, only the least-significant bit is
//! read (`bit & 1`), most-significant bit of the message first — the same
//! `input[i] & 0x1` masking the C does.

use super::TETRA_CRC_OK;

/// CRC-16 generator polynomial `x^16 + x^12 + x^5 + 1`, CCITT/ITU-T.
///
/// osmo-tetra `crc_simple.c`: `#define GEN_POLY 0x1021`.
pub const GEN_POLY: u16 = 0x1021;

/// Initial CRC register value: all ones (EN 300 392-2 §8.2.3.1).
pub const CRC_INIT: u16 = 0xFFFF;

/// Number of CRC bits appended to the type-1 bits of a protected block.
pub const CRC_BITS: usize = 16;

/// CRC-16/CCITT over unpacked bits, MSB of the message first.
///
/// Exact port of `crc16_ccitt_bits()` in `lower_mac.py` and of osmo-tetra's
/// `crc16_itut_bits(0xffff, bits, len)`: for each input bit the register is
/// XORed with `bit << 15`, then shifted left one place, XORing in [`GEN_POLY`]
/// whenever the bit shifted out was set.
///
/// Only bit 0 of each input byte is significant, so soft-decision sentinels
/// must be hard-decided (see [`crate::lower_mac::hard_decide`]) first.
///
/// ```
/// use tetra::lower_mac::crc::crc16_ccitt_bits;
/// // Empty message: the register is still its initial value.
/// assert_eq!(crc16_ccitt_bits(&[]), 0xFFFF);
/// ```
#[must_use]
pub fn crc16_ccitt_bits(bits: &[u8]) -> u16 {
    let mut crc: u16 = CRC_INIT;
    for &bit in bits {
        crc ^= u16::from(bit & 1) << 15;
        // `crc << 1` discards the top bit exactly as the C's uint16_t does.
        if crc & 0x8000 != 0 {
            crc = (crc << 1) ^ GEN_POLY;
        } else {
            crc <<= 1;
        }
    }
    crc
}

/// Checks the CRC-16 of a type-2 block carrying `type1_len` payload bits.
///
/// Exact port of the check in `_decode_block()`:
///
/// ```text
/// crc = crc16_ccitt_bits(type2[:type1_bits + 16])
/// crc_ok = crc == TETRA_CRC_OK
/// ```
///
/// The trailing 4 tail bits of the type-2 block are deliberately excluded.
/// A block shorter than `type1_len + 16` bits is checked over whatever is
/// present — numpy slicing truncates rather than raising, and the residue
/// will simply not match — so this never panics on malformed input.
#[must_use]
pub fn check(type2_bits: &[u8], type1_len: usize) -> bool {
    residue(type2_bits, type1_len) == TETRA_CRC_OK
}

/// The CRC residue of a type-2 block: `crc16_ccitt_bits(type2[..type1_len+16])`.
///
/// Equals [`TETRA_CRC_OK`] exactly when the block is intact; exposed so
/// diagnostics can report *what* the residue was.
#[must_use]
pub fn residue(type2_bits: &[u8], type1_len: usize) -> u16 {
    let end = type1_len.saturating_add(CRC_BITS).min(type2_bits.len());
    crc16_ccitt_bits(&type2_bits[..end])
}

/// Appends the 16 CRC bits that EN 300 392-2 §8.2.3.1 puts after the type-1
/// bits: the **ones-complement** of [`crc16_ccitt_bits`], most-significant bit
/// first.
///
/// This is the encoder side, present so tests can generate valid blocks; a
/// live receiver only ever calls [`check`]. By construction
/// `check(&append_crc(data), data.len())` is `true` for every `data`.
///
/// The 4 tail bits that complete a type-2 block are *not* added here — they
/// belong to the convolutional encoder ([`crate::lower_mac::conv`]).
#[must_use]
pub fn append_crc(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + CRC_BITS);
    out.extend(data.iter().map(|b| b & 1));
    append_crc_into(data, &mut out);
    out
}

/// Pushes the 16 complemented CRC bits of `data` onto `out`, MSB first.
///
/// The allocation-free half of [`append_crc`]: `out` is *not* cleared, so a
/// caller can build `payload ‖ crc` in one buffer.
pub fn append_crc_into(data: &[u8], out: &mut Vec<u8>) {
    let crc = !crc16_ccitt_bits(data);
    out.extend((0..CRC_BITS).map(|i| ((crc >> (15 - i)) & 1) as u8));
}

#[cfg(test)]
#[path = "../../tests/unit/lower_mac/crc/tests.rs"]
mod tests;
