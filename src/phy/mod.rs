// Ported from Rust-TETRA-Decoder 12780f6, src/phy/mod.rs.
//! The physical layer of one carrier: from samples to synchronised bursts.
//!
//! ```text
//! 72 ksps from dsp::channelise -> afc -> timing -> demod -> sync -> Burst
//! ```
//!
//! [`carrier`] joins these steps for one carrier, [`band`] for all carriers of a capture. [`burst`]
//! has the training sequences and layouts of EN 300 392-2 clause 9.4.4, [`frequency`] turns carrier
//! numbers into frequencies.
//!
//! No input or output, no globals, no clocks: everything is a function of the samples.

pub mod afc;
pub mod band;
pub mod burst;
pub mod carrier;
pub mod demod;
pub mod frequency;
pub mod sync;
pub mod timing;

use std::f32::consts::FRAC_1_SQRT_2;
use std::f64::consts::PI;

/// TETRA modulation symbol rate, in symbols per second.
///
/// EN 300 392-2 §5.2: the π/4-DQPSK modulation symbol rate is 18 000
/// symbols/s (2 bits per symbol → 36 kbit/s gross).
///
/// **Derived from [`crate::dsp::SYMBOL_RATE_HZ`]**, which is the single
/// canonical definition; the two layers only differ in type, because `dsp`
/// multiplies this by sample rates (`f64`) while `phy` counts symbols
/// (`u32`). The `const` assertion below makes the cast exact — if the `dsp`
/// value ever stopped being an integer, or changed, this file would fail to
/// compile rather than silently disagree with the front end.
pub const SYMBOL_RATE_HZ: u32 = crate::dsp::SYMBOL_RATE_HZ as u32;

/// Nominal TETRA RF carrier spacing / channel bandwidth, in hertz.
///
/// EN 300 392-2 §5.1: the standard channel raster is 25 kHz.
///
/// Derived from [`crate::dsp::CHANNEL_BANDWIDTH_HZ`]; see [`SYMBOL_RATE_HZ`]
/// for why the two types differ and how they are kept in step.
pub const CHANNEL_BANDWIDTH_HZ: u32 = crate::dsp::CHANNEL_BANDWIDTH_HZ as u32;

// The casts above truncate. Round-tripping back through `f64` proves both that
// the `dsp` constants are integral and that nothing was lost, so the two
// layers cannot drift apart without a compile error.
const _: () = assert!(SYMBOL_RATE_HZ as f64 == crate::dsp::SYMBOL_RATE_HZ);
const _: () = assert!(CHANNEL_BANDWIDTH_HZ as f64 == crate::dsp::CHANNEL_BANDWIDTH_HZ);

/// Bits carried by one π/4-DQPSK modulation symbol (a *dibit*).
///
/// EN 300 392-2 §5.2 / Table 5.1: each symbol encodes two bits as one of four
/// phase transitions.
pub const BITS_PER_SYMBOL: usize = 2;

/// Ideal π/4-DQPSK phase transitions, in radians, **indexed by symbol value**.
///
/// EN 300 392-2 Table 5.1 ("modulation symbol mapping"):
///
/// ```text
/// index 0: +π/4   bits (0, 0)
/// index 1: +3π/4  bits (0, 1)
/// index 2: -π/4   bits (1, 0)
/// index 3: -3π/4  bits (1, 1)
/// ```
pub const PHASE_TRANSITIONS_RAD: [f64; 4] = [PI / 4.0, 3.0 * PI / 4.0, -PI / 4.0, -3.0 * PI / 4.0];

/// The pair of bits carried by one symbol, in the order in which they are sent.
pub type Dibit = (u8, u8);

/// One demodulated π/4-DQPSK symbol, numbered 0..=3.
///
/// The number is the two bits of EN 300 392-2 Table 5.1, the first one worth 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Symbol {
    /// Phase transition **+π/4**; bits (0, 0); symbol value `0`.
    PiOver4 = 0,
    /// Phase transition **+3π/4**; bits (0, 1); symbol value `1`.
    ThreePiOver4 = 1,
    /// Phase transition **−π/4**; bits (1, 0); symbol value `2`.
    MinusPiOver4 = 2,
    /// Phase transition **−3π/4**; bits (1, 1); symbol value `3`.
    MinusThreePiOver4 = 3,
}

impl Symbol {
    /// All four symbols in ascending value order (index == symbol value).
    pub const ALL: [Symbol; 4] = [
        Symbol::PiOver4,
        Symbol::ThreePiOver4,
        Symbol::MinusPiOver4,
        Symbol::MinusThreePiOver4,
    ];

    /// Builds a symbol from its numeric value, returning `None` for `>= 4`.
    #[must_use]
    pub const fn from_value(value: u8) -> Option<Symbol> {
        match value {
            0 => Some(Symbol::PiOver4),
            1 => Some(Symbol::ThreePiOver4),
            2 => Some(Symbol::MinusPiOver4),
            3 => Some(Symbol::MinusThreePiOver4),
            _ => None,
        }
    }

    /// The symbol's numeric value (0..=3).
    #[must_use]
    pub const fn value(self) -> u8 {
        self as u8
    }

    /// The ideal differential phase transition for this symbol, in radians.
    ///
    /// EN 300 392-2 Table 5.1; see [`PHASE_TRANSITIONS_RAD`].
    #[must_use]
    pub fn phase_transition_rad(self) -> f64 {
        PHASE_TRANSITIONS_RAD[self as usize]
    }

    /// The symbol's two bits in (MSB, LSB) order — see [`symbol_to_bits`].
    #[must_use]
    pub const fn bits(self) -> Dibit {
        let value = self as u8;
        (value >> 1, value & 1)
    }
}

/// Converts a symbol to its two bits, in **(MSB, LSB)** order.
///
/// The most significant bit is sent first.
#[must_use]
pub const fn symbol_to_bits(symbol: Symbol) -> Dibit {
    symbol.bits()
}

/// Flattens a symbol stream into a bit stream, two bits per symbol, MSB first.
///
/// Convenience wrapper over [`symbol_to_bits`]; the
/// returned vector has two entries per input symbol (see
/// [`BITS_PER_SYMBOL`]), each `0` or `1`.
#[must_use]
pub fn symbols_to_bits(symbols: &[Symbol]) -> Vec<u8> {
    let mut bits = Vec::with_capacity(symbols.len() * BITS_PER_SYMBOL);
    for &symbol in symbols {
        let (msb, lsb) = symbol_to_bits(symbol);
        bits.push(msb);
        bits.push(lsb);
    }
    bits
}

/// The two bits decided from the turn between two symbols, and how sure each is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SymbolDecision {
    /// The nearest ideal phase transition.
    pub symbol: Symbol,
    /// Imaginary and real part of the turn between the two symbols, `z[k] * conj(z[k-1])`. The sign
    /// of the first decides the first bit and that of the second the second (table 5.1), positive
    /// for 0, and how large each is says how sure that bit is.
    pub soft: [f32; 2],
}

impl SymbolDecision {
    /// The decision that a turn exactly on its ideal place gives. `size` is the length of the turn,
    /// 1 for symbols of amplitude 1.
    #[must_use]
    pub fn new(symbol: Symbol, size: f32) -> Self {
        let (first, second) = symbol.bits();
        let soft = |bit| (1.0 - 2.0 * f32::from(bit)) * size * FRAC_1_SQRT_2;
        Self {
            symbol,
            soft: [soft(first), soft(second)],
        }
    }

    /// Stands in for a symbol that was not received. Its bits are 0 and mean nothing.
    pub const LOST: Self = Self {
        symbol: Symbol::PiOver4,
        soft: [0.0, 0.0],
    };

    /// The decided symbol's two bits, MSB first — see [`symbol_to_bits`].
    #[must_use]
    pub const fn bits(self) -> Dibit {
        self.symbol.bits()
    }
}

/// The hard decisions of a stream.
#[must_use]
pub fn decisions_to_symbols(decisions: &[SymbolDecision]) -> Vec<Symbol> {
    decisions.iter().map(|d| d.symbol).collect()
}

#[cfg(test)]
#[path = "../../tests/unit/phy/mod/tests.rs"]
mod tests;
