//! What happens to signals between the transmitters and the receiver's samples.

use std::f64::consts::TAU;

use num_complex::Complex;
use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::SeedableRng;

use super::{Modulator, SYMBOL_RATE, uniform};

/// Rayleigh fading with two paths, as in table 6.60.
#[derive(Clone, Copy, Debug)]
pub struct Fading {
    /// The largest Doppler shift, in hertz.
    pub doppler_hz: f64,
    /// How much later the second path arrives, in seconds.
    pub delay_s: f64,
    /// Mean power of the second path relative to the first, in decibels.
    pub second_db: f64,
}

impl Fading {
    /// Typical urban at 50 km/h: 20 Hz at 430 MHz.
    pub const TU50: Self = Self {
        doppler_hz: 20.0,
        delay_s: 5e-6,
        second_db: -22.3,
    };
    /// Hilly terrain at 200 km/h: 80 Hz at 430 MHz.
    pub const HT200: Self = Self {
        doppler_hz: 80.0,
        delay_s: 15e-6,
        second_db: -8.6,
    };
}

/// One transmitter as the receiver hears it.
#[derive(Clone, Debug)]
pub struct Carrier {
    signal: Modulator,
    offset_hz: f64,
    drift_hz_per_s: f64,
    start_symbols: f64,
    level_db: f64,
    phase: f64,
    fading: Option<Fading>,
}

impl Carrier {
    /// A steady carrier in the centre, at 0 dB, whose first symbol comes at time 0.
    pub fn new(signal: Modulator) -> Self {
        Self {
            signal,
            offset_hz: 0.0,
            drift_hz_per_s: 0.0,
            start_symbols: 0.0,
            level_db: 0.0,
            phase: 0.0,
            fading: None,
        }
    }

    /// Distance from the centre of the capture.
    pub fn offset(mut self, hz: f64) -> Self {
        self.offset_hz = hz;
        self
    }

    /// Change of the offset.
    pub fn drift(mut self, hz_per_s: f64) -> Self {
        self.drift_hz_per_s = hz_per_s;
        self
    }

    /// When symbol 0 comes, in symbols after the first sample. May be negative.
    pub fn start(mut self, symbols: f64) -> Self {
        self.start_symbols = symbols;
        self
    }

    /// Power relative to the carrier that the noise is measured against.
    pub fn level(mut self, db: f64) -> Self {
        self.level_db = db;
        self
    }

    /// Phase at time 0, in radians.
    pub fn phase(mut self, radians: f64) -> Self {
        self.phase = radians;
        self
    }

    /// Lets the carrier fade. The mean power stays the same.
    pub fn fading(mut self, fading: Fading) -> Self {
        self.fading = Some(fading);
        self
    }
}

/// Everything in one capture.
#[derive(Clone, Debug)]
pub struct Scene {
    rate: f64,
    carriers: Vec<Carrier>,
    ebn0_db: Option<f64>,
    clock_ppm: f64,
    dc: Complex<f64>,
    gain_steps: Vec<(f64, f64)>,
    eight_bit: Option<f64>,
    seed: u64,
}

impl Scene {
    /// An empty capture without noise.
    pub fn new(rate: f64) -> Self {
        Self {
            rate,
            carriers: Vec::new(),
            ebn0_db: None,
            clock_ppm: 0.0,
            dc: Complex::new(0.0, 0.0),
            gain_steps: Vec::new(),
            eight_bit: None,
            seed: 1,
        }
    }

    /// Adds a transmitter.
    pub fn carrier(mut self, carrier: Carrier) -> Self {
        self.carriers.push(carrier);
        self
    }

    /// White noise. A carrier at 0 dB then has this ratio of energy per bit to noise density.
    pub fn noise(mut self, ebn0_db: f64) -> Self {
        self.ebn0_db = Some(ebn0_db);
        self
    }

    /// The receiver's sample clock runs this much too fast. Offsets of carriers are unaffected:
    /// give them separately.
    pub fn clock(mut self, ppm: f64) -> Self {
        self.clock_ppm = ppm;
        self
    }

    /// A constant added to every sample. A carrier at 0 dB has an amplitude of about 1.
    pub fn dc(mut self, dc: Complex<f64>) -> Self {
        self.dc = dc;
        self
    }

    /// From `at_s` seconds on, the receiver amplifies by `db` in place of what it did before.
    pub fn gain(mut self, at_s: f64, db: f64) -> Self {
        self.gain_steps.push((at_s, db));
        self
    }

    /// Rounds to eight bits, as an RTL-SDR does. `full_scale` is the amplitude at which the
    /// converter clips.
    pub fn eight_bit(mut self, full_scale: f64) -> Self {
        self.eight_bit = Some(full_scale);
        self
    }

    /// Seed of the noise and the fading.
    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Starts the capture.
    pub fn stream(self) -> Stream {
        let mut rng = ChaCha8Rng::seed_from_u64(self.seed);
        let fades = self
            .carriers
            .iter()
            .map(|carrier| carrier.fading.map(|f| Fades::new(f, &mut rng)))
            .collect();
        // Half the energy of a symbol is a bit's. The density of the noise spread over the whole
        // rate gives its power in one sample; half of it goes to each of I and Q.
        let noise = self.ebn0_db.map_or(0.0, |db| {
            let density = 0.5 / 10.0_f64.powf(db / 10.0);
            (density * self.rate / SYMBOL_RATE / 2.0).sqrt()
        });
        Stream {
            scene: self,
            fades,
            noise,
            rng,
            spare: None,
            next: 0,
        }
    }

    /// The first `seconds` of the capture.
    pub fn take(self, seconds: f64) -> Vec<Complex<f32>> {
        let count = (seconds * self.rate).round() as usize;
        let mut samples = vec![Complex::new(0.0, 0.0); count];
        self.stream().fill(&mut samples);
        samples
    }
}

/// A capture being made, sample after sample.
#[derive(Clone, Debug)]
pub struct Stream {
    scene: Scene,
    fades: Vec<Option<Fades>>,
    /// Standard deviation of the noise in I and in Q.
    noise: f64,
    rng: ChaCha8Rng,
    spare: Option<f64>,
    next: u64,
}

impl Stream {
    /// Writes the next samples.
    pub fn fill(&mut self, out: &mut [Complex<f32>]) {
        // The clock of the receiver runs fast, so its samples are closer together.
        let interval = 1.0 / (self.scene.rate * (1.0 + self.scene.clock_ppm * 1e-6));
        for sample in out {
            let time = self.next as f64 * interval;
            self.next += 1;
            let mut sum = Complex::new(0.0, 0.0);
            for (carrier, fades) in self.scene.carriers.iter().zip(&mut self.fades) {
                let t = time * SYMBOL_RATE - carrier.start_symbols;
                let mut value = match fades {
                    None => carrier.signal.envelope(t),
                    Some(fades) => {
                        let gains = fades.at(time);
                        let late = fades.fading.delay_s * SYMBOL_RATE;
                        carrier.signal.envelope(t) * gains[0]
                            + carrier.signal.envelope(t - late) * gains[1]
                    }
                };
                let turns = (carrier.offset_hz + 0.5 * carrier.drift_hz_per_s * time) * time;
                value *= Complex::from_polar(1.0, carrier.phase + TAU * turns.fract());
                if carrier.level_db != 0.0 {
                    value *= 10.0_f64.powf(carrier.level_db / 20.0);
                }
                sum += value;
            }
            if self.noise > 0.0 {
                sum += Complex::new(self.normal(), self.normal()) * self.noise;
            }
            sum += self.scene.dc;
            let gain = self
                .scene
                .gain_steps
                .iter()
                .rev()
                .find(|(at, _)| *at <= time);
            if let Some((_, db)) = gain {
                sum *= 10.0_f64.powf(db / 20.0);
            }
            if let Some(full_scale) = self.scene.eight_bit {
                let convert = |x: f64| {
                    // Codes 0 to 255 with the middle at 127.5.
                    let code = (x / full_scale * 127.5 + 127.5).round().clamp(0.0, 255.0);
                    (code - 127.5) / 127.5
                };
                sum = Complex::new(convert(sum.re), convert(sum.im));
            }
            *sample = Complex::new(sum.re as f32, sum.im as f32);
        }
    }

    /// Passes over `count` samples, as a receiver that lost them does.
    pub fn skip(&mut self, count: u64) {
        self.next += count;
    }

    /// A number from the normal distribution, by the method of Box and Muller.
    fn normal(&mut self) -> f64 {
        if let Some(value) = self.spare.take() {
            return value;
        }
        let radius = (-2.0 * (1.0 - uniform(&mut self.rng)).ln()).sqrt();
        let (sin, cos) = (TAU * uniform(&mut self.rng)).sin_cos();
        self.spare = Some(radius * sin);
        radius * cos
    }
}

/// Sinusoids that together make up one Rayleigh path.
const WAVES: usize = 16;

/// The gains of the two paths over time. Each is a sum of waves from random directions, which
/// gives the classical Doppler spectrum of equation 6.19.
#[derive(Clone, Debug)]
struct Fades {
    fading: Fading,
    /// Doppler shift, phase, and amplitude of each wave, for each path.
    waves: [Vec<(f64, f64, f64)>; 2],
    /// Gains at the two ends of the interval last asked for: they change slowly.
    interval: i64,
    ends: [[Complex<f64>; 2]; 2],
}

/// Seconds between the instants at which the gains are worked out. In between they are joined by
/// straight lines.
const FADE_STEP: f64 = 50e-6;

impl Fades {
    fn new(fading: Fading, rng: &mut ChaCha8Rng) -> Self {
        let second = 10.0_f64.powf(fading.second_db / 10.0);
        let powers = [1.0 / (1.0 + second), second / (1.0 + second)];
        let waves = powers.map(|power| {
            let turn = uniform(rng);
            (0..WAVES)
                .map(|i| {
                    let direction = TAU * (i as f64 + turn) / WAVES as f64;
                    let shift = fading.doppler_hz * direction.cos();
                    (shift, TAU * uniform(rng), (power / WAVES as f64).sqrt())
                })
                .collect()
        });
        let mut fades = Self {
            fading,
            waves,
            interval: 0,
            ends: [[Complex::new(0.0, 0.0); 2]; 2],
        };
        fades.ends = [fades.exact(0), fades.exact(1)];
        fades
    }

    fn exact(&self, step: i64) -> [Complex<f64>; 2] {
        let time = step as f64 * FADE_STEP;
        [0, 1].map(|path| {
            self.waves[path]
                .iter()
                .map(|(shift, phase, amplitude)| {
                    Complex::from_polar(*amplitude, phase + TAU * shift * time)
                })
                .sum()
        })
    }

    fn at(&mut self, time: f64) -> [Complex<f64>; 2] {
        let place = time / FADE_STEP;
        let interval = place.floor() as i64;
        if interval != self.interval {
            self.interval = interval;
            self.ends = [self.exact(interval), self.exact(interval + 1)];
        }
        let mix = place - interval as f64;
        [0, 1].map(|path| self.ends[0][path] * (1.0 - mix) + self.ends[1][path] * mix)
    }
}
