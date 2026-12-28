//! Bit error rates against theory, and what the soft values are worth.
//!
//! The quick versions run always. The full curves take longer: `tools/check/run.sh --full`.

mod support;

use std::f64::consts::{FRAC_PI_4, PI};

use num_complex::Complex;
use support::receive::{bit_error_rate, first_slot, receive};
use support::rng;
use support::tx::coding::{ON_AIR, decode_half_slot, encode_half_slot};
use support::tx::theory::{dqpsk_bit_error_rate, ebn0_for};
use support::tx::{
    Carrier, Downlink, Fading, Modulator, NormalSequence, Scene, normal_burst, random_bits,
};
use tetra::dsp::channelise::{Channeliser, Piece};
use tetra::phy::demod::decide;

const RATE: u32 = 72_000;

fn seconds(slots: usize) -> f64 {
    (slots * 255) as f64 / 18_000.0
}

/// The error rate when the symbols are taken at the right moment and nothing has to be followed:
/// what the filter and the decision alone cost.
fn ideal(ebn0: f64, symbols: usize) -> f64 {
    let bits = random_bits(&mut rng(1), 2 * symbols);
    let mut stream = Scene::new(f64::from(RATE))
        .carrier(Carrier::new(Modulator::new(&bits)))
        .noise(ebn0)
        .stream();
    let mut channeliser = Channeliser::new(RATE).unwrap();
    channeliser.add(0).unwrap();
    let mut out = Vec::with_capacity(4 * symbols);
    let mut samples = [Complex::new(0.0, 0.0); 72];
    while out.len() < 4 * symbols {
        stream.fill(&mut samples);
        channeliser.push(&samples, &mut |_, piece| {
            if let Piece::Samples(block) = piece {
                out.extend_from_slice(block);
            }
            0
        });
    }
    // The filter delays by 36 samples. Symbol 0 is the reference for the first pair of bits.
    let at: Vec<Complex<f32>> = out[36..].iter().step_by(4).copied().collect();
    let mut wrong = 0;
    for (two, sent) in at.windows(2).zip(bits.chunks(2)) {
        let (first, second) = decide(two[0], two[1]).bits();
        wrong += usize::from(first != sent[0]) + usize::from(second != sent[1]);
    }
    wrong as f64 / (2 * (at.len() - 1)) as f64
}

fn check_ideal(ebn0: f64, symbols: usize) {
    let rate = ideal(ebn0, symbols);
    let loss = ebn0 - ebn0_for(rate);
    println!("{ebn0} dB, ideal timing: {rate:.2e}, {loss:.2} dB from theory");
    assert!(loss.abs() < 0.3, "{loss}");
}

#[test]
fn with_ideal_timing_it_is_as_good_as_theory() {
    for (ebn0, symbols) in [(6.0, 40_000), (8.0, 100_000), (10.0, 300_000)] {
        check_ideal(ebn0, symbols);
    }
}

/// Error rate with all loops running, over `slots` slots.
fn running(
    ebn0: f64,
    hz: f64,
    ppm: f64,
    fading: Option<Fading>,
    slots: usize,
    seed: u64,
) -> (f64, usize) {
    let sent = Downlink::new(slots, &mut rng(9));
    let mut carrier = Carrier::new(Modulator::new(&sent.bits))
        .start(40.4)
        .offset(hz);
    if let Some(fading) = fading {
        carrier = carrier.fading(fading);
    }
    let scene = Scene::new(f64::from(RATE))
        .carrier(carrier)
        .clock(ppm)
        .noise(ebn0)
        .seed(seed);
    let got = receive(scene.stream(), RATE, 0.0, seconds(slots - 1));
    let known = got.bursts.iter().filter(|b| b.training_sequence.is_some());
    (bit_error_rate(&sent, &got.bursts), known.count())
}

/// What the old receiver did, measured before it was removed. Eb/N0, offset in
/// hertz, clock error in ppm, bit error rate.
const OLD: [(f64, f64, f64, f64); 16] = [
    (4.0, 0.0, 0.0, 4.94e-2),
    (6.0, 0.0, 0.0, 1.75e-2),
    (8.0, 0.0, 0.0, 3.61e-3),
    (10.0, 0.0, 0.0, 3.51e-4),
    (8.0, -2_000.0, 0.0, 1.94e-1),
    (8.0, -1_000.0, 0.0, 3.37e-2),
    (8.0, -500.0, 0.0, 9.64e-3),
    (8.0, -250.0, 0.0, 5.18e-3),
    (8.0, 250.0, 0.0, 4.85e-3),
    (8.0, 500.0, 0.0, 9.45e-3),
    (8.0, 1_000.0, 0.0, 3.42e-2),
    (8.0, 2_000.0, 0.0, 1.95e-1),
    (8.0, 0.0, -100.0, 3.82e-3),
    (8.0, 0.0, -20.0, 3.71e-3),
    (8.0, 0.0, 20.0, 3.81e-3),
    (8.0, 0.0, 100.0, 3.73e-3),
];

fn compare(slots: usize) {
    std::thread::scope(|scope| {
        for part in OLD.chunks(4) {
            scope.spawn(move || {
                for (ebn0, hz, ppm, old) in part {
                    let (rate, known) = running(*ebn0, *hz, *ppm, None, slots, 1);
                    let loss = ebn0 - ebn0_for(rate);
                    println!(
                        "{ebn0} dB, {hz} Hz, {ppm} ppm: {rate:.2e} (old {old:.2e}), \
                         {loss:.2} dB from theory, {known} of {slots} slots recognised"
                    );
                    assert!(loss < 1.0, "{ebn0} dB, {hz} Hz, {ppm} ppm: {loss} dB");
                    // Neither number is exact: the spread of a count of errors.
                    let spread = 3.0 / (old * (slots * 510) as f64).sqrt();
                    assert!(rate < old * (1.0 + spread), "worse than the old receiver");
                }
            });
        }
    });
}

#[test]
fn with_all_loops_running_it_is_nowhere_worse_than_the_old_receiver() {
    compare(60);
}

#[test]
#[ignore = "long: run by tools/check/run.sh --full"]
fn full_curves() {
    for ebn0 in [4.0, 6.0, 8.0, 10.0] {
        check_ideal(ebn0, 2_000_000);
    }
    compare(1_000);
    // Means over twelve seeds. In a comparison on identical samples, made before the old receiver
    // was removed, the new one was better in every case; here the noise is another, which spreads
    // these means by a few per cent.
    for (name, fading, old) in [
        ("TU50", Fading::TU50, [7.40e-2, 1.49e-2, 4.84e-3]),
        ("HT200", Fading::HT200, [1.11e-1, 4.44e-2, 3.42e-2]),
    ] {
        for (ebn0, old) in [10.0, 15.0, 20.0].into_iter().zip(old) {
            let sum: f64 = std::thread::scope(|scope| {
                let one = |seed| running(ebn0, 0.0, 0.0, Some(fading), 400, seed).0;
                let parts: Vec<_> = (0..4_u64)
                    .map(|i| scope.spawn(move || (3 * i..3 * i + 3).map(one).sum::<f64>()))
                    .collect();
                parts.into_iter().map(|part| part.join().unwrap()).sum()
            });
            let rate = sum / 12.0;
            println!("{name} {ebn0} dB: {rate:.2e} (old {old:.2e})");
            assert!(rate < old * 1.1);
        }
    }
    // Neighbours on both sides, 25 kHz away. Clause 6.5.1.2 wants 45 dB under faded conditions
    // with much slack; here they are only 30 dB stronger, and the transmitters do not limit it.
    for level in [0.0, 15.0, 30.0] {
        let sent = Downlink::new(100, &mut rng(9));
        let other = Downlink::new(101, &mut rng(10));
        let beside = |hz| {
            Carrier::new(Modulator::new(&other.bits))
                .offset(hz)
                .level(level)
        };
        let scene = Scene::new(144_000.0)
            .carrier(Carrier::new(Modulator::new(&sent.bits)).start(40.4))
            .carrier(beside(25_000.0).start(0.3))
            .carrier(beside(-25_000.0).start(-100.7))
            .noise(8.0);
        let got = receive(scene.stream(), 144_000, 0.0, seconds(99));
        let rate = bit_error_rate(&sent, &got.bursts);
        println!(
            "neighbours {level} dB stronger: {rate:.2e}, {:.2} dB",
            8.0 - ebn0_for(rate)
        );
        assert!(rate < dqpsk_bit_error_rate(7.0));
    }
}

/// Share of coded half slots that come out wrong: with hard bits, with one value for both bits of a
/// symbol as the existing decoder has it, and with the values of
/// [`tetra::phy::burst::Burst::soft`].
fn block_errors(ebn0: f64, fading: Option<Fading>, slots: usize, seed: u64) -> [f64; 3] {
    let mut random = rng(seed);
    let blocks: Vec<Vec<u8>> = (0..2 * slots)
        .map(|_| random_bits(&mut random, 140))
        .collect();
    // Scrambled, as on air: the code alone gives long runs without a change.
    let mask = random_bits(&mut random, ON_AIR);
    let coded = |block: &[u8]| -> Vec<u8> {
        let sent = encode_half_slot(block);
        sent.iter().zip(&mask).map(|(a, b)| a ^ b).collect()
    };
    // The helpers that find the slots again need a downlink. Its slots are replaced.
    let mut sent = Downlink::new(slots, &mut random);
    let broadcast = random_bits(&mut random, 30);
    let mut bits = Vec::with_capacity(510 * slots);
    for two in blocks.chunks(2) {
        let (one, two) = (coded(&two[0]), coded(&two[1]));
        bits.extend(normal_burst(&one, &broadcast, NormalSequence::Two, &two));
    }
    assert_eq!(bits.len(), sent.bits.len());
    sent.bits = bits;
    let mut carrier = Carrier::new(Modulator::new(&sent.bits)).start(40.4);
    if let Some(fading) = fading {
        carrier = carrier.fading(fading);
    }
    let scene = Scene::new(f64::from(RATE))
        .carrier(carrier)
        .noise(ebn0)
        .seed(seed);
    let got = receive(scene.stream(), RATE, 0.0, seconds(slots - 1));
    let first = first_slot(&sent, &got.bursts);
    let mut wrong = [0_usize; 3];
    for (burst, slot) in got.bursts.iter().zip(first..slots) {
        // The angle between the turn and its ideal place is all that the old value looked at.
        let old: Vec<f32> = burst
            .soft
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|[im, re]| {
                let angle = f64::from(*im).atan2(f64::from(*re));
                let ideal = ((angle - FRAC_PI_4) / (PI / 2.0)).round() * (PI / 2.0) + FRAC_PI_4;
                let sure = (1.0 - (angle - ideal).abs() / FRAC_PI_4).max(0.0) as f32;
                [im, re].map(|v| f32::from(v.signum()) * (1.0 + 126.0 * sure))
            })
            .collect();
        let hard = |bit: &u8| 1.0 - 2.0 * f32::from(*bit);
        let kinds = [
            burst.bits.iter().map(hard).collect(),
            old,
            burst
                .soft
                .iter()
                .map(|v| f32::from(*v))
                .collect::<Vec<f32>>(),
        ];
        for (half, start) in [(0, 14), (1, 282)] {
            for (wrong, soft) in wrong.iter_mut().zip(&kinds) {
                let received: Vec<f32> = soft[start..start + ON_AIR]
                    .iter()
                    .zip(&mask)
                    .map(|(v, m)| if *m == 1 { -v } else { *v })
                    .collect();
                *wrong += usize::from(decode_half_slot(&received) != blocks[2 * slot + half]);
            }
        }
    }
    let share = |n: usize| n as f64 / (2 * got.bursts.len()) as f64;
    let [hard, old, new] = wrong.map(share);
    println!(
        "{ebn0} dB{}: hard {:.2} %, old confidence {:.2} %, per bit {:.2} %",
        if fading.is_some() { ", TU50" } else { "" },
        hard * 100.0,
        old * 100.0,
        new * 100.0
    );
    [hard, old, new]
}

#[test]
fn a_value_for_each_bit_beats_one_for_each_symbol() {
    let [hard, old, new] = block_errors(5.0, None, 300, 1);
    assert!(new < old / 2.0 && old < hard, "{hard} {old} {new}");
}

#[test]
#[ignore = "long: run by tools/check/run.sh --full"]
fn the_gain_of_soft_values() {
    std::thread::scope(|scope| {
        for (i, points) in [[4.0, 5.0, 6.0], [10.0, 14.0, 18.0]]
            .into_iter()
            .enumerate()
        {
            for (j, ebn0) in points.into_iter().enumerate() {
                let fading = (i == 1).then_some(Fading::TU50);
                scope.spawn(move || {
                    let [hard, old, new] = block_errors(ebn0, fading, 4_000, (10 * i + j) as u64);
                    assert!(new < old && old < hard);
                });
            }
        }
    });
}

/// One second of capture with ten carriers. Only a release build says anything about the time, and
/// only the machine it runs on: nothing is asserted about it.
#[test]
#[ignore = "a measurement: run by tools/check/run.sh --full"]
fn time_for_ten_carriers() {
    use tetra::phy::band::Band;
    let sent = Downlink::new(80, &mut rng(3));
    let mut scene = Scene::new(2_400_000.0).noise(15.0);
    for i in 0..10 {
        let offset = 25_000.0 * f64::from(i - 4);
        scene = scene.carrier(Carrier::new(Modulator::new(&sent.bits)).offset(offset));
    }
    let samples = scene.take(1.0);
    let mut band = Band::new(2_400_000).unwrap();
    for i in 0..10 {
        band.add(50 * (i - 4)).unwrap().unwrap();
    }
    let started = std::time::Instant::now();
    let mut bursts = 0;
    for chunk in samples.chunks(24_000) {
        band.push(chunk, &mut |_, _| bursts += 1);
    }
    let took = started.elapsed().as_secs_f64() * 1e3;
    println!("10 carriers, 1 s of 2.4 Msps: {took:.1} ms, {bursts} slots");
    assert!(bursts >= 600);
}
