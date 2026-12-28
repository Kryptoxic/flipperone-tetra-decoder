//! Finding carriers in the averaged spectrum by their shape.
//!
//! This says "looks like TETRA": as wide as a TETRA carrier, with the rounded edges its filter
//! gives. Only a decoded synchronisation burst proves it.

use std::f64::consts::PI;

use super::channelise::BIN_HZ;
use super::rrc::TETRA_ROLLOFF;
use super::{CHANNEL_BANDWIDTH_HZ, SYMBOL_RATE_HZ};

/// A carrier's shape is compared over this many bins to each side: 12.5 kHz. Beyond that begins
/// the next channel, and what is there must not matter.
const REACH: usize = 25;
/// Two carriers are at least this far apart: 20 kHz.
const APART: usize = 40;
/// The noise floor is looked for in this many bins around a place: 400 kHz.
const FLOOR_WINDOW: usize = 800;
/// Bins between the places where the floor is worked out.
const FLOOR_STEP: usize = 50;
/// The share of bins that are taken to be noise alone. Low, for bands that are full of carriers.
const FLOOR_SHARE: f64 = 0.2;
/// Bins to each side of the centre that the receiver's own spike can fill: 1.5 kHz.
const SPIKE: usize = 3;

/// What passes for a carrier.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetectConfig {
    /// The least height over the noise floor, in decibels.
    pub min_strength_db: f32,
    /// The least [`Found::fit`].
    pub min_fit: f32,
}

impl Default for DetectConfig {
    /// A carrier 4 dB over the floor has an Eb/N0 of 1 dB or less, which nothing can decode.
    fn default() -> Self {
        Self {
            min_strength_db: 4.0,
            min_fit: 0.8,
        }
    }
}

/// Something that has the shape of a TETRA carrier.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    /// Its centre, relative to that of the capture.
    pub offset_hz: f64,
    /// Height of its flat top over the noise floor. About 3 dB more than Eb/N0.
    pub strength_db: f32,
    /// How well the shape fits, up to 1. A flat spectrum or a single spike gives about 0.
    pub fit: f32,
}

impl Found {
    /// The nearest place a [`Channeliser`](super::channelise::Channeliser) can take it from.
    #[must_use]
    pub fn bin(&self) -> i32 {
        (self.offset_hz / f64::from(BIN_HZ)).round() as i32
    }
}

/// Finds the carriers in a spectrum from
/// [`Channeliser::take_spectrum`](super::channelise::Channeliser::take_spectrum), lowest first.
///
/// It should be averaged over 100 ms or more. With less, noise distorts the shapes.
#[must_use]
pub fn find_carriers(power: &[f32], config: &DetectConfig) -> Vec<Found> {
    let size = power.len();
    if size <= 2 * REACH || power.iter().any(|p| !p.is_finite()) {
        return Vec::new();
    }
    let mut power: Vec<f64> = power.iter().map(|p| f64::from(*p)).collect();
    remove_spike(&mut power);
    let floor = noise_floor(&power);
    let shape = Shape::new();

    let fits: Vec<Option<Fit>> = (0..size)
        .map(|centre| {
            let range = centre.checked_sub(REACH)?..centre + REACH + 1;
            Some(shape.fit(power.get(range.clone())?, &floor[range]))
        })
        .collect();
    let mut places: Vec<(usize, Fit)> = fits
        .iter()
        .enumerate()
        .filter_map(|(centre, fit)| {
            let fit = (*fit)?;
            let strength = 10.0 * (1.0 + fit.level).log10();
            (fit.likeness >= f64::from(config.min_fit)
                && strength >= f64::from(config.min_strength_db))
            .then_some((centre, fit))
        })
        .collect();
    // The strongest first. Each rules out what is too close to it.
    places.sort_by(|a, b| b.1.score.total_cmp(&a.1.score));
    let mut kept: Vec<(usize, Fit)> = Vec::new();
    for (centre, fit) in places {
        if kept
            .iter()
            .all(|(other, _)| centre.abs_diff(*other) >= APART)
        {
            kept.push((centre, fit));
        }
    }
    kept.sort_by_key(|(centre, _)| *centre);

    let score = |centre: usize| fits.get(centre).copied().flatten().map(|fit| fit.score);
    kept.into_iter()
        .map(|(centre, fit)| {
            // The top of a parabola through the best place and its neighbours.
            let aside = match (score(centre - 1), score(centre + 1)) {
                (Some(low), Some(high)) if 2.0 * fit.score > low + high => {
                    (0.5 * (high - low) / (2.0 * fit.score - low - high)).clamp(-0.5, 0.5)
                }
                _ => 0.0,
            };
            Found {
                offset_hz: (centre as f64 - (size / 2) as f64 + aside) * f64::from(BIN_HZ),
                strength_db: (10.0 * (1.0 + fit.level).log10()) as f32,
                fit: fit.likeness as f32,
            }
        })
        .collect()
}

/// Many receivers put a spike in the centre of the capture. It would hide a carrier there, or be
/// taken for one, so the bins it fills get the level of those beside them.
fn remove_spike(power: &mut [f64]) {
    let centre = power.len() / 2;
    let mut beside: Vec<f64> = (SPIKE + 1..=2 * SPIKE + 1)
        .flat_map(|i| [power[centre - i], power[centre + i]])
        .collect();
    beside.sort_by(f64::total_cmp);
    let level = beside[beside.len() / 2];
    for value in &mut power[centre - SPIKE..=centre + SPIKE] {
        *value = value.min(level);
    }
}

/// The noise floor under each bin: a low percentile of what is around it, so that a band that
/// slopes does not matter.
fn noise_floor(power: &[f64]) -> Vec<f64> {
    let size = power.len();
    let mut sorted = Vec::with_capacity(FLOOR_WINDOW);
    let knots: Vec<f64> = (0..=size.div_ceil(FLOOR_STEP))
        .map(|knot| {
            let centre = knot * FLOOR_STEP;
            // The window keeps its width at the edges of the band.
            let start = centre
                .saturating_sub(FLOOR_WINDOW / 2)
                .min(size.saturating_sub(FLOOR_WINDOW));
            sorted.clear();
            sorted.extend_from_slice(&power[start..(start + FLOOR_WINDOW).min(size)]);
            sorted.sort_by(f64::total_cmp);
            // Never 0, since levels are divided by it.
            sorted[(sorted.len() as f64 * FLOOR_SHARE) as usize].max(f64::MIN_POSITIVE)
        })
        .collect();
    (0..size)
        .map(|bin| {
            let mix = (bin % FLOOR_STEP) as f64 / FLOOR_STEP as f64;
            let knot = bin / FLOOR_STEP;
            knots[knot] * (1.0 - mix) + knots[knot + 1] * mix
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
struct Fit {
    /// Height of the shape, in multiples of the floor.
    level: f64,
    /// Correlation of the spectrum with the shape, 1 if they are the same up to height.
    likeness: f64,
    /// How much of the shape is there. Highest where the shape is centred.
    score: f64,
}

/// The power spectrum of a TETRA carrier: a raised cosine, clause 5.5 of EN 300 392-2.
struct Shape {
    /// The shape minus its mean, so that a flat spectrum does not count.
    contrast: [f64; 2 * REACH + 1],
    /// The length of `contrast` as a vector, squared.
    energy: f64,
}

impl Shape {
    fn new() -> Self {
        let flat = SYMBOL_RATE_HZ * (1.0 - TETRA_ROLLOFF) / 2.0;
        let edge = SYMBOL_RATE_HZ * (1.0 + TETRA_ROLLOFF) / 2.0;
        debug_assert!(edge < CHANNEL_BANDWIDTH_HZ / 2.0);
        let shape: [f64; 2 * REACH + 1] = std::array::from_fn(|i| {
            let f = (i as f64 - REACH as f64).abs() * f64::from(BIN_HZ);
            let slope = ((f - flat) / (edge - flat)).clamp(0.0, 1.0);
            0.5 * (1.0 + (PI * slope).cos())
        });
        let mean = shape.iter().sum::<f64>() / shape.len() as f64;
        let contrast = shape.map(|s| s - mean);
        Self {
            contrast,
            energy: contrast.iter().map(|c| c * c).sum(),
        }
    }

    fn fit(&self, power: &[f64], floor: &[f64]) -> Fit {
        let (mut sum, mut squares, mut together) = (0.0, 0.0, 0.0);
        for ((power, floor), contrast) in power.iter().zip(floor).zip(&self.contrast) {
            let over = power / floor - 1.0;
            sum += over;
            squares += over * over;
            together += over * contrast;
        }
        let spread = squares - sum * sum / self.contrast.len() as f64;
        let level = (together / self.energy).max(0.0);
        let likeness = if spread > 0.0 {
            together / (spread * self.energy).sqrt()
        } else {
            0.0
        };
        Fit {
            level,
            likeness,
            score: together,
        }
    }
}
