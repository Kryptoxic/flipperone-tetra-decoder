//! The synthetic transmitter against the standard, without any part of the receiver.

mod support;

use std::f64::consts::TAU;
use std::fs;

use num_complex::Complex;
use support::tx::burst::{N, P, Q, Y};
use support::tx::modulator::phase_step;
use support::tx::theory::dqpsk_bit_error_rate;
use support::tx::{
    Carrier, Downlink, Fading, Modulator, NormalSequence, Scene, normal_burst, random_bits,
    sync_burst,
};
use support::{assert_close, rng};

/// The strongest frequency in `samples`, by a Fourier transform with an eighth of a hertz or so
/// between points.
fn strongest(samples: &[Complex<f32>], rate: f64) -> f64 {
    let size = 1 << 19;
    let mut padded: Vec<Complex<f64>> = samples
        .iter()
        .map(|s| Complex::new(f64::from(s.re), f64::from(s.im)))
        .collect();
    padded.resize(size, Complex::new(0.0, 0.0));
    rustfft::FftPlanner::new()
        .plan_fft_forward(size)
        .process(&mut padded);
    let best = (0..size)
        .max_by(|a, b| padded[*a].norm().total_cmp(&padded[*b].norm()))
        .unwrap();
    let signed = if best > size / 2 {
        best as f64 - size as f64
    } else {
        best as f64
    };
    signed * rate / size as f64
}

/// Power between two frequencies, in decibels relative to nothing in particular.
fn power_between(samples: &[Complex<f32>], rate: f64, low: f64, high: f64) -> f64 {
    let size = samples.len();
    let mut spectrum: Vec<Complex<f64>> = samples
        .iter()
        .enumerate()
        .map(|(i, s)| {
            // Blackman-Harris: what leaks out of it is far below what is measured here.
            let x = TAU * i as f64 / size as f64;
            let w =
                0.35875 - 0.48829 * x.cos() + 0.14128 * (2.0 * x).cos() - 0.01168 * (3.0 * x).cos();
            Complex::new(f64::from(s.re), f64::from(s.im)) * w
        })
        .collect();
    rustfft::FftPlanner::new()
        .plan_fft_forward(size)
        .process(&mut spectrum);
    let sum: f64 = (0..size)
        .filter(|k| {
            let k = if *k > size / 2 {
                *k as f64 - size as f64
            } else {
                *k as f64
            };
            (low..high).contains(&(k * rate / size as f64))
        })
        .map(|k| spectrum[k].norm_sqr())
        .sum();
    10.0 * sum.log10()
}

#[test]
fn runs_of_equal_bits_are_the_tones_of_the_frequency_correction_field() {
    // Clause 9.4.4.3.1: zeros are 2.25 kHz above the carrier, ones 6.75 kHz below.
    for (bit, tone) in [(0, 2_250.0), (1, -6_750.0)] {
        let scene = Scene::new(72_000.0)
            .carrier(Carrier::new(Modulator::new(&vec![bit; 4_000])).start(-20.0));
        assert_close(strongest(&scene.take(0.1), 72_000.0), tone, 0.5);
    }
}

#[test]
fn the_tone_inside_a_real_synchronisation_burst_is_where_the_standard_says() {
    let mut rng = rng(1);
    let burst = sync_burst(
        &random_bits(&mut rng, 120),
        &random_bits(&mut rng, 30),
        &random_bits(&mut rng, 216),
    );
    let samples = Scene::new(72_000.0)
        .carrier(Carrier::new(Modulator::new(&burst)))
        .take(255.0 / 18_000.0);
    // Bits 23 to 86 are the zeros: symbols 12 to 43. Their neighbours' tails are left out.
    let zeros = &samples[4 * 16..4 * 40];
    assert_close(strongest(zeros, 72_000.0), 2_250.0, 40.0);
}

#[test]
fn the_carrier_offset_and_the_clock_do_what_they_say() {
    let tone = |scene: Scene| {
        strongest(
            &scene
                .carrier(
                    Carrier::new(Modulator::new(&[0; 8_000]))
                        .start(-20.0)
                        .offset(1_000.0),
                )
                .take(0.2),
            72_000.0,
        )
    };
    assert_close(tone(Scene::new(72_000.0)), 3_250.0, 0.3);
    // A clock that is 1000 ppm fast makes everything look 1000 ppm slow.
    assert_close(tone(Scene::new(72_000.0).clock(1_000.0)), 3_246.75, 0.3);
}

#[test]
fn the_symbols_are_what_table_5_1_says() {
    let bits = [0, 0, 0, 1, 1, 1, 1, 0];
    let signal = Modulator::new(&bits);
    let turn = |k: usize| {
        (signal.symbol(k).unwrap() * signal.symbol(k - 1).unwrap().conj()).arg() / (TAU / 8.0)
    };
    for (k, expected) in [(1, 1.0), (2, 3.0), (3, -3.0), (4, -1.0)] {
        assert_close(turn(k), expected, 1e-9);
    }
}

#[test]
fn a_matched_filter_finds_each_symbol_with_energy_one_and_no_trace_of_its_neighbours() {
    let signal = Modulator::new(&random_bits(&mut rng(2), 400));
    // The matched filter is the pulse itself, which is the envelope of a single symbol.
    let pulse = Modulator::new(&[]);
    let steps = 8;
    for k in 60..100 {
        let mut sum = Complex::new(0.0, 0.0);
        for i in -16 * steps..=16 * steps {
            let t = f64::from(i) / f64::from(steps);
            sum += signal.envelope(k as f64 + t) * pulse.envelope(t).re / f64::from(steps);
        }
        assert!(
            (sum - signal.symbol(k).unwrap()).norm() < 3e-3,
            "symbol {k}: {sum}"
        );
    }
}

#[test]
fn next_to_nothing_reaches_the_neighbouring_channels() {
    let bits = random_bits(&mut rng(3), 40_000);
    let samples = Scene::new(144_000.0)
        .carrier(Carrier::new(Modulator::new(&bits)).start(-20.0))
        .take(1.0);
    let own = power_between(&samples, 144_000.0, -12_500.0, 12_500.0);
    let next = power_between(&samples, 144_000.0, 12_850.0, 37_150.0);
    assert!(own - next > 65.0, "only {:.1} dB", own - next);
}

#[test]
fn noise_has_the_power_that_was_asked_for() {
    for rate in [72_000.0, 2_400_000.0] {
        let samples = Scene::new(rate).noise(7.0).take(200_000.0 / rate);
        let power: f64 =
            samples.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>() / samples.len() as f64;
        // Energy per symbol is 1, per bit 1/2, and the density is spread over the whole rate.
        let density = 0.5 / 10.0_f64.powf(0.7);
        assert_close(power / (density * rate / 18_000.0), 1.0, 0.02);
    }
}

#[test]
fn fading_keeps_the_mean_power_and_has_deep_notches() {
    let bits = random_bits(&mut rng(4), 2 * 18_000 * 60);
    let samples = Scene::new(36_000.0)
        .carrier(Carrier::new(Modulator::new(&bits)).fading(Fading::TU50))
        .take(60.0);
    let power: Vec<f64> = samples
        .chunks(36)
        .map(|c| c.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>() / c.len() as f64)
        .collect();
    let mean = power.iter().sum::<f64>() / power.len() as f64;
    assert_close(mean, 1.0, 0.1);
    // In Rayleigh fading a tenth of the time is spent 10 dB or more below the mean.
    let deep = power.iter().filter(|p| **p < 0.1 * mean).count() as f64 / power.len() as f64;
    assert!((0.05..0.15).contains(&deep), "{deep}");
}

#[test]
fn the_other_faults_of_a_receiver_are_where_they_were_put() {
    let quiet = Scene::new(1_000.0)
        .dc(Complex::new(0.5, -0.25))
        .gain(0.5, 6.0206);
    let samples = quiet.clone().take(1.0);
    assert_eq!(samples[0], Complex::new(0.5, -0.25));
    assert_close(f64::from(samples[999].re), 1.0, 1e-4);
    let rounded = quiet.eight_bit(0.8).take(1.0);
    assert_close(f64::from(rounded[0].re), 0.5 / 0.8, 1.0 / 255.0);
    // Beyond full scale it clips.
    assert_eq!(rounded[999].re, 1.0);
}

#[test]
fn bursts_have_every_field_where_the_tables_put_it() {
    let mut rng = rng(5);
    let (block1, block2) = (random_bits(&mut rng, 216), random_bits(&mut rng, 216));
    let (broadcast, sync) = (random_bits(&mut rng, 30), random_bits(&mut rng, 120));
    // Bits are numbered from 1 in tables 9.7 and 9.9, both ends included.
    let field = |burst: &[u8], first: usize, last: usize| burst[first - 1..last].to_vec();
    for (sequence, training) in [(NormalSequence::One, N), (NormalSequence::Two, P)] {
        let burst = normal_burst(&block1, &broadcast, sequence, &block2);
        assert_eq!(burst.len(), 510);
        assert_eq!(field(&burst, 1, 12), Q[10..]);
        assert_eq!(field(&burst, 15, 230), block1);
        assert_eq!(field(&burst, 231, 244), broadcast[..14]);
        assert_eq!(field(&burst, 245, 266), training);
        assert_eq!(field(&burst, 267, 282), broadcast[14..]);
        assert_eq!(field(&burst, 283, 498), block2);
        assert_eq!(field(&burst, 501, 510), Q[..10]);
    }
    let burst = sync_burst(&sync, &broadcast, &block2);
    assert_eq!(burst.len(), 510);
    assert_eq!(field(&burst, 1, 12), Q[10..]);
    assert_eq!(field(&burst, 15, 22), [1; 8]);
    assert_eq!(field(&burst, 23, 86), [0; 64]);
    assert_eq!(field(&burst, 87, 94), [1; 8]);
    assert_eq!(field(&burst, 95, 214), sync);
    assert_eq!(field(&burst, 215, 252), Y);
    assert_eq!(field(&burst, 253, 282), broadcast);
    assert_eq!(field(&burst, 283, 498), block2);
    assert_eq!(field(&burst, 501, 510), Q[..10]);
}

#[test]
fn phase_adjustment_makes_the_phase_between_training_sequences_known() {
    let mut rng = rng(6);
    let turned = |burst: &[u8], symbols: std::ops::RangeInclusive<usize>| -> u32 {
        symbols
            .map(|n| u32::from(phase_step(burst[2 * n - 2], burst[2 * n - 1])))
            .sum::<u32>()
            % 8
    };
    for _ in 0..50 {
        let broadcast = random_bits(&mut rng, 30);
        let block2 = random_bits(&mut rng, 216);
        // The adjusting symbol and the ones it makes up for, table 9.15.
        let normal = normal_burst(
            &random_bits(&mut rng, 216),
            &broadcast,
            NormalSequence::One,
            &block2,
        );
        assert_eq!(turned(&normal, 7..=122), 0);
        assert_eq!(turned(&normal, 123..=250), 0);
        let sync = sync_burst(&random_bits(&mut rng, 120), &broadcast, &block2);
        assert_eq!(turned(&sync, 7..=108), 0);
        assert_eq!(turned(&sync, 109..=250), 0);
    }
}

#[test]
fn a_multiframe_has_one_synchronisation_burst() {
    let downlink = Downlink::new(72 * 8, &mut rng(7));
    let places: Vec<usize> = (0..downlink.slots.len())
        .filter(|i| downlink.slots[*i] == support::tx::SlotContent::Sync)
        .collect();
    // Frame 18 begins with slot 68 of each multiframe. Timeslot 2 of multiframe 1 is the first.
    assert_eq!(
        places,
        [
            69,
            72 + 68,
            144 + 71,
            216 + 70,
            288 + 69,
            360 + 68,
            432 + 71,
            504 + 70
        ]
    );
    for (i, content) in downlink.slots.iter().enumerate() {
        assert_eq!(support::tx::network::label(*content, downlink.slot(i)), i);
    }
}

#[test]
fn the_theoretical_curve_has_the_published_values() {
    for (ebn0, expected) in [(6.0, 1.7e-2), (8.0, 3.6e-3), (10.0, 3.4e-4)] {
        let rate = dqpsk_bit_error_rate(ebn0);
        assert!((rate / expected - 1.0).abs() < 0.03, "{ebn0} dB: {rate:e}");
    }
}

#[test]
fn the_transmitter_uses_nothing_from_the_program() {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/tx");
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        // `tetra` followed by a path separator, wherever it stands.
        assert!(!text.contains(concat!("tetra", "::")), "{path:?}");
    }
}

#[test]
fn the_block_check_is_the_one_of_x_25_without_reflection() {
    // The check value that catalogues give for this variant (CRC-16/GENIBUS) over "123456789".
    let bits: Vec<u8> = b"123456789"
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |i| byte >> i & 1))
        .collect();
    let check = support::tx::coding::check_bits(&bits);
    let value = check.iter().fold(0_u16, |v, bit| v << 1 | u16::from(*bit));
    assert_eq!(value, 0xD64E);
}
