// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/dsp/rrc/tests.rs.
use super::*;
use approx::assert_relative_eq;
use std::f64::consts::PI;

#[test]
fn impulse_at_zero_matches_the_analytic_limit() {
    for beta in [0.0, 0.2, TETRA_ROLLOFF, 0.5, 1.0] {
        let expected = 1.0 + beta * (4.0 / PI - 1.0);
        assert_relative_eq!(rrc_impulse(0.0, beta), expected, epsilon = 1e-12);
    }
    // The TETRA case, spelled out: 1 + 0.35*(4/pi - 1) = 1.095_633_84...
    assert_relative_eq!(
        rrc_impulse(0.0, TETRA_ROLLOFF),
        1.095_633_840_657_307,
        epsilon = 1e-12
    );
}

#[test]
fn impulse_at_the_quarter_beta_singularity_matches_the_limit() {
    let beta = TETRA_ROLLOFF;
    let tau = 1.0 / (4.0 * beta);
    let arg = PI / (4.0 * beta);
    let expected = (beta / std::f64::consts::SQRT_2)
        * ((1.0 + 2.0 / PI) * arg.sin() + (1.0 - 2.0 / PI) * arg.cos());
    assert_relative_eq!(rrc_impulse(tau, beta), expected, epsilon = 1e-12);
    assert_relative_eq!(rrc_impulse(-tau, beta), expected, epsilon = 1e-12);

    // The closed form approached from just outside the tolerance must agree
    // with the substituted limit: that is what makes the substitution sound.
    // The response has slope O(1) there, so a 1e-6 step in tau moves it by
    // ~1.5e-6 -- the point is continuity, not equality.
    let near = rrc_impulse(tau + 1e-6, beta);
    assert_relative_eq!(near, expected, epsilon = 1e-5);
}

#[test]
fn zero_rolloff_degenerates_to_sinc() {
    for tau in [0.25_f64, 0.5, 1.0, 1.5, 2.25, 3.0] {
        assert_relative_eq!(
            rrc_impulse(tau, 0.0),
            super::super::fir::sinc(tau),
            epsilon = 1e-12
        );
    }
}

#[test]
fn taps_are_symmetric_odd_length_and_unit_energy() {
    for sps in [2usize, 4, 8, 16] {
        for span in [4usize, 6, 8, 10] {
            let taps = rrc_taps(sps, span, TETRA_ROLLOFF).expect("design");
            assert_eq!(taps.len(), span * sps + 1);
            assert_eq!(taps.len() % 2, 1, "tap count must be odd");

            let energy: f64 = taps.iter().map(|t| f64::from(*t) * f64::from(*t)).sum();
            assert_relative_eq!(energy, 1.0, epsilon = 1e-6);

            for i in 0..taps.len() {
                assert_relative_eq!(taps[i], taps[taps.len() - 1 - i], epsilon = 1e-7);
            }
            // The centre tap is the peak of the pulse.
            let center = taps[taps.len() / 2];
            assert!(taps.iter().all(|t| *t <= center + 1e-7));
        }
    }
}

#[test]
fn tetra_taps_have_the_expected_shape() {
    let taps = rrc_taps(16, 8, TETRA_ROLLOFF).expect("design");
    assert_eq!(taps.len(), 8 * 16 + 1);

    // Ratios between taps are normalization-independent, so they pin the
    // *shape* against the analytic response rather than the scaling.
    let center = f64::from(taps[taps.len() / 2]);
    let expected_center = rrc_impulse(0.0, TETRA_ROLLOFF);
    for (i, tap) in taps.iter().enumerate() {
        let tau = (i as f64 - 64.0) / 16.0;
        let want = rrc_impulse(tau, TETRA_ROLLOFF) / expected_center;
        assert_relative_eq!(f64::from(*tap) / center, want, epsilon = 1e-6);
    }
}

#[test]
fn cascaded_rrc_is_a_nyquist_pulse() {
    // conv(h, h) is a raised cosine: it must be ~1 at the centre (a
    // consequence of unit-energy normalization) and ~0 at every non-zero
    // multiple of the symbol period.
    let sps = 16usize;
    let span = 16usize; // long span => small truncation error at the nulls
    let taps = rrc_taps(sps, span, TETRA_ROLLOFF).expect("design");
    let n = taps.len();
    let mut rc = vec![0.0_f64; 2 * n - 1];
    for (i, a) in taps.iter().enumerate() {
        for (j, b) in taps.iter().enumerate() {
            rc[i + j] += f64::from(*a) * f64::from(*b);
        }
    }
    let center = n - 1;
    assert_relative_eq!(rc[center], 1.0, epsilon = 1e-6);
    for k in 1..=6 {
        let offset = k * sps;
        assert!(
            rc[center + offset].abs() < 2e-3,
            "ISI at +{k} symbols is {}",
            rc[center + offset]
        );
        assert!(
            rc[center - offset].abs() < 2e-3,
            "ISI at -{k} symbols is {}",
            rc[center - offset]
        );
    }
}

#[test]
fn rejects_invalid_designs() {
    assert!(rrc_taps(0, 8, 0.35).is_err());
    assert!(rrc_taps(16, 0, 0.35).is_err());
    assert!(rrc_taps(1, 1, 0.35).is_err()); // only 2 taps of span
    assert!(rrc_taps(16, 8, -0.1).is_err());
    assert!(rrc_taps(16, 8, 1.5).is_err());
    assert!(rrc_taps(16, 8, f64::NAN).is_err());
}
