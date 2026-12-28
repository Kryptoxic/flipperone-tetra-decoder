// Ported from Rust-TETRA-Decoder 12780f6, src/dsp/rrc.rs.
//! Root-raised-cosine (RRC) pulse shaping and matched filtering.
//!
//! # What the standard requires
//!
//! ETSI EN 300 392-2 §5.5 ("Modulation") specifies TETRA's air interface as
//! π/4-DQPSK at a **modulation symbol rate of 18 000 symbols/s** (§5.5.1;
//! 36 kbit/s gross over 2 bits per symbol), and the modulation filter
//! (§5.5.2) as a **square-root raised cosine**: the ideal symbol waveform is
//! the inverse Fourier transform of a square-root raised-cosine spectrum with
//! roll-off factor **α = 0.35** ([`TETRA_ROLLOFF`]).
//!
//! Splitting the raised-cosine response as a square root at each end of the
//! link is what makes the receive filter a *matched* filter: the transmitter
//! and receiver each apply `√RC`, their cascade is the full raised cosine, and
//! that cascade is Nyquist — zero inter-symbol interference at the ideal
//! sampling instants — while each half individually maximizes SNR against
//! additive white Gaussian noise.
//!
//! Occupied bandwidth follows directly: `18 kHz × (1 + 0.35) = 24.3 kHz`,
//! which is what fits TETRA into 25 kHz carrier spacing.
//!
//! # Impulse response
//!
//! With `τ = t / T_s` (time in symbol periods) and roll-off `β`:
//!
//! ```text
//!            sin(πτ(1 - β)) + 4βτ·cos(πτ(1 + β))
//!    h(τ) = -------------------------------------
//!                   πτ · (1 - (4βτ)²)
//! ```
//!
//! with two removable singularities handled analytically as limits:
//!
//! * `τ = 0`:        `h = 1 + β(4/π - 1)`
//! * `τ = ±1/(4β)`:  `h = (β/√2)·[(1 + 2/π)·sin(π/4β) + (1 - 2/π)·cos(π/4β)]`
//!
//! The usual `1/T_s` amplitude scale is dropped because the taps are
//! normalized afterwards anyway (see below). Both singularities are detected
//! by comparing against [`SINGULARITY_TOLERANCE`] rather than by exact float
//! equality: for `β = 0.35` the second singularity sits at
//! `τ = 1/1.4 = 0.714…`, which is *not* exactly representable and, for a
//! samples-per-symbol that happens to hit it, would otherwise evaluate `0/0`.
//!
//! # Tap count and span
//!
//! `rrc_taps(sps, span, β)` returns `span·sps + 1` taps — deliberately **odd**,
//! so that the response is symmetric about a real centre tap at `τ = 0` and the
//! group delay is exactly `span·sps/2` samples (an integer, hence a plain index
//! shift for downstream symbol timing rather than a fractional realignment).
//! The response spans `τ ∈ [-span/2, +span/2]`.
//!
//! [`channelise`](crate::dsp::channelise) uses 18 symbols, which leaves room for the
//! window that keeps neighbouring carriers out.
//!
//! # Normalization
//!
//! Taps are scaled to **unit energy** (`Σh² = 1`). Two consequences make this
//! the right choice for a receive matched filter:
//!
//! * The cascade of a unit-energy transmit RRC and the identical receive RRC
//!   has raised-cosine peak value `Σh² = 1`, so a symbol that entered the
//!   channel at amplitude `A` leaves the matched filter at amplitude `A` — the
//!   decision slicer needs no extra gain constant.
//! * Filter output noise power equals input noise power per unit bandwidth
//!   (`Σh² = 1`), so measured EVM and SNR before and after the matched filter
//!   are directly comparable.
//!
//! The alternative — unit DC gain, `Σh = 1` — is *not* used here, because for a matched filter
//! the meaningful invariant is energy, not DC response.

use crate::error::{Result, TetraEarError};

/// Root-raised-cosine roll-off factor for the TETRA air interface.
///
/// EN 300 392-2 §5.5: the modulation filter is a square-root raised cosine
/// with `α = 0,35`.
pub const TETRA_ROLLOFF: f64 = 0.35;

/// Distance from a removable singularity, in symbol periods, within which the
/// analytic limit is substituted for the closed form.
///
/// Chosen so that the substitution only ever triggers for a sample grid that
/// genuinely lands on the singularity (the nearest legitimate grid point is
/// `1/sps ≥ 1/64` away), while still absorbing the representation error of
/// `1/(4β)`.
pub const SINGULARITY_TOLERANCE: f64 = 1e-9;

/// Evaluates the (unnormalized) RRC impulse response at `tau` symbol periods.
///
/// See the module docs for the closed form and the two limits. `beta` must be
/// in `[0, 1]`; `beta == 0` degenerates to `sinc(τ)` and has no second
/// singularity.
fn rrc_impulse(tau: f64, beta: f64) -> f64 {
    use std::f64::consts::PI;

    if tau.abs() < SINGULARITY_TOLERANCE {
        return 1.0 + beta * (4.0 / PI - 1.0);
    }
    if beta > 0.0 && (1.0 - (4.0 * beta * tau).powi(2)).abs() < SINGULARITY_TOLERANCE {
        let arg = PI / (4.0 * beta);
        return (beta / std::f64::consts::SQRT_2)
            * ((1.0 + 2.0 / PI) * arg.sin() + (1.0 - 2.0 / PI) * arg.cos());
    }
    let numerator =
        (PI * tau * (1.0 - beta)).sin() + 4.0 * beta * tau * (PI * tau * (1.0 + beta)).cos();
    let denominator = PI * tau * (1.0 - (4.0 * beta * tau).powi(2));
    numerator / denominator
}

/// Designs root-raised-cosine taps.
///
/// Returns `span_symbols · samples_per_symbol + 1` taps, symmetric about the
/// centre and normalized to unit energy (`Σh² = 1`). See the module docs for
/// the impulse response, the singularity handling, and why unit *energy* is
/// the chosen normalization.
///
/// * `samples_per_symbol` — the sample rate divided by the symbol rate; 16 at
///   this crate's working rate of 288 kHz against 18 kBd.
/// * `span_symbols` — total width of the response in symbol periods.
/// * `rolloff` — `β` (= `α`); [`TETRA_ROLLOFF`] for TETRA.
///
/// # Errors
///
/// Returns [`TetraEarError::Dsp`] if `samples_per_symbol` or `span_symbols` is
/// zero, if their product is less than 2 (fewer than 3 taps carries no shaping
/// at all), or if `rolloff` is not a finite value in `[0, 1]`.
pub fn rrc_taps(samples_per_symbol: usize, span_symbols: usize, rolloff: f64) -> Result<Vec<f32>> {
    if samples_per_symbol == 0 {
        return Err(TetraEarError::Dsp(
            "RRC design needs samples_per_symbol >= 1".into(),
        ));
    }
    if span_symbols == 0 {
        return Err(TetraEarError::Dsp(
            "RRC design needs span_symbols >= 1".into(),
        ));
    }
    if !rolloff.is_finite() || !(0.0..=1.0).contains(&rolloff) {
        return Err(TetraEarError::Dsp(format!(
            "RRC roll-off {rolloff} must lie in [0, 1]"
        )));
    }
    let span_samples = span_symbols
        .checked_mul(samples_per_symbol)
        .ok_or_else(|| TetraEarError::Dsp("RRC span overflows the address space".into()))?;
    if span_samples < 2 {
        return Err(TetraEarError::Dsp(
            "RRC design needs span_symbols * samples_per_symbol >= 2".into(),
        ));
    }

    let numtaps = span_samples + 1;
    let center = span_samples as f64 / 2.0;
    let sps = samples_per_symbol as f64;
    let mut taps: Vec<f64> = (0..numtaps)
        .map(|i| rrc_impulse((i as f64 - center) / sps, rolloff))
        .collect();

    let energy: f64 = taps.iter().map(|h| h * h).sum();
    if energy <= 0.0 || !energy.is_finite() {
        return Err(TetraEarError::Dsp(
            "RRC design produced a degenerate impulse response".into(),
        ));
    }
    let scale = 1.0 / energy.sqrt();
    for tap in &mut taps {
        *tap *= scale;
    }
    Ok(taps.into_iter().map(|h| h as f32).collect())
}

#[cfg(test)]
#[path = "../../tests/unit/dsp/rrc/tests.rs"]
mod tests;
