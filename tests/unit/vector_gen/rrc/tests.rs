// Ported from Rust-TETRA-Decoder 12780f6, tools/VectorGen/tests/unit/rrc/tests.rs.
use super::*;

#[test]
fn taps_are_symmetric() {
    let taps = rrc_taps(16, 8, TETRA_ROLLOFF);
    let n = taps.len();
    for i in 0..n {
        assert!(
            (taps[i] - taps[n - 1 - i]).abs() < 1e-9,
            "tap {i} vs {}: {} != {}",
            n - 1 - i,
            taps[i],
            taps[n - 1 - i]
        );
    }
}

#[test]
fn taps_have_unit_energy() {
    let taps = rrc_taps(16, 8, TETRA_ROLLOFF);
    let energy: f64 = taps.iter().map(|h| h * h).sum();
    assert!((energy - 1.0).abs() < 1e-9, "energy = {energy}");
}

#[test]
fn center_tap_is_the_global_peak() {
    // RRC (like sinc) peaks at t=0; every other sample should be smaller
    // in magnitude for a reasonable span/rolloff.
    let taps = rrc_taps(16, 8, TETRA_ROLLOFF);
    let center = (taps.len() - 1) / 2;
    let peak = taps[center].abs();
    for (i, &h) in taps.iter().enumerate() {
        if i != center {
            assert!(h.abs() <= peak, "tap {i} ({h}) exceeds center ({peak})");
        }
    }
}

#[test]
fn length_matches_span_and_sps() {
    let taps = rrc_taps(4, 6, 0.35);
    assert_eq!(taps.len(), 6 * 4 + 1);
}

#[test]
fn zero_rolloff_reduces_to_a_sinc_shape() {
    // beta == 0 must not hit the singular-tap branch (which requires
    // beta > 0) and must not divide by zero; spot-check it stays finite
    // and symmetric.
    let taps = rrc_taps(8, 8, 0.0);
    assert!(taps.iter().all(|h| h.is_finite()));
    let n = taps.len();
    assert!((taps[0] - taps[n - 1]).abs() < 1e-9);
}

#[test]
#[should_panic(expected = "sps must be positive")]
fn zero_sps_panics() {
    let _ = rrc_taps(0, 8, 0.35);
}
