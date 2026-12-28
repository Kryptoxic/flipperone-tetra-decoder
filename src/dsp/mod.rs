// Derived from Rust-TETRA-Decoder 12780f6, src/dsp/mod.rs.
//! Signal processing on the capture as a whole: splitting it into carriers, and finding them.
//!
//! Pure functions of their input. What happens to one carrier afterwards is in [`crate::phy`].

pub mod channelise;
pub mod detect;
pub mod fir;
pub mod rrc;
pub mod window;

pub use rrc::{TETRA_ROLLOFF, rrc_taps};

/// Symbols per second, EN 300 392-2 clause 5.5: two bits each, 36 kbit/s gross.
pub const SYMBOL_RATE_HZ: f64 = 18_000.0;

/// Distance between carriers in hertz, EN 300 392-2 clause 5.2. The signal fills
/// `18 kHz * (1 + 0.35) = 24.3 kHz` of it.
pub const CHANNEL_BANDWIDTH_HZ: f64 = 25_000.0;

#[cfg(test)]
#[path = "../../tests/unit/dsp/mod/tests.rs"]
mod tests;
