// Ported from Rust-TETRA-Decoder 12780f6, tests/error_display.rs.
//! Black-box coverage for `tetra::error::TetraEarError`.
//!
//! Pins the `thiserror` migration's "Display messages are unchanged" claim:
//! every variant's `to_string()` wording and `source()` behavior are part of
//! the crate's public error contract (both operators reading log output and
//! calling code that inspects `Error::source()` depend on it), so they're
//! asserted directly here rather than left to incidental coverage.

use std::error::Error;

use tetra::error::TetraEarError;

/// The number of [`TetraEarError`] variants as of this writing (`Sdr`,
/// `Dsp`, `Decode`, `Config`, `Audio`, `Voice`, `Io`). `TetraEarError` is
/// `#[non_exhaustive]`, so nothing here can force a *compile* failure when a
/// new variant is added from this out-of-crate integration test (the
/// standard `#[non_exhaustive]` restriction applies to `tests/**` the same
/// way it would to a downstream crate) — this constant is a manual tripwire
/// instead: bump it, and add the matching `cases`/`source()` entries below,
/// whenever `src/error.rs` gains or loses a variant.
const EXPECTED_VARIANT_COUNT: usize = 7;

#[test]
fn every_variant_has_the_expected_display_message() {
    let cases: Vec<(TetraEarError, &str)> = vec![
        (TetraEarError::device("x"), "sdr error: x"),
        (TetraEarError::Dsp("x".to_string()), "dsp error: x"),
        (TetraEarError::Decode("x".to_string()), "decode error: x"),
        (TetraEarError::Config("x".to_string()), "config error: x"),
        (TetraEarError::Audio("x".to_string()), "audio error: x"),
        (TetraEarError::Voice("x".to_string()), "voice error: x"),
        (
            TetraEarError::Io(std::io::Error::other("boom")),
            "io error: boom",
        ),
    ];
    assert_eq!(
        cases.len(),
        EXPECTED_VARIANT_COUNT,
        "cases should have exactly one entry per TetraEarError variant"
    );

    for (err, expected) in cases {
        assert_eq!(err.to_string(), expected, "variant: {err:?}");
    }
}

#[test]
fn only_the_io_variant_exposes_a_source() {
    assert!(
        TetraEarError::Io(std::io::Error::other("boom"))
            .source()
            .is_some(),
        "Io wraps an underlying std::io::Error and must expose it as source()"
    );

    assert!(TetraEarError::device("x").source().is_none());
    assert!(TetraEarError::Dsp("x".to_string()).source().is_none());
    assert!(TetraEarError::Decode("x".to_string()).source().is_none());
    assert!(TetraEarError::Config("x".to_string()).source().is_none());
    assert!(TetraEarError::Audio("x".to_string()).source().is_none());
    assert!(TetraEarError::Voice("x".to_string()).source().is_none());
}

/// `TetraEarError` must behave like a normal Rust error type from a caller's
/// perspective: implement `std::error::Error`, and be safely shareable
/// across threads (`Send + Sync`) so it can flow through channels/threads
/// elsewhere in the pipeline (SDR capture, decode workers, ...). This is a
/// compile-time assertion — if it stops compiling, the trait bound was lost.
fn assert_error_bounds<T: std::error::Error + Send + Sync + 'static>() {}

#[test]
fn tetra_ear_error_satisfies_standard_error_bounds() {
    assert_error_bounds::<TetraEarError>();
}
