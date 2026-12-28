//! How much speech survives noise and fading, with and without the confidence of each bit.
#![cfg(feature = "voice")]

mod support;

use std::thread;

use support::receive::{first_slot, receive};
use support::rng;
use support::tones::Tones;
use support::tx::burst::{NormalSequence, normal_burst};
use support::tx::coding::{Cell, scramble};
use support::tx::speech::{FRAME, full_slot};
use support::tx::{Carrier, Downlink, Fading, Modulator, Scene, SlotContent, random_bits};
use tetra::voice::slots::{Frame, Slot, SlotDecoder};

const CELL: Cell = Cell {
    mcc: 901,
    mnc: 9999,
    colour: 12,
};

/// The shares of slots with speech that fail their check, in percent: with the signs of the bits alone, with
/// one confidence for both bits of a symbol, and with one for each bit.
fn failures(ebn0: f64, fading: Option<Fading>, slots: usize, seed: u64) -> [f64; 3] {
    let mut random = rng(seed);
    let code = CELL.extended_colour_code();
    let mut sent = Downlink {
        bits: Vec::new(),
        slots: Vec::new(),
        blocks: Vec::new(),
    };
    for _ in 0..slots {
        let frames = [
            random_bits(&mut random, FRAME),
            random_bits(&mut random, FRAME),
        ];
        let coded = scramble(&full_slot(&frames), &code);
        let access = CELL.access_assign(3, 10, 10);
        sent.bits.extend(normal_burst(
            &coded[..216],
            &access,
            NormalSequence::One,
            &coded[216..],
        ));
        sent.slots.push(SlotContent::Normal(NormalSequence::One));
    }
    let mut carrier = Carrier::new(Modulator::new(&sent.bits)).start(20.2);
    if let Some(fading) = fading {
        carrier = carrier.fading(fading);
    }
    let scene = Scene::new(72_000.0).carrier(carrier).noise(ebn0).seed(seed);
    let seconds = (slots - 1) as f64 * 255.0 / 18_000.0;
    let got = receive(scene.stream(), 72_000, 0.0, seconds);
    let first = first_slot(&sent, &got.bursts);
    assert!(first < 200, "locked after {first} slots");

    // Which way each bit was turned by the scrambling.
    let turned = scramble(&[0; 432], &code);
    let shares = [0, 1, 2].map(|kind| {
        let mut decoder = SlotDecoder::new(Box::new(Tones::default()));
        let mut failed = 0;
        for burst in &got.bursts {
            let mut soft: Vec<i16> = [&burst.soft[14..230], &burst.soft[282..498]].concat();
            for (value, turned) in soft.iter_mut().zip(&turned) {
                if *turned == 1 {
                    *value = -*value;
                }
            }
            match kind {
                0 => soft
                    .iter_mut()
                    .for_each(|v| *v = if *v < 0 { -127 } else { 127 }),
                1 => {
                    for pair in soft.chunks_mut(2) {
                        let size = i16::midpoint(pair[0].abs(), pair[1].abs());
                        pair.iter_mut()
                            .for_each(|v| *v = if *v < 0 { -size } else { size });
                    }
                }
                _ => {}
            }
            let sound = decoder.decode(Slot::Full(&soft)).unwrap();
            failed += usize::from(sound.frames != [Frame::Good; 2]);
        }
        100.0 * failed as f64 / got.bursts.len() as f64
    });
    println!(
        "{ebn0:>4} dB{}: bad slots {:6.2} % by sign, {:6.2} % by symbol, {:6.2} % by bit",
        if fading.is_some() { ", TU50" } else { "" },
        shares[0],
        shares[1],
        shares[2],
    );
    shares
}

#[test]
fn confidence_saves_speech() {
    let [signs, _, bits] = failures(3.0, None, 400, 1);
    assert!(bits < signs / 3.0, "{bits} {signs}");
}

#[test]
#[ignore = "long: run by tools/check/run.sh --full"]
fn bad_frames_over_signal_to_noise_ratio() {
    thread::scope(|scope| {
        for ebn0 in [1.0, 2.0, 3.0, 4.0, 5.0, 6.0] {
            scope.spawn(move || failures(ebn0, None, 4_000, 2));
        }
    });
    thread::scope(|scope| {
        for ebn0 in [6.0, 8.0, 10.0, 12.0, 14.0, 16.0] {
            scope.spawn(move || failures(ebn0, Some(Fading::TU50), 8_000, 3));
        }
    });
}
