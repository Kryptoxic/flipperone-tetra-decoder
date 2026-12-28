//! The channeliser, fed by the synthetic transmitter and by plain tones.

mod support;

use std::f64::consts::TAU;

use num_complex::Complex;
use support::tx::{Carrier, Modulator, Scene, random_bits};
use support::{assert_close, rng};
use tetra::dsp::channelise::{BLOCK, CarrierId, Channeliser, Piece};

/// The rates of the receivers that `docs/PLAN.md` section 5 names.
const RATES: [u32; 6] = [
    2_048_000, 2_400_000, 2_500_000, 3_000_000, 4_000_000, 10_000_000,
];

fn tone(rate: u32, hz: f64, count: usize) -> Vec<Complex<f32>> {
    (0..count)
        .map(|n| {
            let turns = hz * n as f64 / f64::from(rate);
            let value = Complex::from_polar(1.0, TAU * turns.fract());
            Complex::new(value.re as f32, value.im as f32)
        })
        .collect()
}

/// Everything that comes out for one carrier, gaps as zeros.
fn extract(rate: u32, bin: i32, samples: &[Complex<f32>]) -> Vec<Complex<f32>> {
    let mut channeliser = Channeliser::new(rate).unwrap();
    channeliser.add(bin).unwrap();
    let mut out = Vec::new();
    channeliser.push(samples, &mut |_, piece| {
        collect(&mut out, piece);
        0
    });
    out
}

fn collect(out: &mut Vec<Complex<f32>>, piece: Piece<'_>) {
    match piece {
        Piece::Samples(block) => out.extend_from_slice(block),
        Piece::Gap(lost) => out.resize(out.len() + lost as usize, Complex::new(0.0, 0.0)),
    }
}

/// The largest step of the phase from one sample to the next that a tone in the centre may take.
fn largest_turn(samples: &[Complex<f32>]) -> f32 {
    samples
        .windows(2)
        .map(|two| (two[1] * two[0].conj()).arg().abs())
        .fold(0.0, f32::max)
}

#[test]
fn a_tone_on_any_bin_keeps_its_phase_over_a_thousand_blocks() {
    let rate = 2_400_000;
    for bin in [0, 1, 2, -1, -2, 7, 100, 101, -1001, -1000, 2399, -2400] {
        let samples = tone(rate, f64::from(bin) * 500.0, 1002 * rate as usize / 1000);
        let out = extract(rate, bin, &samples);
        assert_eq!(out.len(), 1002 * BLOCK);
        // The first block and a half fills the filter.
        let steady = &out[2 * BLOCK..];
        assert!(
            largest_turn(steady) < 1e-3,
            "bin {bin}: {}",
            largest_turn(steady)
        );
        let (first, last) = (steady[0], steady[steady.len() - 1]);
        assert!((last * first.conj()).arg().abs() < 2e-3, "bin {bin}");
    }
}

#[test]
fn a_tone_between_two_bins_turns_evenly() {
    let rate = 2_048_000;
    for bin in [40, 41] {
        let hz = f64::from(bin) * 500.0 + 180.0;
        let out = extract(rate, bin, &tone(rate, hz, rate as usize / 2));
        let expected = (TAU * 180.0 / 72_000.0) as f32;
        for two in out[2 * BLOCK..].windows(2) {
            assert!(((two[1] * two[0].conj()).arg() - expected).abs() < 1e-3);
        }
    }
}

#[test]
fn moving_a_carrier_keeps_its_phase() {
    let rate = 2_400_000;
    for by in [1, -1, 2, 3, -5] {
        let samples = tone(rate, 50_000.0, 40 * rate as usize / 1000);
        let mut channeliser = Channeliser::new(rate).unwrap();
        let id = channeliser.add(100).unwrap();
        let (mut out, mut count) = (Vec::new(), 0);
        channeliser.push(&samples, &mut |_, piece| {
            collect(&mut out, piece);
            count += 1;
            // After an odd number of blocks, which is the harder case.
            if count == 17 { by } else { 0 }
        });
        assert_eq!(channeliser.bin(id), Some(100 + by));
        // Turned back by the frequency it moved by, the tone must go on as before. The filter
        // still holds samples from before the move, and its delay is 36 samples.
        let shift = f64::from(by) * 500.0;
        let border = 17 * BLOCK;
        let middle = out[2 * BLOCK];
        for (n, value) in out.iter().enumerate().skip(2 * BLOCK) {
            let after = if n < border {
                0.0
            } else {
                (n - border) as f64 + 36.0
            };
            let back = Complex::from_polar(1.0, TAU * shift * after / 72_000.0);
            // Measured from where the signal inside the filter was when it moved.
            let start = Complex::from_polar(1.0, -TAU * shift * 36.0 / 72_000.0);
            let start = if n < border {
                Complex::new(1.0, 0.0)
            } else {
                start
            };
            let value = Complex::new(f64::from(value.re), f64::from(value.im)) * back * start;
            let angle = (value * Complex::new(f64::from(middle.re), -f64::from(middle.im))).arg();
            assert!(angle.abs() < 2e-3, "move by {by}, sample {n}: {angle}");
        }
    }
}

/// Mean power of a random TETRA carrier `away` hertz from where the channeliser listens.
fn power_from(rate: u32, bin: i32, away: f64) -> f64 {
    let seconds = 0.12;
    let bits = random_bits(&mut rng(11), 2 * 18_000);
    let centre = f64::from(bin) * 500.0;
    let samples = Scene::new(f64::from(rate))
        .carrier(
            Carrier::new(Modulator::new(&bits))
                .start(-20.0)
                .offset(centre + away),
        )
        .take(seconds);
    let out = extract(rate, bin, &samples);
    let steady = &out[2 * BLOCK..];
    steady.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>() / steady.len() as f64
}

#[test]
fn the_next_channel_is_suppressed_by_55_db_at_every_rate() {
    for rate in RATES {
        let own = power_from(rate, 131, 0.0);
        for away in [-25_000.0, 25_000.0] {
            let rejection = 10.0 * (own / power_from(rate, 131, away)).log10();
            println!("{rate}: {rejection:.1} dB at {away} Hz");
            assert!(rejection >= 55.0, "{rate}: only {rejection:.1} dB");
        }
    }
}

#[test]
fn symbols_come_out_with_their_phase_and_amplitude_at_every_rate() {
    for rate in RATES {
        let signal = Modulator::new(&random_bits(&mut rng(12), 2_000));
        let samples = Scene::new(f64::from(rate))
            .carrier(Carrier::new(signal.clone()).offset(-300_500.0))
            .take(0.05);
        let out = extract(rate, -601, &samples);
        // Symbol k is sent at k / 18000 s, comes out 36 samples later, and four samples make a
        // symbol. The phase of the first one shows how the carrier happened to start.
        let turn = signal.symbol(40).unwrap().conj() * wide(out[4 * 40 + 36]);
        assert_close(turn.norm(), 1.0, 0.02);
        for k in 40..850 {
            let expected = signal.symbol(k).unwrap() * turn;
            let error = (wide(out[4 * k + 36]) - expected).norm();
            assert!(error < 0.03, "{rate}, symbol {k}: off by {error}");
        }
    }
}

fn wide(value: Complex<f32>) -> Complex<f64> {
    Complex::new(f64::from(value.re), f64::from(value.im))
}

#[test]
fn unusable_rates_are_refused() {
    for rate in [0, 1_000, 71_000, 2_400_500, 1_024_001] {
        assert!(Channeliser::new(rate).is_err(), "{rate}");
    }
    assert!(Channeliser::new(72_000).is_ok());
}

#[test]
fn carriers_come_and_go_while_it_runs() {
    let rate = 240_000;
    let samples = tone(rate, 0.0, 240 * 10);
    let mut channeliser = Channeliser::new(rate).unwrap();
    assert_eq!(channeliser.add(240), None);
    assert_eq!(channeliser.add(-241), None);
    let seen = |channeliser: &mut Channeliser| {
        let mut seen: Vec<CarrierId> = Vec::new();
        channeliser.push(&samples[..240], &mut |id, _| {
            seen.push(id);
            0
        });
        seen
    };
    let first = channeliser.add(0).unwrap();
    let second = channeliser.add(-240).unwrap();
    assert_eq!(seen(&mut channeliser), [first, second]);
    channeliser.remove(first);
    assert_eq!(seen(&mut channeliser), [second]);
    let third = channeliser.add(0).unwrap();
    assert!(third != first, "names are not used twice");
    assert_eq!(seen(&mut channeliser), [second, third]);
    channeliser.remove(first);
    assert_eq!(
        (channeliser.bin(first), channeliser.bin(second)),
        (None, Some(-240))
    );
}

#[test]
fn a_move_out_of_the_capture_is_ignored() {
    let mut channeliser = Channeliser::new(240_000).unwrap();
    let id = channeliser.add(239).unwrap();
    channeliser.push(&tone(240_000, 0.0, 240), &mut |_, _| 1);
    assert_eq!(channeliser.bin(id), Some(239));
    channeliser.push(&tone(240_000, 0.0, 240), &mut |_, _| i32::MIN);
    assert_eq!(channeliser.bin(id), Some(239));
}

#[test]
fn blocks_of_any_size_give_the_same_samples() {
    let rate = 250_000;
    let samples = Scene::new(f64::from(rate)).noise(10.0).take(0.1);
    let whole = extract(rate, 33, &samples);
    for size in [1, 72, 249, 1000] {
        let mut channeliser = Channeliser::new(rate).unwrap();
        channeliser.add(33);
        let mut out = Vec::new();
        for chunk in samples.chunks(size) {
            channeliser.push(chunk, &mut |_, piece| {
                collect(&mut out, piece);
                0
            });
        }
        assert_eq!(out, whole, "{size}");
    }
}

#[test]
fn time_goes_on_through_a_gap() {
    let rate = 240_000_u32;
    let hop = 240;
    for bin in [10, 11] {
        let samples = tone(rate, f64::from(bin) * 500.0, 60 * hop);
        let whole = extract(rate, bin, &samples);
        // Losses shorter than a block, to its end, longer, and of many blocks.
        for (from, lost) in [
            (5000, 7),
            (5000, 40),
            (5000, 199),
            (4800, 240),
            (5000, 3000),
            (4801, 6961),
        ] {
            let mut channeliser = Channeliser::new(rate).unwrap();
            channeliser.add(bin);
            let (mut out, mut gaps) = (Vec::new(), 0);
            let mut sink = |_, piece: Piece<'_>| {
                gaps += usize::from(matches!(piece, Piece::Gap(_)));
                collect(&mut out, piece);
                0
            };
            channeliser.push(&samples[..from], &mut sink);
            channeliser.gap(lost as u64, &mut sink);
            channeliser.push(&samples[from + lost..], &mut sink);
            assert_eq!(gaps, 1, "one loss, one report");
            assert_eq!(out.len(), whole.len(), "{lost} lost");
            // Before the loss, and once the filter has forgotten it, nothing has changed.
            let sound = |n: usize| {
                let place = n * hop / BLOCK;
                place < from || place > from + lost + 2 * hop
            };
            for n in (0..out.len()).filter(|n| sound(*n)) {
                assert!(
                    (out[n] - whole[n]).norm() < 1e-4,
                    "bin {bin}, {lost} lost, sample {n}"
                );
            }
        }
    }
}

#[test]
fn a_loss_of_nothing_is_no_loss() {
    let mut channeliser = Channeliser::new(240_000).unwrap();
    channeliser.add(0);
    channeliser.gap(0, &mut |_, _| panic!("nothing happened"));
    // An absurd number must not hang or overflow.
    channeliser.gap(u64::MAX, &mut |_, _| 0);
}

#[test]
fn the_spectrum_shows_a_tone_at_its_frequency_with_its_power() {
    let rate = 2_400_000;
    let mut channeliser = Channeliser::new(rate).unwrap();
    let mut power = Vec::new();
    assert_eq!(channeliser.take_spectrum(&mut power), 0);
    for bin in [-2400_i32, -300, 0, 1, 2399] {
        channeliser.push(&tone(rate, f64::from(bin) * 500.0, 240_000), &mut |_, _| 0);
        let blocks = channeliser.take_spectrum(&mut power);
        assert!((49..=50).contains(&blocks), "{blocks}");
        assert_eq!(power.len(), 4800);
        let best = (0..4800)
            .max_by(|a, b| power[*a].total_cmp(&power[*b]))
            .unwrap();
        assert_eq!(best as i32 - 2400, bin);
        // The first of the blocks still holds a piece of the tone before.
        assert_close(f64::from(power[best]), 1.0, 0.05);
    }
}

#[test]
fn a_loss_does_not_show_in_the_spectrum() {
    let rate = 240_000;
    let samples = tone(rate, 500.0, 24_000);
    let mut channeliser = Channeliser::new(rate).unwrap();
    for piece in samples.chunks(1_100) {
        channeliser.push(&piece[..900.min(piece.len())], &mut |_, _| 0);
        channeliser.gap(200, &mut |_, _| 0);
    }
    let mut power = Vec::new();
    assert!(channeliser.take_spectrum(&mut power) > 5);
    // A cut tone would splash over the whole band.
    let far = power[..200].iter().copied().fold(0.0, f32::max);
    assert!(far < 1e-9, "{far:e}");
}
