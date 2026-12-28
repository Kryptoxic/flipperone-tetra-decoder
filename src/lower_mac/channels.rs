// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Contains code derived from osmo-tetra (`tetra_lower_mac.c`, `tetra_burst.c`),
// (C) 2011 Harald Welte <laforge@gnumonks.org>
// Ported to Rust and modified in 2026. See NOTICE.md.
// Ported from Rust-TETRA-Decoder 12780f6, src/lower_mac/channels.rs.

//! Burst → block / logical-channel mapping and the `decode_burst` driver.
//!
//! Port of `LowerMacDecoder` and the free functions around it in
//! `tetraear/core/lower_mac.py` (itself a port of osmo-tetra's
//! `tetra_burst.c` / `tetra_lower_mac.c`). This is the stage that turns 510
//! demodulated slot bits into the [`LowerMacBlock`]s the upper MAC parses.
//!
//! # What a burst carries (EN 300 392-2 §9.4.4.2, table 9.13)
//!
//! The training sequence tells the receiver how to carve up the slot:
//!
//! | Training sequence | Blocks recovered |
//! |-------------------|------------------|
//! | synchronization `y` | SB1 (BSCH) + AACH + SB2 (BNCH/SCH-HD) |
//! | normal 1 (`n`) | AACH + one full-slot SCH/F (or TCH) |
//! | normal 2 (`p`) | AACH + two half-slot blocks (SCH/HD, BNCH, STCH) |
//! | anything else | nothing |
//!
//! # Bootstrapping the scrambling code
//!
//! Everything except SB1 is scrambled with a seed derived from the network
//! identity, which is itself carried *inside* SB1. So a cold receiver:
//!
//! 1. descrambles SB1 with the bare [`SCRAMB_INIT`] (§8.2.5.2),
//! 2. reads colour code / MCC / MNC out of its type-1 bits (offsets 4, 31 and
//!    41 — the SYNC PDU, §18.5.19),
//! 3. derives the real seed with [`scramble::scramb_get_init`], and
//! 4. decodes the AACH and SB2 of that *same* burst with it.
//!
//! Until step 2 succeeds, non-SB1 blocks come back from
//! [`LowerMacBlock::undecoded`] carrying only their raw (still scrambled) bits.

use std::cell::RefCell;

use tracing::debug;

use crate::lower_mac::{
    BLOCK_PARAMS, Bits, BlockExtra, BlockType, LowerMacBlock, NDB_BBK1_BITS, NDB_BBK1_OFFSET,
    NDB_BBK2_BITS, NDB_BBK2_OFFSET, NDB_BLK_BITS, NDB_BLK1_OFFSET, NDB_BLK2_OFFSET, SB_BBK_BITS,
    SB_BBK_OFFSET, SB_BLK1_BITS, SB_BLK1_OFFSET, SB_BLK2_BITS, SB_BLK2_OFFSET, SCRAMB_INIT,
    TrainSeq, bits_to_uint, conv, crc, interleave, reed_muller, scramble,
};
use crate::phy::burst::{
    BITS_PER_SLOT, NORMAL_TRAINING_SEQUENCE_1, NORMAL_TRAINING_SEQUENCE_2,
    NORMAL_TRAINING_SEQUENCE_3, SYNCHRONIZATION_TRAINING_SEQUENCE,
};

// ---------------------------------------------------------------------------
// Training-sequence detection
// ---------------------------------------------------------------------------

/// Slot-bit offset at which `detect_training_sequence` looks for `y1..y38`.
///
/// EN 300 392-2 table 9.9 puts the synchronization training sequence at
/// BN 215..252; osmo-tetra `tetra_burst_sync.c` hunts at the same offset.
pub const SYNC_TRAINING_OFFSET: usize = 214;

/// Slot-bit offset at which `detect_training_sequence` looks for `n`/`p`.
///
/// EN 300 392-2 table 9.7, BN 245..266; osmo-tetra requires
/// `train_seq_offs == 244`.
pub const NORMAL_TRAINING_OFFSET: usize = 244;

/// Minimum correlation for the synchronization sequence (Python: `0.75`).
///
/// `38 · 0.75 = 28.5` is not an integer, so no achievable correlation can tie
/// with the threshold and the `f32` comparison is exact.
pub const SYNC_CORRELATION_THRESHOLD: f32 = 0.75;

/// Minimum correlation for a normal training sequence (Python: `0.8`).
///
/// `22 · 0.8 = 17.6` is not an integer, so this comparison is exact too.
pub const NORMAL_CORRELATION_THRESHOLD: f32 = 0.8;

/// Fraction of `window` that equals `expected`, or `None` if they differ in
/// length.
///
/// The Python is `float(np.mean(window == SEQ))`, an exact element-wise
/// comparison — a hard-bit erasure ([`HARD_ERASURE`]) counts as a mismatch.
fn correlation(window: &[u8], expected: &[u8]) -> Option<f32> {
    if window.len() != expected.len() || expected.is_empty() {
        return None;
    }
    let matches = window.iter().zip(expected).filter(|(a, b)| a == b).count();
    #[allow(clippy::cast_precision_loss)] // reason: counts are ≤ 38
    Some(matches as f32 / expected.len() as f32)
}

/// Classifies the training sequence of the burst starting at `start`.
///
/// Exact port of `detect_training_sequence()` in `lower_mac.py`: the
/// synchronization sequence wins if it correlates at least
/// [`SYNC_CORRELATION_THRESHOLD`] *and* at least as well as the best normal
/// sequence; otherwise the best normal sequence wins if it reaches
/// [`NORMAL_CORRELATION_THRESHOLD`], with ties broken in the order `n`, `p`,
/// `q`. The returned score is the winning correlation, or the best of the two
/// families when nothing passes.
///
/// A burst shorter than a full slot yields `(TrainSeq::Unknown, 0.0)`. The
/// extended training sequence `x` is an uplink-only field and, exactly as in
/// the Python, is never a candidate — [`TrainSeq::Ext`] is not returned here.
///
/// ```
/// use tetra::lower_mac::TrainSeq;
/// use tetra::lower_mac::channels::detect_training_sequence;
/// // Too short to hold a slot.
/// assert_eq!(detect_training_sequence(&[0; 100], 0), (TrainSeq::Unknown, 0.0));
/// ```
#[must_use]
pub fn detect_training_sequence(bits: &[u8], start: usize) -> (TrainSeq, f32) {
    if bits.len() < start.saturating_add(BITS_PER_SLOT) {
        return (TrainSeq::Unknown, 0.0);
    }

    let at = |offset: usize, len: usize| -> Option<&[u8]> {
        let s = start.checked_add(offset)?;
        bits.get(s..s.checked_add(len)?)
    };

    let sync_corr = at(
        SYNC_TRAINING_OFFSET,
        SYNCHRONIZATION_TRAINING_SEQUENCE.len(),
    )
    .and_then(|w| correlation(w, &SYNCHRONIZATION_TRAINING_SEQUENCE))
    .unwrap_or(0.0);

    let Some(norm_window) = at(NORMAL_TRAINING_OFFSET, NORMAL_TRAINING_SEQUENCE_1.len()) else {
        return (TrainSeq::Unknown, 0.0);
    };
    let (Some(n_corr), Some(p_corr), Some(q_corr)) = (
        correlation(norm_window, &NORMAL_TRAINING_SEQUENCE_1),
        correlation(norm_window, &NORMAL_TRAINING_SEQUENCE_2),
        correlation(norm_window, &NORMAL_TRAINING_SEQUENCE_3),
    ) else {
        return (TrainSeq::Unknown, 0.0);
    };
    let best_norm = n_corr.max(p_corr).max(q_corr);

    if sync_corr >= SYNC_CORRELATION_THRESHOLD && sync_corr >= best_norm {
        return (TrainSeq::Sync, sync_corr);
    }
    if best_norm >= NORMAL_CORRELATION_THRESHOLD {
        if n_corr >= p_corr && n_corr >= q_corr {
            return (TrainSeq::Norm1, n_corr);
        }
        if p_corr >= q_corr {
            return (TrainSeq::Norm2, p_corr);
        }
        return (TrainSeq::Norm3, q_corr);
    }
    (TrainSeq::Unknown, sync_corr.max(best_norm))
}

// ---------------------------------------------------------------------------
// AACH / Access-Assign
// ---------------------------------------------------------------------------

/// What a downlink slot is used for (EN 300 392-2 §21.4.7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Usage {
    /// Nobody uses it.
    Unallocated,
    /// Signalling for terminals that were sent here.
    AssignedControl,
    /// Signalling for everybody.
    CommonControl,
    /// Both kinds of signalling.
    CommonAndAssignedControl,
    /// Speech or data, with the marker that says whose: 4 to 63.
    Traffic(u8),
}

impl Usage {
    /// From the value of a downlink usage marker.
    #[must_use]
    pub const fn from_marker(marker: u8) -> Self {
        match marker {
            0 => Self::Unallocated,
            1 => Self::AssignedControl,
            2 => Self::CommonControl,
            3 => Self::CommonAndAssignedControl,
            traffic => Self::Traffic(traffic),
        }
    }

    /// Whether speech or data is sent.
    #[must_use]
    pub const fn is_traffic(self) -> bool {
        matches!(self, Self::Traffic(_))
    }
}

/// Reads the downlink usage from the 14 bits of an ACCESS-ASSIGN PDU of frames 1 to 17
/// (EN 300 392-2 table 21.82).
///
/// Header `00` stands for common control and has no marker; with the others, field 1 is one. Must
/// not be used in frame 18: there the PDU only speaks of the uplink (table 21.83).
///
/// Returns `None` for fewer than 14 bits.
#[must_use]
pub fn decode_access_assign(bits: &[u8]) -> Option<Usage> {
    if bits.len() < reed_muller::RM3014_DATA_BITS {
        return None;
    }
    let header = bits_to_uint(
        bits,
        reed_muller::AACH_HEADER_OFFSET,
        reed_muller::AACH_HEADER_BITS,
    );
    if header == 0 {
        return Some(Usage::CommonControl);
    }
    let marker = bits_to_uint(
        bits,
        reed_muller::AACH_FIELD1_OFFSET,
        reed_muller::AACH_FIELD_BITS,
    );
    #[allow(clippy::cast_possible_truncation)] // reason: 6 bits wide
    Some(Usage::from_marker(marker as u8))
}

// ---------------------------------------------------------------------------
// The decoder
// ---------------------------------------------------------------------------

/// Bit offset of the colour code within the 60 SB1 type-1 bits.
///
/// EN 300 392-2 §18.5.19 (SYNC PDU); `decode_burst()` in `lower_mac.py`.
pub const SB1_COLOUR_OFFSET: usize = 4;
/// Width of the colour-code field, in bits.
pub const SB1_COLOUR_BITS: usize = 6;
/// Bit offset of the MCC within the 60 SB1 type-1 bits.
pub const SB1_MCC_OFFSET: usize = 31;
/// Width of the MCC field, in bits.
pub const SB1_MCC_BITS: usize = 10;
/// Bit offset of the MNC within the 60 SB1 type-1 bits.
pub const SB1_MNC_OFFSET: usize = 41;
/// Width of the MNC field, in bits.
pub const SB1_MNC_BITS: usize = 14;

/// Reusable working buffers for the RCPC decode chain.
///
/// A burst decodes up to three blocks and a receiver sees ~71 bursts a second,
/// so allocating a fresh deinterleave / depuncture / soft buffer and a fresh
/// `n_bits × 16` Viterbi survivor array per block is pure churn. One
/// [`DecodeScratch`] is kept per [`LowerMacDecoder`]; each call `resize`s the
/// buffers to the current block, so their *capacity* is retained across calls
/// (peaking at SCH/F: 432 type-3 bits, 1152 mother-code bits) while their
/// *length* always tracks the block being decoded — there is never a stale
/// tail to read.
///
/// The buffers hold no state between calls — every stage either fills its
/// output completely or is reset first — so reuse cannot leak data from one
/// block into the next. `scratch_reuse_is_correct_across_block_sizes` pins that.
#[derive(Debug, Clone, Default)]
struct DecodeScratch {
    /// Viterbi decoder with its survivor arrays.
    viterbi: conv::ViterbiDecoder,
    /// Deinterleaved type-3 hard bits.
    type3_hard: Vec<u8>,
    /// Deinterleaved type-3 soft values.
    type3_soft: Vec<i16>,
    /// Depunctured mother-code hard bits (with [`crate::lower_mac::HARD_ERASURE`]).
    depunct_hard: Vec<u8>,
    /// Depunctured mother-code soft values, the Viterbi input.
    soft: Vec<i16>,
    /// Decoded type-2 bits.
    type2: Vec<u8>,
}

/// Stateful lower-MAC decoder: bursts in, [`LowerMacBlock`]s out.
///
/// Port of `LowerMacDecoder` in `lower_mac.py`. The state is exactly the
/// network identity learned from the last good SB1, which is what every
/// subsequent block needs in order to descramble (see the module docs), plus a
/// set of reusable scratch buffers for the RCPC decode chain.
///
/// # Threading
///
/// The scratch buffers sit behind a [`RefCell`] so that
/// [`LowerMacDecoder::decode_block`] can keep its `&self` receiver, which makes
/// this type **`Send` but not `Sync`**. Give each decoding thread its own
/// decoder — which is what a stateful, per-carrier decoder wants anyway.
#[derive(Debug, Clone, Default)]
pub struct LowerMacDecoder {
    mcc: Option<u16>,
    mnc: Option<u16>,
    colour_code: Option<u8>,
    scramb_init: Option<u32>,
    scratch: RefCell<DecodeScratch>,
}

// The decoder is moved onto a worker thread; keep it `Send` (it is
// deliberately `!Sync` because of the `RefCell<DecodeScratch>`).
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<LowerMacDecoder>();
};

impl LowerMacDecoder {
    /// A decoder that has not yet synchronized to a network.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Mobile Country Code of the last successfully decoded SB1.
    #[must_use]
    pub const fn mcc(&self) -> Option<u16> {
        self.mcc
    }

    /// Mobile Network Code of the last successfully decoded SB1.
    #[must_use]
    pub const fn mnc(&self) -> Option<u16> {
        self.mnc
    }

    /// Colour code of the last successfully decoded SB1.
    #[must_use]
    pub const fn colour_code(&self) -> Option<u8> {
        self.colour_code
    }

    /// The scrambling seed derived from the learned network identity, or `None`
    /// while the decoder is still cold.
    #[must_use]
    pub const fn scramb_init(&self) -> Option<u32> {
        self.scramb_init
    }

    /// Presets the network identity, e.g. from a previous session or the CLI,
    /// so blocks decode before an SB1 is seen.
    pub fn set_network_identity(&mut self, mcc: u16, mnc: u16, colour: u8) {
        self.mcc = Some(mcc);
        self.mnc = Some(mnc);
        self.colour_code = Some(colour);
        self.scramb_init = Some(scramble::scramb_get_init(mcc, mnc, colour));
    }

    /// Forgets the learned network identity.
    pub fn reset(&mut self) {
        self.mcc = None;
        self.mnc = None;
        self.colour_code = None;
        self.scramb_init = None;
    }

    /// Decodes one coded block: type-5 bits in, [`LowerMacBlock`] out.
    ///
    /// Exact port of `LowerMacDecoder._decode_block()`. The chain is
    /// descramble → deinterleave → RCPC depuncture → Viterbi → CRC (§8.2), or,
    /// for a block whose `interleave_a` is 0 (the AACH), a straight copy of the
    /// first `type2_bits` bits.
    ///
    /// `force_scramb` overrides the seed; otherwise [`BlockType::Sb1`] uses the
    /// bare [`SCRAMB_INIT`] and every other block uses the learned seed. With no
    /// seed available the block comes back from [`LowerMacBlock::undecoded`],
    /// carrying its still-scrambled type-5 bits so a caller can retry later.
    ///
    /// Never panics: a short block, a Viterbi rejection or a failed
    /// deinterleave all degrade to an `undecoded` result.
    #[must_use]
    pub fn decode_block(
        &self,
        block_type: BlockType,
        bits: &Bits,
        force_scramb: Option<u32>,
    ) -> LowerMacBlock {
        let params = block_type.params();
        let type5 = bits.slice(0, params.type345_bits);

        let scramb_init = match force_scramb {
            Some(seed) => Some(seed),
            None if block_type == BlockType::Sb1 => Some(SCRAMB_INIT),
            None => self.scramb_init,
        };
        let (Some(scramb_init), true) = (scramb_init, type5.len() == params.type345_bits) else {
            return LowerMacBlock::undecoded(block_type, type5);
        };

        let type4 = match &type5 {
            Bits::Hard(v) => Bits::Hard(scramble::scrambled_bits(scramb_init, v)),
            Bits::Soft(v) => Bits::Soft(scramble::scrambled_soft(scramb_init, v)),
        };

        if params.interleave_a == 0 {
            return self.finish_short_block(block_type, &type4, scramb_init);
        }

        // `try_borrow_mut` rather than `borrow_mut`: nothing here re-enters
        // `decode_block`, but a caller that somehow did would get a slower
        // decode instead of a panic. `Err` means "scratch busy" — use a private
        // buffer set so the result is still correct.
        let decoded = match self.scratch.try_borrow_mut() {
            Ok(mut scratch) => rcpc_type1_and_crc(&mut scratch, &params, &type4),
            Err(_) => rcpc_type1_and_crc(&mut DecodeScratch::default(), &params, &type4),
        };
        let Some((crc_ok, type1)) = decoded else {
            return LowerMacBlock::undecoded(block_type, type4);
        };

        LowerMacBlock {
            block_type,
            blk_num: 0,
            type1_bits: type1,
            crc_ok,
            type4_bits: type4,
            scrambling_code: scramb_init,
            extra: None,
            corrected_errors: None,
        }
    }

    /// The `interleave_a == 0` branch: the AACH.
    ///
    /// It has no CRC. `crc_ok` says that the short block code found the word beyond doubt.
    fn finish_short_block(
        &self,
        block_type: BlockType,
        type4: &Bits,
        scramb_init: u32,
    ) -> LowerMacBlock {
        let mut block = LowerMacBlock {
            block_type,
            blk_num: 0,
            type1_bits: None,
            crc_ok: false,
            type4_bits: type4.clone(),
            scrambling_code: scramb_init,
            extra: None,
            corrected_errors: None,
        };

        let decoded = match type4 {
            Bits::Hard(v) => reed_muller::decode_bits(v),
            Bits::Soft(v) => reed_muller::decode_soft_checked(v),
        };
        if let Some((data, corrected)) = decoded {
            block.type1_bits = Some(data.to_vec());
            block.corrected_errors = Some(corrected);
            block.crc_ok = true;
        }
        block
    }

    /// The bits of a block that has no block check, or none known here: only descrambled.
    /// [`LowerMacBlock::crc_ok`] stays false.
    #[must_use]
    pub fn descramble_only(&self, block_type: BlockType, bits: &Bits) -> LowerMacBlock {
        let Some(seed) = self.scramb_init else {
            return LowerMacBlock::undecoded(block_type, bits.clone());
        };
        let type4 = match bits {
            Bits::Hard(v) => Bits::Hard(scramble::scrambled_bits(seed, v)),
            Bits::Soft(v) => Bits::Soft(scramble::scrambled_soft(seed, v)),
        };
        LowerMacBlock {
            scrambling_code: seed,
            ..LowerMacBlock::undecoded(block_type, type4)
        }
    }

    /// Decodes a whole 510-bit slot into its blocks.
    ///
    /// Exact port of `LowerMacDecoder.decode_burst()`. Returns an empty vector
    /// for any training sequence other than synchronization, normal 1 or
    /// normal 2 — including [`TrainSeq::Norm3`] and [`TrainSeq::Ext`], which
    /// never start a downlink burst — and for a burst too short to hold the
    /// blocks its training sequence promises.
    ///
    /// Decoding a synchronization burst updates the learned network identity as
    /// a side effect, which is why this takes `&mut self`.
    pub fn decode_burst(&mut self, bits: &Bits, train_seq: TrainSeq) -> Vec<LowerMacBlock> {
        match train_seq {
            TrainSeq::Sync => self.decode_sync_burst(bits),
            TrainSeq::Norm1 | TrainSeq::Norm2 => self.decode_normal_burst(bits, train_seq),
            TrainSeq::Norm3 | TrainSeq::Ext | TrainSeq::Unknown => Vec::new(),
        }
    }

    /// Synchronization burst: SB1 (learning the network identity) → AACH → SB2.
    fn decode_sync_burst(&mut self, bits: &Bits) -> Vec<LowerMacBlock> {
        let mut blocks = Vec::with_capacity(3);

        let mut sb1 = self.decode_block(
            BlockType::Sb1,
            &bits.slice(SB_BLK1_OFFSET, SB_BLK1_BITS),
            None,
        );
        if let Some(type1) = sb1.type1_bits.as_deref()
            && sb1.crc_ok
        {
            let colour = bits_to_uint(type1, SB1_COLOUR_OFFSET, SB1_COLOUR_BITS);
            let mcc = bits_to_uint(type1, SB1_MCC_OFFSET, SB1_MCC_BITS);
            let mnc = bits_to_uint(type1, SB1_MNC_OFFSET, SB1_MNC_BITS);
            #[allow(clippy::cast_possible_truncation)] // reason: 6/10/14-bit fields
            let (colour, mcc, mnc) = (colour as u8, mcc as u16, mnc as u16);

            self.set_network_identity(mcc, mnc, colour);
            debug!(
                mcc,
                mnc,
                colour_code = colour,
                scramb_init = self.scramb_init.unwrap_or(SCRAMB_INIT),
                "lower MAC: learned network identity from BSCH"
            );
            sb1.extra = Some(BlockExtra::NetworkIdentity {
                colour_code: colour,
                mcc,
                mnc,
            });
        }
        blocks.push(sb1);

        // The AACH and SB2 of this same burst already use the new seed.
        blocks.push(self.decode_block(
            BlockType::Bbk,
            &bits.slice(SB_BBK_OFFSET, SB_BBK_BITS),
            None,
        ));
        blocks.push(self.decode_block(
            BlockType::Sb2,
            &bits.slice(SB_BLK2_OFFSET, SB_BLK2_BITS),
            None,
        ));
        blocks
    }

    /// Normal downlink burst: AACH first, then either two half-slot blocks or one full-slot one,
    /// which is decoded as SCH/F. Whether it is traffic instead also depends on the frame, so
    /// that is decided in [`super::downlink`].
    fn decode_normal_burst(&mut self, bits: &Bits, train_seq: TrainSeq) -> Vec<LowerMacBlock> {
        let mut blocks = Vec::with_capacity(3);

        // The 30 broadcast bits straddle the training sequence (§9.4.4.2.5).
        let bbk_bits = bits
            .slice(NDB_BBK1_OFFSET, NDB_BBK1_BITS)
            .concat(&bits.slice(NDB_BBK2_OFFSET, NDB_BBK2_BITS));
        blocks.push(self.decode_block(BlockType::Bbk, &bbk_bits, None));

        let blk1 = bits.slice(NDB_BLK1_OFFSET, NDB_BLK_BITS);
        let blk2 = bits.slice(NDB_BLK2_OFFSET, NDB_BLK_BITS);

        if train_seq == TrainSeq::Norm2 {
            // Table 9.13: sequence `p` means two independent logical channels.
            let mut first = self.decode_block(BlockType::Ndb, &blk1, None);
            first.blk_num = 1;
            let mut second = self.decode_block(BlockType::Ndb, &blk2, None);
            second.blk_num = 2;
            blocks.push(first);
            blocks.push(second);
            return blocks;
        }

        // Sequence `n`: one logical channel (SCH/F or TCH) spans the burst.
        blocks.push(self.decode_block(BlockType::SchF, &blk1.concat(&blk2), None));
        blocks
    }
}

/// Runs [`decode_rcpc`] and reads the CRC verdict and type-1 bits out of the
/// resulting type-2 block. `None` if the block could not be decoded.
fn rcpc_type1_and_crc(
    scratch: &mut DecodeScratch,
    params: &crate::lower_mac::BlockParams,
    type4: &Bits,
) -> Option<(bool, Option<Vec<u8>>)> {
    if !decode_rcpc(scratch, params, type4) {
        return None;
    }
    let type2 = scratch.type2.get(..params.type2_bits)?;
    let crc_ok = !params.have_crc16 || crc::check(type2, params.type1_bits);
    Some((crc_ok, type2.get(..params.type1_bits).map(<[u8]>::to_vec)))
}

/// The RCPC half of `_decode_block()`: deinterleave → depuncture → Viterbi.
///
/// Writes the `type2_bits` type-2 bits into `scratch.type2` and returns `true`,
/// or returns `false` if any stage rejected the block. Always uses the
/// rate-2/3 scheme, as the Python hard-codes `"2_3"` for every interleaved
/// block type.
///
/// Every buffer is resized (never reallocated once large enough) and fully
/// written or reset by the stage that owns it, so results are bit-identical to
/// the allocating path this replaced:
///
/// * [`interleave::block_deinterleave_into`] writes all `type345_bits` slots;
/// * [`conv::rcpc_depunct_into`] fills with [`conv::ERASURE`] first,
///   [`conv::rcpc_depunct_soft_into`] with `0`;
/// * the hard→soft mapping rewrites every value via [`conv::hard_to_soft`],
///   which is the mapping `viterbi_decode_cch_hard` applies internally;
/// * [`conv::ViterbiDecoder::decode_into`] clears and resizes its survivor
///   arrays and writes all `n_bits` outputs.
fn decode_rcpc(
    scratch: &mut DecodeScratch,
    params: &crate::lower_mac::BlockParams,
    type4: &Bits,
) -> bool {
    let Some(mother_len) = params.type2_bits.checked_mul(4) else {
        return false;
    };
    let k = params.type345_bits;
    let a = params.interleave_a;

    scratch.soft.resize(mother_len, 0);
    match type4 {
        Bits::Hard(v) => {
            scratch.type3_hard.resize(k, 0);
            if !interleave::block_deinterleave_into(k, a, v, &mut scratch.type3_hard) {
                return false;
            }
            scratch.depunct_hard.resize(mother_len, conv::ERASURE);
            conv::rcpc_depunct_into(
                conv::PunctureScheme::Rate2Of3,
                &scratch.type3_hard[..k],
                &mut scratch.depunct_hard[..mother_len],
            );
            for (dst, &bit) in scratch.soft[..mother_len]
                .iter_mut()
                .zip(&scratch.depunct_hard[..mother_len])
            {
                *dst = conv::hard_to_soft(bit);
            }
        }
        Bits::Soft(v) => {
            scratch.type3_soft.resize(k, 0);
            if !interleave::block_deinterleave_into(k, a, v, &mut scratch.type3_soft) {
                return false;
            }
            conv::rcpc_depunct_soft_into(
                conv::PunctureScheme::Rate2Of3,
                &scratch.type3_soft[..k],
                &mut scratch.soft[..mother_len],
            );
        }
    }

    scratch.type2.resize(params.type2_bits, 0);
    // Split the borrow: `decode_into` needs `&mut viterbi` and `&mut type2`
    // while reading `&soft`.
    let DecodeScratch {
        viterbi,
        soft,
        type2,
        ..
    } = scratch;
    viterbi
        .decode_into(
            &conv::CONV_CCH,
            &soft[..mother_len],
            params.type2_bits,
            conv::CONV_CCH.output_order,
            &mut type2[..params.type2_bits],
        )
        .is_ok()
}

/// Every block type that [`LowerMacDecoder::decode_burst`] can emit, with the
/// training sequence that produces it. Handy for tests and diagnostics.
#[must_use]
pub fn blocks_for(train_seq: TrainSeq) -> &'static [BlockType] {
    match train_seq {
        TrainSeq::Sync => &[BlockType::Sb1, BlockType::Bbk, BlockType::Sb2],
        TrainSeq::Norm1 => &[BlockType::Bbk, BlockType::SchF],
        TrainSeq::Norm2 => &[BlockType::Bbk, BlockType::Ndb, BlockType::Ndb],
        TrainSeq::Norm3 | TrainSeq::Ext | TrainSeq::Unknown => &[],
    }
}

// Keep the AACH's shape in step with the RM(30,14) code it is protected by.
const _: () = {
    assert!(BLOCK_PARAMS[5].1.type345_bits == reed_muller::RM3014_CODE_BITS);
    assert!(BLOCK_PARAMS[5].1.type1_bits == reed_muller::RM3014_DATA_BITS);
    assert!(NDB_BBK1_BITS + NDB_BBK2_BITS == reed_muller::RM3014_CODE_BITS);
    assert!(SB_BBK_BITS == reed_muller::RM3014_CODE_BITS);
};

#[cfg(test)]
#[path = "../../tests/unit/lower_mac/channels/tests.rs"]
mod tests;
