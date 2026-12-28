//! Many carriers out of one capture, for the price of one Fourier transform.
//!
//! Every millisecond the last two milliseconds of the capture are transformed. The points of that
//! transform are 500 Hz apart. A carrier is the 144 points around its centre: multiplied by the
//! matched filter and transformed back, they are two milliseconds of that carrier at 72 ksps, four
//! samples per symbol, of which the second half is good. This is overlap-save filtering, done once
//! for all carriers. See `docs/PLAN.md` section 6.1.
//!
//! Nothing is allocated after a carrier has been added.

use std::sync::Arc;

use num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use super::rrc::{TETRA_ROLLOFF, rrc_taps};
use super::window::kaiser;
use crate::error::{Result, TetraEarError};

/// Distance between two places a carrier can be taken from, in hertz.
pub const BIN_HZ: u32 = 500;
/// Samples per second of an extracted carrier.
pub const CARRIER_RATE_HZ: u32 = 72_000;
/// Samples of a carrier that come out at once. They last one millisecond.
pub const BLOCK: usize = 72;

/// Points of the transform back.
const POINTS: usize = 2 * BLOCK;
/// The filter's centre. It must be a whole sample: half a sample more puts the decisions an eighth
/// of a symbol off and costs over 1 dB.
const CENTRE: usize = 36;
/// Taps of the matched filter. The circular convolution spoils one sample less than it has taps, and
/// the first `BLOCK` are thrown away, so 73 is the most it could have.
const TAPS: usize = 2 * CENTRE - 1;
/// Fades the filter out at its ends, which trades a little loss for less leakage from other channels.
const KAISER_BETA: f64 = 3.0;

/// Names a carrier in a [`Channeliser`]. Never used twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CarrierId(u32);

/// What comes out for one carrier.
#[derive(Debug, Clone, Copy)]
pub enum Piece<'a> {
    /// The next millisecond. Symbols have an amplitude of about that of the carrier in the capture.
    Samples(&'a [Complex<f32>; BLOCK]),
    /// The receiver lost samples around here. This many samples of the carrier are missing between
    /// the piece before and the one after. It may be 0: then the hole was short, and zeros fill it.
    Gap(u64),
}

#[derive(Debug, Clone, Copy)]
struct Tap {
    id: CarrierId,
    /// Which point is the centre. Negative below the centre of the capture.
    bin: i32,
    /// Quarter turns that continue the phase of the block before.
    quarters: u8,
}

/// Splits a capture into carriers.
#[derive(Clone)]
pub struct Channeliser {
    /// New samples per block.
    hop: usize,
    forward: Arc<dyn Fft<f32>>,
    back: Arc<dyn Fft<f32>>,
    /// The matched filter for each of the 144 points, from the lowest frequency up.
    mask: [Complex<f32>; POINTS],
    /// The last block and the one being filled.
    window: Vec<Complex<f32>>,
    /// How much of the second half of `window` is filled.
    filled: usize,
    points: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    carriers: Vec<Tap>,
    next_id: u32,
    /// Blocks since the start or the last loss that were received whole.
    whole: u32,
    /// Whether zeros stand in for lost samples in the block being filled.
    holed: bool,
    /// Sum of the spectra, in the order of the transform.
    power: Vec<f32>,
    summed: u32,
}

impl std::fmt::Debug for Channeliser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Channeliser")
            .field("rate_hz", &self.rate_hz())
            .field("carriers", &self.carriers)
            .finish_non_exhaustive()
    }
}

impl Channeliser {
    /// For a capture of `rate_hz` samples per second.
    ///
    /// # Errors
    ///
    /// If the rate is not a multiple of 1 kHz, or below 72 kHz.
    pub fn new(rate_hz: u32) -> Result<Self> {
        if rate_hz < CARRIER_RATE_HZ || !rate_hz.is_multiple_of(2 * BIN_HZ) {
            return Err(TetraEarError::Dsp(format!(
                "cannot split a capture of {rate_hz} samples per second: \
                 the rate must be a multiple of 1000 and at least {CARRIER_RATE_HZ}"
            )));
        }
        let size = (rate_hz / BIN_HZ) as usize;
        let mut planner = FftPlanner::new();
        let forward = planner.plan_fft_forward(size);
        let back = planner.plan_fft_inverse(POINTS);
        let scratch = forward
            .get_inplace_scratch_len()
            .max(back.get_inplace_scratch_len());
        let zero = Complex::new(0.0, 0.0);
        Ok(Self {
            hop: size / 2,
            forward,
            back,
            mask: mask(size)?,
            window: vec![zero; size],
            filled: 0,
            points: vec![zero; size],
            scratch: vec![zero; scratch],
            carriers: Vec::new(),
            next_id: 0,
            whole: 0,
            holed: false,
            power: vec![0.0; size],
            summed: 0,
        })
    }

    /// Samples per second of the capture.
    #[must_use]
    pub fn rate_hz(&self) -> u32 {
        self.hop as u32 * 2 * BIN_HZ
    }

    /// Starts to extract the carrier whose centre is `bin` times 500 Hz above the centre of the
    /// capture. `None` if that is outside.
    pub fn add(&mut self, bin: i32) -> Option<CarrierId> {
        if !self.holds(bin) {
            return None;
        }
        let id = CarrierId(self.next_id);
        self.next_id += 1;
        self.carriers.push(Tap {
            id,
            bin,
            quarters: 0,
        });
        Some(id)
    }

    /// Stops extracting a carrier. Does nothing if it is not there.
    pub fn remove(&mut self, id: CarrierId) {
        self.carriers.retain(|carrier| carrier.id != id);
    }

    /// Where a carrier is taken from now.
    #[must_use]
    pub fn bin(&self, id: CarrierId) -> Option<i32> {
        self.carriers.iter().find(|c| c.id == id).map(|c| c.bin)
    }

    fn holds(&self, bin: i32) -> bool {
        let half = self.hop as i32;
        (-half..half).contains(&bin)
    }

    /// Takes the next samples of the capture. Each time a millisecond is complete, `sink` gets it
    /// for every carrier.
    ///
    /// `sink` returns by how many bins to move that carrier from its next piece on, 0 for none. The
    /// phase of the signal stays continuous across the move. A move out of the capture is ignored,
    /// and [`Channeliser::bin`] tells.
    pub fn push(
        &mut self,
        mut samples: &[Complex<f32>],
        sink: &mut impl FnMut(CarrierId, Piece<'_>) -> i32,
    ) {
        while !samples.is_empty() {
            let take = samples.len().min(self.hop - self.filled);
            let (now, later) = samples.split_at(take);
            let start = self.hop + self.filled;
            self.window[start..start + take].copy_from_slice(now);
            self.filled += take;
            samples = later;
            if self.filled == self.hop {
                self.whole = if self.holed {
                    0
                } else {
                    self.whole.saturating_add(1)
                };
                self.holed = false;
                self.block(sink);
            }
        }
    }

    /// `lost` samples of the capture are missing before the next one pushed.
    ///
    /// Time goes on as if they had been received: what is left of the current millisecond is filled
    /// with zeros, whole milliseconds are reported as missing, and zeros fill the start of the next.
    pub fn gap(&mut self, lost: u64, sink: &mut impl FnMut(CarrierId, Piece<'_>) -> i32) {
        if lost == 0 {
            return;
        }
        let zero = Complex::new(0.0, 0.0);
        let room = self.hop - self.filled;
        let start = self.hop + self.filled;
        if lost < room as u64 {
            self.window[start..start + lost as usize].fill(zero);
            self.filled += lost as usize;
            self.holed = true;
            self.report(0, sink);
            return;
        }
        self.window[start..].fill(zero);
        self.whole = 0;
        self.block(sink);
        let lost = lost - room as u64;
        let blocks = lost / self.hop as u64;
        if blocks > 0 {
            self.window[..self.hop].fill(zero);
            for carrier in &mut self.carriers {
                if carrier.bin & 1 != 0 && blocks % 2 == 1 {
                    carrier.quarters = (carrier.quarters + 2) % 4;
                }
            }
        }
        self.report(blocks * BLOCK as u64, sink);
        let rest = (lost % self.hop as u64) as usize;
        self.window[self.hop..self.hop + rest].fill(zero);
        self.filled = rest;
        self.holed = rest > 0;
    }

    /// Adds up the spectrum of the capture since the last call into `power`, lowest frequency
    /// first, one value per 500 Hz, and starts anew. Returns how many blocks were averaged, one
    /// for every two milliseconds. With 0 there is nothing new, and `power` is untouched.
    pub fn take_spectrum(&mut self, power: &mut Vec<f32>) -> u32 {
        let blocks = std::mem::take(&mut self.summed);
        if blocks > 0 {
            // A tone of amplitude 1 then has a power of 1 in its bin.
            let scale = 1.0 / (blocks as f32 * self.window.len() as f32 * self.window.len() as f32);
            let (positive, negative) = self.power.split_at(self.hop);
            power.clear();
            power.extend(negative.iter().chain(positive).map(|p| p * scale));
            self.power.fill(0.0);
        }
        blocks
    }

    /// Transforms the window, hands out one millisecond per carrier, and makes room.
    fn block(&mut self, sink: &mut impl FnMut(CarrierId, Piece<'_>) -> i32) {
        self.points.copy_from_slice(&self.window);
        self.forward
            .process_with_scratch(&mut self.points, &mut self.scratch);
        // Every second block is enough: together they cover everything received.
        if self.whole >= 2 && self.whole.is_multiple_of(2) {
            self.add_spectrum();
        }
        let size = self.points.len();
        let mut out = [Complex::new(0.0, 0.0); POINTS];
        for index in 0..self.carriers.len() {
            let carrier = &mut self.carriers[index];
            // Bin -72 of the carrier goes to place 72 of the transform back, bin 0 to place 0.
            let first = (i64::from(carrier.bin) - BLOCK as i64).rem_euclid(size as i64) as usize;
            for i in 0..POINTS {
                let mut from = first + i;
                if from >= size {
                    from -= size;
                }
                out[(i + BLOCK) % POINTS] = self.points[from] * self.mask[i];
            }
            self.back.process_with_scratch(&mut out, &mut self.scratch);
            // The transform measures phase from the start of its window, which moves by half a
            // window each time: half a turn per block on odd bins.
            if carrier.bin & 1 != 0 {
                carrier.quarters = (carrier.quarters + 2) % 4;
            }
            let mut block = [Complex::new(0.0, 0.0); BLOCK];
            for (to, from) in block.iter_mut().zip(&out[BLOCK..]) {
                *to = turn(*from, carrier.quarters);
            }
            let moved = sink(carrier.id, Piece::Samples(&block));
            self.shift(index, moved);
        }
        self.window.copy_within(self.hop.., 0);
        self.filled = 0;
    }

    /// Tells every carrier that `missing` of its samples are.
    fn report(&mut self, missing: u64, sink: &mut impl FnMut(CarrierId, Piece<'_>) -> i32) {
        for index in 0..self.carriers.len() {
            let moved = sink(self.carriers[index].id, Piece::Gap(missing));
            self.shift(index, moved);
        }
    }

    fn shift(&mut self, index: usize, by: i32) {
        let wanted = self.carriers[index].bin.saturating_add(by);
        if by == 0 || !self.holds(wanted) {
            return;
        }
        let carrier = &mut self.carriers[index];
        carrier.bin = wanted;
        // The filter delays the signal by 36 samples, half a millisecond, in which each bin of the
        // move turns the phase by a quarter.
        carrier.quarters = (i32::from(carrier.quarters) - by).rem_euclid(4) as u8;
    }

    /// Adds the power of the current points, seen through a Hann window. In frequency that window
    /// is three points long, so it costs less here than on the samples, which must not have it.
    fn add_spectrum(&mut self) {
        let size = self.points.len();
        let hann = |low: Complex<f32>, mid: Complex<f32>, high: Complex<f32>| {
            // Twice the usual coefficients, so that a tone keeps its amplitude.
            (mid - (low + high) * 0.5).norm_sqr()
        };
        let points = &self.points;
        for (sum, three) in self.power[1..size - 1].iter_mut().zip(points.windows(3)) {
            *sum += hann(three[0], three[1], three[2]);
        }
        self.power[0] += hann(points[size - 1], points[0], points[1]);
        self.power[size - 1] += hann(points[size - 2], points[size - 1], points[0]);
        self.summed += 1;
    }
}

/// `value` times j to the power `quarters`. Exact, unlike a multiplication by a sine and a cosine.
fn turn(value: Complex<f32>, quarters: u8) -> Complex<f32> {
    match quarters {
        0 => value,
        1 => Complex::new(-value.im, value.re),
        2 => -value,
        _ => Complex::new(value.im, -value.re),
    }
}

/// The matched filter as 144 gains from -36 kHz to +35.5 kHz, for a forward transform of `size`
/// points.
fn mask(size: usize) -> Result<[Complex<f32>; POINTS]> {
    // The square-root raised cosine over 18 symbols, without its first and last tap.
    let pulse = rrc_taps(4, 18, TETRA_ROLLOFF)?;
    let pulse = &pulse[1..=TAPS];
    let taps: Vec<f64> = pulse
        .iter()
        .zip(kaiser(TAPS, KAISER_BETA))
        .map(|(tap, window)| f64::from(*tap) * window)
        .collect();
    // A symbol sent with energy 1 is to come out with amplitude 1. The pulse it was sent with has
    // an energy of 4 samples per symbol; the taps have one of 1.
    let peak: f64 = taps
        .iter()
        .zip(pulse)
        .map(|(tap, pulse)| tap * f64::from(*pulse))
        .sum();
    let energy: f64 = pulse.iter().map(|p| f64::from(*p).powi(2)).sum();
    let scale = energy.sqrt() / (peak * 2.0 * size as f64);

    let mut points = [Complex::new(0.0_f64, 0.0); POINTS];
    for (i, tap) in taps.iter().enumerate() {
        points[CENTRE - (TAPS - 1) / 2 + i].re = tap * scale;
    }
    FftPlanner::new()
        .plan_fft_forward(POINTS)
        .process(&mut points);
    Ok(std::array::from_fn(|i| {
        let point = points[(i + BLOCK) % POINTS];
        Complex::new(point.re as f32, point.im as f32)
    }))
}
