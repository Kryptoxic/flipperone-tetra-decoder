use super::*;
use std::f64::consts::PI;

/// Deterministic LCG (Numerical Recipes constants) — no `rand` dependency.
struct Lcg(u32);

impl Lcg {
    fn new(seed: u32) -> Self {
        Self(seed)
    }

    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0
    }

    /// One of the four QPSK points, unit magnitude.
    fn next_qpsk(&mut self) -> Complex<f64> {
        let bits = (self.next_u32() >> 28) & 0x3;
        let re = if bits & 1 == 0 { 1.0 } else { -1.0 };
        let im = if bits & 2 == 0 { 1.0 } else { -1.0 };
        Complex::new(re, im) / std::f64::consts::SQRT_2
    }
}

/// Raised-cosine impulse response, `t` in symbols, roll-off `beta`.
///
/// A *full* raised cosine (not root) is used on purpose: it satisfies the
/// Nyquist criterion on its own, so a correctly timed strobe recovers the
/// transmitted symbol exactly and any residual error in the test is timing
/// error, not inter-symbol interference by construction.
fn raised_cosine(t: f64, beta: f64) -> f64 {
    if t.abs() < 1e-9 {
        return 1.0;
    }
    let denominator = 1.0 - (2.0 * beta * t) * (2.0 * beta * t);
    if denominator.abs() < 1e-6 {
        // Removable singularity at t = +/- 1 / (2 * beta); the limit of the
        // raised-cosine response there is (pi / 4) * sinc(1 / (2 * beta)).
        let t0 = 1.0 / (2.0 * beta);
        let sinc0 = (PI * t0).sin() / (PI * t0);
        return std::f64::consts::FRAC_PI_4 * sinc0;
    }
    let sinc = (PI * t).sin() / (PI * t);
    sinc * (PI * beta * t).cos() / denominator
}

/// Builds a raised-cosine-shaped QPSK waveform.
///
/// Pulse centres sit at `k * samples_per_symbol + offset`, so `offset` is
/// the timing phase the recovery loop has to find.
fn shaped_qpsk(
    symbol_count: usize,
    samples_per_symbol: f64,
    offset: f64,
    seed: u32,
) -> (Vec<Complex<f32>>, Vec<Complex<f64>>) {
    const SPAN: isize = 8; // symbols of pulse truncation either side
    let mut rng = Lcg::new(seed);
    let symbols: Vec<Complex<f64>> = (0..symbol_count).map(|_| rng.next_qpsk()).collect();
    let total = (symbol_count as f64 * samples_per_symbol) as usize + 16;
    let mut waveform = Vec::with_capacity(total);
    for n in 0..total {
        let position = (n as f64 - offset) / samples_per_symbol;
        let centre = position.round() as isize;
        let mut value = Complex::new(0.0_f64, 0.0);
        for k in (centre - SPAN)..=(centre + SPAN) {
            if k < 0 || k as usize >= symbols.len() {
                continue;
            }
            let tap = raised_cosine(position - k as f64, 0.35);
            value += symbols[k as usize] * tap;
        }
        waveform.push(Complex::new(value.re as f32, value.im as f32));
    }
    (waveform, symbols)
}

// -- interpolator -------------------------------------------------------

#[test]
fn cubic_farrow_reproduces_the_sample_grid() {
    let mut sync = GardnerSync::with_samples_per_symbol(4.0).expect("valid ratio");
    sync.history = [2.0, 3.0, 4.0, 5.0].map(|n| Complex::new(n, -n));
    assert!((sync.interpolate(0.0) - sync.history[1]).norm() < 1e-12);
    assert!((sync.interpolate(1.0) - sync.history[2]).norm() < 1e-12);
    // A cubic interpolator is exact on a cubic (here, a linear ramp).
    let midway = sync.interpolate(0.5);
    assert!((midway.re - 3.5).abs() < 1e-12);
    assert!((midway.im + 3.5).abs() < 1e-12);
}

#[test]
fn linear_interpolator_is_exact_on_a_ramp() {
    let mut config = GardnerConfig::new(4.0).expect("valid ratio");
    config.interpolator = Interpolator::Linear;
    let mut sync = GardnerSync::new(config).expect("valid config");
    sync.history = [1.0, 2.0, 3.0, 4.0].map(|n| Complex::new(n, 0.0));
    assert!((sync.interpolate(0.25).re - 2.25).abs() < 1e-12);
}

// -- Gardner loop -------------------------------------------------------

#[test]
fn gardner_rejects_impossible_configurations() {
    assert!(GardnerSync::with_samples_per_symbol(1.5).is_err());
    assert!(GardnerSync::with_samples_per_symbol(f64::NAN).is_err());
    assert!(GardnerConfig::for_sample_rate(1_000.0).is_err());
    assert!(GardnerConfig::for_sample_rate(288_000.0).is_ok());

    let mut config = GardnerConfig::new(8.0).expect("valid ratio");
    config.error_averaging = 0.0;
    assert!(GardnerSync::new(config).is_err());
    config.error_averaging = 0.02;
    config.max_period_deviation = 1.5;
    assert!(GardnerSync::new(config).is_err());
    config.max_period_deviation = 0.1;
    config.proportional_gain = f64::INFINITY;
    assert!(GardnerSync::new(config).is_err());
}

/// Mean distance from each recovered symbol to the nearest QPSK point.
///
/// With full raised-cosine shaping a correctly timed strobe lands exactly
/// on the constellation, so this doubles as a timing-accuracy metric.
fn tail_error(symbols: &[Complex<f32>], tail: usize) -> f64 {
    let start = symbols.len().saturating_sub(tail);
    let considered = &symbols[start..];
    let ideal = 1.0 / std::f64::consts::SQRT_2;
    let mut total = 0.0;
    for symbol in considered {
        let value = Complex::new(f64::from(symbol.re), f64::from(symbol.im));
        let nearest = Complex::new(
            if value.re >= 0.0 { ideal } else { -ideal },
            if value.im >= 0.0 { ideal } else { -ideal },
        );
        total += (value - nearest).norm();
    }
    total / considered.len() as f64
}

#[test]
fn gardner_converges_on_a_known_fractional_offset() {
    for &offset in &[0.0_f64, 0.37, 1.6, 3.4, 5.9, 7.25] {
        let (waveform, _) = shaped_qpsk(3_000, 8.0, offset, 0x1357_9BDF);
        let mut sync = GardnerSync::with_samples_per_symbol(8.0).expect("valid ratio");
        let mut symbols = Vec::new();
        for chunk in waveform.chunks(101) {
            sync.process_into(chunk, &mut symbols);
        }

        assert!(
            symbols.len() > 2_800,
            "offset {offset}: only {} symbols recovered",
            symbols.len()
        );
        let error = tail_error(&symbols, 500);
        assert!(
            error < 0.05,
            "offset {offset}: tail constellation error {error} (timing did not converge)"
        );
        assert!(
            sync.average_error().abs() < 0.03,
            "offset {offset}: residual timing bias {} (abs error {})",
            sync.average_error(),
            sync.average_abs_error()
        );
        assert!(sync.is_locked(), "offset {offset}: loop reported no lock");
        assert!(
            (sync.estimated_samples_per_symbol() - 8.0).abs() < 0.01,
            "offset {offset}: period drifted to {}",
            sync.estimated_samples_per_symbol()
        );
    }
}

#[test]
fn gardner_tracks_a_clock_rate_error() {
    // The transmitter clock is 0.5 % fast: 8.04 samples/symbol arrive while
    // the loop is configured for 8.0. The integrator must absorb it.
    let (waveform, _) = shaped_qpsk(4_000, 8.04, 2.0, 0x2468_ACE0);
    let mut sync = GardnerSync::with_samples_per_symbol(8.0).expect("valid ratio");
    let symbols = sync.process(&waveform);
    assert!(symbols.len() > 3_700);
    assert!(
        (sync.estimated_samples_per_symbol() - 8.04).abs() < 0.005,
        "recovered period {} should approach 8.04",
        sync.estimated_samples_per_symbol()
    );
    assert!(tail_error(&symbols, 500) < 0.08);
}

#[test]
fn gardner_is_invariant_to_a_static_carrier_phase() {
    let (waveform, _) = shaped_qpsk(1_500, 8.0, 3.4, 0x0BAD_F00D);
    let rotation = Complex::new((0.9_f64).cos(), (0.9_f64).sin());
    let rotated: Vec<Complex<f32>> = waveform
        .iter()
        .map(|s| {
            let value = Complex::new(f64::from(s.re), f64::from(s.im)) * rotation;
            Complex::new(value.re as f32, value.im as f32)
        })
        .collect();

    let mut plain = GardnerSync::with_samples_per_symbol(8.0).expect("valid ratio");
    let mut turned = GardnerSync::with_samples_per_symbol(8.0).expect("valid ratio");
    let a = plain.process(&waveform);
    let b = turned.process(&rotated);

    assert_eq!(a.len(), b.len());
    // The detector is *exactly* rotation-invariant in exact arithmetic;
    // here the rotated waveform is rounded back to f32, so agreement is
    // limited by that quantization rather than by the algorithm.
    assert!(
        (plain.estimated_samples_per_symbol() - turned.estimated_samples_per_symbol()).abs() < 1e-3
    );
    assert!((plain.average_abs_error() - turned.average_abs_error()).abs() < 1e-3);
    assert!((plain.average_error() - turned.average_error()).abs() < 1e-3);
}

#[test]
fn gardner_chunking_does_not_change_the_result() {
    let (waveform, _) = shaped_qpsk(1_200, 8.0, 5.1, 0xFEED_FACE);
    let mut whole = GardnerSync::with_samples_per_symbol(8.0).expect("valid ratio");
    let reference = whole.process(&waveform);

    for chunk_size in [1_usize, 7, 64, 999] {
        let mut chunked = GardnerSync::with_samples_per_symbol(8.0).expect("valid ratio");
        let mut symbols = Vec::new();
        for chunk in waveform.chunks(chunk_size) {
            chunked.process_into(chunk, &mut symbols);
        }
        assert_eq!(symbols.len(), reference.len(), "chunk size {chunk_size}");
        for (a, b) in symbols.iter().zip(&reference) {
            assert!((a - b).norm() < 1e-6, "chunk size {chunk_size}");
        }
    }
}

#[test]
fn gardner_starts_unlocked_and_resets_cleanly() {
    let mut sync = GardnerSync::with_samples_per_symbol(8.0).expect("valid ratio");
    assert!(!sync.is_locked(), "a fresh loop must not claim a lock");
    assert_eq!(sync.symbols_emitted(), 0);

    let (waveform, _) = shaped_qpsk(600, 8.0, 3.4, 1);
    let symbols = sync.process(&waveform);
    assert!(!symbols.is_empty());
    assert!(sync.symbols_emitted() > 0);

    sync.reset();
    assert_eq!(sync.symbols_emitted(), 0);
    assert!(!sync.is_locked());
    assert!(sync.timing_error().abs() < f64::EPSILON);
    assert!(sync.average_error().abs() < f64::EPSILON);
    assert!(sync.average_abs_error().abs() < f64::EPSILON);
    assert!((sync.estimated_samples_per_symbol() - 8.0).abs() < f64::EPSILON);
}

#[test]
fn gardner_handles_fractional_oversampling() {
    // 2.4 MHz / 18 kHz = 133.33...: not a whole number.
    let ratio = 2_400_000.0 / f64::from(SYMBOL_RATE_HZ);
    let (waveform, _) = shaped_qpsk(400, ratio, 40.0, 0x3141_5926);
    let mut sync = GardnerSync::with_samples_per_symbol(ratio).expect("valid ratio");
    let symbols = sync.process(&waveform);
    assert!(symbols.len() > 380, "recovered {} symbols", symbols.len());
    assert!(tail_error(&symbols, 100) < 0.1);
}

#[test]
fn gardner_survives_an_all_zero_stream() {
    let mut sync = GardnerSync::with_samples_per_symbol(8.0).expect("valid ratio");
    let symbols = sync.process(&[Complex::new(0.0_f32, 0.0); 4_000]);
    assert!(!symbols.is_empty());
    for symbol in &symbols {
        assert!(symbol.re.is_finite() && symbol.im.is_finite());
    }
    assert!(sync.estimated_samples_per_symbol().is_finite());
}
