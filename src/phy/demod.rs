//! Differential detection of π/4-DQPSK, EN 300 392-2 clause 5 and table 5.1.
//!
//! The information is in the phase *change* from one symbol to the next. With
//! `d = z[k] * conj(z[k-1])`, the first bit is 1 when `Im(d) < 0` and the second when `Re(d) < 0`.
//! The phase of the carrier does not matter.

use num_complex::Complex;

use crate::phy::{Symbol, SymbolDecision};

/// Decides the two bits between two symbols.
///
/// Something that is not a number gives 0 with a value that says nothing:
/// [`Burst::soft`](crate::phy::burst::Burst::soft) counts it as unknown.
#[must_use]
pub fn decide(previous: Complex<f32>, current: Complex<f32>) -> SymbolDecision {
    let turn = current * previous.conj();
    let symbol = match (turn.im < 0.0, turn.re < 0.0) {
        (false, false) => Symbol::PiOver4,
        (false, true) => Symbol::ThreePiOver4,
        (true, false) => Symbol::MinusPiOver4,
        (true, true) => Symbol::MinusThreePiOver4,
    };
    SymbolDecision {
        symbol,
        soft: [turn.im, turn.re],
    }
}
