//! Finding carriers in the spectrum of synthetic captures.

mod support;

use num_complex::Complex;
use support::rng;
use support::tx::{Carrier, Modulator, Scene, random_bits};
use tetra::dsp::channelise::Channeliser;
use tetra::dsp::detect::{DetectConfig, Found, find_carriers};

/// The spectrum of the first 100 ms or so of a scene.
fn spectrum(scene: Scene, rate: u32, seconds: f64) -> Vec<f32> {
    let mut channeliser = Channeliser::new(rate).unwrap();
    channeliser.push(&scene.take(seconds), &mut |_, _| 0);
    let mut power = Vec::new();
    channeliser.take_spectrum(&mut power);
    power
}

fn find(scene: Scene, rate: u32) -> Vec<Found> {
    find_carriers(&spectrum(scene, rate, 0.102), &DetectConfig::default())
}

fn carrier(seed: u64, offset_hz: f64) -> Carrier {
    let bits = random_bits(&mut rng(seed), 2 * 4_000);
    Carrier::new(Modulator::new(&bits))
        .start(-20.0)
        .offset(offset_hz)
}

/// Fails unless exactly the carriers at `expected` were found, each within 500 Hz.
#[track_caller]
fn assert_found(found: &[Found], expected: &[f64]) {
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for (found, expected) in found.iter().zip(expected) {
        assert!(
            (found.offset_hz - expected).abs() <= 500.0,
            "{found:?} is not at {expected}"
        );
    }
}

#[test]
fn carriers_off_the_raster_are_found_where_they_are() {
    let mut worst = 0.0_f64;
    for (i, off) in [
        1_000.0, 2_250.0, 4_750.0, 6_250.0, 8_100.0, 10_000.0, 12_500.0,
    ]
    .into_iter()
    .enumerate()
    {
        for sign in [-1.0, 1.0] {
            let places = [
                -475_000.0 + sign * off,
                50_000.0 + sign * off,
                300_000.0 + sign * off,
            ];
            let scene = places.iter().enumerate().fold(
                Scene::new(2_048_000.0).noise(10.0).seed(i as u64),
                |scene, (n, place)| scene.carrier(carrier(20 + n as u64, *place)),
            );
            let found = find(scene, 2_048_000);
            assert_found(&found, &places);
            for (found, place) in found.iter().zip(places) {
                worst = worst.max((found.offset_hz - place).abs());
                // An Eb/N0 of 10 dB is 13 dB over the floor.
                assert!((11.0..15.5).contains(&found.strength_db), "{found:?}");
            }
        }
    }
    println!("the worst centre was {worst:.0} Hz off");
}

#[test]
fn neighbours_on_the_raster_are_told_apart() {
    let places = [-50_000.0, -25_000.0, 0.0, 25_000.0, 50_000.0];
    let scene = places
        .iter()
        .enumerate()
        .fold(Scene::new(1_024_000.0).noise(15.0), |scene, (n, place)| {
            scene.carrier(carrier(30 + n as u64, *place).level(-3.0 * n as f64))
        });
    assert_found(&find(scene, 1_024_000), &places);
}

#[test]
fn a_weak_carrier_beside_a_strong_one_is_found() {
    let scene = Scene::new(1_024_000.0)
        .noise(35.0)
        .carrier(carrier(40, 100_000.0))
        .carrier(carrier(41, 125_000.0).level(-22.0));
    assert_found(&find(scene, 1_024_000), &[100_000.0, 125_000.0]);
}

#[test]
fn noise_holds_no_carriers() {
    for seed in 0..20 {
        assert_eq!(
            find(Scene::new(2_048_000.0).noise(0.0).seed(seed), 2_048_000),
            []
        );
    }
}

#[test]
fn the_spike_in_the_centre_is_not_a_carrier_and_hides_none() {
    let spike = Scene::new(1_024_000.0)
        .noise(10.0)
        .dc(Complex::new(2.0, 1.0));
    assert_eq!(find(spike.clone(), 1_024_000), []);
    for place in [0.0, 1_000.0, -3_000.0] {
        assert_found(
            &find(spike.clone().carrier(carrier(50, place)), 1_024_000),
            &[place],
        );
    }
}

#[test]
fn other_shapes_are_not_taken_for_tetra() {
    let size = 4096;
    let flat = |from: usize, to: usize| -> Vec<f32> {
        (0..size)
            .map(|i| if (from..to).contains(&i) { 30.0 } else { 1.0 })
            .collect()
    };
    // A narrow voice channel, one of 12.5 kHz, one of 50 kHz, one of 200 kHz, and a single tone.
    for power in [
        flat(1000, 1010),
        flat(1000, 1025),
        flat(1000, 1100),
        flat(1000, 1400),
        flat(1000, 1001),
    ] {
        assert_eq!(find_carriers(&power, &DetectConfig::default()), []);
    }
}

#[test]
fn a_band_that_slopes_does_not_matter() {
    let places = [-400_000.0, 350_000.0];
    let scene = places
        .iter()
        .fold(Scene::new(2_048_000.0).noise(12.0), |scene, place| {
            scene.carrier(carrier(60, *place))
        });
    let mut power = spectrum(scene, 2_048_000, 0.102);
    let size = power.len() as f32;
    for (i, power) in power.iter_mut().enumerate() {
        // 20 dB from one end to the other.
        *power *= 10.0_f32.powf(2.0 * i as f32 / size);
    }
    assert_found(&find_carriers(&power, &DetectConfig::default()), &places);
}

#[test]
fn nonsense_gives_nothing() {
    let config = DetectConfig::default();
    assert_eq!(find_carriers(&[], &config), []);
    assert_eq!(find_carriers(&[1.0; 50], &config), []);
    assert_eq!(find_carriers(&[0.0; 4096], &config), []);
    assert_eq!(find_carriers(&[f32::NAN; 4096], &config), []);
    assert_eq!(find_carriers(&[f32::INFINITY; 4096], &config), []);
}
