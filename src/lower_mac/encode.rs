// Ported from Rust-TETRA-Decoder 12780f6, src/lower_mac/encode.rs.
//! The TETRA channel **encoder**: the exact inverse of [`super::channels`].
//!
//! Neither oracle has one — osmo-tetra's receiver and `lower_mac.py` only ever
//! decode — so this module is Rust-only. It exists so the decode chain can be
//! tested against itself: `decode(encode(x)) == x` pins every stage
//! (CRC → convolutional coding → RCPC puncturing → interleaving → scrambling,
//! EN 300 392-2 §8.2) simultaneously, and lets tests inject a known number of
//! bit errors to measure the FEC's real correction capability instead of
//! trusting a table.
//!
//! It is **not** a transmitter: the bursts it builds are bit-correct but the
//! phase-adjustment fields (§9.4.4.3.6) are left zero, since nothing in this
//! crate modulates.
//!
//! # Transmit chain (§8.2, read top to bottom)
//!
//! ```text
//! type-1  MAC payload
//!   │ append CRC-16 (§8.2.3.1) + 4 zero tail bits
//! type-2
//!   │ rate 1/4 mother code (§8.2.3.1.1)
//!   │ RCPC puncture to rate 2/3 (§8.2.3.1.3)
//! type-3
//!   │ block interleave (K, a) (§8.2.4.1)
//! type-4
//!   │ scramble with the extended colour code (§8.2.5)
//! type-5  on air
//! ```
//!
//! The AACH takes the short path instead: 14 bits → RM(30,14) (§8.2.3.2) →
//! scramble, with no interleaving.

use crate::error::{Result, TetraEarError};
use crate::lower_mac::channels::{
    SB1_COLOUR_BITS, SB1_COLOUR_OFFSET, SB1_MCC_BITS, SB1_MCC_OFFSET, SB1_MNC_BITS, SB1_MNC_OFFSET,
};
use crate::lower_mac::{
    BlockType, NDB_BBK1_BITS, NDB_BBK1_OFFSET, NDB_BBK2_BITS, NDB_BBK2_OFFSET, NDB_BLK_BITS,
    NDB_BLK1_OFFSET, NDB_BLK2_OFFSET, SB_BBK_BITS, SB_BBK_OFFSET, SB_BLK1_BITS, SB_BLK1_OFFSET,
    SB_BLK2_BITS, SB_BLK2_OFFSET, SCRAMB_INIT, TrainSeq, conv, crc, interleave, reed_muller,
    scramble,
};
use crate::phy::burst::{
    BITS_PER_SLOT, FREQUENCY_CORRECTION_FIELD, NORMAL_TRAINING_SEQUENCE_1,
    NORMAL_TRAINING_SEQUENCE_2, NORMAL_TRAINING_SEQUENCE_3, SYNCHRONIZATION_TRAINING_SEQUENCE,
};

/// Tail bits appended to the type-1 + CRC bits to flush the convolutional
/// encoder back to state 0 (EN 300 392-2 §8.2.3.1: four zeros).
pub const TAIL_BITS: usize = 4;

/// Type-1 bits of the SB1 (BSCH) block.
pub const SB1_TYPE1_BITS: usize = 60;
/// Type-1 bits of an SB2 or normal half-slot block.
pub const HALF_SLOT_TYPE1_BITS: usize = 124;
/// Type-1 bits of a full-slot SCH/F block.
pub const SCH_F_TYPE1_BITS: usize = 268;
/// Information bits of an AACH short block.
pub const AACH_TYPE1_BITS: usize = reed_muller::RM3014_DATA_BITS;

/// Bit offset of `q11` inside [`NORMAL_TRAINING_SEQUENCE_3`].
///
/// EN 300 392-2 tables 9.7/9.9 open a downlink burst with `q11..q22` and close
/// it with `q1..q10`; the sequence only appears whole across two bursts.
const Q_SPLIT: usize = 10;
/// Slot bit at which the closing `q1..q10` starts (BN 501).
const Q_TAIL_OFFSET: usize = 500;
/// Slot bit at which the frequency-correction field starts (BN 15).
const FREQ_CORRECTION_OFFSET: usize = 14;
/// Slot bit at which the normal training sequence starts (BN 245).
const NORMAL_TRAINING_OFFSET: usize = 244;
/// Slot bit at which the synchronization training sequence starts (BN 215).
const SYNC_TRAINING_OFFSET: usize = 214;

/// Encodes one coded block: type-1 bits in, on-air type-5 bits out.
///
/// The exact inverse of [`super::channels::LowerMacDecoder::decode_block`].
/// [`BlockType::Bbk`] takes the RM(30,14) short-block path; every other type
/// takes the CRC → rate 1/4 → puncture-to-2/3 → interleave chain. The output is
/// always `block_type.params().type345_bits` long.
///
/// # Errors
///
/// Returns [`TetraEarError::Decode`] if `type1_bits` is not exactly
/// `block_type.params().type1_bits` long, or if the RCPC puncturer rejects the
/// mother code (which cannot happen for the block shapes in `BLOCK_PARAMS`).
pub fn encode_block(block_type: BlockType, type1_bits: &[u8], scramb_init: u32) -> Result<Vec<u8>> {
    let params = block_type.params();
    if type1_bits.len() != params.type1_bits {
        return Err(TetraEarError::Decode(format!(
            "encode_block({block_type:?}): expected {} type-1 bits, got {}",
            params.type1_bits,
            type1_bits.len()
        )));
    }

    // The AACH: RM(30,14), no CRC, no convolutional code, no interleaving.
    if params.interleave_a == 0 {
        let mut data = [0u8; reed_muller::RM3014_DATA_BITS];
        for (slot, &bit) in data.iter_mut().zip(type1_bits) {
            *slot = bit & 1;
        }
        let mut type5 = reed_muller::encode_bits(&data).to_vec();
        scramble::scramb_bits(scramb_init, &mut type5);
        return Ok(type5);
    }

    // type-1 → type-2: CRC-16 (§8.2.3.1) then the zero tail bits.
    let mut type2 = Vec::with_capacity(params.type2_bits);
    type2.extend(type1_bits.iter().map(|b| b & 1));
    if params.have_crc16 {
        crc::append_crc_into(type1_bits, &mut type2);
    }
    type2.resize(params.type2_bits, 0);

    // type-2 → type-3: rate 1/4 mother code, punctured to rate 2/3.
    let mother = conv::conv_encode_cch(&type2);
    let type3 = conv::rcpc_punct(conv::PunctureScheme::Rate2Of3, &mother, params.type345_bits)?;

    // type-3 → type-4 → type-5.
    let type4 = interleave::block_interleave(params.type345_bits, params.interleave_a, &type3);
    Ok(scramble::scrambled_bits(scramb_init, &type4))
}

/// Writes the colour code, MCC and MNC into a 60-bit SB1 type-1 template.
///
/// `decode_burst` reads them back from bit offsets 4, 31 and 41 (the SYNC PDU,
/// EN 300 392-2 §18.5.19), most-significant bit first, so a burst built with
/// this helper teaches a cold decoder the scrambling code. Bits outside the
/// three fields are copied from `template` untouched; over-wide values are
/// truncated to their field widths, matching
/// [`scramble::scramb_get_init`].
#[must_use]
pub fn sb1_type1_with_identity(
    colour: u8,
    mcc: u16,
    mnc: u16,
    template: &[u8; SB1_TYPE1_BITS],
) -> [u8; SB1_TYPE1_BITS] {
    let mut out = *template;
    for bit in &mut out {
        *bit &= 1;
    }
    write_field(
        &mut out,
        SB1_COLOUR_OFFSET,
        SB1_COLOUR_BITS,
        u32::from(colour),
    );
    write_field(&mut out, SB1_MCC_OFFSET, SB1_MCC_BITS, u32::from(mcc));
    write_field(&mut out, SB1_MNC_OFFSET, SB1_MNC_BITS, u32::from(mnc));
    out
}

/// Writes `len` bits of `value` at `offset`, most-significant bit first — the
/// inverse of [`crate::lower_mac::bits_to_uint`].
fn write_field(bits: &mut [u8], offset: usize, len: usize, value: u32) {
    // A zero-width field writes nothing; guarding here keeps `len - 1` below
    // from underflowing in a debug build.
    if len == 0 {
        return;
    }
    for i in 0..len {
        if let Some(slot) = bits.get_mut(offset + i) {
            // `len` is at most 14 here, so the shift is always in range.
            *slot = ((value >> (len - 1 - i)) & 1) as u8;
        }
    }
}

/// Copies `src` into `burst` at `offset`; silently ignores an overhanging tail.
fn place(burst: &mut [u8; BITS_PER_SLOT], offset: usize, src: &[u8]) {
    if let Some(dst) = burst.get_mut(offset..offset + src.len()) {
        dst.copy_from_slice(src);
    }
}

/// Lays down the fields every downlink burst shares: the split `q` training
/// sequence at each end (EN 300 392-2 tables 9.7 and 9.9). Phase-adjustment
/// bits stay zero.
fn downlink_burst_skeleton() -> [u8; BITS_PER_SLOT] {
    let mut burst = [0u8; BITS_PER_SLOT];
    place(&mut burst, 0, &NORMAL_TRAINING_SEQUENCE_3[Q_SPLIT..]);
    place(
        &mut burst,
        Q_TAIL_OFFSET,
        &NORMAL_TRAINING_SEQUENCE_3[..Q_SPLIT],
    );
    burst
}

/// Builds a synchronization continuous downlink burst (EN 300 392-2
/// §9.4.4.2.6, table 9.9).
///
/// SB1 is scrambled with the bare [`SCRAMB_INIT`]; the AACH and SB2 use the
/// seed derived from `mcc`/`mnc`/`colour`, exactly as a real base station does
/// — which is what lets a cold [`super::channels::LowerMacDecoder`] decode all
/// three blocks from this one burst. For that to work `sb1_type1` must carry
/// the same identity at bit offsets 4/31/41; build it with
/// [`sb1_type1_with_identity`].
///
/// The frequency-correction field and both `q` halves are filled in; the
/// phase-adjustment bits are left zero.
///
/// # Errors
///
/// As [`encode_block`].
pub fn encode_sync_burst(
    sb1_type1: &[u8; SB1_TYPE1_BITS],
    bbk14: &[u8; AACH_TYPE1_BITS],
    sb2_type1: &[u8; HALF_SLOT_TYPE1_BITS],
    mcc: u16,
    mnc: u16,
    colour: u8,
) -> Result<[u8; BITS_PER_SLOT]> {
    let network_seed = scramble::scramb_get_init(mcc, mnc, colour);

    let sb1 = encode_block(BlockType::Sb1, sb1_type1, SCRAMB_INIT)?;
    let bbk = encode_block(BlockType::Bbk, bbk14, network_seed)?;
    let sb2 = encode_block(BlockType::Sb2, sb2_type1, network_seed)?;
    debug_assert_eq!(
        (sb1.len(), bbk.len(), sb2.len()),
        (SB_BLK1_BITS, SB_BBK_BITS, SB_BLK2_BITS)
    );

    let mut burst = downlink_burst_skeleton();
    place(
        &mut burst,
        FREQ_CORRECTION_OFFSET,
        &FREQUENCY_CORRECTION_FIELD,
    );
    place(&mut burst, SB_BLK1_OFFSET, &sb1);
    place(
        &mut burst,
        SYNC_TRAINING_OFFSET,
        &SYNCHRONIZATION_TRAINING_SEQUENCE,
    );
    place(&mut burst, SB_BBK_OFFSET, &bbk);
    place(&mut burst, SB_BLK2_OFFSET, &sb2);
    Ok(burst)
}

/// What a normal downlink burst carries besides its AACH (table 9.13).
///
/// The variant *is* the training sequence: sequence `n` means one logical
/// channel spans the burst, sequence `p` means two half-slot channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormalBurstPayload<'a> {
    /// Normal training sequence 1 (`n`): one full-slot SCH/F (or TCH).
    Full {
        /// The 268 type-1 bits of the SCH/F block.
        schf_type1: &'a [u8; SCH_F_TYPE1_BITS],
    },
    /// Normal training sequence 2 (`p`): two independent half-slot blocks.
    Split {
        /// The 124 type-1 bits of block 1 (`bkn1`).
        blk1_type1: &'a [u8; HALF_SLOT_TYPE1_BITS],
        /// The 124 type-1 bits of block 2 (`bkn2`).
        blk2_type1: &'a [u8; HALF_SLOT_TYPE1_BITS],
    },
}

impl NormalBurstPayload<'_> {
    /// The training sequence this payload implies.
    #[must_use]
    pub const fn train_seq(self) -> TrainSeq {
        match self {
            NormalBurstPayload::Full { .. } => TrainSeq::Norm1,
            NormalBurstPayload::Split { .. } => TrainSeq::Norm2,
        }
    }

    /// The training-sequence bits placed at slot bits 244..266.
    const fn training_bits(self) -> &'static [u8; 22] {
        match self {
            NormalBurstPayload::Full { .. } => &NORMAL_TRAINING_SEQUENCE_1,
            NormalBurstPayload::Split { .. } => &NORMAL_TRAINING_SEQUENCE_2,
        }
    }
}

/// Builds a normal continuous downlink burst (EN 300 392-2 §9.4.4.2.5,
/// table 9.7).
///
/// The AACH's 30 coded bits are split around the training sequence — 14 bits at
/// [`NDB_BBK1_OFFSET`] and 16 at [`NDB_BBK2_OFFSET`] — which is exactly how
/// [`super::channels::LowerMacDecoder::decode_burst`] reassembles them. A
/// [`NormalBurstPayload::Full`] SCH/F block's 432 coded bits are likewise split
/// across the two half-slot fields.
///
/// Every block here uses `scramb_init`, so the decoder must already know the
/// network identity (from a synchronization burst or
/// [`super::channels::LowerMacDecoder::set_network_identity`]).
///
/// # Errors
///
/// As [`encode_block`].
pub fn encode_normal_burst(
    payload: NormalBurstPayload<'_>,
    bbk14: &[u8; AACH_TYPE1_BITS],
    scramb_init: u32,
) -> Result<[u8; BITS_PER_SLOT]> {
    let bbk = encode_block(BlockType::Bbk, bbk14, scramb_init)?;
    debug_assert_eq!(bbk.len(), NDB_BBK1_BITS + NDB_BBK2_BITS);

    let mut burst = downlink_burst_skeleton();
    place(&mut burst, NDB_BBK1_OFFSET, &bbk[..NDB_BBK1_BITS]);
    place(&mut burst, NDB_BBK2_OFFSET, &bbk[NDB_BBK1_BITS..]);
    place(&mut burst, NORMAL_TRAINING_OFFSET, payload.training_bits());

    match payload {
        NormalBurstPayload::Full { schf_type1 } => {
            let schf = encode_block(BlockType::SchF, schf_type1, scramb_init)?;
            debug_assert_eq!(schf.len(), NDB_BLK_BITS * 2);
            place(&mut burst, NDB_BLK1_OFFSET, &schf[..NDB_BLK_BITS]);
            place(&mut burst, NDB_BLK2_OFFSET, &schf[NDB_BLK_BITS..]);
        }
        NormalBurstPayload::Split {
            blk1_type1,
            blk2_type1,
        } => {
            let blk1 = encode_block(BlockType::Ndb, blk1_type1, scramb_init)?;
            let blk2 = encode_block(BlockType::Ndb, blk2_type1, scramb_init)?;
            place(&mut burst, NDB_BLK1_OFFSET, &blk1);
            place(&mut burst, NDB_BLK2_OFFSET, &blk2);
        }
    }
    Ok(burst)
}

#[cfg(test)]
#[path = "../../tests/unit/lower_mac/encode/tests.rs"]
mod tests;
