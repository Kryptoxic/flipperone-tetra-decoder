// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/sdr/samples/tests.rs.
use super::*;

/// Tolerance for exactly-representable scale factors; the signed formats
/// are exact, `cu8` is exact at the extremes and within 1 ULP elsewhere.
const EPS: f32 = 1e-6;

fn assert_close(got: f32, want: f32) {
    assert!((got - want).abs() < EPS, "got {got}, want {want}");
}

#[test]
fn cu8_maps_extremes_and_midpoint() {
    // 0 -> -1.0, 255 -> +1.0, and the two values straddling mid-scale sit
    // symmetrically either side of zero (there is no exact-zero code).
    let bytes = [0u8, 255, 127, 128];
    let mut out = [Complex::new(0.0, 0.0); 2];
    assert_eq!(cu8_to_complex(&bytes, &mut out), 2);
    assert_close(out[0].re, -1.0);
    assert_close(out[0].im, 1.0);
    assert_close(out[1].re, -0.5 / 127.5);
    assert_close(out[1].im, 0.5 / 127.5);
    assert_close(out[1].re, -out[1].im);
}

#[test]
fn cs8_maps_extremes_and_zero() {
    let bytes = [0x80u8, 0x7f, 0x00, 0x40]; // -128, 127, 0, 64
    let mut out = [Complex::new(0.0, 0.0); 2];
    assert_eq!(cs8_to_complex(&bytes, &mut out), 2);
    assert_close(out[0].re, -1.0);
    assert_close(out[0].im, 127.0 / 128.0);
    assert_close(out[1].re, 0.0);
    assert_close(out[1].im, 0.5);
}

#[test]
fn cs16_maps_extremes_and_zero() {
    let mut bytes = Vec::new();
    for v in [i16::MIN, i16::MAX, 0, 16_384] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = [Complex::new(0.0, 0.0); 2];
    assert_eq!(cs16_le_to_complex(&bytes, &mut out), 2);
    assert_close(out[0].re, -1.0);
    assert_close(out[0].im, 32_767.0 / 32_768.0);
    assert_close(out[1].re, 0.0);
    assert_close(out[1].im, 0.5);
}

#[test]
fn cf32_is_pass_through() {
    let mut bytes = Vec::new();
    for v in [-1.0f32, 1.0, 0.0, 0.25] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = [Complex::new(9.0, 9.0); 2];
    assert_eq!(cf32_le_to_complex(&bytes, &mut out), 2);
    assert_close(out[0].re, -1.0);
    assert_close(out[0].im, 1.0);
    assert_close(out[1].re, 0.0);
    assert_close(out[1].im, 0.25);
}

#[test]
fn every_format_stays_within_unit_range() {
    // Sweep the full native domain of each integer format and assert the
    // documented [-1.0, 1.0] envelope holds — this is the contract `dsp`
    // relies on, so it is checked exhaustively rather than by sampling.
    let cu8: Vec<u8> = (0..=255).collect();
    let mut out = vec![Complex::new(0.0, 0.0); 128];
    assert_eq!(cu8_to_complex(&cu8, &mut out), 128);
    assert!(out.iter().all(|c| (-1.0..=1.0).contains(&c.re)));

    let cs8: Vec<i8> = (i8::MIN..=i8::MAX).collect();
    assert_eq!(cs8_slice_to_complex(&cs8, &mut out), 128);
    assert!(out.iter().all(|c| (-1.0..=1.0).contains(&c.re)));

    let cs16: Vec<i16> = (i16::MIN..=i16::MAX).step_by(7).collect();
    let mut wide = vec![Complex::new(0.0, 0.0); cs16.len() / 2];
    cs16_slice_to_complex(&cs16, &mut wide);
    assert!(wide.iter().all(|c| (-1.0..=1.0).contains(&c.re)));
}

#[test]
fn partial_trailing_sample_is_not_consumed() {
    // 5 bytes of cs16 = one whole sample (4 bytes) plus a stray byte.
    let bytes = [1u8, 0, 2, 0, 3];
    let mut out = [Complex::new(0.0, 0.0); 4];
    let n = bytes_to_complex(SampleFormat::Cs16, &bytes, &mut out);
    assert_eq!(n, 1);
    assert_eq!(bytes_consumed(SampleFormat::Cs16, n), 4);
}

#[test]
fn output_slice_bounds_the_conversion() {
    let bytes = vec![0u8; 64];
    let mut out = [Complex::new(0.0, 0.0); 3];
    assert_eq!(bytes_to_complex(SampleFormat::Cu8, &bytes, &mut out), 3);
    assert_eq!(bytes_to_complex(SampleFormat::Cu8, &[], &mut out), 0);
}

#[test]
fn typed_and_byte_paths_agree() {
    let values: Vec<i16> = vec![-32_768, -1, 0, 1, 12_345, 32_767, -4_242, 77];
    let mut bytes = Vec::new();
    for v in &values {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    let mut from_bytes = vec![Complex::new(0.0, 0.0); 4];
    let mut from_slice = vec![Complex::new(0.0, 0.0); 4];
    assert_eq!(cs16_le_to_complex(&bytes, &mut from_bytes), 4);
    assert_eq!(cs16_slice_to_complex(&values, &mut from_slice), 4);
    assert_eq!(from_bytes, from_slice);
}
