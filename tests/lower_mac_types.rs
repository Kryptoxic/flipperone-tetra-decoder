// Ported from Rust-TETRA-Decoder 12780f6, tests/lower_mac_types.rs.
//! Black-box coverage of `lower_mac`'s frozen vocabulary (`BlockType` /
//! `BLOCK_PARAMS`, the burst-offset constants, `bits_to_uint`, `TrainSeq`),
//! through the public API only.
//!
//! `src/lower_mac/mod.rs`'s own inline suite already checks all of this from
//! inside the crate (`block_params_match_python_table`,
//! `burst_offsets_match_phy_layout`, `bits_to_uint_is_msb_first`,
//! `train_seq_maps_to_and_from_phy`, …). This file is a small, independent
//! black-box restatement: the `BLOCK_PARAMS` table is hardcoded here a
//! *second* time (transcribed directly from `tetraear/core/lower_mac.py`'s
//! `BLOCK_PARAMS`, not copied from the Rust inline test), the burst offsets
//! are cross-checked against `phy::burst`'s layout constants from outside
//! the crate, and `bits_to_uint`/`TrainSeq` get a couple of fresh,
//! independently-chosen examples.

use tetra::lower_mac::{BlockType, TrainSeq, bits_to_uint};
use tetra::phy::burst::{
    BurstFieldKind, NORMAL_CONTINUOUS_DOWNLINK_LAYOUT, SYNC_CONTINUOUS_DOWNLINK_LAYOUT,
    TrainingSequence,
};

// ---------------------------------------------------------------------------
// BLOCK_PARAMS vs. a second, independent transcription of the Python table
// ---------------------------------------------------------------------------

/// `BLOCK_PARAMS` from `tetraear/core/lower_mac.py`, transcribed directly
/// from the Python source a second time (not from `src/lower_mac/mod.rs`'s
/// own inline test), as `(block, type345, type2, type1, a, have_crc16)`:
///
/// ```python
/// BLOCK_PARAMS = {
///     BlockType.SB1:    BlockParams(120, 80,  60,  11,  True),
///     BlockType.SB2:    BlockParams(216, 144, 124, 101, True),
///     BlockType.NDB:    BlockParams(216, 144, 124, 101, True),
///     BlockType.SCH_HU: BlockParams(168, 112, 92,  13,  True),
///     BlockType.SCH_F:  BlockParams(432, 288, 268, 103, True),
///     BlockType.BBK:    BlockParams(30,  30,  14,  0,   False),
/// }
/// ```
const PYTHON_BLOCK_PARAMS: [(&str, usize, usize, usize, u32, bool); 6] = [
    ("SB1", 120, 80, 60, 11, true),
    ("SB2", 216, 144, 124, 101, true),
    ("NDB", 216, 144, 124, 101, true),
    ("SCH_HU", 168, 112, 92, 13, true),
    ("SCH_F", 432, 288, 268, 103, true),
    ("BBK", 30, 30, 14, 0, false),
];

#[test]
fn block_params_matches_the_pythons_numbers() {
    for (name, t345, t2, t1, a, crc) in PYTHON_BLOCK_PARAMS {
        let bt = BlockType::ALL
            .into_iter()
            .find(|bt| bt.python_name() == name)
            .unwrap_or_else(|| panic!("no BlockType named {name}"));
        let p = bt.params();
        assert_eq!(p.type345_bits, t345, "{name}: type345_bits");
        assert_eq!(p.type2_bits, t2, "{name}: type2_bits");
        assert_eq!(p.type1_bits, t1, "{name}: type1_bits");
        assert_eq!(p.interleave_a, a, "{name}: interleave_a");
        assert_eq!(p.have_crc16, crc, "{name}: have_crc16");
    }
    // Every Python row is accounted for and nothing extra exists.
    assert_eq!(BlockType::ALL.len(), PYTHON_BLOCK_PARAMS.len());
}

// ---------------------------------------------------------------------------
// Burst offset constants vs. `phy::burst`'s layout, from outside the crate
// ---------------------------------------------------------------------------

#[test]
fn burst_offset_constants_equal_the_phy_burst_layout_offsets() {
    use tetra::lower_mac::{
        NDB_BBK1_BITS, NDB_BBK1_OFFSET, NDB_BBK2_BITS, NDB_BBK2_OFFSET, NDB_BLK_BITS,
        NDB_BLK1_OFFSET, NDB_BLK2_OFFSET, SB_BBK_BITS, SB_BBK_OFFSET, SB_BLK1_BITS, SB_BLK1_OFFSET,
        SB_BLK2_BITS, SB_BLK2_OFFSET,
    };

    let ndb = &NORMAL_CONTINUOUS_DOWNLINK_LAYOUT;
    let blk1 = ndb.block1().expect("normal downlink burst has block 1");
    assert_eq!(blk1.start, NDB_BLK1_OFFSET);
    assert_eq!(blk1.len, NDB_BLK_BITS);
    let blk2 = ndb.block2().expect("normal downlink burst has block 2");
    assert_eq!(blk2.start, NDB_BLK2_OFFSET);
    assert_eq!(blk2.len, NDB_BLK_BITS);
    let broadcast = ndb.broadcast();
    assert_eq!(broadcast.len(), 2);
    assert_eq!(broadcast[0].start, NDB_BBK1_OFFSET);
    assert_eq!(broadcast[0].len, NDB_BBK1_BITS);
    assert_eq!(broadcast[1].start, NDB_BBK2_OFFSET);
    assert_eq!(broadcast[1].len, NDB_BBK2_BITS);

    let sb = &SYNC_CONTINUOUS_DOWNLINK_LAYOUT;
    let sblk1 = sb.block1().expect("sync burst has block 1");
    assert_eq!(sblk1.start, SB_BLK1_OFFSET);
    assert_eq!(sblk1.len, SB_BLK1_BITS);
    let sblk2 = sb.block2().expect("sync burst has block 2");
    assert_eq!(sblk2.start, SB_BLK2_OFFSET);
    assert_eq!(sblk2.len, SB_BLK2_BITS);
    let sbroadcast = sb.broadcast();
    assert_eq!(sbroadcast.len(), 1);
    assert_eq!(sbroadcast[0].start, SB_BBK_OFFSET);
    assert_eq!(sbroadcast[0].len, SB_BBK_BITS);

    // The synchronization training sequence sits exactly between SB1 and the
    // broadcast block, at the well-known osmo-tetra `train_seq_offs == 214`.
    let train = sb
        .first_range(BurstFieldKind::SynchronizationTrainingSequence)
        .expect("sync burst has y1..y38");
    assert_eq!(train.start, 214);
    assert_eq!(train.start, SB_BLK1_OFFSET + SB_BLK1_BITS);
    assert_eq!(train.end(), SB_BBK_OFFSET);
}

// ---------------------------------------------------------------------------
// `bits_to_uint`: MSB-first, on a fresh known pattern
// ---------------------------------------------------------------------------

#[test]
fn bits_to_uint_reads_a_known_pattern_msb_first() {
    // A distinct pattern from the inline test's: 11001010 (0xCA = 202).
    let bits = [1u8, 1, 0, 0, 1, 0, 1, 0];
    assert_eq!(bits_to_uint(&bits, 0, 8), 0xCA);
    // A sub-slice: bits[2..6] = 0,0,1,0 = 2.
    assert_eq!(bits_to_uint(&bits, 2, 4), 0b0010);
    // Zero-length and fully out-of-range reads are 0, not a panic.
    assert_eq!(bits_to_uint(&bits, 3, 0), 0);
    assert_eq!(bits_to_uint(&bits, 100, 4), 0);
}

// ---------------------------------------------------------------------------
// `TrainSeq` <-> `phy::burst::TrainingSequence`
// ---------------------------------------------------------------------------

#[test]
fn train_seq_round_trips_with_phy_training_sequence() {
    let pairs = [
        (TrainingSequence::Synchronization, TrainSeq::Sync, "SYNC"),
        (TrainingSequence::Normal1, TrainSeq::Norm1, "NORM_1"),
        (TrainingSequence::Normal2, TrainSeq::Norm2, "NORM_2"),
        (TrainingSequence::Normal3, TrainSeq::Norm3, "NORM_3"),
        (TrainingSequence::Extended, TrainSeq::Ext, "EXT"),
    ];
    for (phy_ts, expected_train_seq, python_name) in pairs {
        let mapped: TrainSeq = phy_ts.into();
        assert_eq!(mapped, expected_train_seq);
        assert_eq!(mapped.training_sequence(), Some(phy_ts));
        assert_eq!(mapped.python_name(), python_name);
    }
    // `None` maps to `Unknown`, which maps back to `None`.
    let unknown: TrainSeq = None::<TrainingSequence>.into();
    assert_eq!(unknown, TrainSeq::Unknown);
    assert_eq!(unknown.training_sequence(), None);
    assert_eq!(unknown.python_name(), "UNKNOWN");
    assert_eq!(TrainSeq::default(), TrainSeq::Unknown);
}
