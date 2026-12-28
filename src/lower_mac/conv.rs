// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Contains code derived from osmo-tetra (`tetra_conv_enc.c`, `viterbi*.c`),
// (C) 2011 Harald Welte <laforge@gnumonks.org>
// (C) 2011 Sylvain Munaut <tnt@246tNt.com>
// Ported to Rust and modified in 2026. See NOTICE.md.
// Ported from Rust-TETRA-Decoder 12780f6, src/lower_mac/conv.rs.

//! RCPC (Rate-Compatible Punctured Convolutional) coding: puncturing,
//! depuncturing, convolutional encoding, and Viterbi decoding.
//!
//! This is the type-2 ↔ type-3 bit conversion of the TETRA lower MAC.
//!
//! # Specification
//!
//! * ETSI **EN 300 392-2** §8.2.3.1.1 — the rate 1/4 *mother code* used by every
//!   control channel (constraint length `K = 5`, i.e. 16 trellis states):
//!
//!   ```text
//!   G1 = 1 + D           + D4
//!   G2 = 1     + D2 + D3 + D4
//!   G3 = 1 + D + D2      + D4
//!   G4 = 1 + D      + D3 + D4
//!   ```
//!
//! * ETSI **EN 300 392-2** §8.2.3.1.2 — the generic puncturing rule
//!   (`k = period·⌊(i−1)/t⌋ + P[i − t·⌊(i−1)/t⌋]`, all indices **1-based**),
//!   §8.2.3.1.3…§8.2.3.1.6 — the individual puncturing tables.
//! * ETSI **EN 300 395-2** §5.5.2.1, §5.5.2.2, §5.6.2.1 — the speech (TCH/S)
//!   puncturing tables, built on the rate 1/3 mother code:
//!
//!   ```text
//!   G1 = 1 + D + D2 + D3 + D4
//!   G2 = 1 + D      + D3 + D4
//!   G3 = 1     + D2      + D4
//!   ```
//!
//! # Oracles
//!
//! * osmo-tetra `src/lower_mac/tetra_conv_enc.c` — `struct puncturer`,
//!   `P_rate*[]`, `i_func_*()`, `get_punctured_rate()`, `tetra_rcpc_depunct()`,
//!   `conv_enc_in_bit()`.
//! * osmo-tetra `src/lower_mac/viterbi_cch.c` / `viterbi_tch.c` — the generated
//!   `conv_*_next_output` / `conv_*_next_state` trellis tables, decoded by
//!   libosmocore's `osmo_conv_decode()`.
//! * `tetraear/core/lower_mac.py` — `_Puncturer`, `tetra_rcpc_depunct`,
//!   `tetra_rcpc_depunct_soft`, `_viterbi_decode`, `viterbi_decode_cch`,
//!   `viterbi_decode_tch` (itself a port of the above). Parity with this module
//!   is **bit-exact**, including the first-wins tie-break in the Viterbi
//!   add-compare-select.
//!
//! # Bit conventions
//!
//! * **Hard bits** are one bit per byte: `0`, `1`, or `0xFF` for an *erasure*
//!   (a punctured position that the transmitter never sent).
//! * **Soft bits** are `i16` log-likelihood-ish values with the osmo-tetra sign
//!   convention: `value > 0` ⇒ bit `0`, `value < 0` ⇒ bit `1`, `0` ⇒ erasure.
//!   The hard→soft mapping used by the wrappers is `0xFF → 0`, `0 → +127`,
//!   anything else → `-127` (osmo-tetra `viterbi.c::viterbi_dec_sb1_wrapper`).
//! * Trellis output symbols pack the generators **MSB first**: for the rate 1/4
//!   code, bit 3 = `G1`, bit 2 = `G2`, bit 1 = `G3`, bit 0 = `G4`. The
//!   `output_order` slices ([`CCH_OUTPUT_ORDER`], [`TCH_OUTPUT_ORDER`]) encode
//!   that unpacking order and match libosmocore's
//!   `(out >> (N − i − 1)) & 1` metric loop.

use crate::error::{Result, TetraEarError};

// ---------------------------------------------------------------------------
// Puncturing (EN 300 392-2 §8.2.3.1.2 … §8.2.3.1.6; EN 300 395-2 §5.5 / §5.6)
// ---------------------------------------------------------------------------

/// Puncturing table `P` for the rate 2/3 scheme (EN 300 392-2 §8.2.3.1.3).
///
/// osmo-tetra `P_rate2_3`. Entry `0` is a 1-based-indexing placeholder: the
/// spec formula only ever selects `P[1..=t]`.
pub const P_RATE2_3: &[u8] = &[0, 1, 2, 5];

/// Puncturing table `P` for the rate 1/3 scheme (EN 300 392-2 §8.2.3.1.4).
///
/// osmo-tetra `P_rate1_3`.
pub const P_RATE1_3: &[u8] = &[0, 1, 2, 3, 5, 6, 7];

/// Puncturing table `P` for TCH/S class-1 bits (EN 300 395-2 §5.5.2.1).
///
/// osmo-tetra `P_rate8_12`.
pub const P_RATE8_12: &[u8] = &[0, 1, 2, 4];

/// Puncturing table `P` for TCH/S class-2 bits (EN 300 395-2 §5.5.2.2).
///
/// osmo-tetra `P_rate8_18`.
pub const P_RATE8_18: &[u8] = &[0, 1, 2, 3, 4, 5, 7, 8, 10, 11];

/// Puncturing table `P` for TCH/S class-2 bits carried in STCH
/// (EN 300 395-2 §5.6.2.1).
///
/// osmo-tetra `P_rate8_17`.
pub const P_RATE8_17: &[u8] = &[
    0, 1, 2, 3, 4, 5, 7, 8, 10, 11, 13, 14, 16, 17, 19, 20, 22, 23,
];

/// The index mapping `i = f(j)` applied before the puncturing formula.
///
/// EN 300 392-2 §8.2.3.1.5 / §8.2.3.1.6 insert a "skipped" mother-code position
/// at a fixed period so that a 432-bit type-3 block can be produced from a
/// longer mother block; osmo-tetra models this as the `i_func` member of
/// `struct puncturer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IFunc {
    /// `i = j` — osmo-tetra `i_func_equals()`.
    Equals,
    /// `i = j + ⌊(j − 1) / 65⌋` — osmo-tetra `i_func_292()` (EN 300 392-2 §8.2.3.1.5).
    Div65,
    /// `i = j + ⌊(j − 1) / 35⌋` — osmo-tetra `i_func_148()` (EN 300 392-2 §8.2.3.1.6).
    Div35,
}

impl IFunc {
    /// Applies the mapping to the **1-based** type-3 bit index `j`.
    #[must_use]
    pub const fn apply(self, j: usize) -> usize {
        match self {
            Self::Equals => j,
            Self::Div65 => j + (j - 1) / 65,
            Self::Div35 => j + (j - 1) / 35,
        }
    }
}

/// One RCPC puncturing scheme: the table `P`, the group size `t`, the
/// mother-code `period`, and the index mapping.
///
/// Mirrors osmo-tetra's `struct puncturer` and the Python `_Puncturer`.
#[derive(Debug, Clone, Copy)]
pub struct Puncturer {
    /// Puncturing table `P`, 1-based (`p[0]` is an unused placeholder).
    pub p: &'static [u8],
    /// Number of type-3 bits produced per `period` mother-code bits.
    pub t: usize,
    /// Mother-code bits consumed per group of `t` type-3 bits.
    pub period: usize,
    /// Index mapping applied to `j` before the formula.
    pub i_func: IFunc,
}

impl Puncturer {
    /// Computes the **1-based** mother-code index `k` for the **1-based**
    /// type-3 index `j`, per EN 300 392-2 §8.2.3.1.2:
    ///
    /// ```text
    /// i = i_func(j)
    /// k = period · ⌊(i − 1) / t⌋ + P[i − t · ⌊(i − 1) / t⌋]
    /// ```
    ///
    /// Returns `None` if `j == 0` or the derived `P` index is out of range
    /// (impossible for the seven standard schemes, but this keeps the function
    /// total for hand-built [`Puncturer`] values).
    #[must_use]
    pub fn mother_index(&self, j: usize) -> Option<usize> {
        if j == 0 || self.t == 0 {
            return None;
        }
        let i = self.i_func.apply(j);
        let group = (i - 1) / self.t;
        let p_idx = i - self.t * group;
        let p_val = usize::from(*self.p.get(p_idx)?);
        Some(self.period * group + p_val)
    }
}

/// The seven named RCPC puncturing schemes used by TETRA.
///
/// The variant docs name the logical channels each scheme serves; the
/// `(type-2, type-3)` pairs are osmo-tetra's `punct_test_params[]` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PunctureScheme {
    /// Overall rate **2/3** from the rate 1/4 mother code (EN 300 392-2 §8.2.3.1.3).
    ///
    /// Used by BSCH (80→120), SCH/HD, BNCH and STCH (144→216), SCH/HU
    /// (112→168) and SCH/F (288→432). Python key `"2_3"`.
    Rate2Of3,
    /// Overall rate **1/3** from the rate 1/4 mother code (EN 300 392-2 §8.2.3.1.4).
    ///
    /// Python key `"1_3"`.
    Rate1Of3,
    /// **292 → 432**, TCH/4,8 (EN 300 392-2 §8.2.3.1.5).
    ///
    /// Same `P` table as [`Self::Rate2Of3`] but with the `⌊(j−1)/65⌋` index
    /// skip. Python key `"292_432"`.
    Punct292Of432,
    /// **148 → 432**, TCH/2,4 (EN 300 392-2 §8.2.3.1.6).
    ///
    /// Same `P` table as [`Self::Rate1Of3`] but with the `⌊(j−1)/35⌋` index
    /// skip. Python key `"148_432"`.
    Punct148Of432,
    /// **112 → 168**, TCH/S speech class-1 bits (EN 300 395-2 §5.5.2.1).
    ///
    /// Built on the rate 1/3 speech mother code. Python key `"112_168"`.
    Punct112Of168,
    /// **72 → 162**, TCH/S speech class-2 bits (EN 300 395-2 §5.5.2.2).
    ///
    /// Python key `"72_162"`.
    Punct72Of162,
    /// **38 → 80**, TCH/S speech class-2 bits carried in a stolen STCH
    /// half-slot (EN 300 395-2 §5.6.2.1).
    ///
    /// Python key `"38_80"`.
    Punct38Of80,
}

impl PunctureScheme {
    /// Every scheme, in the order of osmo-tetra's `enum tetra_rcpc_puncturer`.
    pub const ALL: [Self; 7] = [
        Self::Rate2Of3,
        Self::Rate1Of3,
        Self::Punct292Of432,
        Self::Punct148Of432,
        Self::Punct112Of168,
        Self::Punct72Of162,
        Self::Punct38Of80,
    ];

    /// Returns the parameter set for this scheme.
    #[must_use]
    pub const fn puncturer(self) -> Puncturer {
        match self {
            // EN 300 392-2 §8.2.3.1.3 (osmo-tetra `punct_2_3`).
            Self::Rate2Of3 => Puncturer {
                p: P_RATE2_3,
                t: 3,
                period: 8,
                i_func: IFunc::Equals,
            },
            // EN 300 392-2 §8.2.3.1.4 (osmo-tetra `punct_1_3`).
            Self::Rate1Of3 => Puncturer {
                p: P_RATE1_3,
                t: 6,
                period: 8,
                i_func: IFunc::Equals,
            },
            // EN 300 392-2 §8.2.3.1.5 (osmo-tetra `punct_292_432`).
            Self::Punct292Of432 => Puncturer {
                p: P_RATE2_3,
                t: 3,
                period: 8,
                i_func: IFunc::Div65,
            },
            // EN 300 392-2 §8.2.3.1.6 (osmo-tetra `punct_148_432`).
            Self::Punct148Of432 => Puncturer {
                p: P_RATE1_3,
                t: 6,
                period: 8,
                i_func: IFunc::Div35,
            },
            // EN 300 395-2 §5.5.2.1 (osmo-tetra `punct_112_168`).
            Self::Punct112Of168 => Puncturer {
                p: P_RATE8_12,
                t: 3,
                period: 6,
                i_func: IFunc::Equals,
            },
            // EN 300 395-2 §5.5.2.2 (osmo-tetra `punct_72_162`).
            Self::Punct72Of162 => Puncturer {
                p: P_RATE8_18,
                t: 9,
                period: 12,
                i_func: IFunc::Equals,
            },
            // EN 300 395-2 §5.6.2.1 (osmo-tetra `punct_38_80`).
            Self::Punct38Of80 => Puncturer {
                p: P_RATE8_17,
                t: 17,
                period: 24,
                i_func: IFunc::Equals,
            },
        }
    }

    /// The Python reference's dictionary key for this scheme
    /// (`lower_mac.PUNCTURERS`), kept so golden vectors can be named identically.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rate2Of3 => "2_3",
            Self::Rate1Of3 => "1_3",
            Self::Punct292Of432 => "292_432",
            Self::Punct148Of432 => "148_432",
            Self::Punct112Of168 => "112_168",
            Self::Punct72Of162 => "72_162",
            Self::Punct38Of80 => "38_80",
        }
    }

    /// Looks a scheme up by its Python/`PUNCTURERS` key.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }
}

/// Erasure marker for hard bits: a mother-code position that was punctured away.
pub const ERASURE: u8 = 0xFF;

/// Depunctures `data` (type-3 hard bits) into a fresh mother-code buffer of
/// `out_len` bits, filling punctured positions with [`ERASURE`].
///
/// Port of `tetra_rcpc_depunct()` (osmo-tetra) / `tetra_rcpc_depunct()`
/// (Python). Out-of-range positions are silently dropped, exactly like the
/// Python's `if 0 < k <= out_len` guard.
#[must_use]
pub fn rcpc_depunct(scheme: PunctureScheme, data: &[u8], out_len: usize) -> Vec<u8> {
    let mut out = vec![ERASURE; out_len];
    rcpc_depunct_into(scheme, data, &mut out);
    out
}

/// Allocation-free [`rcpc_depunct`]: fills `out` with [`ERASURE`] and then
/// scatters `data` into it. `out.len()` plays the role of `out_len`.
pub fn rcpc_depunct_into(scheme: PunctureScheme, data: &[u8], out: &mut [u8]) {
    out.fill(ERASURE);
    let punct = scheme.puncturer();
    for (j0, &bit) in data.iter().enumerate() {
        // 1-based arithmetic preserved verbatim from the spec / C reference.
        if let Some(k) = punct.mother_index(j0 + 1)
            && k > 0
            && k <= out.len()
        {
            out[k - 1] = bit;
        }
    }
}

/// Soft-decision depuncturing: punctured positions become `0` (no information),
/// which contributes nothing to the Viterbi path metric.
///
/// Port of the Python `tetra_rcpc_depunct_soft()`.
#[must_use]
pub fn rcpc_depunct_soft(scheme: PunctureScheme, data: &[i16], out_len: usize) -> Vec<i16> {
    let mut out = vec![0i16; out_len];
    rcpc_depunct_soft_into(scheme, data, &mut out);
    out
}

/// Allocation-free [`rcpc_depunct_soft`]: zeroes `out`, then scatters `data`.
pub fn rcpc_depunct_soft_into(scheme: PunctureScheme, data: &[i16], out: &mut [i16]) {
    out.fill(0);
    let punct = scheme.puncturer();
    for (j0, &val) in data.iter().enumerate() {
        if let Some(k) = punct.mother_index(j0 + 1)
            && k > 0
            && k <= out.len()
        {
            out[k - 1] = val;
        }
    }
}

/// Punctures `mother` (mother-code bits) down to `out_len` type-3 bits by
/// selecting the surviving positions.
///
/// Encoder-side inverse of [`rcpc_depunct`]; port of osmo-tetra's
/// `get_punctured_rate()`. The Python reference has no encoder — this exists so
/// the decoder can be proven by round-trip.
///
/// # Errors
///
/// Returns [`TetraEarError::Decode`] if the puncturing formula selects a
/// mother-code index outside `mother` (i.e. `mother` is too short for `out_len`
/// under this scheme).
pub fn rcpc_punct(scheme: PunctureScheme, mother: &[u8], out_len: usize) -> Result<Vec<u8>> {
    let mut out = vec![0u8; out_len];
    rcpc_punct_into(scheme, mother, &mut out)?;
    Ok(out)
}

/// Allocation-free [`rcpc_punct`]; `out.len()` plays the role of `out_len`.
///
/// # Errors
///
/// As [`rcpc_punct`].
pub fn rcpc_punct_into(scheme: PunctureScheme, mother: &[u8], out: &mut [u8]) -> Result<()> {
    let punct = scheme.puncturer();
    for (j0, slot) in out.iter_mut().enumerate() {
        let k = punct.mother_index(j0 + 1).ok_or_else(|| {
            TetraEarError::Decode(format!(
                "rcpc_punct({}): no mother index for j={}",
                scheme.name(),
                j0 + 1
            ))
        })?;
        let src = k
            .checked_sub(1)
            .filter(|&s| s < mother.len())
            .ok_or_else(|| {
                TetraEarError::Decode(format!(
                    "rcpc_punct({}): mother index {} out of range for {} bits",
                    scheme.name(),
                    k,
                    mother.len()
                ))
            })?;
        *slot = mother[src];
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Trellis tables (EN 300 392-2 §8.2.3.1.1; EN 300 395-2 §5.5.1)
// ---------------------------------------------------------------------------

/// Number of trellis states: constraint length `K = 5` ⇒ `2^(K−1) = 16`.
pub const CONV_N_STATES: usize = 16;

/// Unpacking order of the rate 1/4 mother-code output symbol: `G1, G2, G3, G4`.
///
/// The symbol packs `G1` in bit 3 … `G4` in bit 0, so the transmission order is
/// `[3, 2, 1, 0]` — identical to libosmocore's `(out >> (N − i − 1)) & 1`.
pub const CCH_OUTPUT_ORDER: &[u8] = &[3, 2, 1, 0];

/// Unpacking order of the rate 1/3 speech mother-code symbol: `G1, G2, G3`.
pub const TCH_OUTPUT_ORDER: &[u8] = &[2, 1, 0];

/// `next_output[state][input]` for the rate 1/4 control-channel mother code.
///
/// Verbatim from osmo-tetra `viterbi_cch.c::conv_cch_next_output`; verified in
/// this module's tests against `G1 = 1+D+D4`, `G2 = 1+D2+D3+D4`,
/// `G3 = 1+D+D2+D4`, `G4 = 1+D+D3+D4` (EN 300 392-2 §8.2.3.1.1).
pub const CONV_CCH_NEXT_OUTPUT: [[u8; 2]; CONV_N_STATES] = [
    [0, 15],
    [11, 4],
    [6, 9],
    [13, 2],
    [5, 10],
    [14, 1],
    [3, 12],
    [8, 7],
    [15, 0],
    [4, 11],
    [9, 6],
    [2, 13],
    [10, 5],
    [1, 14],
    [12, 3],
    [7, 8],
];

/// `next_state[state][input]` for the rate 1/4 control-channel mother code:
/// `((state << 1) | input) & 0x0F`.
///
/// Verbatim from osmo-tetra `viterbi_cch.c::conv_cch_next_state`.
pub const CONV_CCH_NEXT_STATE: [[u8; 2]; CONV_N_STATES] = [
    [0, 1],
    [2, 3],
    [4, 5],
    [6, 7],
    [8, 9],
    [10, 11],
    [12, 13],
    [14, 15],
    [0, 1],
    [2, 3],
    [4, 5],
    [6, 7],
    [8, 9],
    [10, 11],
    [12, 13],
    [14, 15],
];

/// `next_output[state][input]` for the rate 1/3 speech (TCH/S) mother code.
///
/// Verbatim from osmo-tetra `viterbi_tch.c::conv_tch_next_output`; verified in
/// this module's tests against `G1 = 1+D+D2+D3+D4`, `G2 = 1+D+D3+D4`,
/// `G3 = 1+D2+D4`.
pub const CONV_TCH_NEXT_OUTPUT: [[u8; 2]; CONV_N_STATES] = [
    [0, 7],
    [6, 1],
    [5, 2],
    [3, 4],
    [6, 1],
    [0, 7],
    [3, 4],
    [5, 2],
    [7, 0],
    [1, 6],
    [2, 5],
    [4, 3],
    [1, 6],
    [7, 0],
    [4, 3],
    [2, 5],
];

/// `next_state[state][input]` for the rate 1/3 speech mother code — identical
/// to [`CONV_CCH_NEXT_STATE`] (same shift register).
pub const CONV_TCH_NEXT_STATE: [[u8; 2]; CONV_N_STATES] = CONV_CCH_NEXT_STATE;

/// A 16-state convolutional code described by its trellis tables.
#[derive(Debug, Clone, Copy)]
pub struct Trellis {
    /// `next_state[state][input_bit]`.
    pub next_state: [[u8; 2]; CONV_N_STATES],
    /// `next_output[state][input_bit]`, output bits packed MSB-first.
    pub next_output: [[u8; 2]; CONV_N_STATES],
    /// Bit indices of `next_output` in transmission order (`G1` first).
    pub output_order: &'static [u8],
}

impl Trellis {
    /// Number of coded output bits per input bit (the mother-code denominator).
    #[must_use]
    pub const fn num_outputs(&self) -> usize {
        self.output_order.len()
    }

    /// Rejects malformed hand-built trellises so the decoder can index without
    /// bounds checks that could panic.
    fn validate(&self) -> Result<()> {
        validate_tables(&self.next_state, self.output_order)
    }
}

/// Shared validation for [`Trellis::validate`] and the decoder entry points,
/// which accept a caller-supplied (non-`'static`) `output_order`.
fn validate_tables(next_state: &[[u8; 2]; CONV_N_STATES], output_order: &[u8]) -> Result<()> {
    if output_order.is_empty() || output_order.len() > 8 {
        return Err(TetraEarError::Decode(format!(
            "viterbi: output_order length {} outside 1..=8",
            output_order.len()
        )));
    }
    if output_order.iter().any(|&b| b >= 8) {
        return Err(TetraEarError::Decode(
            "viterbi: output_order contains a bit index >= 8".to_owned(),
        ));
    }
    if next_state
        .iter()
        .flatten()
        .any(|&s| usize::from(s) >= CONV_N_STATES)
    {
        return Err(TetraEarError::Decode(
            "viterbi: next_state contains an out-of-range state".to_owned(),
        ));
    }
    Ok(())
}

/// The rate 1/4 control-channel mother code (BSCH/BNCH/SCH/STCH).
pub const CONV_CCH: Trellis = Trellis {
    next_state: CONV_CCH_NEXT_STATE,
    next_output: CONV_CCH_NEXT_OUTPUT,
    output_order: CCH_OUTPUT_ORDER,
};

/// The rate 1/3 speech mother code (TCH/S).
///
/// Note: osmo-tetra's `struct osmo_conv_code conv_tch` sets `.N = 4`, which is a
/// copy-paste slip — its `conv_tch_next_output` table only holds 3-bit symbols
/// and EN 300 395-2 §5.5.1 specifies three generators. The Python reference and
/// this port both use `N = 3`.
pub const CONV_TCH: Trellis = Trellis {
    next_state: CONV_TCH_NEXT_STATE,
    next_output: CONV_TCH_NEXT_OUTPUT,
    output_order: TCH_OUTPUT_ORDER,
};

// ---------------------------------------------------------------------------
// Convolutional encoder
// ---------------------------------------------------------------------------

/// Encodes `bits` (one bit per byte, non-zero ⇒ 1) with `trellis`, starting from
/// the all-zero state and emitting `output_order.len()` bits per input bit.
///
/// Port of osmo-tetra `conv_enc_input()` expressed through the trellis tables.
/// No tail bits are appended: TETRA carries its four tail bits inside the
/// type-2 block itself (EN 300 392-2 §8.2.3.1.1).
///
/// # Errors
///
/// Returns [`TetraEarError::Decode`] if `trellis` is malformed: an empty or
/// over-long `output_order`, a bit index `>= 8`, or a `next_state` entry
/// outside `0..CONV_N_STATES`.
pub fn conv_encode(trellis: &Trellis, bits: &[u8]) -> Result<Vec<u8>> {
    trellis.validate()?;
    Ok(conv_encode_raw(trellis, bits))
}

/// Infallible encoder core: masks the state index so a malformed table cannot
/// panic. Public entry points validate first.
fn conv_encode_raw(trellis: &Trellis, bits: &[u8]) -> Vec<u8> {
    let n_out = trellis.output_order.len();
    let mut out = Vec::with_capacity(bits.len() * n_out);
    let mut state = 0usize;
    for &b in bits {
        let input = usize::from(b != 0);
        let sym = trellis.next_output[state][input];
        for &idx in trellis.output_order {
            out.push((sym >> (idx & 7)) & 1);
        }
        state = usize::from(trellis.next_state[state][input]) & (CONV_N_STATES - 1);
    }
    out
}

/// Rate 1/4 control-channel encoder: `bits.len()` type-2 bits → `4 ·
/// bits.len()` mother-code bits (EN 300 392-2 §8.2.3.1.1).
#[must_use]
pub fn conv_encode_cch(bits: &[u8]) -> Vec<u8> {
    conv_encode_raw(&CONV_CCH, bits)
}

/// Rate 1/3 speech encoder: `bits.len()` type-2 bits → `3 · bits.len()`
/// mother-code bits (EN 300 395-2 §5.5.1).
#[must_use]
pub fn conv_encode_tch(bits: &[u8]) -> Vec<u8> {
    conv_encode_raw(&CONV_TCH, bits)
}

// ---------------------------------------------------------------------------
// Viterbi decoder
// ---------------------------------------------------------------------------

/// Initial/"impossible" path metric, matching the Python's `-1e9`.
const METRIC_INIT: f64 = -1e9;
/// Threshold below which a state is treated as unreachable (Python: `-1e8`).
const METRIC_SKIP: f64 = -1e8;

/// Maps a hard bit (`0`, `1`, or [`ERASURE`]) to the osmo-tetra soft value.
///
/// osmo-tetra `viterbi.c::viterbi_dec_sb1_wrapper()`: `0 → 127`,
/// `0xFF → 0` (erasure), anything else → `-127`.
#[must_use]
pub const fn hard_to_soft(bit: u8) -> i16 {
    match bit {
        ERASURE => 0,
        0 => 127,
        _ => -127,
    }
}

/// Reusable Viterbi decoder with preallocated survivor arrays.
///
/// The one-shot [`viterbi_decode`] helper wraps this; long-running pipelines
/// should keep one decoder per thread and call [`ViterbiDecoder::decode_into`]
/// so the `n_bits × 16` decision arrays are allocated once.
#[derive(Debug, Clone)]
pub struct ViterbiDecoder {
    /// Survivor predecessor state, indexed `t * CONV_N_STATES + state`.
    decisions_state: Vec<u8>,
    /// Survivor input bit, indexed `t * CONV_N_STATES + state`.
    decisions_bit: Vec<u8>,
    /// Path metrics for the current trellis step.
    metrics: [f64; CONV_N_STATES],
    /// Scratch metrics for the next trellis step.
    new_metrics: [f64; CONV_N_STATES],
}

impl Default for ViterbiDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl ViterbiDecoder {
    /// Creates a decoder with empty survivor storage.
    #[must_use]
    pub fn new() -> Self {
        Self {
            decisions_state: Vec::new(),
            decisions_bit: Vec::new(),
            metrics: [METRIC_INIT; CONV_N_STATES],
            new_metrics: [METRIC_INIT; CONV_N_STATES],
        }
    }

    /// Decodes `n_bits` information bits from `soft`, writing one bit per byte
    /// into `out[..n_bits]`.
    ///
    /// Exact port of the Python `_viterbi_decode`:
    ///
    /// * metrics start at `-1e9` with state 0 at `0.0` (the encoder is known to
    ///   start in the all-zero state), accumulated in `f64`;
    /// * states with `prev_metric <= -1e8` are skipped as unreachable;
    /// * a soft value of `0` (erasure) contributes nothing; otherwise the
    ///   branch metric adds `+s` when the expected bit is `0` and `-s` when it
    ///   is `1` (libosmocore `b ? -in[i] : in[i]`);
    /// * survivors are updated on a **strict** `>`, so the first branch to reach
    ///   a metric wins ties — this reproduces NumPy/Python tie-breaking exactly;
    /// * the traceback starts at the *first* arg-max final state (`np.argmax`),
    ///   i.e. the trellis is **not** assumed to be terminated.
    ///
    /// # Errors
    ///
    /// Returns [`TetraEarError::Decode`] if `trellis`/`output_order` is
    /// malformed, if `soft` holds fewer than `n_bits · output_order.len()`
    /// values, or if `out` is shorter than `n_bits`.
    pub fn decode_into(
        &mut self,
        trellis: &Trellis,
        soft: &[i16],
        n_bits: usize,
        output_order: &[u8],
        out: &mut [u8],
    ) -> Result<()> {
        validate_tables(&trellis.next_state, output_order)?;
        let num_out = output_order.len();

        let needed = n_bits.checked_mul(num_out).ok_or_else(|| {
            TetraEarError::Decode("viterbi: n_bits * num_outputs overflows".to_owned())
        })?;
        if soft.len() < needed {
            return Err(TetraEarError::Decode(format!(
                "viterbi: need {needed} soft bits for {n_bits} symbols, got {}",
                soft.len()
            )));
        }
        if out.len() < n_bits {
            return Err(TetraEarError::Decode(format!(
                "viterbi: output buffer holds {} bits, need {n_bits}",
                out.len()
            )));
        }
        if n_bits == 0 {
            return Ok(());
        }

        let cells = n_bits * CONV_N_STATES;
        self.decisions_state.clear();
        self.decisions_state.resize(cells, 0);
        self.decisions_bit.clear();
        self.decisions_bit.resize(cells, 0);

        self.metrics = [METRIC_INIT; CONV_N_STATES];
        self.metrics[0] = 0.0;

        for t in 0..n_bits {
            self.new_metrics = [METRIC_INIT; CONV_N_STATES];
            let base = t * num_out;
            let row = t * CONV_N_STATES;
            for state in 0..CONV_N_STATES {
                let prev_metric = self.metrics[state];
                if prev_metric <= METRIC_SKIP {
                    continue;
                }
                for input in 0..2usize {
                    let ns = usize::from(trellis.next_state[state][input]);
                    let out_sym = trellis.next_output[state][input];
                    let mut metric = 0.0f64;
                    for (k, &out_idx) in output_order.iter().enumerate() {
                        let s = soft[base + k];
                        if s == 0 {
                            continue;
                        }
                        let expected = (out_sym >> out_idx) & 1;
                        let s = f64::from(s);
                        metric += if expected == 0 { s } else { -s };
                    }
                    metric += prev_metric;
                    if metric > self.new_metrics[ns] {
                        self.new_metrics[ns] = metric;
                        self.decisions_state[row + ns] = state as u8;
                        self.decisions_bit[row + ns] = input as u8;
                    }
                }
            }
            self.metrics = self.new_metrics;
        }

        // np.argmax: first index attaining the maximum.
        let mut state = 0usize;
        let mut best = self.metrics[0];
        for (idx, &m) in self.metrics.iter().enumerate().skip(1) {
            if m > best {
                best = m;
                state = idx;
            }
        }

        for t in (0..n_bits).rev() {
            let row = t * CONV_N_STATES;
            out[t] = self.decisions_bit[row + state];
            state = usize::from(self.decisions_state[row + state]);
        }
        Ok(())
    }

    /// Allocating wrapper around [`ViterbiDecoder::decode_into`].
    ///
    /// # Errors
    ///
    /// As [`ViterbiDecoder::decode_into`].
    pub fn decode(
        &mut self,
        trellis: &Trellis,
        soft: &[i16],
        n_bits: usize,
        output_order: &[u8],
    ) -> Result<Vec<u8>> {
        let mut out = vec![0u8; n_bits];
        self.decode_into(trellis, soft, n_bits, output_order, &mut out)?;
        Ok(out)
    }
}

/// One-shot Viterbi decode; see [`ViterbiDecoder::decode_into`] for the exact
/// algorithm and its parity guarantees.
///
/// # Errors
///
/// As [`ViterbiDecoder::decode_into`].
pub fn viterbi_decode(
    trellis: &Trellis,
    soft: &[i16],
    n_bits: usize,
    output_order: &[u8],
) -> Result<Vec<u8>> {
    ViterbiDecoder::new().decode(trellis, soft, n_bits, output_order)
}

/// Decodes `sym_count` type-2 bits from depunctured **hard** control-channel
/// bits (`0`/`1`/[`ERASURE`], `4 · sym_count` of them).
///
/// This is the Python `viterbi_decode_cch()` taken through its `uint8` branch —
/// the hard→soft mapping is [`hard_to_soft`] and matches osmo-tetra's
/// `viterbi_dec_sb1_wrapper()`.
///
/// # Errors
///
/// Returns [`TetraEarError::Decode`] if `type3dp` holds fewer than
/// `4 · sym_count` bits.
pub fn viterbi_decode_cch_hard(type3dp: &[u8], sym_count: usize) -> Result<Vec<u8>> {
    decode_hard(&CONV_CCH, type3dp, sym_count)
}

/// Decodes `sym_count` type-2 bits from depunctured **soft** control-channel
/// values (`4 · sym_count` of them; `>0` ⇒ 0, `<0` ⇒ 1, `0` ⇒ erasure).
///
/// This is the Python `viterbi_decode_cch()` taken through its soft branch. The
/// Python sniffs `dtype`; here the caller picks the function explicitly.
///
/// # Errors
///
/// Returns [`TetraEarError::Decode`] if `soft` holds fewer than `4 · sym_count`
/// values.
pub fn viterbi_decode_cch_soft(soft: &[i16], sym_count: usize) -> Result<Vec<u8>> {
    viterbi_decode(&CONV_CCH, soft, sym_count, CONV_CCH.output_order)
}

/// Decodes `sym_count` type-2 bits from depunctured **hard** TCH/S bits
/// (`3 · sym_count` of them). Python `viterbi_decode_tch()`.
///
/// # Errors
///
/// Returns [`TetraEarError::Decode`] if `type3dp` holds fewer than
/// `3 · sym_count` bits.
pub fn viterbi_decode_tch_hard(type3dp: &[u8], sym_count: usize) -> Result<Vec<u8>> {
    decode_hard(&CONV_TCH, type3dp, sym_count)
}

/// Soft-input counterpart of [`viterbi_decode_tch_hard`].
///
/// The Python reference only has the hard path for TCH; this is the natural
/// extension used when the demodulator can supply soft symbols.
///
/// # Errors
///
/// Returns [`TetraEarError::Decode`] if `soft` holds fewer than
/// `3 · sym_count` values.
pub fn viterbi_decode_tch_soft(soft: &[i16], sym_count: usize) -> Result<Vec<u8>> {
    viterbi_decode(&CONV_TCH, soft, sym_count, CONV_TCH.output_order)
}

/// Shared hard-input path: map to soft values, then decode.
fn decode_hard(trellis: &Trellis, type3dp: &[u8], sym_count: usize) -> Result<Vec<u8>> {
    let n_out = trellis.num_outputs();
    let needed = sym_count.checked_mul(n_out).ok_or_else(|| {
        TetraEarError::Decode("viterbi: sym_count * num_outputs overflows".to_owned())
    })?;
    if type3dp.len() < needed {
        return Err(TetraEarError::Decode(format!(
            "viterbi: need {needed} hard bits for {sym_count} symbols, got {}",
            type3dp.len()
        )));
    }
    let soft: Vec<i16> = type3dp[..needed]
        .iter()
        .copied()
        .map(hard_to_soft)
        .collect();
    viterbi_decode(trellis, &soft, sym_count, trellis.output_order)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
#[path = "../../tests/unit/lower_mac/conv/tests.rs"]
mod tests;
