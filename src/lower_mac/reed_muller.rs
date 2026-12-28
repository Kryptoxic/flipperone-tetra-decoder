// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Contains code derived from osmo-tetra (`tetra_rm3014.c`),
// (C) 2011 Harald Welte <laforge@gnumonks.org>
// Ported to Rust and modified in 2026. See NOTICE.md.
// Ported from Rust-TETRA-Decoder 12780f6, src/lower_mac/reed_muller.rs.

//! Shortened **Reed-Muller RM(30,14)** block code — the AACH (Access Assignment
//! CHannel), carried in the "BBK" (broadcast block) of every downlink burst.
//!
//! # Specification
//!
//! ETSI **EN 300 392-2 §8.2.3.2** ("Short RM (30,14) block code") defines the
//! shortened Reed-Muller code that protects the 14-bit AACH type-1 block. The
//! generator matrix transcribed in [`RM_30_14_GEN`] is taken verbatim from the
//! osmo-tetra reference implementation, which itself cites that clause:
//!
//! <https://raw.githubusercontent.com/osmocom/osmo-tetra/master/src/lower_mac/tetra_rm3014.c>
//! (`rm_30_14_gen[14][16]`, `tetra_rm3014_init`, `tetra_rm3014_compute`,
//! `tetra_rm3014_decode`; (C) 2011 Harald Welte, AGPL-3.0).
//!
//! # Bit ordering (matches osmo-tetra exactly)
//!
//! osmo-tetra packs the code into a `uint32_t` **MSB-first**:
//!
//! * `tetra_rm3014_init()` builds one 30-bit row per information bit as
//!   `(1 << (16 + 13 - i)) | shift_bits_together(rm_30_14_gen[i], 16)`, i.e. the
//!   upper 14 bits (u32 bits 29..=16) are an identity matrix and the lower
//!   16 bits (u32 bits 15..=0) are the parity columns, with `gen[i][0]` landing
//!   in bit 15. See [`RM_30_14_ROWS`].
//! * `tetra_rm3014_compute()` reads the information word as
//!   `(in >> (14 - 1 - i)) & 1`, so u16 bit 13 is the **first** transmitted
//!   information bit and u16 bit 0 the fourteenth.
//!
//! Consequently the first transmitted coded bit is u32 bit 29 and the last is
//! u32 bit 0. The bit-slice helpers in this module use that same order:
//! `bits[0]` is the first transmitted bit.
//!
//! # The code is systematic — and what that means for the reference decoders
//!
//! Because the generator is `[I₁₄ | P]`, **the first 14 coded bits are exactly
//! the 14 information bits** (verified exhaustively over all 16 384 words by
//! `code_is_systematic_in_the_top_14_bits`). osmo-tetra exploits this: its
//! `tetra_rm3014_decode()` is nothing but `*out = inp >> 16;` with a comment
//! saying error correction is left "for the future", and it always returns 0.
//! Its only caller, `tetra_lower_mac.c`, does not even go that far — the
//! `TPSAP_T_BBK` branch reads `/* FIXME: RM3014-decode */` and `memcpy`s the
//! type-4 bits straight through. The Python original mirrors this: for
//! `BlockType.BBK` it takes `type2 = type4[:30]` and `type1 = type2[:14]`.
//!
//! **Deviation (deliberate).** [`rm3014_extract_systematic`] reproduces that
//! zero-correction shortcut bit-for-bit, so parity with both oracles is
//! testable. On top of it this module adds the error correction that neither
//! oracle implements ([`rm3014_decode`], [`decode_bits`], [`decode_soft`]).
//! That is a strict superset: on error-free input every entry point returns the
//! same 14 bits the oracles do.
//!
//! # Error-correcting capability (verified exhaustively, not assumed)
//!
//! The minimum Hamming distance of this generator is **8**, not the 5 or 6 that
//! is sometimes quoted for "the (30,14) RM code". The weight distribution of
//! the 16 384 codewords is `w=0:1, w=8:345, w=12:5320, w=16:8835, w=20:1848,
//! w=24:35` — every weight is a multiple of 4 and the maximum weight is 24.
//! Therefore:
//!
//! * guaranteed correction `t = ⌊(d − 1) / 2⌋ =` **3**
//!   ([`RM3014_CORRECTABLE_ERRORS`]) — all 1-, 2- and 3-bit error patterns have
//!   a unique nearest codeword (4 526 = 1 + 30 + 435 + 4060 cosets with a
//!   unique leader of weight ≤ 3);
//! * guaranteed detection of **7** errors ([`RM3014_DETECTABLE_ERRORS`]) *only*
//!   for a decoder that never corrects, e.g. `rm3014_encode(data) == received`;
//! * when correcting `t = 3`, simultaneous guaranteed detection is
//!   `d − t − 1 =` **4** ([`RM3014_DETECTED_WHILE_CORRECTING`]). A weight-5
//!   pattern can land at distance 3 from a *different* codeword (5 + 3 = 8 = d),
//!   so [`rm3014_decode`] can and does miscorrect beyond 4 errors — this is the
//!   usual bounded-distance trade-off, not a defect, and it is exercised by
//!   `errors_beyond_the_detection_guarantee_may_miscorrect`;
//! * at Hamming distance 4 maximum-likelihood decoding is *ambiguous* for
//!   20 265 of the 27 405 weight-4 patterns and never uniquely wrong for the
//!   remaining 7 140, and the covering radius is 7.
//!
//! [`rm3014_decode`] returns `None` beyond `t = 3`; [`rm3014_decode_nearest`]
//! always reports the maximum-likelihood candidate together with its distance
//! and a uniqueness flag, so a caller may apply a different policy.
//!
//! # Provenance and residual risk
//!
//! There is **no independent oracle for the parity columns**. Both osmo-tetra
//! and the Python original decode the AACH by truncation (see above), so
//! neither ever multiplies by `P`; no captured reference output exists that
//! would disagree if a column of [`RM_30_14_GEN`] had been transcribed wrongly.
//! [`RM_30_14_ROWS`] is *derived* from [`RM_30_14_GEN`], and the
//! `OSMO_TETRA_ROWS` values pinned in the tests are a second hand transcription
//! of the same upstream file, so the two agree by construction — a shared
//! transcription slip would survive every encode∘decode self-consistency check
//! in this module.
//!
//! Correctness of the generator therefore rests on exactly two legs:
//!
//! 1. the transcription from the cited osmo-tetra URL, character for character
//!    from `rm_30_14_gen[14][16]`; and
//! 2. the **weight-distribution signature** `{0:1, 8:345, 12:5320, 16:8835,
//!    20:1848, 24:35}` asserted by `minimum_distance_is_eight`. This is the
//!    strongest independent evidence available without an off-air capture: the
//!    code is *doubly even* (every codeword weight is a multiple of 4) with
//!    `d = 8`, a structural property that a wrong parity column would almost
//!    certainly destroy — flipping a single generator bit makes half the
//!    codewords odd-weight and collapses the minimum distance.
//!
//! **Residual risk.** A transcription error that happened to preserve double
//! evenness would not be caught here. Because the AACH carries no CRC, it would
//! surface as *silent miscorrection of real traffic* wherever a caller makes the
//! correcting entry points ([`rm3014_decode`], [`decode_bits`], [`decode_soft`])
//! its default instead of [`rm3014_extract_systematic`]: a burst with 1..=3
//! genuine bit errors would be "corrected" onto the wrong codeword and reported
//! with a small, confident distance, yielding a wrong downlink usage marker that
//! nothing downstream can flag. Closing this gap needs an off-air test — feed
//! captured AACH blocks through and confirm the received 30-bit words cluster on
//! codewords of *this* generator (distance 0 strongly dominant) rather than
//! spreading uniformly. That fixture does not exist in the tree yet.
//!
//! # AACH field layout (parsed elsewhere)
//!
//! The 14 decoded bits are the AACH "Access-Assign" PDU (EN 300 392-2 §21.4.7).
//! Consumers split them as
//!
//! | Bits (transmit order) | Width | Field |
//! |---|---|---|
//! | 0..2  | 2 | header  ([`AACH_HEADER_OFFSET`] / [`AACH_HEADER_BITS`]) |
//! | 2..8  | 6 | field 1 ([`AACH_FIELD1_OFFSET`] / [`AACH_FIELD_BITS`]) |
//! | 8..14 | 6 | field 2 ([`AACH_FIELD2_OFFSET`] / [`AACH_FIELD_BITS`]) |
//!
//! matching `decode_access_assign()` in `tetraear/core/lower_mac.py`, where a
//! header of 0 means "no downlink usage marker" and headers 1..=3 make field 1
//! the downlink usage marker. **This module deliberately does not parse those
//! fields** — `channels.rs` owns that mapping. The constants exist only so the
//! two modules agree on the layout.

/// Information bits per RM(30,14) block (EN 300 392-2 §8.2.3.2).
pub const RM3014_DATA_BITS: usize = 14;

/// Coded bits per RM(30,14) block (EN 300 392-2 §8.2.3.2).
pub const RM3014_CODE_BITS: usize = 30;

/// Parity bits per block: `RM3014_CODE_BITS - RM3014_DATA_BITS`.
///
/// osmo-tetra's generator rows carry these in the low 16 bits of a `uint32_t`.
pub const RM3014_PARITY_BITS: usize = RM3014_CODE_BITS - RM3014_DATA_BITS;

/// Minimum Hamming distance of the code, established exhaustively over all
/// 16 384 codewords by `minimum_distance_is_eight`.
pub const RM3014_MIN_DISTANCE: u32 = 8;

/// Guaranteed correction capability `⌊(d − 1) / 2⌋ = 3`.
pub const RM3014_CORRECTABLE_ERRORS: u32 = (RM3014_MIN_DISTANCE - 1) / 2;

/// Errors guaranteed *detected* by a decoder that never corrects: `d − 1 = 7`.
///
/// [`rm3014_decode`] does correct, so its detection guarantee is the smaller
/// [`RM3014_DETECTED_WHILE_CORRECTING`].
pub const RM3014_DETECTABLE_ERRORS: u32 = RM3014_MIN_DISTANCE - 1;

/// Errors guaranteed detected *while simultaneously correcting* `t = 3`:
/// `d − t − 1 = 4`.
///
/// This is the guarantee [`rm3014_decode`] actually offers. Patterns of weight
/// 5..=7 may fall within `t` of a wrong codeword and be silently miscorrected.
pub const RM3014_DETECTED_WHILE_CORRECTING: u32 =
    RM3014_MIN_DISTANCE - RM3014_CORRECTABLE_ERRORS - 1;

/// Offset of the AACH header field within the 14 decoded bits (see module docs).
pub const AACH_HEADER_OFFSET: usize = 0;
/// Width of the AACH header field.
pub const AACH_HEADER_BITS: usize = 2;
/// Offset of AACH field 1 (the downlink usage marker for headers 1..=3).
pub const AACH_FIELD1_OFFSET: usize = 2;
/// Offset of AACH field 2.
pub const AACH_FIELD2_OFFSET: usize = 8;
/// Width of AACH field 1 and field 2.
pub const AACH_FIELD_BITS: usize = 6;

/// Generator matrix of the shortened RM(30,14) code, EN 300 392-2 §8.2.3.2.
///
/// Transcribed verbatim from `rm_30_14_gen[14][16]` in
/// <https://raw.githubusercontent.com/osmocom/osmo-tetra/master/src/lower_mac/tetra_rm3014.c>.
/// Row `i` holds the 16 parity columns for information bit `i`; the systematic
/// identity part is implicit and is added by [`RM_30_14_ROWS`].
pub const RM_30_14_GEN: [[u8; RM3014_PARITY_BITS]; RM3014_DATA_BITS] = [
    [1, 0, 0, 1, 1, 0, 1, 1, 0, 1, 1, 0, 0, 0, 0, 0],
    [0, 0, 1, 0, 1, 1, 0, 1, 1, 1, 1, 0, 0, 0, 0, 0],
    [1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0],
    [1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0],
    [1, 0, 0, 1, 1, 0, 0, 0, 0, 0, 1, 1, 1, 0, 1, 0],
    [0, 1, 0, 1, 0, 1, 0, 0, 0, 0, 1, 1, 0, 1, 1, 0],
    [0, 0, 1, 0, 1, 1, 0, 0, 0, 0, 1, 0, 1, 1, 1, 0],
    [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1],
    [1, 0, 0, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0, 1],
    [0, 1, 0, 0, 0, 0, 1, 0, 1, 0, 1, 1, 0, 1, 0, 1],
    [0, 0, 1, 0, 0, 0, 0, 1, 1, 0, 1, 0, 1, 1, 0, 1],
    [0, 0, 0, 1, 0, 0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 1],
    [0, 0, 0, 0, 1, 0, 0, 1, 0, 1, 1, 0, 1, 0, 1, 1],
    [0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1],
];

/// The 14 packed generator rows, i.e. the codewords of the unit information
/// vectors, in osmo-tetra's `uint32_t` layout.
///
/// Computed exactly as `tetra_rm3014_init()` does — identity bit in
/// `1 << (16 + 13 - i)`, parity from [`RM_30_14_GEN`] with `gen[i][0]` at bit 15.
/// The values are pinned by `generator_rows_match_osmo_tetra_init`, which lists
/// the hex printed by that function.
pub const RM_30_14_ROWS: [u32; RM3014_DATA_BITS] = build_rm_30_14_rows();

/// Port of osmo-tetra `tetra_rm3014_init()` (which only prints the rows it
/// derives); evaluated at compile time here instead.
const fn build_rm_30_14_rows() -> [u32; RM3014_DATA_BITS] {
    let mut rows = [0u32; RM3014_DATA_BITS];
    let mut i = 0;
    while i < RM3014_DATA_BITS {
        // Upper 14 bits: identity matrix (`1 << (16 + 13 - i)` in the C).
        let mut val = 1u32 << (RM3014_PARITY_BITS + RM3014_DATA_BITS - 1 - i);
        // Lower 16 bits: `shift_bits_together(rm_30_14_gen[i], 16)`.
        let mut j = 0;
        while j < RM3014_PARITY_BITS {
            val |= (RM_30_14_GEN[i][j] as u32) << (RM3014_PARITY_BITS - 1 - j);
            j += 1;
        }
        rows[i] = val;
        i += 1;
    }
    rows
}

/// Mask selecting the 30 valid coded bits of a packed codeword.
const CODE_MASK: u32 = (1u32 << RM3014_CODE_BITS) - 1;

/// Number of information words, i.e. the size of the codebook searched by the
/// decoders.
const CODEBOOK_LEN: u32 = 1 << RM3014_DATA_BITS;

/// Encode 14 information bits into the 30-bit RM(30,14) codeword.
///
/// Bit-exact port of osmo-tetra `tetra_rm3014_compute()`: bit 13 of `data14` is
/// the first information bit, and the returned `u32` holds the first coded bit
/// in bit 29 and the last in bit 0. Bits above bit 13 of `data14` are ignored,
/// exactly as in the C (which only ever reads `(in >> (13 - i)) & 1`).
pub const fn rm3014_encode(data14: u16) -> u32 {
    let mut val = 0u32;
    let mut i = 0;
    while i < RM3014_DATA_BITS {
        if (data14 >> (RM3014_DATA_BITS - 1 - i)) & 1 == 1 {
            val ^= RM_30_14_ROWS[i];
        }
        i += 1;
    }
    val
}

/// Encode 14 information bits given as a hard-bit slice into 30 hard bits.
///
/// `data[0]` is the first information bit and `out[0]` the first coded bit
/// (transmit order). Any non-zero input value is treated as a `1`, mirroring
/// the "unpacked bit" convention of osmo-tetra's `ubit` buffers.
pub fn encode_bits(data: &[u8; RM3014_DATA_BITS]) -> [u8; RM3014_CODE_BITS] {
    unpack_code(rm3014_encode(pack_data(data)))
}

/// osmo-tetra's `tetra_rm3014_decode()`: return the systematic information bits
/// with **no** error correction or detection whatsoever.
///
/// The C body is `*out = inp >> 16; return 0;`. This is what both oracles
/// (osmo-tetra and the Python `type1 = type2[:14]` shortcut) actually do for the
/// AACH, and it is only correct because the code is systematic in the leading
/// 14 bits — see the module docs. Prefer [`rm3014_decode`] in new code.
pub const fn rm3014_extract_systematic(codeword30: u32) -> u16 {
    ((codeword30 & CODE_MASK) >> RM3014_PARITY_BITS) as u16
}

/// Maximum-likelihood decode of a received 30-bit word, always returning the
/// nearest codeword.
///
/// Bits above bit 29 of `received30` are ignored. See [`Rm3014Nearest`] for the
/// reported distance and uniqueness, which let a caller choose a different
/// acceptance policy than [`rm3014_decode`]'s.
pub fn rm3014_decode_nearest(received30: u32) -> Rm3014Nearest {
    let received = received30 & CODE_MASK;

    let mut best_data = 0u16;
    let mut best_distance = u32::MAX;
    let mut unique = true;

    // Walk the 16 384 codewords in binary-reflected Gray-code order so each step
    // costs a single XOR: consecutive Gray codes differ in exactly one
    // information bit, and the code is linear, so the codeword changes by one
    // generator row.
    let mut data = 0u16;
    let mut codeword = 0u32;
    let mut n = 0u32;
    loop {
        let distance = (codeword ^ received).count_ones();
        if distance < best_distance {
            best_distance = distance;
            best_data = data;
            unique = true;
            // Two codewords are at least `d = 8` apart, so a candidate within
            // `t = 3` is provably the unique nearest one and the scan can stop.
            if distance <= RM3014_CORRECTABLE_ERRORS {
                break;
            }
        } else if distance == best_distance {
            unique = false;
        }

        n += 1;
        if n == CODEBOOK_LEN {
            break;
        }
        // Gray code g(n) = n ^ (n >> 1) flips bit `n.trailing_zeros()`.
        let bit = n.trailing_zeros() as usize;
        data ^= 1u16 << bit;
        // Information bit `p` of the u16 is generator row `13 - p`.
        codeword ^= RM_30_14_ROWS[RM3014_DATA_BITS - 1 - bit];
    }

    Rm3014Nearest {
        data: best_data,
        distance: best_distance as u8,
        unique,
    }
}

/// Decode a received 30-bit word, correcting up to
/// [`RM3014_CORRECTABLE_ERRORS`] (3) bit errors.
///
/// Returns `Some((data14, corrected))` where `data14` holds the 14 information
/// bits in the same layout [`rm3014_encode`] accepts and `corrected` is the
/// Hamming distance to the chosen codeword (`0..=3`). Returns `None` when the
/// received word is further than `t = 3` from every codeword — i.e. when the
/// error pattern is beyond the code's guaranteed capability and a "correction"
/// could not be trusted — and also when `received30` has bits set above bit 29,
/// which cannot come from a 30-bit AACH block.
///
/// Because `d = 8`, up to 3 errors are always corrected and up to
/// [`RM3014_DETECTED_WHILE_CORRECTING`] (4) are always reported as `None`.
/// Patterns of 5 to 7 errors may be miscorrected into a wrong-but-valid
/// codeword; the AACH carries no CRC, so a caller that needs more assurance
/// should cross-check the decoded downlink usage marker across bursts.
///
/// Note this is *stronger* than either oracle: osmo-tetra and the Python
/// original perform no correction at all (see the module docs). Use
/// [`rm3014_extract_systematic`] for byte-for-byte oracle parity, or
/// [`rm3014_decode_nearest`] to apply your own distance threshold.
pub fn rm3014_decode(received30: u32) -> Option<(u16, u8)> {
    if received30 > CODE_MASK {
        return None;
    }
    let nearest = rm3014_decode_nearest(received30);
    if u32::from(nearest.distance) <= RM3014_CORRECTABLE_ERRORS {
        Some((nearest.data, nearest.distance))
    } else {
        None
    }
}

/// Decode 30 received hard bits, correcting up to 3 bit errors.
///
/// `bits[0]` is the first received coded bit. Any non-zero value counts as a
/// `1`. Returns `None` if `bits.len() != 30` or if the block is uncorrectable,
/// otherwise the 14 information bits in transmit order plus the number of
/// corrected errors.
pub fn decode_bits(bits: &[u8]) -> Option<([u8; RM3014_DATA_BITS], u8)> {
    let received = pack_code(bits)?;
    let (data, corrected) = rm3014_decode(received)?;
    Some((unpack_data(data), corrected))
}

/// Soft-decision (correlation) decode of 30 received soft bits.
///
/// # Soft-bit convention
///
/// A **negative** value means the bit is more likely `1` and a **positive**
/// value means more likely `0`; the magnitude is the confidence and `0` is an
/// erasure. This is the convention used throughout the reference chain —
/// `viterbi_decode_cch()` maps a hard `0` to `+127` and a hard `1` to `-127`,
/// `tetra_scramb_soft()` descrambles by negating, and `decode_access_assign()`
/// hardens with `bits < 0` (`tetraear/core/lower_mac.py`).
///
/// # Method and cost
///
/// Maximum-likelihood decoding by correlation: the returned word maximises
/// `Σ sᵢ · (1 − 2·cᵢ)` over all 16 384 codewords. The codebook is walked in
/// Gray-code order so each step updates the metric by the weight of one
/// generator row (8 or 16 bits), giving roughly 1.4 × 10⁵ integer operations —
/// microseconds. The AACH is only 30 bits and occurs once per downlink burst
/// (about 71 blocks per second), so the exhaustive search is free in context.
/// Accumulation is in `i32`, which cannot overflow (`30 × 32 767 < 2³¹`), so
/// the result is deterministic across targets; only the returned metric is
/// converted to `f32`.
///
/// Returns `None` only when `soft.len() != 30`. Unlike [`decode_bits`] there is
/// no distance threshold: the caller should reject weak blocks using the
/// returned metric (a clean block scores `Σ|sᵢ|`).
pub fn decode_soft(soft: &[i16]) -> Option<([u8; RM3014_DATA_BITS], f32)> {
    search_soft(soft).map(|(data, best, _)| (data, best as f32))
}

/// Soft-input decode that says nothing rather than guess.
///
/// [`decode_soft`] always finds a nearest codeword, in noise too. This one wants the nearest to
/// lead the runner-up by at least 4/30 of the total weight of the soft values. Three wrong bits
/// among equally sure ones leave exactly that lead, so whatever the code guarantees to correct
/// still is; of pure noise, 98 % and more is refused.
///
/// Returns the data and the number of received bits that disagree with it.
#[must_use]
pub fn decode_soft_checked(soft: &[i16]) -> Option<([u8; RM3014_DATA_BITS], u8)> {
    let (data, best, second) = search_soft(soft)?;
    let weight: i32 = soft.iter().map(|&s| i32::from(s).abs()).sum();
    if weight == 0 || 4 * weight > (best - second) * RM3014_CODE_BITS as i32 {
        return None;
    }
    let sent = encode_bits(&data);
    let wrong = soft
        .iter()
        .zip(sent)
        .filter(|&(&s, bit)| s != 0 && u8::from(s < 0) != bit)
        .count();
    Some((data, wrong as u8))
}

/// The most likely data with its metric, and the metric of the runner-up.
fn search_soft(soft: &[i16]) -> Option<([u8; RM3014_DATA_BITS], i32, i32)> {
    if soft.len() != RM3014_CODE_BITS {
        return None;
    }

    // Index soft values by packed bit position: coded bit `i` (transmit order)
    // lives in u32 bit `29 - i`.
    let mut weight = [0i32; RM3014_CODE_BITS];
    for (i, &s) in soft.iter().enumerate() {
        weight[RM3014_CODE_BITS - 1 - i] = i32::from(s);
    }

    // Metric of the all-zero codeword: every coded bit is 0, contributing +sᵢ.
    let mut metric: i32 = weight.iter().sum();
    let mut best_metric = metric;
    let mut second_metric = i32::MIN;
    let mut best_data = 0u16;

    let mut data = 0u16;
    let mut codeword = 0u32;
    for n in 1..CODEBOOK_LEN {
        let bit = n.trailing_zeros() as usize;
        data ^= 1u16 << bit;
        let row = RM_30_14_ROWS[RM3014_DATA_BITS - 1 - bit];
        codeword ^= row;

        // Each flipped coded bit swaps its contribution between +sᵢ and -sᵢ.
        let mut remaining = row;
        while remaining != 0 {
            let b = remaining.trailing_zeros() as usize;
            remaining &= remaining - 1;
            if (codeword >> b) & 1 == 1 {
                metric -= 2 * weight[b];
            } else {
                metric += 2 * weight[b];
            }
        }

        if metric > best_metric {
            second_metric = best_metric;
            best_metric = metric;
            best_data = data;
        } else {
            second_metric = second_metric.max(metric);
        }
    }

    Some((unpack_data(best_data), best_metric, second_metric))
}

/// Maximum-likelihood decoding result of [`rm3014_decode_nearest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rm3014Nearest {
    /// The 14 information bits of the nearest codeword, bit 13 first.
    pub data: u16,
    /// Hamming distance from the received word to that codeword (`0..=7`, the
    /// covering radius of the code).
    pub distance: u8,
    /// `false` when at least one other codeword lies at the same distance, in
    /// which case `data` is an arbitrary pick among the tied candidates. Always
    /// `true` for `distance <= 3`.
    pub unique: bool,
}

/// Pack 14 hard bits (first bit first) into the u16 layout `rm3014_encode` reads.
fn pack_data(bits: &[u8; RM3014_DATA_BITS]) -> u16 {
    let mut out = 0u16;
    for &b in bits {
        out = (out << 1) | u16::from(b != 0);
    }
    out
}

/// Split a 14-bit information word into hard bits, first bit first.
fn unpack_data(data: u16) -> [u8; RM3014_DATA_BITS] {
    let mut out = [0u8; RM3014_DATA_BITS];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = ((data >> (RM3014_DATA_BITS - 1 - i)) & 1) as u8;
    }
    out
}

/// Pack 30 hard bits (first bit first) into a u32; `None` on a length mismatch.
fn pack_code(bits: &[u8]) -> Option<u32> {
    if bits.len() != RM3014_CODE_BITS {
        return None;
    }
    let mut out = 0u32;
    for &b in bits {
        out = (out << 1) | u32::from(b != 0);
    }
    Some(out)
}

/// Split a 30-bit codeword into hard bits, first bit first.
fn unpack_code(codeword: u32) -> [u8; RM3014_CODE_BITS] {
    let mut out = [0u8; RM3014_CODE_BITS];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = ((codeword >> (RM3014_CODE_BITS - 1 - i)) & 1) as u8;
    }
    out
}

#[cfg(test)]
#[path = "../../tests/unit/lower_mac/reed_muller/tests.rs"]
mod tests;
