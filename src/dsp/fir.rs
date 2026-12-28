// Ported from Rust-TETRA-Decoder 12780f6, src/dsp/fir.rs.
//! What filter designs have in common.

/// `sinc(x) = sin(πx) / (πx)`, with `sinc(0) = 1`.
///
/// Only exactly 0 needs the special case: the quotient is well conditioned everywhere else.
#[inline]
#[must_use]
pub fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        let pix = std::f64::consts::PI * x;
        pix.sin() / pix
    }
}

#[cfg(test)]
#[path = "../../tests/unit/dsp/fir/tests.rs"]
mod tests;
