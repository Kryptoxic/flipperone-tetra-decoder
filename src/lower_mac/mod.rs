// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Contains code derived from osmo-tetra (`tetra_burst.c` and headers),
// (C) 2011 Harald Welte <laforge@gnumonks.org>
// Ported to Rust and modified in 2026. See NOTICE.md.
// Ported from Rust-TETRA-Decoder 12780f6, src/lower_mac/mod.rs.

//! Lower MAC / channel coding (FEC).
//!
//! Scrambling (`SCRAMB_INIT`), (de)interleaving, RCPC/Viterbi decoding,
//! Reed-Muller decoding, CRC (`TETRA_CRC_OK = 0x1D0F`), and logical-channel
//! mapping (BSCH/BNCH/SCH/TCH). Ports `tetraear/core/lower_mac.py`, whose parity
//! reference is **osmo-tetra**; that C source is the golden-vector oracle.
//!
//! # Module map
//!
//! | Module | Role |
//! |--------|------|
//! | [`crc`] | TETRA CRC-16 (CCITT polynomial, `TETRA_CRC_OK = 0x1D0F`) |
//! | [`scramble`] | LFSR (de)scrambling, `SCRAMB_INIT` and the colour-code seed |
//! | [`interleave`] | block (de)interleaving `(k, a)` per block type |
//! | [`conv`] | RCPC puncturing/depuncturing and Viterbi decoding |
//! | [`reed_muller`] | RM(30,14) short-block code for the AACH |
//! | [`channels`] | burst → block/logical-channel mapping (`decode_burst`) |
//! | [`downlink`] | which logical channels a burst carries, and who sends |
//! | [`settled`] | a value that is repeated and now and then wrong |
//! | [`encode`] | the inverse chain, for round-trip and cross-oracle tests |
//!
//! # The TETRA bit-type chain (EN 300 392-2 §8.2)
//!
//! ETSI numbers the intermediate bit vectors of the channel coder, and both
//! osmo-tetra and the Python original keep those names. Receive order is the
//! reverse of the transmit order shown here:
//!
//! | Bits | Produced by | Clause |
//! |------|-------------|--------|
//! | type-1 | MAC block (payload) | §8.2.1 |
//! | type-2 | type-1 + CRC-16 + 4 tail bits | §8.2.3.1 |
//! | type-3 | RCPC (punctured convolutional) encoding of type-2 | §8.2.3.1 |
//! | type-4 | block interleaving of type-3 | §8.2.4 |
//! | type-5 | scrambling of type-4 | §8.2.5 |
//!
//! So a receiver runs type-5 → descramble → type-4 → deinterleave → type-3 →
//! depuncture + Viterbi → type-2 → CRC check → type-1.
//!
//! # Bit representation (pinned here, used by every module in this layer)
//!
//! Two representations travel through the layer and **must not** be mixed up.
//! Both follow osmo-tetra / `lower_mac.py` exactly.
//!
//! ## Hard bits — `u8`
//!
//! * `0` → bit value 0
//! * `1` → bit value 1
//! * [`HARD_ERASURE`] (`0xFF`) → *erasure*: a position the depuncturer never
//!   filled in, i.e. "no information". osmo-tetra's `tetra_rcpc_depunct()`
//!   memsets its output to `0xFF` for exactly this reason.
//!
//! ## Soft bits — `i16`
//!
//! The sign carries the bit, the magnitude carries the confidence:
//!
//! * **positive** → bit value **0** ([`SOFT_ZERO`] = `+127` is "certainly 0")
//! * **negative** → bit value **1** ([`SOFT_ONE`] = `-127` is "certainly 1")
//! * **zero** → *erasure* ([`SOFT_ERASURE`]), skipped by the Viterbi metric
//!
//! This is the convention used by `tetra_scramb_soft()` (which negates a soft
//! value when the LFSR bit is 1 — the soft analogue of XOR-with-1), by
//! `_viterbi_decode()` (`metric += s` when the expected bit is 0, `metric -= s`
//! when it is 1) and by `decode_access_assign()`
//! (`bits < 0` is the hard decision). [`hard_decide`] and [`soft_from_hard`]
//! are the only sanctioned conversions.
//!
//! [`Bits`] wraps the two so a decoded block can report which one it carries.

pub mod channels;
pub mod conv;
pub mod crc;
pub mod downlink;
pub mod encode;
pub mod interleave;
pub mod reed_muller;
pub mod scramble;
pub mod settled;

use crate::phy::burst::TrainingSequence;

// ---------------------------------------------------------------------------
// Layer-wide constants
// ---------------------------------------------------------------------------

/// Scrambling-sequence initialisation used before the network identity is
/// known, and the low 2 bits of every derived seed.
///
/// EN 300 392-2 §8.2.5.2: the synchronization block SB1 (which *carries* the
/// colour code and MCC/MNC) is scrambled with the "extended colour code" set to
/// zero, leaving only the two trailing `1` bits. osmo-tetra `tetra_scramb.h`:
/// `#define SCRAMB_INIT 3`.
pub const SCRAMB_INIT: u32 = 3;

/// CRC-16 residue of a correctly received type-2 block.
///
/// EN 300 392-2 §8.2.3.1 appends the **ones-complement** of the CRC-16 (CCITT
/// polynomial `0x1021`, init `0xFFFF`), so recomputing the CRC over
/// `data ‖ crc` yields the constant `0x1D0F` — the MSB-first counterpart of the
/// familiar X.25 "good FCS" magic `0xF0B8`. osmo-tetra `tetra_common.h`:
/// `#define TETRA_CRC_OK 0x1d0f`.
pub const TETRA_CRC_OK: u16 = 0x1D0F;

/// Hard-bit sentinel meaning "erased": no information at this position.
///
/// osmo-tetra `tetra_rcpc_depunct()` fills its output buffer with `0xFF` before
/// scattering the received bits into it, so every position the puncturing
/// pattern skipped stays `0xFF`.
pub const HARD_ERASURE: u8 = 0xFF;

/// Soft value for a confidently received `0` bit (`lower_mac.py`: `+127`).
pub const SOFT_ZERO: i16 = 127;

/// Soft value for a confidently received `1` bit (`lower_mac.py`: `-127`).
pub const SOFT_ONE: i16 = -127;

/// Soft value meaning "erased" — contributes nothing to a Viterbi branch metric.
pub const SOFT_ERASURE: i16 = 0;

/// Bits carried by one π/4-DQPSK symbol (EN 300 392-2 §5.5: 2 bits/symbol).
///
/// Named after `DQPSK4_BITS_PER_SYM` in `lower_mac.py`; identical to
/// [`crate::phy::BITS_PER_SYMBOL`].
pub const DQPSK4_BITS_PER_SYM: usize = crate::phy::BITS_PER_SYMBOL;

// ---------------------------------------------------------------------------
// Bit representation helpers
// ---------------------------------------------------------------------------

/// Hard decision on a soft bit, per the sign convention pinned in the module
/// docs: **negative → 1**, zero or positive → 0.
///
/// Matches `decode_access_assign()`'s `np.array(bits < 0, dtype=np.uint8)`
/// in `lower_mac.py`. An erasure
/// (`0`) decides to `0`, exactly as numpy's comparison does.
#[must_use]
pub const fn hard_decide(soft: i16) -> u8 {
    if soft < 0 { 1 } else { 0 }
}

/// Soft value for a hard bit, per `viterbi_decode_cch()` in `lower_mac.py`:
/// `0 → +127`, [`HARD_ERASURE`] → `0`, anything else → `-127`.
#[must_use]
pub const fn soft_from_hard(hard: u8) -> i16 {
    match hard {
        0 => SOFT_ZERO,
        HARD_ERASURE => SOFT_ERASURE,
        _ => SOFT_ONE,
    }
}

/// A block of channel bits in either representation.
///
/// The Python original leans on numpy dtypes (`uint8` vs `int16`) and sniffs
/// them with `np.any((x != 0) & (x != 1))`; Rust makes the distinction explicit
/// so no stage has to guess. See the module docs for the sign convention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bits {
    /// Hard bits: `0`, `1`, or [`HARD_ERASURE`].
    Hard(Vec<u8>),
    /// Soft bits: positive → 0, negative → 1, zero → erasure.
    Soft(Vec<i16>),
}

impl Bits {
    /// Number of bit positions held.
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Bits::Hard(v) => v.len(),
            Bits::Soft(v) => v.len(),
        }
    }

    /// Whether the block is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether this block carries soft (`i16`) values.
    #[must_use]
    pub const fn is_soft(&self) -> bool {
        matches!(self, Bits::Soft(_))
    }

    /// The hard bits, if this block is in the hard representation.
    #[must_use]
    pub fn hard(&self) -> Option<&[u8]> {
        match self {
            Bits::Hard(v) => Some(v),
            Bits::Soft(_) => None,
        }
    }

    /// The soft bits, if this block is in the soft representation.
    #[must_use]
    pub fn soft(&self) -> Option<&[i16]> {
        match self {
            Bits::Soft(v) => Some(v),
            Bits::Hard(_) => None,
        }
    }

    /// Hard bits, hard-deciding soft values with [`hard_decide`].
    ///
    /// Note that a hard block is copied verbatim, so [`HARD_ERASURE`] survives.
    #[must_use]
    pub fn to_hard(&self) -> Vec<u8> {
        match self {
            Bits::Hard(v) => v.clone(),
            Bits::Soft(v) => v.iter().copied().map(hard_decide).collect(),
        }
    }

    /// Soft bits, mapping hard values with [`soft_from_hard`].
    #[must_use]
    pub fn to_soft(&self) -> Vec<i16> {
        match self {
            Bits::Hard(v) => v.iter().copied().map(soft_from_hard).collect(),
            Bits::Soft(v) => v.clone(),
        }
    }

    /// A copy of `len` values starting at `start`, keeping the representation.
    ///
    /// Returns an **empty** block if the range does not fit, so a truncated
    /// burst degrades to "nothing decodable" instead of panicking. numpy would
    /// silently shorten the slice; the lower MAC rejects it instead, because a
    /// short coded block cannot be deinterleaved at all.
    #[must_use]
    pub fn slice(&self, start: usize, len: usize) -> Bits {
        let end = start.saturating_add(len);
        match self {
            Bits::Hard(v) => Bits::Hard(v.get(start..end).unwrap_or_default().to_vec()),
            Bits::Soft(v) => Bits::Soft(v.get(start..end).unwrap_or_default().to_vec()),
        }
    }

    /// Concatenates two blocks, as `np.concatenate` does in `decode_burst()`.
    ///
    /// Mixed representations are reconciled by promoting to soft
    /// ([`soft_from_hard`]), which cannot happen for bits taken from one burst.
    #[must_use]
    pub fn concat(&self, other: &Bits) -> Bits {
        match (self, other) {
            (Bits::Hard(a), Bits::Hard(b)) => {
                let mut out = Vec::with_capacity(a.len() + b.len());
                out.extend_from_slice(a);
                out.extend_from_slice(b);
                Bits::Hard(out)
            }
            (Bits::Soft(a), Bits::Soft(b)) => {
                let mut out = Vec::with_capacity(a.len() + b.len());
                out.extend_from_slice(a);
                out.extend_from_slice(b);
                Bits::Soft(out)
            }
            _ => {
                let mut out = self.to_soft();
                out.extend_from_slice(&other.to_soft());
                Bits::Soft(out)
            }
        }
    }
}

/// Reads `length` bits starting at `start`, most-significant bit first.
///
/// Exact port of `bits_to_uint()` in `lower_mac.py`: each bit is masked with
/// `& 1` and shifted in from the left. Like numpy slicing, an out-of-range
/// `start`/`length` truncates silently rather than panicking, so a short burst
/// yields the bits that *are* present instead of an error. Bits beyond the
/// 32nd shift off the top, as they do in the C oracle.
#[must_use]
pub fn bits_to_uint(bits: &[u8], start: usize, length: usize) -> u32 {
    let end = start.saturating_add(length).min(bits.len());
    let start = start.min(end);
    let mut val: u32 = 0;
    for &bit in &bits[start..end] {
        val = (val << 1) | u32::from(bit & 1);
    }
    val
}

// ---------------------------------------------------------------------------
// Block types (EN 300 392-2 §8.2.3, tables 8.2 to 8.8)
// ---------------------------------------------------------------------------

/// The channel-coded block shapes the lower MAC knows how to decode.
///
/// These are *block* types, not logical channels: several logical channels
/// share a shape (BNCH and SCH/HD both ride an [`BlockType::Ndb`] half-slot
/// block, for instance). [`channels`] does the logical-channel mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BlockType {
    /// Synchronization block 1 — the BSCH, carried in the sync burst's
    /// `sb(1)..sb(120)` field (EN 300 392-2 §8.2.3.2, §9.4.4.2.6).
    Sb1,
    /// Synchronization block 2 — the BNCH/SCH-HD half slot that follows SB1 in
    /// a synchronization burst (§8.2.3.3).
    Sb2,
    /// Normal downlink half-slot block (`bkn1`/`bkn2`), i.e. SCH/HD or BNCH
    /// (§8.2.3.3).
    Ndb,
    /// SCH/HU — the uplink half-slot signalling channel (§8.2.3.4).
    SchHu,
    /// SCH/F — a full-slot signalling channel built from both half-slot blocks
    /// of a normal burst; also the container for TCH traffic (§8.2.3.5).
    SchF,
    /// Broadcast block (AACH) — the 30 `bb(...)` bits of a burst, protected by
    /// the RM(30,14) short block code instead of the RCPC chain (§8.2.3.6).
    Bbk,
}

/// Channel-coding parameters of one [`BlockType`].
///
/// Field names follow `BlockParams` in `lower_mac.py` and the ETSI bit-type
/// numbering summarised in the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockParams {
    /// Length of the type-3/4/5 bits, i.e. the on-air block length in bits.
    ///
    /// Types 3, 4 and 5 all have the same length: interleaving and scrambling
    /// are permutations/XORs, not rate changes.
    pub type345_bits: usize,
    /// Length of the type-2 bits (type-1 + CRC-16 + 4 tail bits).
    pub type2_bits: usize,
    /// Length of the type-1 bits, i.e. the MAC payload delivered upwards.
    pub type1_bits: usize,
    /// Block-interleaver parameter `a` for `K = type345_bits`
    /// (EN 300 392-2 §8.2.4.1, table 8.9). `0` means "not interleaved".
    pub interleave_a: u32,
    /// Whether the type-2 bits end in a CRC-16 to verify (§8.2.3.1).
    pub have_crc16: bool,
}

/// Channel-coding parameters for every [`BlockType`], in variant order.
///
/// Mirrors `BLOCK_PARAMS` in `lower_mac.py` exactly; the `a` values are the
/// interleaving parameters of EN 300 392-2 §8.2.4.1 (`K = 120, a = 11`;
/// `K = 216, a = 101`; `K = 168, a = 13`; `K = 432, a = 103`). Prefer
/// [`BlockType::params`] over indexing this table directly.
pub const BLOCK_PARAMS: [(BlockType, BlockParams); 6] = [
    (
        BlockType::Sb1,
        BlockParams {
            type345_bits: 120,
            type2_bits: 80,
            type1_bits: 60,
            interleave_a: 11,
            have_crc16: true,
        },
    ),
    (
        BlockType::Sb2,
        BlockParams {
            type345_bits: 216,
            type2_bits: 144,
            type1_bits: 124,
            interleave_a: 101,
            have_crc16: true,
        },
    ),
    (
        BlockType::Ndb,
        BlockParams {
            type345_bits: 216,
            type2_bits: 144,
            type1_bits: 124,
            interleave_a: 101,
            have_crc16: true,
        },
    ),
    (
        BlockType::SchHu,
        BlockParams {
            type345_bits: 168,
            type2_bits: 112,
            type1_bits: 92,
            interleave_a: 13,
            have_crc16: true,
        },
    ),
    (
        BlockType::SchF,
        BlockParams {
            type345_bits: 432,
            type2_bits: 288,
            type1_bits: 268,
            interleave_a: 103,
            have_crc16: true,
        },
    ),
    (
        BlockType::Bbk,
        BlockParams {
            type345_bits: 30,
            type2_bits: 30,
            type1_bits: 14,
            interleave_a: 0,
            have_crc16: false,
        },
    ),
];

impl BlockType {
    /// Every block type, in the order of [`BLOCK_PARAMS`].
    pub const ALL: [BlockType; 6] = [
        BlockType::Sb1,
        BlockType::Sb2,
        BlockType::Ndb,
        BlockType::SchHu,
        BlockType::SchF,
        BlockType::Bbk,
    ];

    /// This block type's channel-coding parameters.
    #[must_use]
    pub const fn params(self) -> BlockParams {
        // Written as a `match` rather than a table lookup so it stays `const`
        // and so adding a variant is a compile error rather than a panic.
        match self {
            BlockType::Sb1 => BLOCK_PARAMS[0].1,
            BlockType::Sb2 => BLOCK_PARAMS[1].1,
            BlockType::Ndb => BLOCK_PARAMS[2].1,
            BlockType::SchHu => BLOCK_PARAMS[3].1,
            BlockType::SchF => BLOCK_PARAMS[4].1,
            BlockType::Bbk => BLOCK_PARAMS[5].1,
        }
    }

    /// The name used by `lower_mac.py`'s `BlockType` enum (`"SB1"`, `"SCH_HU"`,
    /// …), so golden vectors captured from the Python can be keyed by string.
    #[must_use]
    pub const fn python_name(self) -> &'static str {
        match self {
            BlockType::Sb1 => "SB1",
            BlockType::Sb2 => "SB2",
            BlockType::Ndb => "NDB",
            BlockType::SchHu => "SCH_HU",
            BlockType::SchF => "SCH_F",
            BlockType::Bbk => "BBK",
        }
    }
}

// ---------------------------------------------------------------------------
// Decoded block
// ---------------------------------------------------------------------------

/// Extra, block-type-specific fields recovered while decoding.
///
/// Replaces the untyped `extra: Optional[dict]` of `lower_mac.py`'s
/// `LowerMacBlock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockExtra {
    /// Network identity read out of a successful SB1 (BSCH) decode, and the
    /// input to [`scramble::scramb_get_init`].
    ///
    /// Bit positions within the 60 type-1 bits, per `decode_burst()` in
    /// `lower_mac.py` (EN 300 392-2 §18.5.19, SYNC PDU): colour code at 4..10,
    /// MCC at 31..41, MNC at 41..55.
    NetworkIdentity {
        /// Colour code, 6 bits.
        colour_code: u8,
        /// Mobile Country Code, 10 bits.
        mcc: u16,
        /// Mobile Network Code, 14 bits.
        mnc: u16,
    },
}

/// One channel-decoded block handed up to the MAC.
///
/// Port of `LowerMacBlock` in `lower_mac.py`. `type1_bits` is `None` when the
/// block could not be decoded at all — the Python returns that shape when no
/// scrambling seed is known yet (no SB1 seen), and the type-4 bits are still
/// reported so a caller can retry once the network identity arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LowerMacBlock {
    /// Which coded block shape this was decoded as.
    pub block_type: BlockType,
    /// Position of the block within its burst: `0` when the burst carries only
    /// one block of this type, otherwise `1` or `2` for `bkn1`/`bkn2`.
    pub blk_num: u8,
    /// The recovered type-1 (payload) bits, hard-decided; `None` if undecodable.
    ///
    /// Values are `0` or `1`.
    pub type1_bits: Option<Vec<u8>>,
    /// Whether the block's error check passed.
    ///
    /// For every RCPC-coded block this is the type-2 CRC-16 verdict
    /// (EN 300 392-2 §8.2.3.3). The AACH ([`BlockType::Bbk`]) has no CRC; there it says that the
    /// short block code left no doubt, see [`reed_muller::decode_soft_checked`].
    pub crc_ok: bool,
    /// The descrambled type-4 bits, in whichever representation the burst
    /// arrived in. Of a traffic slot, these go to the speech decoder.
    pub type4_bits: Bits,
    /// The LFSR seed used to descramble, i.e. [`SCRAMB_INIT`] for SB1 or the
    /// value from [`scramble::scramb_get_init`] once the network is known.
    pub scrambling_code: u32,
    /// Block-type-specific extras; see [`BlockExtra`].
    pub extra: Option<BlockExtra>,
    /// Number of bit errors the short-block FEC repaired, when a stage that
    /// reports one ran.
    ///
    /// Only the AACH's code reports it; `None` for the RCPC/Viterbi blocks, whose decoder has no
    /// comparable notion.
    pub corrected_errors: Option<u8>,
}

impl LowerMacBlock {
    /// A block that could not be decoded, carrying only its raw type-4 bits.
    ///
    /// Mirrors the early return in `_decode_block()` when `scramb_init is None`.
    #[must_use]
    pub fn undecoded(block_type: BlockType, type4_bits: Bits) -> Self {
        Self {
            block_type,
            blk_num: 0,
            type1_bits: None,
            crc_ok: false,
            type4_bits,
            scrambling_code: 0,
            extra: None,
            corrected_errors: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Burst layout offsets (EN 300 392-2 §9.4.4, tables 9.7 and 9.9)
// ---------------------------------------------------------------------------
//
// Bit offsets into a 510-bit downlink slot. They are written as
// `symbols * DQPSK4_BITS_PER_SYM` exactly as `lower_mac.py` writes them, which
// keeps the correspondence with osmo-tetra's `tetra_burst.h` visible; the
// `const` assertions below pin the resulting numbers, and the unit tests
// cross-check them against the field ranges in `crate::phy::burst`.

/// Offset of the synchronization burst's block 1 (`sb(1)..sb(120)`, the BSCH).
///
/// EN 300 392-2 table 9.9: 6 symbols of `q11..q22`, 1 phase-adjustment symbol,
/// 40 symbols of frequency correction. osmo-tetra `SB_BLK1_OFFSET`.
pub const SB_BLK1_OFFSET: usize = (6 + 1 + 40) * DQPSK4_BITS_PER_SYM;

/// Offset of the synchronization burst's broadcast block (`bb(1)..bb(30)`).
///
/// Adds block 1 (60 symbols) and the 19-symbol synchronization training
/// sequence. osmo-tetra `SB_BBK_OFFSET`.
pub const SB_BBK_OFFSET: usize = (6 + 1 + 40 + 60 + 19) * DQPSK4_BITS_PER_SYM;

/// Offset of the synchronization burst's block 2 (`bkn2(1)..bkn2(216)`).
///
/// osmo-tetra `SB_BLK2_OFFSET`.
pub const SB_BLK2_OFFSET: usize = (6 + 1 + 40 + 60 + 19 + 15) * DQPSK4_BITS_PER_SYM;

/// Length of the synchronization burst's block 1: 120 bits (SB1).
pub const SB_BLK1_BITS: usize = 60 * DQPSK4_BITS_PER_SYM;

/// Length of the synchronization burst's broadcast block: 30 bits (AACH).
pub const SB_BBK_BITS: usize = 15 * DQPSK4_BITS_PER_SYM;

/// Length of the synchronization burst's block 2: 216 bits (SB2).
pub const SB_BLK2_BITS: usize = 108 * DQPSK4_BITS_PER_SYM;

/// Offset of the normal downlink burst's block 1 (`bkn1(1)..bkn1(216)`).
///
/// EN 300 392-2 table 9.7: BN 1..14, i.e. `q11..q22` (12 bits) plus the two
/// phase-adjustment bits `ha1, ha2` — 7 symbols, which `lower_mac.py` and
/// osmo-tetra spell `(5 + 1 + 1)`. osmo-tetra `NDB_BLK1_OFFSET`.
pub const NDB_BLK1_OFFSET: usize = (5 + 1 + 1) * DQPSK4_BITS_PER_SYM;

/// Offset of the normal downlink burst's first broadcast half (`bb(1)..bb(14)`).
///
/// osmo-tetra `NDB_BBK1_OFFSET`.
pub const NDB_BBK1_OFFSET: usize = (5 + 1 + 1 + 108) * DQPSK4_BITS_PER_SYM;

/// Offset of the normal downlink burst's second broadcast half
/// (`bb(15)..bb(30)`), after the 11-symbol normal training sequence.
///
/// osmo-tetra `NDB_BBK2_OFFSET`.
pub const NDB_BBK2_OFFSET: usize = (5 + 1 + 1 + 108 + 7 + 11) * DQPSK4_BITS_PER_SYM;

/// Offset of the normal downlink burst's block 2 (`bkn2(1)..bkn2(216)`).
///
/// osmo-tetra `NDB_BLK2_OFFSET`.
pub const NDB_BLK2_OFFSET: usize = (5 + 1 + 1 + 108 + 7 + 11 + 8) * DQPSK4_BITS_PER_SYM;

/// Length of the normal burst's first broadcast half: 14 bits.
pub const NDB_BBK1_BITS: usize = 7 * DQPSK4_BITS_PER_SYM;

/// Length of the normal burst's second broadcast half: 16 bits.
pub const NDB_BBK2_BITS: usize = 8 * DQPSK4_BITS_PER_SYM;

/// Length of either half-slot block of a normal burst: 216 bits.
pub const NDB_BLK_BITS: usize = 108 * DQPSK4_BITS_PER_SYM;

/// Total broadcast bits in a normal burst: 30, the same as [`SB_BBK_BITS`].
pub const NDB_BBK_BITS: usize = SB_BBK_BITS;

// INVARIANT: these are the numbers `crate::phy::burst` encodes as `BitRange`s
// (see `NDB_C_FIELDS` / `SB_C_FIELDS` there) and that osmo-tetra hard-codes in
// `tetra_burst.h`. `burst_offsets_match_phy_layout()` checks them dynamically;
// these assertions catch a typo at compile time.
const _: () = {
    assert!(SB_BLK1_OFFSET == 94);
    assert!(SB_BBK_OFFSET == 252);
    assert!(SB_BLK2_OFFSET == 282);
    assert!(SB_BLK1_BITS == 120);
    assert!(SB_BBK_BITS == 30);
    assert!(SB_BLK2_BITS == 216);
    assert!(NDB_BLK1_OFFSET == 14);
    assert!(NDB_BBK1_OFFSET == 230);
    assert!(NDB_BBK2_OFFSET == 266);
    assert!(NDB_BLK2_OFFSET == 282);
    assert!(NDB_BBK1_BITS == 14);
    assert!(NDB_BBK2_BITS == 16);
    assert!(NDB_BLK_BITS == 216);
    assert!(NDB_BBK1_BITS + NDB_BBK2_BITS == NDB_BBK_BITS);
};

// ---------------------------------------------------------------------------
// Training-sequence classification
// ---------------------------------------------------------------------------

/// Which training sequence a burst was recognised by.
///
/// Port of `TrainSeq` in `lower_mac.py`. It is the PHY classification of
/// [`crate::phy::burst::TrainingSequence`] plus an [`TrainSeq::Unknown`] arm for
/// "no sequence correlated well enough", which is what drives the burst → block
/// mapping in [`channels`]: `Sync` yields SB1 + AACH + SB2, `Norm1` a full-slot
/// SCH/F, `Norm2` two half-slot blocks (EN 300 392-2 table 9.13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum TrainSeq {
    /// Synchronization training sequence `y1..y38` (§9.4.4.3.4).
    Sync,
    /// Normal training sequence 1, `n1..n22` — one full-slot logical channel.
    Norm1,
    /// Normal training sequence 2, `p1..p22` — two half-slot logical channels.
    Norm2,
    /// Normal training sequence 3, `q1..q22` — split across bursts.
    Norm3,
    /// Extended training sequence `x1..x30` (§9.4.4.3.3), uplink control burst.
    Ext,
    /// No training sequence matched.
    #[default]
    Unknown,
}

impl TrainSeq {
    /// The PHY training sequence this classification refers to, or `None` for
    /// [`TrainSeq::Unknown`].
    #[must_use]
    pub const fn training_sequence(self) -> Option<TrainingSequence> {
        match self {
            TrainSeq::Sync => Some(TrainingSequence::Synchronization),
            TrainSeq::Norm1 => Some(TrainingSequence::Normal1),
            TrainSeq::Norm2 => Some(TrainingSequence::Normal2),
            TrainSeq::Norm3 => Some(TrainingSequence::Normal3),
            TrainSeq::Ext => Some(TrainingSequence::Extended),
            TrainSeq::Unknown => None,
        }
    }

    /// The name used by `lower_mac.py`'s `TrainSeq` enum, for golden vectors
    /// captured from the Python.
    #[must_use]
    pub const fn python_name(self) -> &'static str {
        match self {
            TrainSeq::Sync => "SYNC",
            TrainSeq::Norm1 => "NORM_1",
            TrainSeq::Norm2 => "NORM_2",
            TrainSeq::Norm3 => "NORM_3",
            TrainSeq::Ext => "EXT",
            TrainSeq::Unknown => "UNKNOWN",
        }
    }
}

impl From<TrainingSequence> for TrainSeq {
    fn from(ts: TrainingSequence) -> Self {
        match ts {
            TrainingSequence::Normal1 => TrainSeq::Norm1,
            TrainingSequence::Normal2 => TrainSeq::Norm2,
            TrainingSequence::Normal3 => TrainSeq::Norm3,
            TrainingSequence::Extended => TrainSeq::Ext,
            TrainingSequence::Synchronization => TrainSeq::Sync,
        }
    }
}

impl From<Option<TrainingSequence>> for TrainSeq {
    fn from(ts: Option<TrainingSequence>) -> Self {
        ts.map_or(TrainSeq::Unknown, TrainSeq::from)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/lower_mac/mod/tests.rs"]
mod tests;
