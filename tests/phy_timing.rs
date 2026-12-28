//! `phy::timing` with `phy::demod`: the loop locks on a π/4-DQPSK signal, and the symbols it
//! recovers decode to the bits that were sent. The module's own tests cover the loop alone.

use num_complex::Complex;

use tetra::dsp::rrc::TETRA_ROLLOFF;
use tetra::phy::Symbol;
use tetra::phy::demod::decide;
use tetra::phy::timing::GardnerSync;

/// Deterministic 32-bit LCG (Numerical Recipes constants), independent of
/// every other test file's copy.
struct Lcg(u32);

impl Lcg {
    fn new(seed: u32) -> Self {
        Self(seed)
    }

    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0
    }

    fn next_symbol(&mut self) -> Symbol {
        let value = u8::try_from((self.next_u32() >> 28) & 0x3).expect("2 bits fit in u8");
        Symbol::from_value(value).expect("value is masked to 0..=3")
    }
}

// ---------------------------------------------------------------------------
// GardnerSync locks on an oversampled pi/4-DQPSK stream and demodulates
// correctly through `phy::demod`
// ---------------------------------------------------------------------------

/// A raised-cosine pulse: the cascade of `dsp::rrc::tetra_matched_filter`
/// applied at both ends of a link (transmit shaping, receive matched
/// filter). Evaluated in closed form (continuous `tau`) so a *fractional*
/// timing offset can be modeled exactly, the way `dsp::rrc`'s own module
/// docs describe the matched pair's cascade behaving: zero ISI at
/// symbol-spaced lags away from the peak.
///
/// This is independent of, but numerically validated against, `dsp::rrc` in
/// `tests/dsp_rrc.rs` (`matched_filter_cascade_via_fir_filter_is_also_nyquist`
/// checks the FIR-filter cascade against exactly this shape).
fn raised_cosine(t: f64, beta: f64) -> f64 {
    use std::f64::consts::PI;
    if t.abs() < 1e-9 {
        return 1.0;
    }
    let denominator = 1.0 - (2.0 * beta * t) * (2.0 * beta * t);
    if denominator.abs() < 1e-6 {
        let t0 = 1.0 / (2.0 * beta);
        let sinc0 = (PI * t0).sin() / (PI * t0);
        return std::f64::consts::FRAC_PI_4 * sinc0;
    }
    let sinc = (PI * t).sin() / (PI * t);
    sinc * (PI * beta * t).cos() / denominator
}

/// Builds a genuine, differentially encoded π/4-DQPSK waveform (via the same
/// phase-accumulation `phy::demod`/`phy::mod` describe — see
/// `Symbol::phase_transition_rad`) shaped by the raised-cosine cascade above,
/// with pulse centres at `k * samples_per_symbol + offset` — `offset` is the
/// fractional timing phase `GardnerSync` has to find.
fn dqpsk_waveform(
    symbol_values: &[Symbol],
    samples_per_symbol: f64,
    offset: f64,
    start_phase: f64,
) -> Vec<Complex<f32>> {
    const SPAN: isize = 8;
    // Absolute carrier-phase point transmitted for each symbol (the same
    // accumulation `phy::demod::decide` takes apart).
    let mut phase = start_phase;
    let points: Vec<Complex<f64>> = std::iter::once(Complex::new(phase.cos(), phase.sin()))
        .chain(symbol_values.iter().map(|s| {
            phase += s.phase_transition_rad();
            Complex::new(phase.cos(), phase.sin())
        }))
        .collect();

    let total = (points.len() as f64 * samples_per_symbol) as usize + 32;
    let mut waveform = Vec::with_capacity(total);
    for n in 0..total {
        let position = (n as f64 - offset) / samples_per_symbol;
        let centre = position.round() as isize;
        let mut value = Complex::new(0.0_f64, 0.0);
        for k in (centre - SPAN)..=(centre + SPAN) {
            if k < 0 || k as usize >= points.len() {
                continue;
            }
            let tap = raised_cosine(position - k as f64, TETRA_ROLLOFF);
            value += points[k as usize] * tap;
        }
        waveform.push(Complex::new(value.re as f32, value.im as f32));
    }
    waveform
}

#[test]
fn gardner_locks_on_a_pi4_dqpsk_stream_and_demodulates_to_the_transmitted_dibits() {
    let sps = 8.0_f64;
    for &offset in &[0.0_f64, 1.3, 4.6, 6.9] {
        let mut rng = Lcg::new(0x1357_9BDF ^ (offset * 1000.0) as u32);
        let transmitted: Vec<Symbol> = (0..2000).map(|_| rng.next_symbol()).collect();
        let waveform = dqpsk_waveform(&transmitted, sps, offset, 0.0);

        let mut sync = GardnerSync::with_samples_per_symbol(sps).expect("valid ratio");
        let mut recovered_samples = Vec::new();
        for chunk in waveform.chunks(97) {
            sync.process_into(chunk, &mut recovered_samples);
        }
        assert!(
            sync.is_locked(),
            "offset {offset}: Gardner loop failed to lock"
        );
        assert!(
            recovered_samples.len() > 1_900,
            "offset {offset}: only {} symbols recovered",
            recovered_samples.len()
        );

        // The tail (after the loop has settled) must demodulate to the
        // transmitted dibits: this is the "locked AND decodes correctly"
        // check the inline Gardner suite does not make (it only checks
        // constellation-point proximity). `GardnerSync` does not document a
        // guaranteed sample-for-sample correspondence between its output
        // index and the input symbol index (lock-in can plausibly cost a
        // symbol or two at start-up), so the correct constant alignment
        // shift is found empirically — the point of this test is that
        // *some* small, constant shift gives near-perfect agreement, not
        // that the shift is exactly zero.
        let tail_recovered = &recovered_samples[recovered_samples.len() - 1500..];
        let decoded: Vec<Symbol> = tail_recovered
            .windows(2)
            .map(|two| decide(two[0], two[1]).symbol)
            .collect();

        // `decoded[i]` is hypothesized to correspond to
        // `transmitted[base_t + i + shift]`, where `base_t` aligns the two
        // sequences' tails at shift 0; search a small window of `shift` and
        // keep only the indices that stay in bounds for it.
        let base_t = transmitted.len() as i64 - decoded.len() as i64;
        let mut best_agreement = 0.0_f64;
        let mut best_shift = 0_i64;
        for shift in -8_i64..=8 {
            let mut agree = 0_usize;
            let mut compared = 0_usize;
            for (i, decoded_symbol) in decoded.iter().enumerate() {
                let t_index = base_t + i as i64 + shift;
                if t_index < 0 || t_index >= transmitted.len() as i64 {
                    continue;
                }
                compared += 1;
                if *decoded_symbol == transmitted[t_index as usize] {
                    agree += 1;
                }
            }
            if compared == 0 {
                continue;
            }
            let agreement = agree as f64 / compared as f64;
            if agreement > best_agreement {
                best_agreement = agreement;
                best_shift = shift;
            }
        }
        assert!(
            best_agreement > 0.99,
            "offset {offset}: best alignment (shift {best_shift}) only agrees {best_agreement:.4}"
        );
    }
}

#[test]
fn gardner_block_splitting_matches_a_single_shot_call_on_a_dqpsk_stream() {
    let sps = 8.0_f64;
    let mut rng = Lcg::new(0xFEED_FACE);
    let transmitted: Vec<Symbol> = (0..1200).map(|_| rng.next_symbol()).collect();
    let waveform = dqpsk_waveform(&transmitted, sps, 3.2, 0.5);

    let mut whole = GardnerSync::with_samples_per_symbol(sps).expect("valid ratio");
    let reference = whole.process(&waveform);

    for chunk_size in [1usize, 13, 500] {
        let mut chunked = GardnerSync::with_samples_per_symbol(sps).expect("valid ratio");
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
