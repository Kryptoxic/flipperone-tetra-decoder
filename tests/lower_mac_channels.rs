// Ported from Rust-TETRA-Decoder 12780f6, tests/lower_mac_channels.rs.
//! Golden-vector parity and black-box coverage for `lower_mac::channels`
//! (training-sequence detection, AACH decoding, and the `LowerMacDecoder` burst driver), through the
//! public API only.
//!
//! `src/lower_mac/channels.rs`'s own inline suite is already extensive:
//! training-sequence detection on encoded bursts and at the correlation
//! threshold boundary, `decode_access_assign` header semantics, full sync/norm1/norm2 burst
//! round trips (including RCPC bit-error repair and of the AACH), and short/empty-input safety. This file adds: bit-exact
//! replay of the **full** `decode_access_assign`
//! JSON vector set (the inline suite only spot-checks vector 0),
//! `detect_training_sequence` driven purely through `encode::*` (independent
//! burst construction from this file's own generator), encode/decode round
//! trips with every kind of slot use, RCPC bit-flip tolerance, truncated
//! input safety, and a `proptest` encode→decode identity over random type-1
//! payloads.

mod common;

use common::m3_vectors::M3Vectors;
use proptest::prelude::*;
use tetra::lower_mac::channels::{
    LowerMacDecoder, Usage, decode_access_assign, detect_training_sequence,
};
use tetra::lower_mac::encode::{
    AACH_TYPE1_BITS, HALF_SLOT_TYPE1_BITS, NormalBurstPayload, SB1_TYPE1_BITS, SCH_F_TYPE1_BITS,
    encode_normal_burst, encode_sync_burst, sb1_type1_with_identity,
};
use tetra::lower_mac::{Bits, BlockExtra, BlockType, TrainSeq};

const MCC: u16 = 234;
const MNC: u16 = 30;
const COLOUR: u8 = 7;

/// Deterministic xorshift32, independent of every other test file's copy.
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(seed | 1)
    }

    fn next_u32(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn bits(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| (self.next_u32() & 1) as u8).collect()
    }
}

fn fixed<const N: usize>(rng: &mut Rng) -> [u8; N] {
    let v = rng.bits(N);
    let mut out = [0u8; N];
    out.copy_from_slice(&v);
    out
}

/// An AACH type-1 payload with header `01` (field 1 is the usage marker).
fn aach(dl_usage: u8) -> [u8; AACH_TYPE1_BITS] {
    let mut bits = [0u8; AACH_TYPE1_BITS];
    bits[1] = 1;
    for i in 0..6 {
        bits[2 + i] = (dl_usage >> (5 - i)) & 1;
    }
    bits
}

// ---------------------------------------------------------------------------
// Golden vectors: every entry
// ---------------------------------------------------------------------------

#[test]
fn every_decode_access_assign_vector_matches_bit_for_bit() {
    let vectors = M3Vectors::load();
    let cases = vectors.decode_access_assign();
    assert_eq!(
        cases.len(),
        8,
        "unexpected decode_access_assign vector count"
    );
    for (i, v) in cases.iter().enumerate() {
        assert_eq!(
            decode_access_assign(&v.bits),
            // The original has no answer for header 00, which stands for common control.
            Some(v.dl_usage.map_or(Usage::CommonControl, Usage::from_marker)),
            "decode_access_assign vector {i}"
        );
    }
}

// ---------------------------------------------------------------------------
// `detect_training_sequence` on independently encoded bursts
// ---------------------------------------------------------------------------

#[test]
fn detects_every_kind_of_encoded_burst() {
    let mut rng = Rng::new(0xC0FF_EE10);
    let seed = tetra::lower_mac::scramble::scramb_get_init(MCC, MNC, COLOUR);

    let sb1 = sb1_type1_with_identity(COLOUR, MCC, MNC, &fixed::<SB1_TYPE1_BITS>(&mut rng));
    let sb2: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
    let sync = encode_sync_burst(&sb1, &aach(2), &sb2, MCC, MNC, COLOUR).expect("encode sync");
    assert_eq!(detect_training_sequence(&sync, 0), (TrainSeq::Sync, 1.0));

    let schf: [u8; SCH_F_TYPE1_BITS] = fixed(&mut rng);
    let norm1 = encode_normal_burst(
        NormalBurstPayload::Full { schf_type1: &schf },
        &aach(5),
        seed,
    )
    .expect("encode norm1");
    assert_eq!(detect_training_sequence(&norm1, 0), (TrainSeq::Norm1, 1.0));

    let a: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
    let b: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
    let norm2 = encode_normal_burst(
        NormalBurstPayload::Split {
            blk1_type1: &a,
            blk2_type1: &b,
        },
        &aach(1),
        seed,
    )
    .expect("encode norm2");
    assert_eq!(detect_training_sequence(&norm2, 0), (TrainSeq::Norm2, 1.0));
}

// ---------------------------------------------------------------------------
// decode_burst round trips
// ---------------------------------------------------------------------------

#[test]
fn sync_burst_round_trips() {
    {
        let mut rng = Rng::new(0xA5A5_0001);
        let mut decoder = LowerMacDecoder::new();

        let sb1 = sb1_type1_with_identity(COLOUR, MCC, MNC, &fixed::<SB1_TYPE1_BITS>(&mut rng));
        let sb2: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
        let usage = 2u8;
        let burst = encode_sync_burst(&sb1, &aach(usage), &sb2, MCC, MNC, COLOUR).expect("encode");
        let blocks = decoder.decode_burst(&Bits::Hard(burst.to_vec()), TrainSeq::Sync);

        assert_eq!(blocks.len(), 3);
        for block in &blocks {
            assert!(block.crc_ok, "{:?} failed crc_ok", block.block_type);
        }
        assert_eq!(blocks[0].block_type, BlockType::Sb1);
        assert_eq!(blocks[0].type1_bits.as_deref(), Some(&sb1[..]));
        assert_eq!(
            blocks[0].extra,
            Some(BlockExtra::NetworkIdentity {
                colour_code: COLOUR,
                mcc: MCC,
                mnc: MNC
            })
        );
        assert_eq!(blocks[1].block_type, BlockType::Bbk);
        assert_eq!(blocks[1].type1_bits.as_deref(), Some(&aach(usage)[..]));
        assert_eq!(blocks[2].block_type, BlockType::Sb2);
        assert_eq!(blocks[2].type1_bits.as_deref(), Some(&sb2[..]));

        assert_eq!(decoder.mcc(), Some(MCC));
        assert_eq!(decoder.mnc(), Some(MNC));
        assert_eq!(decoder.colour_code(), Some(COLOUR));
    }
}

#[test]
fn norm1_burst_round_trips_with_every_kind_of_usage() {
    let seed = tetra::lower_mac::scramble::scramb_get_init(MCC, MNC, COLOUR);
    {
        for &usage in &[0u8, 3, 4, 10, 63] {
            let mut rng = Rng::new(0xB00B_0000 ^ u32::from(usage));
            let mut decoder = LowerMacDecoder::new();
            decoder.set_network_identity(MCC, MNC, COLOUR);

            let schf: [u8; SCH_F_TYPE1_BITS] = fixed(&mut rng);
            let burst = encode_normal_burst(
                NormalBurstPayload::Full { schf_type1: &schf },
                &aach(usage),
                seed,
            )
            .expect("encode");
            let blocks = decoder.decode_burst(&Bits::Hard(burst.to_vec()), TrainSeq::Norm1);

            assert_eq!(blocks.len(), 2, "usage={usage}");
            let bbk = &blocks[0];
            let schf_block = &blocks[1];
            assert!(bbk.crc_ok, "usage={usage}");
            assert!(schf_block.crc_ok, "usage={usage}");
            assert_eq!(
                schf_block.type1_bits.as_deref(),
                Some(&schf[..]),
                "usage={usage}"
            );

            assert_eq!(
                decode_access_assign(bbk.type1_bits.as_deref().expect("decoded")),
                Some(Usage::from_marker(usage))
            );
        }
    }
}

#[test]
fn norm2_burst_round_trips_to_two_numbered_half_slot_blocks() {
    let seed = tetra::lower_mac::scramble::scramb_get_init(MCC, MNC, COLOUR);
    let mut rng = Rng::new(0xDEAD_10CC);
    let mut decoder = LowerMacDecoder::new();
    decoder.set_network_identity(MCC, MNC, COLOUR);

    let a: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
    let b: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
    let burst = encode_normal_burst(
        NormalBurstPayload::Split {
            blk1_type1: &a,
            blk2_type1: &b,
        },
        &aach(1),
        seed,
    )
    .expect("encode");
    let blocks = decoder.decode_burst(&Bits::Hard(burst.to_vec()), TrainSeq::Norm2);

    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[1].blk_num, 1);
    assert_eq!(blocks[1].type1_bits.as_deref(), Some(&a[..]));
    assert_eq!(blocks[2].blk_num, 2);
    assert_eq!(blocks[2].type1_bits.as_deref(), Some(&b[..]));
    for block in &blocks[1..] {
        assert!(block.crc_ok);
    }
}

// ---------------------------------------------------------------------------
// Damaged AACH
// ---------------------------------------------------------------------------

#[test]
fn reed_muller_corrects_up_to_three_aach_bit_errors() {
    let seed = tetra::lower_mac::scramble::scramb_get_init(MCC, MNC, COLOUR);
    for &errors in &[1usize, 2, 3] {
        let mut rng = Rng::new(0xEEEE_0000 + errors as u32);
        let schf: [u8; SCH_F_TYPE1_BITS] = fixed(&mut rng);
        let mut burst = encode_normal_burst(
            NormalBurstPayload::Full { schf_type1: &schf },
            &aach(9),
            seed,
        )
        .expect("encode");

        let ndb_bbk1_offset = tetra::lower_mac::NDB_BBK1_OFFSET;
        for i in 0..errors {
            burst[ndb_bbk1_offset + i] ^= 1;
        }

        let mut decoder = LowerMacDecoder::new();
        decoder.set_network_identity(MCC, MNC, COLOUR);
        let blocks = decoder.decode_burst(&Bits::Hard(burst.to_vec()), TrainSeq::Norm1);
        let bbk = &blocks[0];
        assert!(bbk.crc_ok, "{errors} errors should still be within t=3");
        assert_eq!(
            bbk.type1_bits.as_deref(),
            Some(&aach(9)[..]),
            "{errors} errors"
        );
        assert_eq!(bbk.corrected_errors, Some(errors as u8), "{errors} errors");
    }
}

// ---------------------------------------------------------------------------
// RCPC-coded blocks tolerate a few bit flips
// ---------------------------------------------------------------------------

#[test]
fn rcpc_coded_blocks_survive_a_few_bit_flips() {
    let mut rng = Rng::new(0xFEED_0BAD);
    let mut decoder = LowerMacDecoder::new();
    decoder.set_network_identity(MCC, MNC, COLOUR);
    let seed = tetra::lower_mac::scramble::scramb_get_init(MCC, MNC, COLOUR);

    let schf: [u8; SCH_F_TYPE1_BITS] = fixed(&mut rng);
    let mut burst = encode_normal_burst(
        NormalBurstPayload::Full { schf_type1: &schf },
        &aach(1),
        seed,
    )
    .expect("encode");

    // A few isolated flips inside the SCH/F's on-air bits (well away from the
    // AACH/training-sequence fields), which the RCPC code should absorb.
    let ndb_blk1_offset = tetra::lower_mac::NDB_BLK1_OFFSET;
    for &offset in &[3usize, 60, 140] {
        burst[ndb_blk1_offset + offset] ^= 1;
    }

    let blocks = decoder.decode_burst(&Bits::Hard(burst.to_vec()), TrainSeq::Norm1);
    let schf_block = &blocks[1];
    assert!(
        schf_block.crc_ok,
        "a few isolated flips should still be corrected"
    );
    assert_eq!(schf_block.type1_bits.as_deref(), Some(&schf[..]));
}

// ---------------------------------------------------------------------------
// Truncated / empty input never panics
// ---------------------------------------------------------------------------

#[test]
fn truncated_and_empty_bursts_never_panic() {
    let mut decoder = LowerMacDecoder::new();
    for len in [0usize, 1, 100, 509, 510] {
        let bits = Bits::Hard(vec![0u8; len]);
        for train in [
            TrainSeq::Sync,
            TrainSeq::Norm1,
            TrainSeq::Norm2,
            TrainSeq::Unknown,
        ] {
            let _ = decoder.decode_burst(&bits, train);
        }
    }
    // A burst exactly `BITS_PER_SLOT` long but pure noise (no real training
    // sequence content) must not panic on any path either.
    let mut rng = Rng::new(1);
    let noise = Bits::Hard(rng.bits(tetra::phy::burst::BITS_PER_SLOT));
    for train in [TrainSeq::Sync, TrainSeq::Norm1, TrainSeq::Norm2] {
        let _ = decoder.decode_burst(&noise, train);
    }
    assert_eq!(decode_access_assign(&[]), None);
}

// ---------------------------------------------------------------------------
// Property test: encode -> decode identity over random type-1 payloads
// ---------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn encode_decode_identity_for_random_norm1_payloads(
        seed in any::<u64>(),
        dl_usage in 0u8..64,
    ) {
        let mut state = seed | 1;
        let mut next_bit = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state & 1) as u8
        };
        let schf_type1: [u8; SCH_F_TYPE1_BITS] =
            std::array::from_fn(|_| next_bit());

        let network_seed = tetra::lower_mac::scramble::scramb_get_init(MCC, MNC, COLOUR);
        let burst = encode_normal_burst(
            NormalBurstPayload::Full { schf_type1: &schf_type1 },
            &aach(dl_usage),
            network_seed,
        )
        .expect("encode");

        let mut decoder = LowerMacDecoder::new();
        decoder.set_network_identity(MCC, MNC, COLOUR);
        let blocks = decoder.decode_burst(&Bits::Hard(burst.to_vec()), TrainSeq::Norm1);

        prop_assert_eq!(blocks.len(), 2);
        prop_assert!(blocks[0].crc_ok);
        prop_assert!(blocks[1].crc_ok);
        prop_assert_eq!(blocks[1].type1_bits.as_deref(), Some(&schf_type1[..]));
    }
}
