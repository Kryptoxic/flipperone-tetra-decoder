// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/lower_mac/mod/tests.rs.
use super::*;
use crate::phy::burst::{
    BurstFieldKind, NORMAL_CONTINUOUS_DOWNLINK_LAYOUT, SYNC_CONTINUOUS_DOWNLINK_LAYOUT,
};

#[test]
fn block_params_match_python_table() {
    // BLOCK_PARAMS from lower_mac.py, in the same order.
    let expected: [(BlockType, usize, usize, usize, u32, bool); 6] = [
        (BlockType::Sb1, 120, 80, 60, 11, true),
        (BlockType::Sb2, 216, 144, 124, 101, true),
        (BlockType::Ndb, 216, 144, 124, 101, true),
        (BlockType::SchHu, 168, 112, 92, 13, true),
        (BlockType::SchF, 432, 288, 268, 103, true),
        (BlockType::Bbk, 30, 30, 14, 0, false),
    ];
    for (bt, t345, t2, t1, a, crc) in expected {
        let p = bt.params();
        assert_eq!(p.type345_bits, t345, "{bt:?} type345");
        assert_eq!(p.type2_bits, t2, "{bt:?} type2");
        assert_eq!(p.type1_bits, t1, "{bt:?} type1");
        assert_eq!(p.interleave_a, a, "{bt:?} a");
        assert_eq!(p.have_crc16, crc, "{bt:?} crc");
    }
    assert_eq!(BLOCK_PARAMS.len(), BlockType::ALL.len());
    for (i, bt) in BlockType::ALL.iter().enumerate() {
        assert_eq!(BLOCK_PARAMS[i].0, *bt);
        assert_eq!(BLOCK_PARAMS[i].1, bt.params());
    }
}

#[test]
fn type2_is_type1_plus_crc_and_tail() {
    // EN 300 392-2 §8.2.3.1: type-2 = type-1 + 16 CRC bits + 4 tail bits,
    // for every RCPC-coded block. The AACH (BBK) is the exception.
    for bt in BlockType::ALL {
        let p = bt.params();
        if p.have_crc16 {
            assert_eq!(p.type2_bits, p.type1_bits + 16 + 4, "{bt:?}");
            // Rate 2/3 punctured from the rate-1/4 mother code: the type-3
            // block is 3/2 the type-2 block.
            assert_eq!(p.type345_bits * 2, p.type2_bits * 3, "{bt:?}");
        } else {
            assert_eq!(p.type2_bits, p.type345_bits, "{bt:?}");
        }
    }
}

#[test]
fn burst_offsets_match_phy_layout() {
    // The lower MAC slices bursts with these offsets; `phy::burst` describes
    // the same slot with `BitRange`s taken from EN 300 392-2 tables 9.7/9.9.
    // If the two ever disagree every decode silently produces garbage.
    let ndb = &NORMAL_CONTINUOUS_DOWNLINK_LAYOUT;
    let blk1 = ndb.block1().expect("normal downlink burst has block 1");
    assert_eq!((blk1.start, blk1.len), (NDB_BLK1_OFFSET, NDB_BLK_BITS));
    let blk2 = ndb.block2().expect("normal downlink burst has block 2");
    assert_eq!((blk2.start, blk2.len), (NDB_BLK2_OFFSET, NDB_BLK_BITS));
    let bbk = ndb.broadcast();
    assert_eq!(bbk.len(), 2, "normal burst splits the AACH in two");
    assert_eq!((bbk[0].start, bbk[0].len), (NDB_BBK1_OFFSET, NDB_BBK1_BITS));
    assert_eq!((bbk[1].start, bbk[1].len), (NDB_BBK2_OFFSET, NDB_BBK2_BITS));

    let sb = &SYNC_CONTINUOUS_DOWNLINK_LAYOUT;
    let sblk1 = sb.block1().expect("sync burst has block 1");
    assert_eq!((sblk1.start, sblk1.len), (SB_BLK1_OFFSET, SB_BLK1_BITS));
    let sblk2 = sb.block2().expect("sync burst has block 2");
    assert_eq!((sblk2.start, sblk2.len), (SB_BLK2_OFFSET, SB_BLK2_BITS));
    let sbbk = sb.broadcast();
    assert_eq!(sbbk.len(), 1, "sync burst carries the AACH contiguously");
    assert_eq!((sbbk[0].start, sbbk[0].len), (SB_BBK_OFFSET, SB_BBK_BITS));

    // The block lengths are also the coded block lengths of the table.
    assert_eq!(SB_BLK1_BITS, BlockType::Sb1.params().type345_bits);
    assert_eq!(SB_BLK2_BITS, BlockType::Sb2.params().type345_bits);
    assert_eq!(NDB_BLK_BITS, BlockType::Ndb.params().type345_bits);
    assert_eq!(NDB_BLK_BITS * 2, BlockType::SchF.params().type345_bits);
    assert_eq!(NDB_BBK_BITS, BlockType::Bbk.params().type345_bits);
}

#[test]
fn sync_training_sequence_sits_between_the_two_sync_blocks() {
    let sb = &SYNC_CONTINUOUS_DOWNLINK_LAYOUT;
    let train = sb
        .first_range(BurstFieldKind::SynchronizationTrainingSequence)
        .expect("sync burst has y1..y38");
    // osmo-tetra `tetra_burst_sync.c` hunts for `y` at slot bit 214.
    assert_eq!(train.start, 214);
    assert_eq!(train.start, SB_BLK1_OFFSET + SB_BLK1_BITS);
    assert_eq!(train.end(), SB_BBK_OFFSET);
}

#[test]
fn bits_to_uint_is_msb_first() {
    let bits = [1, 0, 1, 1, 0, 1];
    assert_eq!(bits_to_uint(&bits, 0, 6), 0b101101);
    assert_eq!(bits_to_uint(&bits, 2, 3), 0b110);
    assert_eq!(bits_to_uint(&bits, 0, 0), 0);
}

#[test]
fn bits_to_uint_masks_and_truncates_like_numpy() {
    // Non-canonical values are masked with `& 1`, exactly as the Python does.
    let bits = [0xFF, 0x02, 0x03];
    assert_eq!(bits_to_uint(&bits, 0, 3), 0b101);
    // Out-of-range slices truncate instead of panicking.
    assert_eq!(bits_to_uint(&bits, 1, 99), 0b01);
    assert_eq!(bits_to_uint(&bits, 99, 4), 0);
    assert_eq!(bits_to_uint(&[], 0, 8), 0);
}

#[test]
fn access_assign_header_fields_use_bits_to_uint() {
    // First AACH vector of the shared golden set: hdr = 1, field1 = 48.
    let bits = [0u8, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(bits_to_uint(&bits, 0, 2), 1);
    assert_eq!(bits_to_uint(&bits, 2, 6), 48);
    assert_eq!(bits_to_uint(&bits, 8, 6), 0);
}

#[test]
fn soft_and_hard_conversions_round_trip() {
    assert_eq!(hard_decide(SOFT_ZERO), 0);
    assert_eq!(hard_decide(SOFT_ONE), 1);
    assert_eq!(hard_decide(SOFT_ERASURE), 0);
    assert_eq!(hard_decide(1), 0);
    assert_eq!(hard_decide(-1), 1);
    assert_eq!(soft_from_hard(0), SOFT_ZERO);
    assert_eq!(soft_from_hard(1), SOFT_ONE);
    assert_eq!(soft_from_hard(HARD_ERASURE), SOFT_ERASURE);
    // Round trip for the canonical hard values (erasures decide to 0).
    for b in [0u8, 1] {
        assert_eq!(hard_decide(soft_from_hard(b)), b);
    }
}

#[test]
fn bits_wrapper_reports_its_representation() {
    let hard = Bits::Hard(vec![0, 1, HARD_ERASURE]);
    assert_eq!(hard.len(), 3);
    assert!(!hard.is_soft());
    assert_eq!(hard.hard(), Some(&[0u8, 1, HARD_ERASURE][..]));
    assert_eq!(hard.soft(), None);
    assert_eq!(hard.to_hard(), vec![0, 1, HARD_ERASURE]);
    assert_eq!(hard.to_soft(), vec![SOFT_ZERO, SOFT_ONE, SOFT_ERASURE]);

    let soft = Bits::Soft(vec![100, -100, 0]);
    assert!(soft.is_soft());
    assert_eq!(soft.to_hard(), vec![0, 1, 0]);
    assert_eq!(soft.to_soft(), vec![100, -100, 0]);
    assert!(Bits::Hard(Vec::new()).is_empty());
}

#[test]
fn train_seq_maps_to_and_from_phy() {
    for ts in TrainingSequence::ALL {
        let mapped = TrainSeq::from(ts);
        assert_eq!(mapped.training_sequence(), Some(ts));
    }
    assert_eq!(TrainSeq::from(None::<TrainingSequence>), TrainSeq::Unknown);
    assert_eq!(TrainSeq::Unknown.training_sequence(), None);
    assert_eq!(TrainSeq::default(), TrainSeq::Unknown);
    assert_eq!(TrainSeq::Sync.python_name(), "SYNC");
    assert_eq!(TrainSeq::Norm1.python_name(), "NORM_1");
    assert_eq!(BlockType::SchHu.python_name(), "SCH_HU");
}

#[test]
fn undecoded_block_matches_python_early_return() {
    // `_decode_block()` returns LowerMacBlock(block_type, 0, None, False,
    // type5, 0) when no scrambling seed is known yet.
    let b = LowerMacBlock::undecoded(BlockType::Ndb, Bits::Hard(vec![1; 216]));
    assert_eq!(b.blk_num, 0);
    assert!(b.type1_bits.is_none());
    assert!(!b.crc_ok);
    assert_eq!(b.scrambling_code, 0);
    assert!(b.extra.is_none());
}
