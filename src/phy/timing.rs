// Ported from Rust-TETRA-Decoder 12780f6, src/phy/timing.rs.
//! Symbol-timing recovery.
//!
//! [`GardnerSync`] is a closed-loop **Gardner** timing-error detector with a fractional
//! interpolator, which tracks clock offset *and* clock drift. It takes a **fractional** number of
//! samples per symbol, at least 2, because it needs a sample between two symbols. The channeliser
//! gives it 4.

use num_complex::Complex;

use crate::error::{Result, TetraEarError};
use crate::phy::SYMBOL_RATE_HZ;

/// Fractional-delay interpolation kernel used by [`GardnerSync`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Interpolator {
    /// Two-point linear interpolation.
    ///
    /// Cheapest, but its low-pass response attenuates and distorts the signal
    /// as `mu` approaches 0.5. Acceptable at high oversampling (≥ 8
    /// samples/symbol); use it only when cycles matter more than fidelity.
    Linear,
    /// Four-point cubic (Farrow) interpolation — the default.
    ///
    /// The classic piecewise-cubic Lagrange interpolator in Farrow form
    /// (Erup/Gardner/Harris). Coefficients, with `x[-1..=2]` the four samples
    /// around the strobe and `mu` the fractional delay in `[0, 1)`:
    ///
    /// ```text
    /// c3 = -x[-1]/6 + x[0]/2 - x[1]/2 + x[2]/6
    /// c2 =  x[-1]/2 - x[0]   + x[1]/2
    /// c1 = -x[-1]/3 - x[0]/2 + x[1]   - x[2]/6
    /// c0 =  x[0]
    /// y  = ((c3 * mu + c2) * mu + c1) * mu + c0
    /// ```
    ///
    /// It is exact at `mu = 0` (`y = x[0]`) and `mu = 1` (`y = x[1]`) and needs
    /// one sample of look-behind and two of look-ahead, which is why the loop
    /// buffers a few samples before it can strobe.
    #[default]
    CubicFarrow,
}

/// Tuning for [`GardnerSync`].
///
/// Build with [`GardnerConfig::new`] and adjust fields directly; the
/// constructor fills in defaults that are scaled to `samples_per_symbol` so the
/// loop behaves the same at 4, 8, or 133.33 samples/symbol.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GardnerConfig {
    /// Nominal samples per symbol, `>= 2.0`. May be fractional.
    pub samples_per_symbol: f64,
    /// Proportional loop gain, in *samples of timing correction per unit
    /// normalized error*.
    ///
    /// Default `samples_per_symbol / 40`. Rationale: for a Nyquist-shaped
    /// signal the power-normalized Gardner error has slope
    /// `2π / samples_per_symbol` per sample of timing offset, so a gain of
    /// `samples_per_symbol / (2π)` would be deadbeat — one symbol to null any
    /// offset. The default is `2π / 40 ≈ 16 %` of deadbeat, i.e. it removes
    /// about a sixth of the residual error per symbol: a first-order time
    /// constant of ~6 symbols, converging in a few tens of symbols while
    /// staying comfortably overdamped (with the default integral gain the loop
    /// damping factor is ≈ 2) so that noise on a single symbol cannot move the
    /// strobe far.
    pub proportional_gain: f64,
    /// Integral loop gain, correcting a persistent *clock-rate* error.
    ///
    /// Default `proportional_gain / 100`, i.e. a loop filter zero two decades
    /// below the proportional corner — slow enough not to fight the
    /// proportional term, fast enough to absorb a few-hundred-ppm crystal
    /// offset within a burst or two.
    pub integral_gain: f64,
    /// Interpolation kernel; see [`Interpolator`].
    pub interpolator: Interpolator,
    /// Largest fractional deviation of the recovered symbol period from
    /// nominal, e.g. `0.10` allows ±10 %.
    ///
    /// Bounds both the integrator and the per-symbol advance so a burst of
    /// noise cannot walk the loop off the signal. Default `0.10`.
    pub max_period_deviation: f64,
    /// Smoothing factor in `(0, 1]` for the averaged absolute timing error and
    /// the power estimate used to normalize it. Default `0.02`
    /// (≈ 50-symbol time constant).
    pub error_averaging: f64,
    /// Magnitude of the smoothed **signed** timing error below which
    /// [`GardnerSync::is_locked`] reports a lock. Default `0.05`.
    ///
    /// The signed average is the right lock criterion: it is the loop's
    /// residual *bias*, which goes to zero when the strobes are on the symbol
    /// instants. [`GardnerSync::average_abs_error`] cannot be used for this —
    /// it floors at the detector's data self-noise (typically 0.1–0.2 for
    /// pulse-shaped QPSK), because the Gardner error is data-dependent and
    /// only its *expectation* vanishes at perfect timing.
    pub lock_threshold: f64,
    /// How much slower the loop is while told to hold still, see [`GardnerSync::hold_still`].
    /// Default `1.0`: no slower.
    pub still_divisor: f64,
    /// Largest lasting error of the sampling clock that is believed, as a fraction. Default
    /// [`GardnerConfig::max_period_deviation`]. Noise pushes the estimate about when there is no
    /// signal, and it must not be far off when one appears.
    pub max_clock_error: f64,
    /// Symbols that must be emitted before a lock may be declared. Default
    /// `64`; prevents the "error is 0 because nothing has happened yet" false
    /// lock at start-up.
    pub lock_warmup_symbols: u64,
}

impl GardnerConfig {
    /// Default configuration for a given (possibly fractional) oversampling
    /// ratio.
    ///
    /// # Errors
    ///
    /// Returns [`TetraEarError::Dsp`] if `samples_per_symbol` is not finite or
    /// is below `2.0` — Gardner's detector needs a sample halfway between two
    /// symbol instants, which does not exist below two samples per symbol.
    pub fn new(samples_per_symbol: f64) -> Result<Self> {
        if !samples_per_symbol.is_finite() || samples_per_symbol < 2.0 {
            return Err(TetraEarError::Dsp(format!(
                "Gardner timing recovery needs >= 2.0 samples/symbol, got {samples_per_symbol}"
            )));
        }
        let proportional_gain = samples_per_symbol / 40.0;
        Ok(Self {
            samples_per_symbol,
            proportional_gain,
            integral_gain: proportional_gain / 100.0,
            interpolator: Interpolator::default(),
            max_period_deviation: 0.10,
            error_averaging: 0.02,
            lock_threshold: 0.05,
            still_divisor: 1.0,
            max_clock_error: 0.10,
            lock_warmup_symbols: 64,
        })
    }

    /// Default configuration derived from a sample rate and the TETRA symbol
    /// rate ([`SYMBOL_RATE_HZ`]).
    ///
    /// # Errors
    ///
    /// As [`GardnerConfig::new`]; a sample rate below 36 kHz cannot give two
    /// samples per TETRA symbol.
    pub fn for_sample_rate(sample_rate_hz: f64) -> Result<Self> {
        Self::new(sample_rate_hz / f64::from(SYMBOL_RATE_HZ))
    }
}

/// Streaming Gardner symbol-timing recovery with fractional interpolation.
///
/// # Detector
///
/// For symbol strobes `y[k]` and the interpolated mid-points `y[k - 1/2]`
/// between them, the Gardner timing-error detector is
///
/// ```text
/// e[k] = Re{ (y[k] - y[k-1]) * conj(y[k - 1/2]) }
/// ```
///
/// `e > 0` means the strobes are **late** and the loop shortens the next symbol
/// period. The detector is *decision-free* (no symbol decisions needed, so it
/// works before the demodulator locks) and **invariant to a static carrier
/// phase**: rotating every sample by `exp(jθ)` multiplies the product by
/// `exp(jθ) * exp(-jθ) = 1`. It is *not* invariant to a carrier **frequency**
/// offset, which rotates the mid-point relative to the strobes and biases the
/// error; run [`crate::phy::demod::estimate_frequency_offset_hz`] and correct
/// coarse offsets first.
///
/// # Loop filter
///
/// The raw error is normalized by a running estimate of the symbol power, so
/// the gains are amplitude-independent, then clamped to `[-1, 1]` so a single
/// outlier cannot kick the loop. A proportional-plus-integral filter turns it
/// into the next symbol period:
///
/// ```text
/// integral    += integral_gain * e_norm             (clamped to +/- deviation)
/// period       = nominal - (proportional_gain * e_norm + integral)
/// ```
///
/// clamped to `nominal * (1 +/- max_period_deviation)`. The loop advances by
/// half that period at a time, alternating symbol and mid-point strobes.
///
/// # Latency and buffering
///
/// The interpolator needs one sample before and two after each strobe, so the
/// loop holds back at most a handful of samples plus whatever the current
/// chunk did not complete. It emits symbols as soon as they are available; a
/// call can legitimately return zero symbols.
#[derive(Debug, Clone)]
pub struct GardnerSync {
    config: GardnerConfig,
    /// The last four samples, oldest first, widened to `f64` for interpolation headroom.
    history: [Complex<f64>; 4],
    /// How many of them have been filled since the start.
    filled: usize,
    /// Whether the loop is in its slow setting.
    still: bool,
    /// How far past the second sample of `history` the next strobe is.
    ///
    /// Measured from there and not from the start of a buffer, so that its rounding does not depend
    /// on how the caller cuts the signal into chunks.
    wait: f64,
    /// Advance applied to `wait` for the next symbol, in input samples.
    ///
    /// This is the *instantaneous* step: nominal period minus both loop-filter
    /// terms, so it carries the one-shot proportional nudge and is deliberately
    /// noisy. The reported clock estimate is
    /// [`GardnerSync::estimated_samples_per_symbol`], which uses the integrator
    /// alone.
    step: f64,
    /// Integrated (clock-rate) part of the loop filter, in samples/symbol.
    integral: f64,
    /// `true` when the next strobe is a mid-point rather than a symbol.
    next_is_midpoint: bool,
    previous_symbol: Option<Complex<f64>>,
    midpoint: Option<Complex<f64>>,
    last_error: f64,
    average_error: f64,
    average_abs_error: f64,
    power_estimate: f64,
    symbols_emitted: u64,
}

/// Floor on the power estimate, so an all-zero stretch cannot divide by zero.
const MIN_POWER: f64 = 1e-12;

impl GardnerSync {
    /// Creates a loop from an explicit configuration.
    ///
    /// # Errors
    ///
    /// Returns [`TetraEarError::Dsp`] if the configuration is unusable: a
    /// non-finite or sub-2.0 `samples_per_symbol`, a non-finite gain, or an
    /// `error_averaging` outside `(0, 1]`.
    pub fn new(config: GardnerConfig) -> Result<Self> {
        if !config.samples_per_symbol.is_finite() || config.samples_per_symbol < 2.0 {
            return Err(TetraEarError::Dsp(format!(
                "Gardner timing recovery needs >= 2.0 samples/symbol, got {}",
                config.samples_per_symbol
            )));
        }
        if !config.proportional_gain.is_finite() || !config.integral_gain.is_finite() {
            return Err(TetraEarError::Dsp(
                "Gardner loop gains must be finite".to_owned(),
            ));
        }
        if !config.error_averaging.is_finite()
            || config.error_averaging <= 0.0
            || config.error_averaging > 1.0
        {
            return Err(TetraEarError::Dsp(format!(
                "Gardner error_averaging must be in (0, 1], got {}",
                config.error_averaging
            )));
        }
        if !config.still_divisor.is_finite() || config.still_divisor < 1.0 {
            return Err(TetraEarError::Dsp(format!(
                "Gardner still_divisor must be at least 1, got {}",
                config.still_divisor
            )));
        }
        if !(0.0..1.0).contains(&config.max_clock_error) {
            return Err(TetraEarError::Dsp(format!(
                "Gardner max_clock_error must be in [0, 1), got {}",
                config.max_clock_error
            )));
        }
        if !config.max_period_deviation.is_finite()
            || config.max_period_deviation < 0.0
            || config.max_period_deviation >= 1.0
        {
            return Err(TetraEarError::Dsp(format!(
                "Gardner max_period_deviation must be in [0, 1), got {}",
                config.max_period_deviation
            )));
        }
        Ok(Self {
            step: config.samples_per_symbol,
            config,
            history: [Complex::new(0.0, 0.0); 4],
            filled: 0,
            still: false,
            wait: 0.0,
            integral: 0.0,
            next_is_midpoint: false,
            previous_symbol: None,
            midpoint: None,
            last_error: 0.0,
            average_error: 0.0,
            average_abs_error: 0.0,
            power_estimate: 0.0,
            symbols_emitted: 0,
        })
    }

    /// Creates a loop with default gains for a (possibly fractional)
    /// oversampling ratio.
    ///
    /// # Errors
    ///
    /// As [`GardnerConfig::new`].
    pub fn with_samples_per_symbol(samples_per_symbol: f64) -> Result<Self> {
        Self::new(GardnerConfig::new(samples_per_symbol)?)
    }

    /// The configuration in force.
    #[must_use]
    pub fn config(&self) -> &GardnerConfig {
        &self.config
    }

    /// Clears all history and returns the loop to its start-up state.
    ///
    /// Call after a retune or a dropped buffer; the recovered period estimate
    /// is deliberately reset to nominal too, because a gap invalidates it.
    pub fn reset(&mut self) {
        self.filled = 0;
        self.wait = 0.0;
        self.step = self.config.samples_per_symbol;
        self.integral = 0.0;
        self.next_is_midpoint = false;
        self.previous_symbol = None;
        self.midpoint = None;
        self.last_error = 0.0;
        self.average_error = 0.0;
        self.average_abs_error = 0.0;
        self.power_estimate = 0.0;
        self.symbols_emitted = 0;
    }

    /// The most recent normalized timing error, in `[-1, 1]`.
    ///
    /// Positive means the strobes were late.
    #[must_use]
    pub fn timing_error(&self) -> f64 {
        self.last_error
    }

    /// Smoothed **signed** timing error — the lock metric.
    ///
    /// This is the loop's residual bias. It converges to ~0 when the strobes
    /// sit on the symbol instants, because the Gardner detector's expectation
    /// is zero there, and is displaced in the direction of the timing error
    /// otherwise. [`GardnerSync::is_locked`] thresholds its magnitude.
    #[must_use]
    pub fn average_error(&self) -> f64 {
        self.average_error
    }

    /// Smoothed **absolute** timing error — a self-noise / signal-quality
    /// indicator, *not* a lock criterion.
    ///
    /// The Gardner error is data-dependent: even with perfect timing each
    /// individual `e[k]` is non-zero and only its mean vanishes. This average
    /// therefore floors at the detector's self-noise (typically 0.1–0.2 for
    /// pulse-shaped QPSK) and rises with additive noise and inter-symbol
    /// interference. Use it to compare link quality, and
    /// [`GardnerSync::average_error`] to decide lock.
    #[must_use]
    pub fn average_abs_error(&self) -> f64 {
        self.average_abs_error
    }

    /// The recovered symbol period, in input samples.
    ///
    /// Divide the input sample rate by this to get the recovered symbol rate;
    /// the deviation from [`GardnerConfig::samples_per_symbol`] is the sampling
    /// clock error between transmitter and receiver.
    ///
    /// Only the loop filter's **integral** term contributes. The proportional
    /// term is a one-shot phase nudge driven by a single (noisy) symbol, so
    /// including it would make this read jitter by several percent even on a
    /// perfectly locked, noise-free signal.
    #[must_use]
    pub fn estimated_samples_per_symbol(&self) -> f64 {
        self.config.samples_per_symbol - self.integral
    }

    /// Total symbols emitted since construction or [`GardnerSync::reset`].
    #[must_use]
    pub fn symbols_emitted(&self) -> u64 {
        self.symbols_emitted
    }

    /// Heuristic lock indicator.
    ///
    /// `true` once at least [`GardnerConfig::lock_warmup_symbols`] symbols have
    /// been emitted **and** the magnitude of [`GardnerSync::average_error`] is
    /// below [`GardnerConfig::lock_threshold`]. The warm-up requirement
    /// matters: at start-up the averaged error is 0 simply because nothing has
    /// been measured, which would otherwise read as a lock.
    ///
    /// This says only that the *timing* loop is tracking. It is not evidence of
    /// a TETRA signal — noise with any transition density will also settle.
    /// Burst-level confirmation is [`crate::phy::sync`]'s job.
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.symbols_emitted >= self.config.lock_warmup_symbols
            && self.average_error.abs() < self.config.lock_threshold
    }

    /// Feeds a chunk of samples and returns the symbols recovered from it.
    #[must_use]
    pub fn process(&mut self, samples: &[Complex<f32>]) -> Vec<Complex<f32>> {
        let estimate = (samples.len() as f64 / self.config.samples_per_symbol) as usize + 1;
        let mut out = Vec::with_capacity(estimate);
        self.process_into(samples, &mut out);
        out
    }

    /// Feeds a chunk of samples, appending recovered symbols to `out`.
    pub fn process_into(&mut self, samples: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        for sample in samples {
            self.push(*sample, &mut |symbol| out.push(symbol));
        }
    }

    /// How far past the newest sample the next symbol is due, in samples. Negative if it is before
    /// it. With the number of samples and of symbols, this tells the symbol clock, and the better
    /// the longer one counts.
    pub(crate) fn until_symbol(&self) -> f64 {
        // The strobe is `wait` past the second of the last four samples.
        let half = if self.next_is_midpoint {
            self.estimated_samples_per_symbol() / 2.0
        } else {
            0.0
        };
        self.wait - 2.0 + half
    }

    /// Slows the loop down, or lets it be fast again. Fast finds the symbols sooner. Slow is less
    /// disturbed by noise and fades, for when the symbols are known to have been found.
    pub fn hold_still(&mut self, still: bool) {
        self.still = still;
    }

    /// Feeds one sample. Close to two samples per symbol it can complete more than one strobe.
    pub fn push(&mut self, sample: Complex<f32>, out: &mut impl FnMut(Complex<f32>)) {
        self.history.rotate_left(1);
        self.history[3] = Complex::new(f64::from(sample.re), f64::from(sample.im));
        if self.filled < self.history.len() {
            self.filled += 1;
            if self.filled < self.history.len() {
                return;
            }
        } else {
            self.wait -= 1.0;
        }
        while self.wait < 1.0 {
            let value = self.interpolate(self.wait.max(0.0));
            if self.next_is_midpoint {
                self.midpoint = Some(value);
                self.next_is_midpoint = false;
            } else {
                if let (Some(previous), Some(midpoint)) = (self.previous_symbol, self.midpoint) {
                    let error = ((value - previous) * midpoint.conj()).re;
                    self.update_loop(error, value);
                } else if self.symbols_emitted == 0 {
                    // First symbol: no error is measurable yet, but seed the
                    // power estimate so the first real error is scaled right.
                    self.power_estimate = value.norm_sqr();
                }
                self.previous_symbol = Some(value);
                out(Complex::new(value.re as f32, value.im as f32));
                self.symbols_emitted = self.symbols_emitted.saturating_add(1);
                self.next_is_midpoint = true;
            }
            self.wait += self.step / 2.0;
        }
    }

    /// `lost` samples are missing before the next one. Goes on at the symbol clock as last known,
    /// and returns how many symbols passed unseen.
    pub fn skip(&mut self, lost: u64) -> u64 {
        if lost == 0 {
            return 0;
        }
        self.step = self.estimated_samples_per_symbol();
        let half = self.step / 2.0;
        let strobes = ((lost as f64 - self.wait) / half).ceil().max(0.0);
        self.wait += strobes * half - lost as f64;
        let strobes = strobes as u64;
        let symbols = if self.next_is_midpoint {
            strobes / 2
        } else {
            strobes.div_ceil(2)
        };
        self.next_is_midpoint ^= strobes % 2 == 1;
        // What was before cannot be compared with what comes after.
        self.previous_symbol = None;
        self.midpoint = None;
        symbols
    }

    /// Normalizes the raw detector output and advances the PI loop filter.
    fn update_loop(&mut self, raw_error: f64, symbol: Complex<f64>) {
        let alpha = self.config.error_averaging;
        self.power_estimate = (1.0 - alpha).mul_add(self.power_estimate, alpha * symbol.norm_sqr());

        let error = (raw_error / self.power_estimate.max(MIN_POWER)).clamp(-1.0, 1.0);
        self.last_error = error;
        self.average_error = (1.0 - alpha).mul_add(self.average_error, alpha * error);
        self.average_abs_error = (1.0 - alpha).mul_add(self.average_abs_error, alpha * error.abs());

        let nominal = self.config.samples_per_symbol;
        let bound = nominal * self.config.max_period_deviation;
        let slower = if self.still {
            self.config.still_divisor
        } else {
            1.0
        };
        let proportional = self.config.proportional_gain / slower;
        // Dividing by the square keeps the damping as it was.
        let integral = self.config.integral_gain / (slower * slower);
        let lasting = nominal * self.config.max_clock_error;
        self.integral = (self.integral + integral * error).clamp(-lasting, lasting);

        // e > 0 means "late", so subtract the correction to shorten the period.
        let correction = proportional.mul_add(error, self.integral);
        self.step = (nominal - correction).clamp(nominal - bound, nominal + bound);
    }

    /// The signal `mu` samples, from 0 to 1, past the second sample of the history.
    fn interpolate(&self, mu: f64) -> Complex<f64> {
        let [xm1, x0, x1, x2] = self.history;
        match self.config.interpolator {
            Interpolator::Linear => x0 * (1.0 - mu) + x1 * mu,
            Interpolator::CubicFarrow => {
                let c3 = -xm1 / 6.0 + x0 / 2.0 - x1 / 2.0 + x2 / 6.0;
                let c2 = xm1 / 2.0 - x0 + x1 / 2.0;
                let c1 = -xm1 / 3.0 - x0 / 2.0 + x1 - x2 / 6.0;
                ((c3 * mu + c2) * mu + c1) * mu + x0
            }
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/phy/timing/tests.rs"]
mod tests;
