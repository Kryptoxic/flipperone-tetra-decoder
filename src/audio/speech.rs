// Ported from Rust-TETRA-Decoder 12780f6, src/audio/speech.rs.
//! Making decoded TETRA speech easier to listen to.
//!
//! The codec delivers 8 kHz speech at 4.567 kbit/s, and the reference decoder's
//! output is played exactly as it comes out: no post-filter, whatever level the
//! talker's radio produced, and nothing above 4 kHz. [`SpeechEnhancer`] adds
//! what a handset would, for playback and for recordings. Recordings can also be
//! made without it, and are then the decoder's bit-exact output:
//!
//! 1. **Clean-up** — a pitch and formant post-filter, the standard companion of
//!    CELP codecs (Chen & Gersho, 1995; ITU-T G.729 §4.2). It pushes coding
//!    noise down between the harmonics and between the formants, where the
//!    speech does not mask it. The filters are derived from the decoded PCM, so
//!    the decoder is not involved.
//! 2. **Levelling** — a slow gain towards [`TARGET_LEVEL`], so quiet and loud
//!    radios play alike. It holds during pauses instead of lifting the noise.
//! 3. **Bandwidth extension** — a guess at the missing 4–7 kHz. The prediction
//!    residual is spectrally flat, so its mirror image above 4 kHz is a usable
//!    excitation; its loudness follows the speech below 4 kHz. This makes speech
//!    brighter. It is invented, not recovered: it cannot make an unclear word
//!    clearer.
//!
//! Output is always 16 kHz. With every stage off it is the input, interpolated.

use crate::dsp::fir::sinc;
use crate::dsp::window::hamming;

/// Sample rate of [`SpeechEnhancer`]'s output, in hertz.
pub const ENHANCED_SAMPLE_RATE: u32 = 16_000;

/// Level that [`SpeechProcessing::level`] steers active speech towards: RMS,
/// relative to full scale (-20 dBFS).
pub const TARGET_LEVEL: f32 = 0.1;

const INPUT_RATE: f32 = 8_000.0;
/// Everything adapts once per 10 ms.
const SUBFRAME: usize = 80;
/// Linear-prediction order; 10 is what the codec itself uses.
const ORDER: usize = 10;
/// Samples behind the subframe that filters and analysis look back at.
const HISTORY: usize = 160;
/// Pitch lags searched, in samples: 54 to 400 Hz.
const PITCH_LAGS: std::ops::RangeInclusive<usize> = 20..=147;

/// Formant post-filter `A(z/NUMERATOR) / A(z/DENOMINATOR)`.
const NUMERATOR: f32 = 0.65;
const DENOMINATOR: f32 = 0.75;
/// Strength of the pitch post-filter for perfectly periodic speech.
const PITCH_STRENGTH: f32 = 0.5;
/// Squared normalised correlation below which a subframe counts as unvoiced.
const VOICED_CORRELATION: f32 = 0.5;

/// RMS below which a subframe is a pause and does not steer the level.
const PAUSE_LEVEL: f32 = 0.002;
/// How far the level may be turned up (18 dB) or down (12 dB).
const LEVEL_GAIN: std::ops::RangeInclusive<f32> = 0.25..=8.0;
/// Highest sample magnitude after levelling, leaving room for the high band.
const PEAK_LIMIT: f32 = 0.85;

/// Length of both interpolation filters: 47 samples (3 ms) of delay.
const FIR_TAPS: usize = 95;

/// Which stages of a [`SpeechEnhancer`] are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeechProcessing {
    /// Reduce the codec's buzz and roughness.
    pub clean_up: bool,
    /// Play every talker at a similar loudness.
    pub level: bool,
    /// Add artificial brightness above 4 kHz.
    pub extend: bool,
}

impl SpeechProcessing {
    /// Every stage off: the decoder's output, interpolated.
    pub const OFF: Self = Self {
        clean_up: false,
        level: false,
        extend: false,
    };
}

impl Default for SpeechProcessing {
    fn default() -> Self {
        Self {
            clean_up: true,
            level: true,
            extend: true,
        }
    }
}

/// Streaming enhancer from 8 kHz decoder output to 16 kHz playback; see the
/// module docs.
#[derive(Debug, Clone)]
pub struct SpeechEnhancer {
    /// Asymmetric analysis window, peaking inside the current subframe.
    window: Vec<f32>,
    base_taps: Vec<f32>,
    high_taps: Vec<f32>,

    /// Decoded speech: [`HISTORY`] past samples, then the current subframe.
    speech: Vec<f32>,
    /// Residual of the formant numerator, same layout.
    residual: Vec<f32>,
    synthesis: [f32; ORDER],
    tilt: f32,
    clean_gain: f32,

    talker_level: f32,
    level_gain: f32,

    presence: HighPass,
    high_gain: f32,
    /// Last inputs of the two interpolation filters, at 8 kHz.
    base_line: Vec<f32>,
    high_line: Vec<f32>,
}

impl SpeechEnhancer {
    /// An enhancer at the start of a transmission.
    #[must_use]
    pub fn new() -> Self {
        let high_taps = lowpass(7_200.0)
            .iter()
            .zip(lowpass(4_100.0))
            .map(|(wide, low)| wide - low)
            .collect();
        let length = HISTORY + SUBFRAME;
        let rise = length - SUBFRAME / 2;
        let window = (0..length)
            .map(|n| {
                let phase = if n < rise {
                    (n as f32 + 0.5) / rise as f32
                } else {
                    (length as f32 - n as f32 - 0.5) / (length - rise) as f32
                };
                (std::f32::consts::FRAC_PI_2 * phase).sin().powi(2)
            })
            .collect();
        Self {
            window,
            // Half-band: every second output is an input sample, untouched.
            base_taps: lowpass(4_000.0),
            high_taps,
            speech: vec![0.0; length],
            residual: vec![0.0; length],
            synthesis: [0.0; ORDER],
            tilt: 0.0,
            clean_gain: 1.0,
            talker_level: TARGET_LEVEL,
            level_gain: 1.0,
            presence: HighPass::new(2_500.0),
            high_gain: 0.0,
            base_line: vec![0.0; FIR_TAPS / 2 + 1],
            high_line: vec![0.0; FIR_TAPS / 2 + 1],
        }
    }

    /// Forget the last transmission, so the next one starts clean.
    pub fn reset(&mut self) {
        self.speech.fill(0.0);
        self.residual.fill(0.0);
        self.synthesis = [0.0; ORDER];
        self.tilt = 0.0;
        self.clean_gain = 1.0;
        self.talker_level = TARGET_LEVEL;
        self.level_gain = 1.0;
        self.presence.state = [0.0; 2];
        self.high_gain = 0.0;
        self.base_line.fill(0.0);
        self.high_line.fill(0.0);
    }

    /// Enhance 8 kHz `pcm` and append twice as many 16 kHz samples to `output`.
    ///
    /// Stages may be switched between calls. Each keeps tracking the speech
    /// while it is off, so a switch does not click.
    pub fn process(&mut self, pcm: &[i16], stages: SpeechProcessing, output: &mut Vec<i16>) {
        output.reserve(2 * pcm.len());
        for block in pcm.chunks(SUBFRAME) {
            let mut decoded = [0.0; SUBFRAME];
            for (sample, &pcm) in decoded.iter_mut().zip(block) {
                *sample = f32::from(pcm) / 32_768.0;
            }
            self.subframe(&mut decoded[..block.len()], stages, output);
        }
    }

    fn subframe(&mut self, signal: &mut [f32], stages: SpeechProcessing, output: &mut Vec<i16>) {
        let length = signal.len();
        shift_in(&mut self.speech, signal);
        let correlation = self.autocorrelation();
        let predictor = levinson(&correlation);

        let cleaned = self.clean_up(length, &predictor);
        if stages.clean_up {
            signal.copy_from_slice(&cleaned[..length]);
        }
        self.level(signal, stages.level);

        let mut excitation = [0.0; SUBFRAME];
        self.high_band(signal, &mut excitation[..length], &correlation, &predictor);

        for (&base, &high) in signal.iter().zip(&excitation) {
            shift_in(&mut self.base_line, &[base]);
            shift_in(
                &mut self.high_line,
                &[if stages.extend { high } else { 0.0 }],
            );
            for phase in 0..2 {
                let sample = interpolate(&self.base_line, &self.base_taps, phase)
                    + interpolate(&self.high_line, &self.high_taps, phase);
                output.push((soft_limit(sample) * 32_767.0).round() as i16);
            }
        }
    }

    fn autocorrelation(&self) -> [f32; ORDER + 1] {
        let mut windowed = [0.0; HISTORY + SUBFRAME];
        for ((out, &x), &w) in windowed.iter_mut().zip(&self.speech).zip(&self.window) {
            *out = x * w;
        }
        let mut correlation = [0.0; ORDER + 1];
        for (lag, value) in correlation.iter_mut().enumerate() {
            *value = dot(&windowed[lag..], &windowed[..windowed.len() - lag]);
        }
        // White-noise correction, -40 dB: keeps the predictor well conditioned.
        correlation[0] = correlation[0] * 1.000_1 + 1e-9;
        correlation
    }

    /// The post-filtered version of the current subframe, at its own level.
    fn clean_up(&mut self, length: usize, predictor: &[f32; ORDER + 1]) -> [f32; SUBFRAME] {
        let numerator = expand(predictor, NUMERATOR);
        let denominator = expand(predictor, DENOMINATOR);

        let start = self.speech.len() - length;
        let mut fresh = [0.0; SUBFRAME];
        for (n, out) in fresh[..length].iter_mut().enumerate() {
            *out = predict(&self.speech, start + n, &numerator);
        }
        shift_in(&mut self.residual, &fresh[..length]);
        let (lag, pitch_gain) = self.pitch(length);

        // Coding noise is not the only thing the formant filter turns down: it
        // also tilts the spectrum, which a first-order filter compensates.
        let tilt = -0.2 * first_reflection(&numerator, &denominator).max(0.0);
        let mut cleaned = [0.0; SUBFRAME];
        for (n, out) in cleaned[..length].iter_mut().enumerate() {
            let at = start + n;
            let voiced =
                (self.residual[at] + pitch_gain * self.residual[at - lag]) / (1.0 + pitch_gain);
            let formant = voiced - dot(&denominator[1..], &self.synthesis);
            self.synthesis.rotate_right(1);
            self.synthesis[0] = formant;
            *out = formant + tilt * self.tilt;
            self.tilt = formant;
        }

        // Keep the loudness the decoder intended.
        let before = energy(&self.speech[start..]);
        let after = energy(&cleaned[..length]);
        let target = if after > 1e-9 {
            (before / after).sqrt().min(4.0)
        } else {
            1.0
        };
        let step = (target - self.clean_gain) / length as f32;
        for out in &mut cleaned[..length] {
            self.clean_gain += step;
            *out *= self.clean_gain;
        }
        cleaned
    }

    /// The pitch lag of the current subframe and how strongly to filter by it.
    fn pitch(&self, length: usize) -> (usize, f32) {
        let start = self.residual.len() - length;
        let current = &self.residual[start..];
        let mut best = (*PITCH_LAGS.start(), 0.0, 0.0);
        for lag in PITCH_LAGS {
            let past = &self.residual[start - lag..start - lag + length];
            let similarity = dot(current, past);
            let past_energy = energy(past);
            // Maximise similarity²/energy without dividing.
            if similarity > 0.0
                && past_energy > 0.0
                && similarity * similarity / past_energy > best.1
            {
                best = (
                    lag,
                    similarity * similarity / past_energy,
                    similarity / past_energy,
                );
            }
        }
        let (lag, explained, gain) = best;
        if explained > VOICED_CORRELATION * energy(current) {
            (lag, PITCH_STRENGTH * gain.min(1.0))
        } else {
            (lag, 0.0)
        }
    }

    fn level(&mut self, signal: &mut [f32], on: bool) {
        let level = (energy(signal) / signal.len() as f32).sqrt();
        if level > PAUSE_LEVEL && level > self.talker_level / 30.0 {
            // Follow a louder talker within ~20 ms, a quieter one over ~1.5 s.
            let rate = if level > self.talker_level {
                0.4
            } else {
                0.007
            };
            self.talker_level += rate * (level - self.talker_level);
        }
        let mut target = if on {
            // `talker_level` rides near the loud parts, a few dB above the mean.
            (1.5 * TARGET_LEVEL / self.talker_level).clamp(*LEVEL_GAIN.start(), *LEVEL_GAIN.end())
        } else {
            1.0
        };
        let peak = signal.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
        if on && peak * target > PEAK_LIMIT {
            target = PEAK_LIMIT / peak;
            self.level_gain = self.level_gain.min(target);
        }
        let step = (target - self.level_gain) / signal.len() as f32;
        for sample in signal {
            self.level_gain += step;
            *sample *= self.level_gain;
        }
    }

    /// The scaled 8 kHz excitation whose mirror image becomes the high band.
    fn high_band(
        &mut self,
        signal: &[f32],
        excitation: &mut [f32],
        correlation: &[f32; ORDER + 1],
        predictor: &[f32; ORDER + 1],
    ) {
        let start = self.speech.len() - signal.len();
        for (n, out) in excitation.iter_mut().enumerate() {
            *out = predict(&self.speech, start + n, predictor);
        }
        let presence: f32 = signal.iter().map(|&x| self.presence.step(x).powi(2)).sum();

        // How loud 4–7 kHz is relative to 2.5–4 kHz: far below in vowels,
        // rising as the spectrum tilts up in fricatives. Deliberately quieter
        // than in real wideband speech (about -9 and +10 dB): matching it
        // scored worse than adding nothing, because a guess that is too loud
        // hisses. Tuned by PESQ and DNSMOS on speech sent through the codec.
        let slope = correlation[1] / correlation[0];
        let relative_db = (-4.0 - 20.0 * slope).clamp(-24.0, -2.0);
        /// Share of the excitation's power that passes the high-band filter.
        const PASSED_POWER: f32 = 0.78;
        let target = (presence / (PASSED_POWER * energy(excitation) + 1e-9)).sqrt()
            * 10.0_f32.powf(relative_db / 20.0);
        let step = (target - self.high_gain) / signal.len() as f32;
        for out in excitation {
            self.high_gain += step;
            *out *= self.high_gain;
        }
    }
}

impl Default for SpeechEnhancer {
    fn default() -> Self {
        Self::new()
    }
}

/// A second-order Butterworth high-pass at the input rate.
#[derive(Debug, Clone)]
struct HighPass {
    b: [f32; 3],
    a: [f32; 2],
    state: [f32; 2],
}

impl HighPass {
    fn new(cutoff_hz: f32) -> Self {
        let k = (std::f32::consts::PI * cutoff_hz / INPUT_RATE).tan();
        let norm = 1.0 / (1.0 + std::f32::consts::SQRT_2 * k + k * k);
        Self {
            b: [norm, -2.0 * norm, norm],
            a: [
                2.0 * (k * k - 1.0) * norm,
                (1.0 - std::f32::consts::SQRT_2 * k + k * k) * norm,
            ],
            state: [0.0; 2],
        }
    }

    fn step(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.state[0];
        self.state[0] = self.b[1] * x - self.a[0] * y + self.state[1];
        self.state[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Append `new` to a fixed-length history, dropping the oldest samples.
fn shift_in(history: &mut [f32], new: &[f32]) {
    let keep = history.len() - new.len();
    history.copy_within(new.len().., 0);
    history[keep..].copy_from_slice(new);
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn energy(signal: &[f32]) -> f32 {
    dot(signal, signal)
}

/// `A(z)`'s output at `history[at]`.
fn predict(history: &[f32], at: usize, coefficients: &[f32; ORDER + 1]) -> f32 {
    coefficients
        .iter()
        .enumerate()
        .map(|(k, a)| a * history[at - k])
        .sum()
}

/// The prediction-error filter `A(z)`, with `A[0] = 1` (Levinson–Durbin).
fn levinson(correlation: &[f32; ORDER + 1]) -> [f32; ORDER + 1] {
    let mut a = [0.0; ORDER + 1];
    a[0] = 1.0;
    let mut error = correlation[0];
    for order in 1..=ORDER {
        let sum: f32 = (0..order).map(|k| a[k] * correlation[order - k]).sum();
        let reflection = -sum / error;
        if !reflection.is_finite() || reflection.abs() >= 1.0 {
            break; // Numerically exhausted: the filter so far is stable.
        }
        let previous = a;
        for k in 1..=order {
            a[k] = previous[k] + reflection * previous[order - k];
        }
        error *= 1.0 - reflection * reflection;
    }
    a
}

/// `A(z/factor)`: the same spectral envelope with wider peaks.
fn expand(predictor: &[f32; ORDER + 1], factor: f32) -> [f32; ORDER + 1] {
    let mut power = 1.0;
    predictor.map(|a| {
        let expanded = a * power;
        power *= factor;
        expanded
    })
}

/// The lag-one correlation of the formant filter's impulse response: positive
/// when the filter favours low frequencies.
fn first_reflection(numerator: &[f32; ORDER + 1], denominator: &[f32; ORDER + 1]) -> f32 {
    const RESPONSE: usize = 22;
    let mut response = [0.0; RESPONSE];
    for n in 0..RESPONSE {
        let direct = numerator.get(n).copied().unwrap_or(0.0);
        let feedback: f32 = (1..=ORDER.min(n))
            .map(|k| denominator[k] * response[n - k])
            .sum();
        response[n] = direct - feedback;
    }
    dot(&response[1..], &response[..RESPONSE - 1]) / energy(&response)
}

/// A windowed-sinc low-pass at the output rate with unit gain at DC.
fn lowpass(cutoff_hz: f64) -> Vec<f32> {
    let normalized = 2.0 * cutoff_hz / f64::from(ENHANCED_SAMPLE_RATE);
    let center = (FIR_TAPS / 2) as f64;
    hamming(FIR_TAPS)
        .iter()
        .enumerate()
        .map(|(n, w)| (normalized * sinc(normalized * (n as f64 - center)) * w) as f32)
        .collect()
}

/// One output of a 1:2 interpolation filter whose input history is `line`.
fn interpolate(line: &[f32], taps: &[f32], phase: usize) -> f32 {
    let sum: f32 = taps[phase..]
        .iter()
        .step_by(2)
        .zip(line.iter().rev())
        .map(|(tap, x)| tap * x)
        .sum();
    2.0 * sum
}

/// Identity up to 0.9, then bends towards full scale without reaching it.
fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.9;
    let over = x.abs() - KNEE;
    if over <= 0.0 {
        x
    } else {
        let room = 1.0 - KNEE;
        x.signum() * (KNEE + room * over / (over + room))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/audio/speech/tests.rs"]
mod tests;
