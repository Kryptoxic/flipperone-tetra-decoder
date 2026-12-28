//! Bits to a complex envelope that can be evaluated at any instant.

use std::f64::consts::PI;
use std::sync::OnceLock;

use num_complex::Complex;

/// Roll-off of the modulation filter, clause 5.5.
const ROLL_OFF: f64 = 0.35;

/// The pulse is cut off this many symbols from its centre...
const REACH: usize = 16;
/// ...after fading out over the last few, so that the cut does not splash into other channels.
const FADE: f64 = 5.0;

/// Points per symbol in the table of the pulse. Straight lines between them are off by less than
/// one part in a hundred thousand.
const STEPS: usize = 1024;

/// The square-root raised cosine `g(t)`, the inverse transform of equation 5.4. `t` is in symbols,
/// and the energy is 1.
fn pulse(t: f64) -> f64 {
    let a = ROLL_OFF;
    let t = t.abs();
    let value = if t < 1e-9 {
        1.0 - a + 4.0 * a / PI
    } else if (t - 1.0 / (4.0 * a)).abs() < 1e-7 {
        let x = PI / (4.0 * a);
        a / 2.0_f64.sqrt() * ((1.0 + 2.0 / PI) * x.sin() + (1.0 - 2.0 / PI) * x.cos())
    } else {
        ((PI * t * (1.0 - a)).sin() + 4.0 * a * t * (PI * t * (1.0 + a)).cos())
            / (PI * t * (1.0 - (4.0 * a * t).powi(2)))
    };
    let edge = REACH as f64;
    let fade = if t >= edge {
        0.0
    } else if t > edge - FADE {
        0.5 * (1.0 + (PI * (t - (edge - FADE)) / FADE).cos())
    } else {
        1.0
    };
    value * fade
}

/// `table()[step][i]` is the pulse at `REACH - 1 - i + step / STEPS` symbols from its centre.
fn table() -> &'static Vec<[f64; 2 * REACH]> {
    static TABLE: OnceLock<Vec<[f64; 2 * REACH]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..=STEPS)
            .map(|step| {
                let fraction = step as f64 / STEPS as f64;
                std::array::from_fn(|i| pulse(REACH as f64 - 1.0 - i as f64 + fraction))
            })
            .collect()
    })
}

/// A modulated bit stream. Symbol `k` has its centre at time `k`, and symbol 0 is the phase
/// reference that comes before the first bits (clause 5.4).
#[derive(Clone, Debug)]
pub struct Modulator {
    /// `S(k)` as a multiple of π/4.
    phases: Vec<u8>,
}

impl Modulator {
    /// Modulates pairs of bits by table 5.1.
    pub fn new(bits: &[u8]) -> Self {
        assert!(bits.len().is_multiple_of(2), "two bits make a symbol");
        let mut phase = 0_u8;
        let mut phases = vec![phase];
        phases.extend(bits.as_chunks::<2>().0.iter().map(|pair| {
            phase = (phase + phase_step(pair[0], pair[1])) % 8;
            phase
        }));
        Self { phases }
    }

    /// The symbols, the reference included.
    pub fn len(&self) -> usize {
        self.phases.len()
    }

    /// `S(k)`, or `None` before the reference and after the end.
    pub fn symbol(&self, k: usize) -> Option<Complex<f64>> {
        let phase = *self.phases.get(k)?;
        Some(Complex::from_polar(1.0, f64::from(phase) * PI / 4.0))
    }

    /// The envelope `s(t)` of equation 5.3, with `t` in symbols. Each symbol has energy 1.
    pub fn envelope(&self, t: f64) -> Complex<f64> {
        let base = t.floor();
        let place = (t - base) * STEPS as f64;
        let row = place as usize;
        let mix = place - row as f64;
        let (low, high) = (&table()[row], &table()[(row + 1).min(STEPS)]);
        // Symbol `base - REACH + 1 + i` is `REACH - 1 - i + fraction` symbols ago.
        let first = base as i64 - REACH as i64 + 1;
        // Collected for each of the eight phases, and turned once at the end.
        let mut by_phase = [0.0_f64; 8];
        for i in 0..2 * REACH {
            let k = first + i as i64;
            if k < 0 {
                continue;
            }
            let Some(&phase) = self.phases.get(k as usize) else {
                break;
            };
            by_phase[usize::from(phase)] += low[i] + mix * (high[i] - low[i]);
        }
        let r = 0.5_f64.sqrt();
        let diagonal = [by_phase[1] - by_phase[5], by_phase[3] - by_phase[7]];
        Complex::new(
            by_phase[0] - by_phase[4] + r * (diagonal[0] - diagonal[1]),
            by_phase[2] - by_phase[6] + r * (diagonal[0] + diagonal[1]),
        )
    }
}

/// Table 5.1, as multiples of π/4 modulo 8.
pub fn phase_step(first: u8, second: u8) -> u8 {
    match (first, second) {
        (0, 0) => 1,
        (0, 1) => 3,
        (1, 1) => 5,
        (1, 0) => 7,
        _ => panic!("bits are 0 or 1"),
    }
}

/// The pair of bits that turns the phase by `step` times π/4.
pub fn bits_for_step(step: u8) -> [u8; 2] {
    match step % 8 {
        1 => [0, 0],
        3 => [0, 1],
        5 => [1, 1],
        7 => [1, 0],
        even => panic!("no pair of bits turns the phase by {even} times π/4"),
    }
}
