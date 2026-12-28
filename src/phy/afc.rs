//! Following the frequency of a carrier.
//!
//! Between two symbols the phase turns by an odd multiple of π/4, plus what the frequency error
//! adds. The fourth power of that turn no longer depends on the data: its angle is π plus four
//! times the error's part. This measures errors of up to ±2.25 kHz, an eighth of the symbol rate.
//! What lies outside looks like an error 4.5 kHz away, which only the training sequences can tell:
//! see [`crate::phy::sync`].

use std::f64::consts::{PI, TAU};

use num_complex::Complex;

use super::SYMBOL_RATE_HZ;
use crate::dsp::channelise::{BIN_HZ, CARRIER_RATE_HZ};

/// Symbols of the first measurement. The correction is made at once.
const FIRST: u32 = 64;
/// Symbols of each later one.
const LATER: u32 = 128;
/// How much of what a later measurement finds is corrected. Two measurements out of three then
/// decide, and noise on a single one matters little.
const GAIN: f64 = 0.5;
/// The least agreement between the symbols of a measurement, from 0 to 1, for it to count. On noise
/// it is about `1 / sqrt(LATER)`, and passes this once in minutes.
const AGREEMENT: f64 = 0.27;
/// How far noise may pull the frequency away from where the carrier was last known to be, in hertz.
const REACH_HZ: f64 = 3_000.0;
/// Beyond this error it is better to take the carrier from another place in the capture, because
/// the matched filter sits off its centre.
const MOVE_ABOVE_HZ: f64 = 300.0;

/// The automatic frequency control of one carrier.
#[derive(Debug, Clone)]
pub struct Afc {
    /// Estimate of the carrier's distance from where the channeliser takes it, in hertz.
    offset_hz: f64,
    /// By how much the channeliser was asked to move, in bins.
    moved: i32,
    /// Total offset at which the carrier was last known to be.
    home_hz: f64,
    /// Turns one sample back by the estimated error, and its accumulated product.
    step: Complex<f64>,
    phasor: Complex<f64>,
    /// Sum of the fourth powers, each scaled to length 1.
    sum: Complex<f64>,
    count: u32,
    settled: bool,
}

impl Default for Afc {
    fn default() -> Self {
        Self::new()
    }
}

impl Afc {
    /// Assumes no error until told otherwise.
    #[must_use]
    pub fn new() -> Self {
        Self {
            offset_hz: 0.0,
            moved: 0,
            home_hz: 0.0,
            step: Complex::new(1.0, 0.0),
            phasor: Complex::new(1.0, 0.0),
            sum: Complex::new(0.0, 0.0),
            count: 0,
            settled: false,
        }
    }

    /// Takes the estimated error out of the next sample at 72 ksps.
    #[must_use]
    pub fn correct(&mut self, sample: Complex<f32>) -> Complex<f32> {
        let phasor = Complex::new(self.phasor.re as f32, self.phasor.im as f32);
        self.phasor *= self.step;
        sample * phasor
    }

    /// Learns from the turn between two corrected symbols, `z[k] * conj(z[k-1])`.
    pub fn observe(&mut self, turn: Complex<f32>) {
        let turn = Complex::new(f64::from(turn.re), f64::from(turn.im));
        let squared = turn * turn;
        let fourth = squared * squared;
        let length = fourth.norm();
        // Subtracting takes the π away.
        if length > 0.0 && length.is_finite() {
            self.sum -= fourth / length;
        }
        self.count += 1;
        if self.count < if self.settled { LATER } else { FIRST } {
            return;
        }
        // The product of many rotations drifts away from length 1.
        self.phasor /= self.phasor.norm();
        let agreement = self.sum.norm() / f64::from(self.count);
        if agreement >= AGREEMENT {
            let error = self.sum.arg() / 4.0 * f64::from(SYMBOL_RATE_HZ) / TAU;
            let gain = if self.settled { GAIN } else { 1.0 };
            let limit = (self.home_hz - REACH_HZ, self.home_hz + REACH_HZ);
            let moved = self.moved_hz();
            let total = (moved + self.offset_hz + gain * error).clamp(limit.0, limit.1);
            self.set(total - moved);
            self.settled = true;
        }
        self.sum = Complex::new(0.0, 0.0);
        self.count = 0;
    }

    /// How far the carrier is from where it was expected at the start, in hertz.
    #[must_use]
    pub fn total_hz(&self) -> f64 {
        self.moved_hz() + self.offset_hz
    }

    /// Whether anything has been measured yet.
    #[must_use]
    pub fn is_settled(&self) -> bool {
        self.settled
    }

    /// By how many bins the channeliser should move the carrier, 0 for not at all. The caller must
    /// do so before the next sample: the same amount has already been taken out of the correction.
    pub fn take_move(&mut self) -> i32 {
        if !self.settled || self.offset_hz.abs() <= MOVE_ABOVE_HZ {
            return 0;
        }
        let bins = (self.offset_hz / f64::from(BIN_HZ)).round() as i32;
        self.moved += bins;
        self.set(self.offset_hz - f64::from(bins) * f64::from(BIN_HZ));
        bins
    }

    /// The channeliser could not move that far.
    pub fn undo_move(&mut self, bins: i32) {
        self.moved -= bins;
        self.set(self.offset_hz + f64::from(bins) * f64::from(BIN_HZ));
    }

    /// Bursts are arriving, so this is the right frequency, and noise may pull it from here only.
    pub fn confirm(&mut self) {
        self.home_hz = self.total_hz();
    }

    /// The training sequences show that the symbols turn by `quarters` quarter turns too much: the
    /// loop sits on the wrong multiple of 4.5 kHz.
    pub fn correct_quarters(&mut self, quarters: u8) {
        let alias = f64::from(SYMBOL_RATE_HZ) / 4.0;
        let by = match quarters % 4 {
            1 => alias,
            3 => -alias,
            // Half a turn either way. The nearer to where the carrier was expected, the likelier.
            2 if self.total_hz() > 0.0 => -2.0 * alias,
            2 => 2.0 * alias,
            _ => return,
        };
        self.set(self.offset_hz + by);
        self.home_hz = self.total_hz();
        self.sum = Complex::new(0.0, 0.0);
        self.count = 0;
    }

    fn moved_hz(&self) -> f64 {
        f64::from(self.moved) * f64::from(BIN_HZ)
    }

    fn set(&mut self, offset_hz: f64) {
        self.offset_hz = offset_hz;
        let angle = -2.0 * PI * offset_hz / f64::from(CARRIER_RATE_HZ);
        self.step = Complex::from_polar(1.0, angle);
    }
}
