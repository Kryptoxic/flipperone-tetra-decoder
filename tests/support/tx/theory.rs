//! The best a receiver can do.

/// Share of wrong bits with differential detection of π/4-DQPSK in white noise, with ideal timing,
/// filtering and frequency (Proakis, *Digital Communications*, DQPSK with Gray mapping):
///
/// `Q1(a, b) - I0(ab) exp(-(a² + b²) / 2) / 2`
pub fn dqpsk_bit_error_rate(ebn0_db: f64) -> f64 {
    let ratio = 10.0_f64.powf(ebn0_db / 10.0);
    let r = 0.5_f64.sqrt();
    let a = (2.0 * ratio * (1.0 - r)).sqrt();
    let b = (2.0 * ratio * (1.0 + r)).sqrt();
    // Q1(a, b) = exp(-(a² + b²) / 2) * sum over k >= 0 of (a / b)^k I_k(ab)
    let scale = (-(a * a + b * b) / 2.0).exp();
    let sum: f64 = (0..80).map(|k| (a / b).powi(k) * bessel_i(k, a * b)).sum();
    scale * (sum - bessel_i(0, a * b) / 2.0)
}

/// The Eb/N0 in decibels at which theory gives this share of wrong bits.
pub fn ebn0_for(bit_error_rate: f64) -> f64 {
    let (mut low, mut high) = (-5.0, 20.0);
    for _ in 0..60 {
        let middle = (low + high) / 2.0;
        if dqpsk_bit_error_rate(middle) > bit_error_rate {
            low = middle;
        } else {
            high = middle;
        }
    }
    low
}

/// The modified Bessel function of the first kind, by its series.
fn bessel_i(order: i32, x: f64) -> f64 {
    let half = x / 2.0;
    let mut term = (1..=order).fold(1.0, |t, k| t * half / f64::from(k));
    let mut sum = term;
    for k in 1..200 {
        term *= half * half / (f64::from(k) * f64::from(k + order));
        sum += term;
        if term < sum * 1e-16 {
            break;
        }
    }
    sum
}
