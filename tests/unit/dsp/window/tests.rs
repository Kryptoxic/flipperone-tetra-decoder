// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/dsp/window/tests.rs.
use super::*;
use approx::assert_relative_eq;

#[test]
fn hamming_matches_numpy_reference() {
    // numpy.hamming(5) -> [0.08, 0.54, 1.0, 0.54, 0.08]
    let w = hamming(5);
    let expected = [0.08, 0.54, 1.0, 0.54, 0.08];
    for (got, want) in w.iter().zip(expected) {
        assert_relative_eq!(*got, want, epsilon = 1e-12);
    }
}

#[test]
fn hamming_degenerate_lengths() {
    assert!(hamming(0).is_empty());
    assert_eq!(hamming(1), vec![1.0]);
}

#[test]
fn hann_variants_differ_only_in_denominator() {
    // numpy.hanning(5) -> [0, 0.5, 1, 0.5, 0]
    let sym = hann_symmetric(5);
    assert_relative_eq!(sym[0], 0.0, epsilon = 1e-12);
    assert_relative_eq!(sym[2], 1.0, epsilon = 1e-12);
    assert_relative_eq!(sym[4], 0.0, epsilon = 1e-12);

    // The periodic window never reaches 1.0 for even lengths and its last
    // point is not zero-mirrored; it is w[i] = 0.5 - 0.5 cos(2 pi i / N).
    let per = hann_periodic(4);
    let expected = [0.0, 0.5, 1.0, 0.5];
    for (got, want) in per.iter().zip(expected) {
        assert_relative_eq!(*got, want, epsilon = 1e-12);
    }
}

#[test]
fn windows_are_symmetric() {
    for len in [2usize, 3, 16, 33, 101] {
        let h = hamming(len);
        let k = kaiser(len, 8.6);
        for i in 0..len {
            assert_relative_eq!(h[i], h[len - 1 - i], epsilon = 1e-12);
            assert_relative_eq!(k[i], k[len - 1 - i], epsilon = 1e-12);
        }
    }
}

#[test]
fn bessel_i0_matches_known_values() {
    // Reference values (Abramowitz & Stegun 9.8.1 / scipy.special.i0).
    assert_relative_eq!(bessel_i0(0.0), 1.0, epsilon = 1e-15);
    assert_relative_eq!(bessel_i0(1.0), 1.266_065_877_752_008_3, epsilon = 1e-12);
    assert_relative_eq!(bessel_i0(2.0), 2.279_585_302_336_067_2, epsilon = 1e-12);
    assert_relative_eq!(bessel_i0(8.6), 750.461_159_563_166_1, epsilon = 1e-9);
}

#[test]
fn kaiser_value_endpoints_and_peak() {
    assert_relative_eq!(kaiser_value(0.0, 8.6), 1.0, epsilon = 1e-12);
    assert_relative_eq!(
        kaiser_value(1.0, 8.6),
        1.0 / bessel_i0(8.6),
        epsilon = 1e-12
    );
    assert_relative_eq!(kaiser_value(1.5, 8.6), 0.0, epsilon = 1e-15);
    assert_relative_eq!(kaiser_value(-1.5, 8.6), 0.0, epsilon = 1e-15);
}
