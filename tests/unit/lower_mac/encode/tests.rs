// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/lower_mac/encode/tests.rs.
use super::*;
use crate::lower_mac::channels::{
    LowerMacDecoder, SB1_COLOUR_OFFSET, SB1_MCC_OFFSET, SB1_MNC_OFFSET, detect_training_sequence,
};
use crate::lower_mac::{Bits, bits_to_uint};

const MCC: u16 = 234;
const MNC: u16 = 30;
const COLOUR: u8 = 7;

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
    let mut out = [0u8; N];
    out.copy_from_slice(&pattern(N, seed));
    out
}

#[test]
fn encoded_blocks_have_the_on_air_length_of_their_type() {
    for bt in BlockType::ALL {
        let params = bt.params();
        let type1 = pattern(params.type1_bits, 0x1000 + params.type1_bits as u32);
        let type5 = encode_block(bt, &type1, SCRAMB_INIT).expect("encode");
        assert_eq!(type5.len(), params.type345_bits, "{bt:?}");
        assert!(type5.iter().all(|&b| b <= 1), "{bt:?}: not canonical bits");
    }
}

#[test]
fn encode_then_decode_is_the_identity_for_every_block_type() {
    let decoder = LowerMacDecoder::new();
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    for bt in BlockType::ALL {
        let params = bt.params();
        let type1 = pattern(params.type1_bits, 0x2000 + params.type1_bits as u32);
        let type5 = encode_block(bt, &type1, seed).expect("encode");
        let block = decoder.decode_block(bt, &Bits::Hard(type5), Some(seed));
        assert!(block.crc_ok, "{bt:?}");
        assert_eq!(block.type1_bits.as_deref(), Some(&type1[..]), "{bt:?}");
        assert_eq!(block.scrambling_code, seed, "{bt:?}");
    }
}

#[test]
fn encode_block_rejects_a_wrong_length_payload() {
    for bt in BlockType::ALL {
        let n = bt.params().type1_bits;
        assert!(
            encode_block(bt, &vec![0; n - 1], SCRAMB_INIT).is_err(),
            "{bt:?} short"
        );
        assert!(
            encode_block(bt, &vec![0; n + 1], SCRAMB_INIT).is_err(),
            "{bt:?} long"
        );
    }
}

#[test]
fn the_scrambling_seed_actually_matters() {
    let type1 = pattern(SB1_TYPE1_BITS, 0x3001);
    let a = encode_block(BlockType::Sb1, &type1, SCRAMB_INIT).expect("a");
    let b = encode_block(BlockType::Sb1, &type1, SCRAMB_INIT + 4).expect("b");
    assert_ne!(a, b);
    // Decoding with the wrong seed must fail the CRC rather than "work".
    let decoder = LowerMacDecoder::new();
    let wrong = decoder.decode_block(BlockType::Sb1, &Bits::Hard(a), Some(SCRAMB_INIT + 4));
    assert!(!wrong.crc_ok);
}

#[test]
fn sb1_identity_helper_round_trips_through_bits_to_uint() {
    let template: [u8; SB1_TYPE1_BITS] = fixed(0x4001);
    let sb1 = sb1_type1_with_identity(COLOUR, MCC, MNC, &template);
    assert_eq!(
        bits_to_uint(&sb1, SB1_COLOUR_OFFSET, SB1_COLOUR_BITS),
        u32::from(COLOUR)
    );
    assert_eq!(
        bits_to_uint(&sb1, SB1_MCC_OFFSET, SB1_MCC_BITS),
        u32::from(MCC)
    );
    assert_eq!(
        bits_to_uint(&sb1, SB1_MNC_OFFSET, SB1_MNC_BITS),
        u32::from(MNC)
    );
    // Bits outside the three fields are untouched.
    for i in (0..SB1_COLOUR_OFFSET)
        .chain(SB1_COLOUR_OFFSET + SB1_COLOUR_BITS..SB1_MCC_OFFSET)
        .chain(SB1_MNC_OFFSET + SB1_MNC_BITS..SB1_TYPE1_BITS)
    {
        assert_eq!(sb1[i], template[i] & 1, "bit {i}");
    }
}

#[test]
fn sb1_identity_helper_truncates_over_wide_fields() {
    let template = [0u8; SB1_TYPE1_BITS];
    // 64 does not fit in 6 bits, 1024 not in 10, 16384 not in 14.
    let sb1 = sb1_type1_with_identity(64, 1024, 16384, &template);
    assert_eq!(bits_to_uint(&sb1, SB1_COLOUR_OFFSET, SB1_COLOUR_BITS), 0);
    assert_eq!(bits_to_uint(&sb1, SB1_MCC_OFFSET, SB1_MCC_BITS), 0);
    assert_eq!(bits_to_uint(&sb1, SB1_MNC_OFFSET, SB1_MNC_BITS), 0);
}

#[test]
fn a_sync_burst_carries_the_fields_the_standard_puts_there() {
    let sb1 = sb1_type1_with_identity(COLOUR, MCC, MNC, &fixed(0x5001));
    let bbk = [1u8, 0, 1, 1, 0, 1, 0, 0, 1, 1, 0, 0, 1, 0];
    let sb2: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x5002);
    let burst = encode_sync_burst(&sb1, &bbk, &sb2, MCC, MNC, COLOUR).expect("encode");

    assert_eq!(burst.len(), BITS_PER_SLOT);
    // Table 9.9 fields, in order.
    assert_eq!(&burst[..12], &NORMAL_TRAINING_SEQUENCE_3[Q_SPLIT..]);
    assert_eq!(&burst[12..14], &[0, 0], "phase adjustment stays zero");
    assert_eq!(&burst[14..94], &FREQUENCY_CORRECTION_FIELD[..]);
    assert_eq!(
        &burst[SYNC_TRAINING_OFFSET..SYNC_TRAINING_OFFSET + 38],
        &SYNCHRONIZATION_TRAINING_SEQUENCE[..]
    );
    assert_eq!(
        &burst[Q_TAIL_OFFSET..],
        &NORMAL_TRAINING_SEQUENCE_3[..Q_SPLIT]
    );
    // And the burst classifies as what it is.
    assert_eq!(detect_training_sequence(&burst, 0).0, TrainSeq::Sync);
}

#[test]
fn a_normal_burst_splits_the_aach_around_its_training_sequence() {
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let bbk = [0u8, 1, 0, 0, 1, 1, 0, 1, 0, 1, 1, 0, 0, 1];
    let coded = encode_block(BlockType::Bbk, &bbk, seed).expect("aach");
    let schf: [u8; SCH_F_TYPE1_BITS] = fixed(0x6001);
    let burst = encode_normal_burst(NormalBurstPayload::Full { schf_type1: &schf }, &bbk, seed)
        .expect("encode");

    assert_eq!(
        &burst[NDB_BBK1_OFFSET..NDB_BBK1_OFFSET + NDB_BBK1_BITS],
        &coded[..NDB_BBK1_BITS]
    );
    assert_eq!(
        &burst[NDB_BBK2_OFFSET..NDB_BBK2_OFFSET + NDB_BBK2_BITS],
        &coded[NDB_BBK1_BITS..]
    );
    assert_eq!(
        &burst[NORMAL_TRAINING_OFFSET..NORMAL_TRAINING_OFFSET + 22],
        &NORMAL_TRAINING_SEQUENCE_1[..]
    );
}

#[test]
fn the_payload_variant_selects_the_training_sequence() {
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let bbk = [0u8; AACH_TYPE1_BITS];
    let schf: [u8; SCH_F_TYPE1_BITS] = fixed(0x7001);
    let half: [u8; HALF_SLOT_TYPE1_BITS] = fixed(0x7002);

    let full = NormalBurstPayload::Full { schf_type1: &schf };
    let split = NormalBurstPayload::Split {
        blk1_type1: &half,
        blk2_type1: &half,
    };
    assert_eq!(full.train_seq(), TrainSeq::Norm1);
    assert_eq!(split.train_seq(), TrainSeq::Norm2);

    for payload in [full, split] {
        let burst = encode_normal_burst(payload, &bbk, seed).expect("encode");
        assert_eq!(detect_training_sequence(&burst, 0).0, payload.train_seq());
    }
}

#[test]
fn a_full_slot_sch_f_block_spans_both_half_slot_fields() {
    let seed = scramble::scramb_get_init(MCC, MNC, COLOUR);
    let schf: [u8; SCH_F_TYPE1_BITS] = fixed(0x8001);
    let coded = encode_block(BlockType::SchF, &schf, seed).expect("sch/f");
    assert_eq!(coded.len(), NDB_BLK_BITS * 2);
    let burst = encode_normal_burst(
        NormalBurstPayload::Full { schf_type1: &schf },
        &[0; AACH_TYPE1_BITS],
        seed,
    )
    .expect("encode");
    assert_eq!(
        &burst[NDB_BLK1_OFFSET..NDB_BLK1_OFFSET + NDB_BLK_BITS],
        &coded[..NDB_BLK_BITS]
    );
    assert_eq!(
        &burst[NDB_BLK2_OFFSET..NDB_BLK2_OFFSET + NDB_BLK_BITS],
        &coded[NDB_BLK_BITS..]
    );
}

#[test]
fn the_encoder_writes_the_crc_the_decoder_checks() {
    // Independently of the whole chain: type-2 = type-1 ‖ CRC ‖ 4 zeros.
    let type1 = pattern(HALF_SLOT_TYPE1_BITS, 0x9001);
    let mut type2 = type1.clone();
    crc::append_crc_into(&type1, &mut type2);
    type2.resize(BlockType::Ndb.params().type2_bits, 0);
    assert_eq!(type2.len(), HALF_SLOT_TYPE1_BITS + 16 + TAIL_BITS);
    assert!(crc::check(&type2, HALF_SLOT_TYPE1_BITS));
}

#[test]
fn the_tail_bits_return_the_convolutional_encoder_to_state_zero() {
    // EN 300 392-2 §8.2.3.1: four zero tail bits flush the 4-stage
    // register, which is what lets the Viterbi terminate cleanly. Encoding
    // two different payloads with the same tail must agree on the last
    // 4 × 4 mother-code bits.
    let mut a = pattern(140, 0xA001);
    let mut b = pattern(140, 0xB001);
    a.extend_from_slice(&[0; TAIL_BITS]);
    b.extend_from_slice(&[0; TAIL_BITS]);
    let ea = conv::conv_encode_cch(&a);
    let eb = conv::conv_encode_cch(&b);
    assert_eq!(ea.len() % 4, 0);
    // The final state is 0 for both, so the *next* symbol would match.
    assert_eq!(
        conv::conv_encode_cch(&[a, vec![1]].concat()).last(),
        conv::conv_encode_cch(&[b, vec![1]].concat()).last()
    );
    assert_eq!(ea.len(), eb.len());
}
