// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/lower_mac/channels/tests.rs.
use super::*;
use crate::lower_mac::encode::{
    self, AACH_TYPE1_BITS, HALF_SLOT_TYPE1_BITS, NormalBurstPayload, SB1_TYPE1_BITS,
    SCH_F_TYPE1_BITS,
};
use crate::lower_mac::soft_from_hard;

// MCC 234 (UK), MNC 30, colour code 7 — the shared golden identity.
const MCC: u16 = 234;
const MNC: u16 = 30;
const COLOUR: u8 = 7;

/// Deterministic pseudo-random bits, so tests never depend on a PRNG crate.
fn pattern(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state & 1) as u8
        })
        .collect()
}

fn fixed<const N: usize>(seed: u32) -> [u8; N] {
    let v = pattern(N, seed);
    let mut out = [0u8; N];
    out.copy_from_slice(&v);
    out
}

/// An AACH payload whose header is 1 and whose field 1 is `dl_usage`.
fn aach(dl_usage: u8) -> [u8; AACH_TYPE1_BITS] {
    let mut bits = [0u8; AACH_TYPE1_BITS];
    bits[0] = 0;
    bits[1] = 1; // header = 0b01
    for i in 0..6 {
        bits[2 + i] = (dl_usage >> (5 - i)) & 1;
    }
    bits
}

fn sync_burst(sb1: &[u8; SB1_TYPE1_BITS], usage: u8, sb2: &[u8; HALF_SLOT_TYPE1_BITS]) -> Bits {
    let burst = encode::encode_sync_burst(sb1, &aach(usage), sb2, MCC, MNC, COLOUR)
        .expect("encode sync burst");
    Bits::Hard(burst.to_vec())
}

// --- detect_training_sequence -------------------------------------------

#[test]
fn detects_the_training_sequence_of_encoded_bursts() {
    let sb1 = encode::sb1_type1_with_identity(COLOUR, MCC, MNC, &fixed(0x51));
    let sb2: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x52);
    let Bits::Hard(sync) = sync_burst(&sb1, 1, &sb2) else {
        unreachable!()
    };
    assert_eq!(detect_training_sequence(&sync, 0), (TrainSeq::Sync, 1.0));

    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let schf: [u8; SCH_F_TYPE1_BITS] = fixed(0x53);
    let n1 = encode::encode_normal_burst(
        NormalBurstPayload::Full { schf_type1: &schf },
        &aach(1),
        seed,
    )
    .expect("encode norm1");
    assert_eq!(detect_training_sequence(&n1, 0), (TrainSeq::Norm1, 1.0));

    let a: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x54);
    let b: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x55);
    let n2 = encode::encode_normal_burst(
        NormalBurstPayload::Split {
            blk1_type1: &a,
            blk2_type1: &b,
        },
        &aach(1),
        seed,
    )
    .expect("encode norm2");
    assert_eq!(detect_training_sequence(&n2, 0), (TrainSeq::Norm2, 1.0));
}

#[test]
fn detection_survives_bit_errors_up_to_the_threshold() {
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let schf: [u8; SCH_F_TYPE1_BITS] = fixed(0x60);
    let mut burst = encode::encode_normal_burst(
        NormalBurstPayload::Full { schf_type1: &schf },
        &aach(1),
        seed,
    )
    .expect("encode");

    // 22-bit sequence, threshold 0.8 -> at most 4 mismatches (18/22 = 0.818).
    for i in 0..4 {
        burst[NORMAL_TRAINING_OFFSET + i] ^= 1;
    }
    assert_eq!(detect_training_sequence(&burst, 0).0, TrainSeq::Norm1);
    burst[NORMAL_TRAINING_OFFSET + 4] ^= 1; // 17/22 = 0.77 < 0.8
    assert_eq!(detect_training_sequence(&burst, 0).0, TrainSeq::Unknown);
}

#[test]
fn detection_is_total_on_short_or_offset_input() {
    assert_eq!(detect_training_sequence(&[], 0), (TrainSeq::Unknown, 0.0));
    assert_eq!(
        detect_training_sequence(&[0; 509], 0),
        (TrainSeq::Unknown, 0.0)
    );
    assert_eq!(
        detect_training_sequence(&[0; 510], 1),
        (TrainSeq::Unknown, 0.0)
    );
    assert_eq!(
        detect_training_sequence(&[0; 510], usize::MAX),
        (TrainSeq::Unknown, 0.0)
    );
    // An all-zero slot correlates with nothing.
    assert_eq!(detect_training_sequence(&[0; 510], 0).0, TrainSeq::Unknown);
}

#[test]
fn detection_honours_the_start_offset() {
    let sb1 = encode::sb1_type1_with_identity(COLOUR, MCC, MNC, &fixed(0x61));
    let sb2: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x62);
    let Bits::Hard(sync) = sync_burst(&sb1, 1, &sb2) else {
        unreachable!()
    };
    let mut padded = vec![0u8; 37];
    padded.extend_from_slice(&sync);
    assert_eq!(detect_training_sequence(&padded, 37), (TrainSeq::Sync, 1.0));
    assert_eq!(detect_training_sequence(&padded, 0).0, TrainSeq::Unknown);
}

/// The correlations `detect_training_sequence` weighs, recomputed here so
/// the assertions never hard-code a fraction.
fn correlations(burst: &[u8]) -> (f32, f32) {
    let sync = correlation(
        &burst[SYNC_TRAINING_OFFSET..SYNC_TRAINING_OFFSET + 38],
        &SYNCHRONIZATION_TRAINING_SEQUENCE,
    )
    .expect("38 bits");
    let window = &burst[NORMAL_TRAINING_OFFSET..NORMAL_TRAINING_OFFSET + 22];
    let best = [
        &NORMAL_TRAINING_SEQUENCE_1,
        &NORMAL_TRAINING_SEQUENCE_2,
        &NORMAL_TRAINING_SEQUENCE_3,
    ]
    .into_iter()
    .filter_map(|seq| correlation(window, seq))
    .fold(0.0f32, f32::max);
    (sync, best)
}

#[test]
fn sync_wins_only_while_it_correlates_at_least_as_well() {
    // NOTE: the two detection windows *overlap* — `y` occupies slot bits
    // 214..252 and `n`/`p` 244..266, sharing 8 bits — so a burst cannot
    // carry both sequences intact, and no exact tie is constructible.
    let mut burst = vec![0u8; BITS_PER_SLOT];
    burst[SYNC_TRAINING_OFFSET..SYNC_TRAINING_OFFSET + 38]
        .copy_from_slice(&SYNCHRONIZATION_TRAINING_SEQUENCE);
    assert_eq!(detect_training_sequence(&burst, 0), (TrainSeq::Sync, 1.0));

    // Writing `n` over the shared tail costs sync some of its 38 bits.
    burst[NORMAL_TRAINING_OFFSET..NORMAL_TRAINING_OFFSET + 22]
        .copy_from_slice(&NORMAL_TRAINING_SEQUENCE_1);
    let (sync_corr, best_norm) = correlations(&burst);
    assert!(sync_corr >= SYNC_CORRELATION_THRESHOLD && sync_corr < best_norm);
    // Over its own threshold but no longer `>= best_norm`: normal 1 wins.
    assert_eq!(
        detect_training_sequence(&burst, 0),
        (TrainSeq::Norm1, best_norm)
    );

    // Degrade the normal sequence *outside* the shared bits, so only it
    // loses ground and falls under its 0.8 threshold. Sync takes the burst
    // back, because `sync_corr >= best_norm` is now true again.
    for i in 0..5 {
        burst[NORMAL_TRAINING_OFFSET + 12 + i] ^= 1;
    }
    let (sync_corr, best_norm) = correlations(&burst);
    assert!(best_norm < NORMAL_CORRELATION_THRESHOLD);
    assert!(sync_corr >= SYNC_CORRELATION_THRESHOLD && sync_corr >= best_norm);
    assert_eq!(
        detect_training_sequence(&burst, 0),
        (TrainSeq::Sync, sync_corr)
    );

    // Push sync under its threshold too: nothing qualifies, and the score
    // reported with `Unknown` is the better of the two families.
    for i in 0..12 {
        burst[SYNC_TRAINING_OFFSET + i] ^= 1;
    }
    let (sync_corr, best_norm) = correlations(&burst);
    assert!(sync_corr < SYNC_CORRELATION_THRESHOLD);
    assert!(best_norm < NORMAL_CORRELATION_THRESHOLD);
    assert_eq!(
        detect_training_sequence(&burst, 0),
        (TrainSeq::Unknown, sync_corr.max(best_norm))
    );
}

#[test]
fn normal_ties_break_n_then_p_then_q() {
    let mut burst = vec![0u8; BITS_PER_SLOT];
    burst[NORMAL_TRAINING_OFFSET..NORMAL_TRAINING_OFFSET + 22]
        .copy_from_slice(&NORMAL_TRAINING_SEQUENCE_3);
    assert_eq!(detect_training_sequence(&burst, 0), (TrainSeq::Norm3, 1.0));
    burst[NORMAL_TRAINING_OFFSET..NORMAL_TRAINING_OFFSET + 22]
        .copy_from_slice(&NORMAL_TRAINING_SEQUENCE_2);
    assert_eq!(detect_training_sequence(&burst, 0), (TrainSeq::Norm2, 1.0));
}

fn usage(aach: &LowerMacBlock) -> Usage {
    decode_access_assign(aach.type1_bits.as_deref().expect("decoded")).expect("14 bits")
}

// --- decode_access_assign ------------------------------------------------

#[test]
fn access_assign_matches_the_shared_golden_vectors() {
    // lower_mac_vectors.json, decode_access_assign[0]: hdr = 1, field1 = 48.
    let bits = [0u8, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(decode_access_assign(&bits), Some(Usage::Traffic(48)));
}

#[test]
fn access_assign_header_semantics() {
    let mut bits = [0u8; 14];
    // Header 0: common control regardless of the fields.
    bits[2..8].copy_from_slice(&[1, 1, 1, 1, 1, 1]);
    assert_eq!(decode_access_assign(&bits), Some(Usage::CommonControl));
    // Headers 1, 2 and 3 all report field 1.
    for (h0, h1) in [(0, 1), (1, 0), (1, 1)] {
        bits[0] = h0;
        bits[1] = h1;
        assert_eq!(decode_access_assign(&bits), Some(Usage::Traffic(63)));
    }
    // Field 2 is read and discarded: changing it changes nothing.
    bits[8..14].copy_from_slice(&[1, 0, 1, 0, 1, 0]);
    assert_eq!(decode_access_assign(&bits), Some(Usage::Traffic(63)));
}

#[test]
fn access_assign_is_total() {
    assert_eq!(decode_access_assign(&[]), None);
    assert_eq!(decode_access_assign(&[0; 13]), None);
}

// --- decode_block / decode_burst round trips -----------------------------

#[test]
fn sync_burst_round_trip_learns_the_network_and_decodes_all_three_blocks() {
    let template: [u8; SB1_TYPE1_BITS] = fixed(0x11);
    let sb1_type1 = encode::sb1_type1_with_identity(COLOUR, MCC, MNC, &template);
    let sb2_type1: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x12);
    let burst = sync_burst(&sb1_type1, 1, &sb2_type1);

    let mut decoder = LowerMacDecoder::new();
    assert_eq!(decoder.scramb_init(), None, "decoder starts cold");
    let blocks = decoder.decode_burst(&burst, TrainSeq::Sync);

    assert_eq!(blocks.len(), 3);
    assert_eq!(
        blocks.iter().map(|b| b.block_type).collect::<Vec<_>>(),
        blocks_for(TrainSeq::Sync)
    );

    // SB1: CRC good, payload recovered, identity learned and published.
    assert!(blocks[0].crc_ok, "SB1 CRC");
    assert_eq!(blocks[0].type1_bits.as_deref(), Some(&sb1_type1[..]));
    assert_eq!(blocks[0].scrambling_code, SCRAMB_INIT);
    assert_eq!(
        blocks[0].extra,
        Some(BlockExtra::NetworkIdentity {
            colour_code: COLOUR,
            mcc: MCC,
            mnc: MNC,
        })
    );
    assert_eq!(decoder.mcc(), Some(MCC));
    assert_eq!(decoder.mnc(), Some(MNC));
    assert_eq!(decoder.colour_code(), Some(COLOUR));
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    assert_eq!(decoder.scramb_init(), Some(seed));

    // The AACH and SB2 of the same burst already use the learned seed.
    assert_eq!(blocks[1].block_type, BlockType::Bbk);
    assert!(blocks[1].crc_ok);
    assert_eq!(blocks[1].scrambling_code, seed);
    assert_eq!(usage(&blocks[1]), Usage::AssignedControl);

    assert!(blocks[2].crc_ok, "SB2 CRC");
    assert_eq!(blocks[2].type1_bits.as_deref(), Some(&sb2_type1[..]));
    assert_eq!(blocks[2].scrambling_code, seed);
}

#[test]
fn a_cold_decoder_cannot_read_the_non_sb1_blocks_of_a_corrupt_sync_burst() {
    let sb1_type1 = encode::sb1_type1_with_identity(COLOUR, MCC, MNC, &fixed(0x13));
    let sb2_type1: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x14);
    let Bits::Hard(mut raw) = sync_burst(&sb1_type1, 1, &sb2_type1) else {
        unreachable!()
    };
    // Wreck SB1 far beyond the code's capability so the CRC fails.
    for i in 0..40 {
        raw[SB_BLK1_OFFSET + i * 3] ^= 1;
    }

    let mut decoder = LowerMacDecoder::new();
    let blocks = decoder.decode_burst(&Bits::Hard(raw), TrainSeq::Sync);
    assert_eq!(blocks.len(), 3);
    assert!(!blocks[0].crc_ok, "SB1 must not pass its CRC");
    assert_eq!(blocks[0].extra, None);
    assert_eq!(decoder.scramb_init(), None, "no identity may be learned");
    // With no seed, the AACH and SB2 come back undecoded but not empty.
    for block in &blocks[1..] {
        assert!(block.type1_bits.is_none());
        assert!(!block.crc_ok);
        assert_eq!(block.scrambling_code, 0);
        assert_eq!(
            block.type4_bits.len(),
            block.block_type.params().type345_bits
        );
    }
}

#[test]
fn norm2_burst_round_trip_yields_two_numbered_half_slot_blocks() {
    let blk1: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x21);
    let blk2: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x22);
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let burst = encode::encode_normal_burst(
        NormalBurstPayload::Split {
            blk1_type1: &blk1,
            blk2_type1: &blk2,
        },
        &aach(2),
        seed,
    )
    .expect("encode");

    let mut decoder = LowerMacDecoder::new();
    decoder.set_network_identity(MCC, MNC, COLOUR);
    let blocks = decoder.decode_burst(&Bits::Hard(burst.to_vec()), TrainSeq::Norm2);

    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0].block_type, BlockType::Bbk);
    assert_eq!(usage(&blocks[0]), Usage::CommonControl);

    assert_eq!(blocks[1].block_type, BlockType::Ndb);
    assert_eq!(blocks[1].blk_num, 1);
    assert!(blocks[1].crc_ok);
    assert_eq!(blocks[1].type1_bits.as_deref(), Some(&blk1[..]));

    assert_eq!(blocks[2].blk_num, 2);
    assert!(blocks[2].crc_ok);
    assert_eq!(blocks[2].type1_bits.as_deref(), Some(&blk2[..]));
}

#[test]
fn norm1_burst_round_trip_yields_one_sch_f_and_a_codec_block() {
    let schf: [u8; SCH_F_TYPE1_BITS] = fixed(0x31);
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);

    // Usage 4 is the first traffic marker (3 and below are control).
    let burst = encode::encode_normal_burst(
        NormalBurstPayload::Full { schf_type1: &schf },
        &aach(4),
        seed,
    )
    .expect("encode");

    let mut decoder = LowerMacDecoder::new();
    decoder.set_network_identity(MCC, MNC, COLOUR);
    let blocks = decoder.decode_burst(&Bits::Hard(burst.to_vec()), TrainSeq::Norm1);

    assert_eq!(blocks.len(), 2);
    assert_eq!(usage(&blocks[0]), Usage::Traffic(4));

    let sch = &blocks[1];
    assert_eq!(sch.block_type, BlockType::SchF);
    assert!(sch.crc_ok);
    assert_eq!(sch.type1_bits.as_deref(), Some(&schf[..]));
}

#[test]
fn soft_input_decodes_identically_to_hard_input() {
    let sb1_type1 = encode::sb1_type1_with_identity(COLOUR, MCC, MNC, &fixed(0x41));
    let sb2_type1: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x42);
    let Bits::Hard(raw) = sync_burst(&sb1_type1, 5, &sb2_type1) else {
        unreachable!()
    };
    let soft = Bits::Soft(raw.iter().copied().map(soft_from_hard).collect());

    let mut hard_decoder = LowerMacDecoder::new();
    let mut soft_decoder = LowerMacDecoder::new();
    let from_hard = hard_decoder.decode_burst(&Bits::Hard(raw), TrainSeq::Sync);
    let from_soft = soft_decoder.decode_burst(&soft, TrainSeq::Sync);

    assert_eq!(hard_decoder.scramb_init(), soft_decoder.scramb_init());
    for (h, s) in from_hard.iter().zip(&from_soft) {
        assert_eq!(h.block_type, s.block_type);
        assert_eq!(h.type1_bits, s.type1_bits, "{:?}", h.block_type);
        assert_eq!(h.crc_ok, s.crc_ok);
        assert_eq!(h.extra, s.extra);
        assert!(s.type4_bits.is_soft());
    }
}

// --- error tolerance ------------------------------------------------------

#[test]
fn a_few_bit_errors_are_repaired_by_the_rcpc_code() {
    let blk: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x71);
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let burst = encode::encode_normal_burst(
        NormalBurstPayload::Split {
            blk1_type1: &blk,
            blk2_type1: &blk,
        },
        &aach(1),
        seed,
    )
    .expect("encode");

    // Interleaving spreads the block over the whole half slot, so errors
    // 40 bits apart land on independent trellis branches.
    let mut damaged = burst;
    for i in 0..4 {
        damaged[NDB_BLK1_OFFSET + i * 40] ^= 1;
    }
    let mut decoder = LowerMacDecoder::new();
    decoder.set_network_identity(MCC, MNC, COLOUR);
    let blocks = decoder.decode_burst(&Bits::Hard(damaged.to_vec()), TrainSeq::Norm2);
    assert!(blocks[1].crc_ok, "4 spread errors must be corrected");
    assert_eq!(blocks[1].type1_bits.as_deref(), Some(&blk[..]));
    // The untouched second block is unaffected.
    assert!(blocks[2].crc_ok);
}

#[test]
fn heavy_damage_is_reported_by_the_crc_rather_than_silently_accepted() {
    let blk: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x72);
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let burst = encode::encode_normal_burst(
        NormalBurstPayload::Split {
            blk1_type1: &blk,
            blk2_type1: &blk,
        },
        &aach(1),
        seed,
    )
    .expect("encode");
    let mut damaged = burst;
    for i in 0..108 {
        damaged[NDB_BLK1_OFFSET + i * 2] ^= 1;
    }
    let mut decoder = LowerMacDecoder::new();
    decoder.set_network_identity(MCC, MNC, COLOUR);
    let blocks = decoder.decode_burst(&Bits::Hard(damaged.to_vec()), TrainSeq::Norm2);
    assert!(!blocks[1].crc_ok);
    assert_ne!(blocks[1].type1_bits.as_deref(), Some(&blk[..]));
}

// --- AACH -----------------------------------------------------------------

#[test]
fn three_wrong_bits_of_an_aach_are_repaired() {
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let payload = aach(9);
    let mut coded = encode::encode_block(BlockType::Bbk, &payload, seed).expect("encode");
    // Three errors is the guaranteed correction capability (d = 8);
    // two of them are in the data itself.
    coded[0] ^= 1;
    coded[3] ^= 1;
    coded[29] ^= 1;
    let bits = Bits::Hard(coded);

    let rm = LowerMacDecoder::new();
    let b = rm.decode_block(BlockType::Bbk, &bits, Some(seed));

    assert!(b.crc_ok);
    assert_eq!(b.type1_bits.as_deref(), Some(&payload[..]));
    assert_eq!(b.corrected_errors, Some(3));
}

#[test]
fn reed_muller_mode_also_works_on_soft_input() {
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let payload = aach(12);
    let mut coded = encode::encode_block(BlockType::Bbk, &payload, seed).expect("encode");
    coded[1] ^= 1;
    coded[17] ^= 1;
    let soft = Bits::Soft(coded.iter().copied().map(soft_from_hard).collect());

    let rm = LowerMacDecoder::new();
    let block = rm.decode_block(BlockType::Bbk, &soft, Some(seed));
    assert!(block.crc_ok);
    assert_eq!(block.type1_bits.as_deref(), Some(&payload[..]));
    assert_eq!(block.corrected_errors, Some(2));
}

// --- totality --------------------------------------------------------------

#[test]
fn unsupported_training_sequences_yield_no_blocks() {
    let sb1_type1 = encode::sb1_type1_with_identity(COLOUR, MCC, MNC, &fixed(0x81));
    let sb2_type1: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x82);
    let burst = sync_burst(&sb1_type1, 1, &sb2_type1);
    let mut decoder = LowerMacDecoder::new();
    for ts in [TrainSeq::Norm3, TrainSeq::Ext, TrainSeq::Unknown] {
        assert!(decoder.decode_burst(&burst, ts).is_empty(), "{ts:?}");
        assert!(blocks_for(ts).is_empty());
    }
    assert_eq!(decoder.scramb_init(), None, "no side effects either");
}

#[test]
fn decoding_a_sync_burst_as_a_normal_one_produces_blocks_that_fail_their_crc() {
    // Documented behaviour: the offsets still exist, so blocks come back —
    // they just carry noise, which the CRC catches. Nothing panics.
    let sb1_type1 = encode::sb1_type1_with_identity(COLOUR, MCC, MNC, &fixed(0x83));
    let sb2_type1: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x84);
    let burst = sync_burst(&sb1_type1, 1, &sb2_type1);
    let mut decoder = LowerMacDecoder::new();
    decoder.set_network_identity(MCC, MNC, COLOUR);
    let blocks = decoder.decode_burst(&burst, TrainSeq::Norm1);
    assert_eq!(blocks.len(), 2);
    assert!(
        !blocks[1].crc_ok,
        "SCH/F read out of a sync burst is garbage"
    );
}

#[test]
fn short_and_empty_bursts_never_panic() {
    let mut decoder = LowerMacDecoder::new();
    decoder.set_network_identity(MCC, MNC, COLOUR);
    for len in [0usize, 1, 13, 229, 281, 497, 509] {
        for ts in [TrainSeq::Sync, TrainSeq::Norm1, TrainSeq::Norm2] {
            let blocks = decoder.decode_burst(&Bits::Hard(vec![0; len]), ts);
            assert_eq!(blocks.len(), blocks_for(ts).len(), "len {len} {ts:?}");
            // Every block is either fully decoded or explicitly undecoded.
            for b in &blocks {
                if b.type1_bits.is_none() {
                    assert!(!b.crc_ok || b.block_type == BlockType::Bbk);
                }
            }
        }
        let soft = Bits::Soft(vec![0; len]);
        for ts in [TrainSeq::Sync, TrainSeq::Norm1, TrainSeq::Norm2] {
            let _ = decoder.decode_burst(&soft, ts);
        }
    }
}

#[test]
fn decode_block_rejects_a_short_block_without_panicking() {
    let decoder = LowerMacDecoder::new();
    for bt in BlockType::ALL {
        let short = Bits::Hard(vec![0; bt.params().type345_bits - 1]);
        let block = decoder.decode_block(bt, &short, Some(SCRAMB_INIT));
        assert!(block.type1_bits.is_none(), "{bt:?}");
        assert!(!block.crc_ok, "{bt:?}");
        assert_eq!(block.scrambling_code, 0, "{bt:?}");
    }
}

#[test]
fn scratch_reuse_is_correct_across_block_sizes() {
    // The scratch buffers retain capacity across calls and are resized to
    // each block (`Vec::resize` truncates on shrink and re-extends with the
    // fill value), so a small block after a large one must still be decoded
    // from exactly its own data. Interleave the sizes both ways and decode
    // each type twice to exercise both the shrink and the grow path.
    let decoder = LowerMacDecoder::new();
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);

    // Largest first, then smallest, then back up — and again, so the second
    // pass runs entirely on already-grown buffers.
    let order = [
        BlockType::SchF,  // 432 type-3 bits, 1152 mother bits
        BlockType::Sb1,   // 120 / 320  (the big shrink)
        BlockType::Ndb,   // 216 / 576
        BlockType::SchHu, // 168 / 448
        BlockType::Sb2,   // 216 / 576
        BlockType::SchF,
        BlockType::Sb1,
    ];

    for pass in 0..2 {
        for bt in order {
            let params = bt.params();
            let type1 = pattern(params.type1_bits, 0xBEEF + params.type1_bits as u32);
            let type5 = encode::encode_block(bt, &type1, seed).expect("encode");
            let block = decoder.decode_block(bt, &Bits::Hard(type5.clone()), Some(seed));
            assert!(block.crc_ok, "pass {pass} {bt:?}");
            assert_eq!(
                block.type1_bits.as_deref(),
                Some(&type1[..]),
                "pass {pass} {bt:?}"
            );

            // The soft path shares the `soft` buffer with the hard path's
            // hard→soft mapping, so alternate representations too.
            let soft = Bits::Soft(type5.iter().copied().map(soft_from_hard).collect());
            let block = decoder.decode_block(bt, &soft, Some(seed));
            assert!(block.crc_ok, "pass {pass} {bt:?} soft");
            assert_eq!(
                block.type1_bits.as_deref(),
                Some(&type1[..]),
                "pass {pass} {bt:?} soft"
            );
        }
    }
}

#[test]
fn a_reused_decoder_matches_a_fresh_one_block_for_block() {
    // Belt and braces for the scratch: a decoder that has already chewed
    // through a big block must produce byte-identical output to one that
    // has not.
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let warm = LowerMacDecoder::new();
    let big = pattern(SCH_F_TYPE1_BITS, 0xC0FE);
    let _ = warm.decode_block(
        BlockType::SchF,
        &Bits::Hard(encode::encode_block(BlockType::SchF, &big, seed).expect("encode")),
        Some(seed),
    );

    for bt in BlockType::ALL {
        let params = bt.params();
        let type1 = pattern(params.type1_bits, 0xD00D + params.type1_bits as u32);
        let type5 = encode::encode_block(bt, &type1, seed).expect("encode");
        let bits = Bits::Hard(type5);
        let fresh = LowerMacDecoder::new().decode_block(bt, &bits, Some(seed));
        assert_eq!(warm.decode_block(bt, &bits, Some(seed)), fresh, "{bt:?}");
    }
}

#[test]
fn reset_forgets_the_learned_identity() {
    let mut decoder = LowerMacDecoder::new();
    decoder.set_network_identity(MCC, MNC, COLOUR);
    assert!(decoder.scramb_init().is_some());
    decoder.reset();
    assert_eq!(
        (
            decoder.mcc(),
            decoder.mnc(),
            decoder.colour_code(),
            decoder.scramb_init()
        ),
        (None, None, None, None)
    );
}
