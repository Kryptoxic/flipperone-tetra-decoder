// Ported from Rust-TETRA-Decoder 12780f6, tests/dsp_rrc.rs.
//! Black-box coverage of `dsp::rrc` through the public API only.
//!
//! Complements the module's own tests (which already checks symmetry,
//! unit energy, and the Nyquist property at TETRA's own parameters) with:
//!
//! * A **second, independently written** RRC design in `tests/oracle/rrc.rs`,
//!   compiled into this test binary as a module. It came from the existing
//!   decoder's `tools/VectorGen` and shares no code with `dsp::rrc`.
//! * The matched-pair Nyquist property swept across several `sps`/`span`
//!   combinations, not just the one TETRA uses.

use approx::assert_relative_eq;

use tetra::dsp::rrc::{TETRA_ROLLOFF, rrc_taps};

// ---------------------------------------------------------------------------
// Independent oracle
// ---------------------------------------------------------------------------

#[path = "oracle/rrc.rs"]
#[allow(dead_code, reason = "only `rrc_taps` is exercised by this suite")]
mod vector_gen_rrc;

/// The second RRC design, from the path module above.
fn vector_gen_rrc_taps(sps: usize, span: usize, rolloff: f64) -> Vec<f64> {
    vector_gen_rrc::rrc_taps(sps, span, rolloff)
}

#[test]
fn dsp_rrc_matches_the_independently_written_vector_gen_oracle() {
    for (sps, span) in [(16usize, 8usize), (4, 6), (8, 4), (2, 10), (16, 16)] {
        let got = rrc_taps(sps, span, TETRA_ROLLOFF).expect("dsp::rrc design");
        let want = vector_gen_rrc_taps(sps, span, TETRA_ROLLOFF);
        assert_eq!(got.len(), want.len(), "sps={sps} span={span}");
        for (i, (g, w)) in got.iter().zip(&want).enumerate() {
            assert_relative_eq!(f64::from(*g), *w, epsilon = 1e-6, max_relative = 1e-6);
            let _ = i;
        }
    }

    // The exact TETRA parameters, spelled out (16 samples/symbol, 8-symbol span, alpha = 0.35).
    let got = rrc_taps(16, 8, TETRA_ROLLOFF).expect("tetra design");
    let want = vector_gen_rrc_taps(16, 8, TETRA_ROLLOFF);
    for (g, w) in got.iter().zip(&want) {
        assert_relative_eq!(f64::from(*g), *w, epsilon = 1e-6);
    }
}

#[test]
fn dsp_rrc_and_vector_gen_agree_across_the_rolloff_range() {
    // Sweep roll-off too, not just sps/span, since the two singular-tap
    // branches (t=0 and t=+/-1/(4*beta)) are beta-dependent.
    for rolloff in [0.0_f64, 0.1, 0.2, TETRA_ROLLOFF, 0.5, 0.8, 1.0] {
        let got = rrc_taps(16, 8, rolloff).expect("design");
        let want = vector_gen_rrc_taps(16, 8, rolloff);
        for (g, w) in got.iter().zip(&want) {
            assert_relative_eq!(f64::from(*g), *w, epsilon = 1e-6);
        }
    }
}

// ---------------------------------------------------------------------------
// Symmetry, unit energy (black-box, own parameter sweep)
// ---------------------------------------------------------------------------

#[test]
fn taps_are_symmetric_with_unit_energy() {
    for sps in [2usize, 8, 16, 32] {
        for span in [2usize, 8, 12] {
            let taps = rrc_taps(sps, span, TETRA_ROLLOFF).expect("design");
            assert_eq!(taps.len(), sps * span + 1);
            for i in 0..taps.len() {
                assert_relative_eq!(taps[i], taps[taps.len() - 1 - i], epsilon = 1e-6);
            }
            let energy: f64 = taps.iter().map(|t| f64::from(*t) * f64::from(*t)).sum();
            assert_relative_eq!(energy, 1.0, epsilon = 1e-5);
        }
    }
}

// ---------------------------------------------------------------------------
// Matched pair is a Nyquist pulse (near-zero ISI at symbol spacing), swept
// ---------------------------------------------------------------------------

#[test]
fn matched_rrc_pair_is_nyquist_across_several_configurations() {
    for (sps, span) in [(16usize, 12usize), (8, 16), (32, 8)] {
        let taps = rrc_taps(sps, span, TETRA_ROLLOFF).expect("design");
        let n = taps.len();
        let mut cascade = vec![0.0_f64; 2 * n - 1];
        for (i, a) in taps.iter().enumerate() {
            for (j, b) in taps.iter().enumerate() {
                cascade[i + j] += f64::from(*a) * f64::from(*b);
            }
        }
        let center = n - 1;
        // Unit-energy matched pair peaks at 1.0 at zero lag.
        assert_relative_eq!(cascade[center], 1.0, epsilon = 1e-5);
        // Zero (near-zero) ISI at every non-zero symbol-spaced lag within the
        // truncated span.
        let max_k = span / 2 - 1;
        for k in 1..=max_k {
            let offset = k * sps;
            assert!(
                cascade[center + offset].abs() < 3e-3,
                "sps={sps} span={span}: ISI at +{k} symbols is {}",
                cascade[center + offset]
            );
            assert!(
                cascade[center - offset].abs() < 3e-3,
                "sps={sps} span={span}: ISI at -{k} symbols is {}",
                cascade[center - offset]
            );
        }
    }
}
