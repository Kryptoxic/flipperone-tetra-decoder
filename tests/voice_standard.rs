//! The speech channel against EN 300 395-2, with the encoder of `tests/support/tx/speech.rs`, which was written from the
//! clauses.
#![cfg(feature = "voice")]

mod support;

use support::rng;
use support::tones::Tones;
use support::tx::speech::{
    CLASSES, EIGHT_17, EIGHT_18, FRAME, ORDER, TWO_THIRDS, decode_full_slot, full_slot, half_slot,
    sent_bits,
};
use support::tx::{random_bits, uniform};
use tetra::voice::channel::{ChannelDecoder, Frame as Bits};
use tetra::voice::slots::{Frame, MOST_CONCEALED, Slot, SlotDecoder};

fn soft(bits: &[u8]) -> Vec<i16> {
    bits.iter()
        .map(|b| if *b == 0 { 90 } else { -90 })
        .collect()
}

fn decode_full(soft: &[i16]) -> [Bits; 2] {
    let soft = soft.try_into().expect("a whole slot");
    ChannelDecoder::default().full(soft).unwrap()
}

fn decode_half(half: &[i16]) -> Bits {
    let half = half.try_into().expect("half a slot");
    ChannelDecoder::default().half(half).unwrap()
}

fn new_call() -> SlotDecoder {
    SlotDecoder::new(Box::new(Tones::default()))
}

/// Table 4: the bits of class 2 and class 1 as the table lists them, from 1. The rest is class 0.
fn class_of(bit: usize) -> usize {
    const TWO: [(usize, usize); 8] = [
        (1, 4),
        (9, 12),
        (18, 21),
        (27, 32),
        (51, 53),
        (78, 80),
        (105, 107),
        (132, 134),
    ];
    const ONE: [(usize, usize); 21] = [
        (5, 8),
        (13, 17),
        (22, 26),
        (33, 34),
        (57, 60),
        (84, 87),
        (111, 114),
        (44, 46),
        (71, 73),
        (98, 100),
        (125, 127),
        (49, 49),
        (76, 76),
        (103, 103),
        (130, 130),
        (50, 50),
        (77, 77),
        (104, 104),
        (131, 131),
        (54, 55),
        (81, 82),
    ];
    let within = |ranges: &[(usize, usize)]| ranges.iter().any(|(a, b)| (*a..=*b).contains(&bit));
    if within(&TWO) {
        2
    } else if within(&ONE) || (108..=109).contains(&bit) || (135..=136).contains(&bit) {
        1
    } else {
        0
    }
}

#[test]
fn the_order_is_a_permutation_sorted_by_class() {
    let mut sorted = ORDER;
    sorted.sort_unstable();
    assert!(sorted.iter().copied().eq(1..=FRAME));
    let classes: Vec<_> = ORDER.iter().map(|bit| class_of(*bit)).collect();
    assert!(classes.is_sorted(), "{classes:?}");
    let count = |class| classes.iter().filter(|c| **c == class).count();
    assert_eq!([count(0), count(1), count(2)], CLASSES);
    assert_eq!(CLASSES, [51, 56, 30]);
}

#[test]
fn the_puncturings_give_the_sizes_of_the_clauses() {
    assert_eq!(sent_bits(112, TWO_THIRDS).len(), 168);
    assert_eq!(sent_bits(72, EIGHT_18).len(), 162);
    assert_eq!(sent_bits(56, TWO_THIRDS).len(), 84);
    assert_eq!(sent_bits(38, EIGHT_17).len(), 81);
    assert_eq!(102 + 168 + 162, 432);
    assert_eq!(51 + 84 + 81, 216);
}

#[test]
fn every_bit_of_a_frame_arrives_in_its_place() {
    // One bit at a time: this shows the permutations of the decoder, which are private, to be the
    // tables'.
    for bit in 0..2 * FRAME {
        let mut frames = [vec![0; FRAME], vec![0; FRAME]];
        frames[bit / FRAME][bit % FRAME] = 1;
        let decoded = decode_full(&soft(&full_slot(&frames)));
        for (sent, got) in frames.iter().zip(&decoded) {
            assert!(got.is_good, "parity of bit {bit}");
            assert_eq!(got.bits.as_slice(), sent, "bit {bit}");
        }
    }
    for bit in 0..FRAME {
        let mut frame = vec![0; FRAME];
        frame[bit] = 1;
        let decoded = decode_half(&soft(&half_slot(&frame)));
        assert!(decoded.is_good, "parity of bit {bit}");
        assert_eq!(decoded.bits.as_slice(), frame, "bit {bit}");
    }
}

#[test]
fn any_frame_arrives() {
    let mut random = rng(61);
    for _ in 0..300 {
        let frames = [
            random_bits(&mut random, FRAME),
            random_bits(&mut random, FRAME),
        ];
        let coded = full_slot(&frames);
        let decoded = decode_full(&soft(&coded));
        for (sent, got) in frames.iter().zip(&decoded) {
            assert!(got.is_good);
            assert_eq!(got.bits.as_slice(), sent);
        }
        let decoded = decode_half(&soft(&half_slot(&frames[1])));
        assert!(decoded.is_good);
        assert_eq!(decoded.bits.as_slice(), frames[1]);
    }
}

#[test]
fn classes_1_and_2_are_one_trellis() {
    // Clause 5.5.2: the rate changes without a break, and the first bits of class 2 depend on the
    // last ones of class 1.
    let mut random = rng(62);
    let (mut whole, mut restarted) = (0, 0);
    for _ in 0..100 {
        let frames = [
            random_bits(&mut random, FRAME),
            random_bits(&mut random, FRAME),
        ];
        let coded = full_slot(&frames);
        let expected: Vec<u8> = ORDER[51..]
            .iter()
            .flat_map(|bit| [frames[0][bit - 1], frames[1][bit - 1]])
            .collect();
        let values: Vec<f32> = coded.iter().map(|b| 1.0 - 2.0 * f32::from(*b)).collect();
        let wrong = |restarts| decode_full_slot(&values, restarts)[..172] != expected;
        whole += u32::from(wrong(false));
        restarted += u32::from(wrong(true));
        // Ours reads the same slots without fault.
        assert!(decode_full(&soft(&coded)).iter().all(|frame| frame.is_good));
    }
    println!("a decoder that starts anew at class 2 fails {restarted} of 100 clean slots");
    assert_eq!(whole, 0);
    // The code repairs most of the damage by itself, as long as there is no noise.
    assert!(restarted >= 5, "{restarted}");
}

#[test]
fn soft_values_reach_the_channel_decoder() {
    // Wrong bits that are known to be doubtful do no harm, the same ones held for certain do.
    let mut random = rng(63);
    let (mut good, mut good_by_sign) = (0, 0);
    for _ in 0..50 {
        let frames = [
            random_bits(&mut random, FRAME),
            random_bits(&mut random, FRAME),
        ];
        let mut values = soft(&full_slot(&frames));
        for value in &mut values {
            if uniform(&mut random) < 0.12 {
                *value = -value.signum() * 5;
            }
        }
        let is_good = |values: &[i16]| u32::from(decode_full(values)[0].is_good);
        good += is_good(&values);
        let signs: Vec<i16> = values.iter().map(|value| value.signum() * 90).collect();
        good_by_sign += is_good(&signs);
    }
    assert!(good >= 49, "{good}");
    assert!(good_by_sign < good / 2, "{good_by_sign}");
}

fn loud(random: &mut rand_chacha::ChaCha8Rng) -> [Vec<u8>; 2] {
    [random_bits(random, FRAME), random_bits(random, FRAME)]
}

#[test]
fn a_slot_with_right_parity_gives_two_good_frames() {
    let mut random = rng(64);
    let mut decoder = new_call();
    let slot = soft(&full_slot(&loud(&mut random)));
    let sound = decoder.decode(Slot::Full(&slot)).unwrap();
    assert_eq!(sound.frames, [Frame::Good; 2]);
}

#[test]
fn a_slot_with_wrong_parity_gives_two_bad_frames_that_are_concealed() {
    let mut random = rng(65);
    let mut decoder = new_call();
    for _ in 0..5 {
        let slot = soft(&full_slot(&loud(&mut random)));
        decoder.decode(Slot::Full(&slot)).unwrap();
    }
    let noise = soft(&random_bits(&mut random, 432));
    let sound = decoder.decode(Slot::Full(&noise)).unwrap();
    assert_eq!(sound.frames, [Frame::Bad; 2]);
    assert!(sound.pcm.iter().any(|s| *s != 0), "it goes on from before");
}

#[test]
fn beside_a_stolen_half_the_second_frame_is_decoded() {
    let mut random = rng(66);
    let mut decoder = new_call();
    let frames = loud(&mut random);
    let half = soft(&half_slot(&frames[1]));
    let sound = decoder.decode(Slot::Half(&half)).unwrap();
    assert_eq!(sound.frames, [Frame::Lost, Frame::Good]);
    // The next full slot is not taken for half a one.
    let slot = soft(&full_slot(&frames));
    let sound = decoder.decode(Slot::Full(&slot)).unwrap();
    assert_eq!(sound.frames, [Frame::Good; 2]);
    let noise = soft(&random_bits(&mut random, 216));
    let sound = decoder.decode(Slot::Half(&noise)).unwrap();
    assert_eq!(sound.frames, [Frame::Lost, Frame::Bad]);
}

#[test]
fn missing_slots_are_concealed_five_times_and_then_silent() {
    let mut random = rng(67);
    let slots: Vec<_> = (0..20)
        .map(|_| soft(&full_slot(&loud(&mut random))))
        .collect();
    let run = |gap: usize| {
        let mut decoder = new_call();
        for slot in &slots {
            decoder.decode(Slot::Full(slot)).unwrap();
        }
        let concealed: Vec<_> = (0..gap)
            .map(|_| decoder.decode(Slot::Missing).unwrap())
            .collect();
        (concealed, decoder.decode(Slot::Full(&slots[0])).unwrap())
    };
    let (concealed, after) = run(8);
    assert!(
        concealed
            .iter()
            .all(|sound| sound.frames == [Frame::Lost; 2])
    );
    assert!(concealed[0].pcm.iter().any(|s| *s != 0));
    for sound in &concealed[MOST_CONCEALED as usize..] {
        assert!(sound.pcm.iter().all(|s| *s == 0));
    }
    assert_eq!(after.frames, [Frame::Good; 2]);
    // The decoder went on: what follows a gap depends on how long it was.
    assert_ne!(after.pcm, run(0).1.pcm);
    assert_ne!(after.pcm, run(7).1.pcm);
    // A slot of which no bit is known is a missing one, and so is one of the wrong length.
    let mut decoder = new_call();
    for slot in [
        Slot::Full(&[0; 432]),
        Slot::Half(&[0; 216]),
        Slot::Full(&[1; 7]),
    ] {
        assert_eq!(decoder.decode(slot).unwrap().frames, [Frame::Lost; 2]);
    }
}
