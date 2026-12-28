// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/dsp/mod/tests.rs.
use super::*;

#[test]
fn occupied_bandwidth_fits_the_channel() {
    // EN 300 392-2 5.5: (1 + alpha) * symbol rate must fit in the carrier
    // spacing, which is the whole reason alpha is 0.35.
    let occupied = SYMBOL_RATE_HZ * (1.0 + TETRA_ROLLOFF);
    assert!(occupied < CHANNEL_BANDWIDTH_HZ);
    assert!((occupied - 24_300.0).abs() < 1e-9);
}
