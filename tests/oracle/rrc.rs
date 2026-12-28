// Ported from Rust-TETRA-Decoder 12780f6, tools/VectorGen/src/rrc.rs.
//! Root-raised-cosine (RRC) filter tap design.
//!
//! Written independently of `src/dsp`, so that `dsp::rrc` can be checked
//! against these taps.
//!
//! # Formula
//!
//! The standard closed-form RRC impulse response (roll-off `β`, symbol
//! period `Ts = 1`, time `t` in symbol periods):
//!
//! ```text
//! h(0)                = 1 - β + 4β/π
//! h(±1/(4β))  (β > 0)  = (β/√2) [ (1+2/π) sin(π/(4β)) + (1-2/π) cos(π/(4β)) ]
//! h(t)        otherwise = [ sin(πt(1-β)) + 4βt cos(πt(1+β)) ] / [ πt (1 - (4βt)²) ]
//! ```
//!
//! This is the textbook RRC formula (e.g. Proakis & Salehi; matches GNU
//! Radio's `root_raised_cosine` design). `t` is sampled at `1/sps` symbol-period
//! steps, centered on the tap array.
//!
//! # Normalization
//!
//! Taps are scaled to **unit energy**: `sum(h[i]^2) == 1`. This is the
//! matched-filter convention (a filter and its time-reverse matched pair
//! multiply to a Nyquist pulse with the *same* total gain regardless of
//! `sps`/`span`), and is what the unit test below checks. Note this is
//! **not** unit DC gain — callers that need a specific transmit amplitude
//! must scale the convolved waveform themselves (`vector-gen` does this at
//! the output-normalization stage; see `format.rs`).
//!
//! # Length
//!
//! `num_taps = span * sps + 1` samples, symmetric about the center tap. Odd
//! when `span * sps` is even (the common case — e.g. `span=8, sps=16` gives
//! 129 taps), which keeps a single unambiguous center tap with integer-sample
//! group delay `(num_taps - 1) / 2`.

use std::f64::consts::{PI, SQRT_2};

/// TETRA's specified RRC roll-off factor (ETSI EN 300 392-2), used as the
/// tool's `--rolloff` default.
pub const TETRA_ROLLOFF: f64 = 0.35;

/// Design an RRC filter: `span` symbols wide, `sps` samples per symbol,
/// roll-off `rolloff` (`0.0..=1.0`), normalized to unit energy.
///
/// # Panics
///
/// Panics if `sps == 0` or `span == 0` (a zero-length filter is not
/// meaningful) — these are tool-invocation errors, not data-dependent, so a
/// panic (caught at the CLI boundary via `--sps`/`--span` validation) is
/// preferable to silently returning an empty/degenerate filter.
#[must_use]
pub fn rrc_taps(sps: usize, span: usize, rolloff: f64) -> Vec<f64> {
    assert!(sps > 0, "sps must be positive");
    assert!(span > 0, "span must be positive");
    assert!(
        (0.0..=1.0).contains(&rolloff),
        "rolloff must be in [0.0, 1.0]"
    );

    let num_taps = span * sps + 1;
    let center = (num_taps as f64 - 1.0) / 2.0;
    let mut taps: Vec<f64> = (0..num_taps)
        .map(|i| {
            let t = (i as f64 - center) / sps as f64;
            rrc_sample(t, rolloff)
        })
        .collect();

    let energy: f64 = taps.iter().map(|h| h * h).sum();
    let norm = energy.sqrt();
    for h in &mut taps {
        *h /= norm;
    }
    taps
}

/// Evaluate the RRC impulse response at one point in time, `t` in symbol
/// periods (`Ts = 1`). Handles the two removable singularities (`t == 0` and,
/// for `β > 0`, `|t| == 1/(4β)`) with their closed-form limits.
fn rrc_sample(t: f64, beta: f64) -> f64 {
    // Comparing against an epsilon (rather than exact equality) is required:
    // `t` and `1/(4*beta)` are each independently rounded floats, so they
    // essentially never compare bit-exact even when mathematically equal.
    const EPS: f64 = 1e-8;

    if t.abs() < EPS {
        1.0 - beta + 4.0 * beta / PI
    } else if beta > 0.0 && ((4.0 * beta * t).abs() - 1.0).abs() < EPS {
        (beta / SQRT_2)
            * ((1.0 + 2.0 / PI) * (PI / (4.0 * beta)).sin()
                + (1.0 - 2.0 / PI) * (PI / (4.0 * beta)).cos())
    } else {
        let num = (PI * t * (1.0 - beta)).sin() + 4.0 * beta * t * (PI * t * (1.0 + beta)).cos();
        let den = PI * t * (1.0 - (4.0 * beta * t).powi(2));
        num / den
    }
}

#[cfg(test)]
#[path = "../unit/vector_gen/rrc/tests.rs"]
mod tests;
