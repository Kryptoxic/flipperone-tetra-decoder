// Ported from Rust-TETRA-Decoder 12780f6, src/dsp/window.rs.
//! Window functions used by the FIR designs and the spectral estimator.
//!
//! Every window here is returned as `f64`. Windows are *design-time* objects —
//! they are evaluated once, at filter-construction or estimator-construction
//! time, never per sample — so the extra precision is free. Callers that apply a
//! window in a hot loop narrow it to `f32` once at construction.
//!
//! Two conventions coexist deliberately, because the two use sites want
//! different things:
//!
//! * **Symmetric** (`denominator = len - 1`): what `numpy.hamming` /
//!   `numpy.hanning` produce. Used for FIR tap design, where a symmetric window
//!   preserves the linear phase of a symmetric windowed-sinc prototype.
//! * **Periodic** (`denominator = len`): what `scipy.signal.get_window(...,
//!   fftbins=True)` produces. Used for spectral estimation, where the window is
//!   assumed to tile the (periodic) DFT record; the symmetric variant leaks
//!   slightly more.

use std::f64::consts::PI;

/// Symmetric Hamming window, matching `numpy.hamming`.
///
/// `w[i] = 0.54 - 0.46·cos(2πi / (len - 1))`.
///
/// `len <= 1` returns all-ones, as `numpy` does (avoiding a division
/// by zero).
#[must_use]
pub fn hamming(len: usize) -> Vec<f64> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let denom = (len - 1) as f64;
    (0..len)
        .map(|i| 0.54 - 0.46 * (2.0 * PI * i as f64 / denom).cos())
        .collect()
}

/// Symmetric Hann window, matching `numpy.hanning`.
///
/// `w[i] = 0.5 - 0.5·cos(2πi / (len - 1))`. See the module docs for when to
/// prefer [`hann_periodic`] instead. `len <= 1` returns all-ones.
#[must_use]
pub fn hann_symmetric(len: usize) -> Vec<f64> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let denom = (len - 1) as f64;
    (0..len)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / denom).cos())
        .collect()
}

/// Periodic ("DFT-even") Hann window, matching
/// `scipy.signal.get_window("hann", len)`.
///
/// `w[i] = 0.5 - 0.5·cos(2πi / len)`. This is the window
/// spectra want: the record is treated as one period of a periodic signal, and the
/// periodic form is the one whose spectrum is exactly three non-zero DFT bins
/// for an on-bin tone.
#[must_use]
pub fn hann_periodic(len: usize) -> Vec<f64> {
    if len == 0 {
        return Vec::new();
    }
    let denom = len as f64;
    (0..len)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / denom).cos())
        .collect()
}

/// Zeroth-order modified Bessel function of the first kind, `I₀(x)`.
///
/// Evaluated from the everywhere-convergent power series
/// `I₀(x) = Σₖ ((x/2)ᵏ / k!)²`, accumulated until the next term contributes
/// less than one part in 10¹⁸ of the running sum. For the arguments a Kaiser
/// window needs (`0 ≤ x ≤ β`, and β ≤ ~20 in practice) this converges in a few
/// dozen terms and is accurate to close to `f64` epsilon; it is not intended
/// for large `x`, where the series loses cancellation-free accuracy.
#[must_use]
pub fn bessel_i0(x: f64) -> f64 {
    let half_sq = (x / 2.0) * (x / 2.0);
    let mut term = 1.0_f64;
    let mut sum = 1.0_f64;
    let mut k = 1.0_f64;
    // 64 terms is far beyond convergence for |x| <= 20; the bound only stops a
    // runaway loop if a caller passes something pathological.
    while k < 64.0 {
        term *= half_sq / (k * k);
        sum += term;
        if term < sum * 1e-18 {
            break;
        }
        k += 1.0;
    }
    sum
}

/// Continuous Kaiser window evaluated at `t`, normalized so that the window
/// spans `t ∈ [-1, 1]`.
///
/// `w(t) = I₀(β·√(1 - t²)) / I₀(β)` for `|t| ≤ 1`, and `0` outside.
///
/// [`kaiser`] samples it.
///
/// `β` trades main-lobe width against side-lobe level; the classic design
/// relation is `β ≈ 0.1102·(A - 8.7)` for a stopband attenuation of `A` dB
/// (Kaiser's formula).
#[must_use]
pub fn kaiser_value(t: f64, beta: f64) -> f64 {
    if t.abs() > 1.0 {
        return 0.0;
    }
    let arg = beta * (1.0 - t * t).max(0.0).sqrt();
    bessel_i0(arg) / bessel_i0(beta)
}

/// Symmetric sampled Kaiser window of `len` points, matching `numpy.kaiser`.
///
/// Point `i` samples [`kaiser_value`] at `t = 2i/(len - 1) - 1`. `len <= 1`
/// returns all-ones.
#[must_use]
pub fn kaiser(len: usize, beta: f64) -> Vec<f64> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let denom = (len - 1) as f64;
    (0..len)
        .map(|i| kaiser_value(2.0 * i as f64 / denom - 1.0, beta))
        .collect()
}

#[cfg(test)]
#[path = "../../tests/unit/dsp/window/tests.rs"]
mod tests;
