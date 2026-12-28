// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/dsp/fir/tests.rs.
use super::*;
use approx::assert_relative_eq;

#[test]
fn sinc_removable_singularity_and_zeros() {
    assert_relative_eq!(sinc(0.0), 1.0, epsilon = 1e-15);
    for k in 1..8 {
        assert_relative_eq!(sinc(k as f64), 0.0, epsilon = 1e-15);
    }
    assert_relative_eq!(sinc(0.5), 2.0 / std::f64::consts::PI, epsilon = 1e-15);
}
