// Ported from Rust-TETRA-Decoder 12780f6, tests/sdr_seam.rs.
//! Coverage of the SDR seam's surface types — parsing, capability math, and
//! the graceful-degradation contract of `enumerate_all()`/`open()`.
//!
//! `src/sdr/mod.rs` already carries thorough inline `#[cfg(test)]` coverage
//! for these types (round-trips, snapping, `DeviceArgs`); this file adds the
//! integration-level checks that only make sense from outside the crate:
//! additional aliases/rejection cases, and — the important one — pinning what
//! happens when a hardware backend is asked to enumerate or open.
//!
//! The tests below are written to hold on **both** an SDK-less CI machine
//! (the primary target: no device is ever plugged in, so enumeration is
//! empty and opening a bogus device fails with a message naming the missing
//! vendor library) **and** a machine that genuinely has vendor SDKs and/or
//! radios attached (a maintainer's desk). Runtime hardware/library presence
//! is probed exactly **once per process**, via the same public
//! `enumerate_backend` production code uses, and shared by every test below
//! (see `HARDWARE_PROBE`) — `cargo test`'s concurrent test execution means
//! two independent live enumeration calls a few microseconds apart can
//! disagree about the same live USB device, which a single cached probe
//! removes outright rather than papering over. Only the specific assertions
//! a real device invalidates are softened — logged via `eprintln!` rather
//! than silently skipped, and never by opening the device (the rule is:
//! real-hardware exercise stays in `tests/sdr_hw.rs` behind `#[ignore]` +
//! `TETRA_HW_TESTS=1`) — while the invariants that hold in both worlds
//! (no panics, `TetraEarError::Sdr` on failure) stay unconditional.

use std::sync::{LazyLock, Mutex, MutexGuard};

use tetra::error::TetraEarError;
use tetra::sdr::{Backend, DeviceArgs, DeviceInfo, Gain, GainSupport, SampleFormat};

// ---------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------

#[test]
fn backend_from_str_accepts_every_documented_alias() {
    for (text, want) in [
        ("rtlsdr", Backend::RtlSdr),
        ("rtl-sdr", Backend::RtlSdr),
        ("rtl", Backend::RtlSdr),
        ("RTLSDR", Backend::RtlSdr),
        ("rtl_tcp", Backend::RtlTcp),
        ("spyserver", Backend::SpyServer),
        ("spy-server", Backend::SpyServer),
        ("SPYSERVER", Backend::SpyServer),
        ("rtl-tcp", Backend::RtlTcp),
        ("RTL_TCP", Backend::RtlTcp),
        ("airspy", Backend::Airspy),
        ("AirSpy", Backend::Airspy),
        ("soapy", Backend::Soapy),
        ("soapysdr", Backend::Soapy),
        ("SoapySDR", Backend::Soapy),
        ("sdrplay", Backend::SdrPlay),
        ("SDRplay", Backend::SdrPlay),
        ("sdr-play", Backend::SdrPlay),
        ("rsp", Backend::SdrPlay),
        ("RSP", Backend::SdrPlay),
        ("file", Backend::File),
        ("iq", Backend::File),
        ("IQ", Backend::File),
    ] {
        assert_eq!(
            text.parse::<Backend>()
                .unwrap_or_else(|e| panic!("{text:?}: {e}")),
            want,
            "{text:?}"
        );
    }
}

#[test]
fn backend_from_str_rejects_junk() {
    for junk in [
        "",
        "   ",
        "hackrf",
        "rtl sdr",
        "lime",
        "file:capture.cs16",
        "🎛",
    ] {
        let err = junk.parse::<Backend>().expect_err(junk);
        assert!(matches!(err, TetraEarError::Sdr(_)));
        // The message should be actionable: it lists the valid ids.
        let text = err.to_string();
        assert!(text.contains("rtlsdr") && text.contains("file"), "{text}");
    }
}

#[test]
fn backend_display_round_trips_through_from_str() {
    for &b in Backend::ALL {
        assert_eq!(b.to_string().parse::<Backend>().expect("round trip"), b);
    }
}

// ---------------------------------------------------------------------------
// Gain
// ---------------------------------------------------------------------------

#[test]
fn gain_from_str_accepts_auto_and_agc_case_insensitively() {
    for text in ["auto", "AUTO", "Auto", " auto ", "agc", "AGC"] {
        assert_eq!(text.parse::<Gain>().expect(text), Gain::Auto, "{text:?}");
    }
}

#[test]
fn gain_from_str_accepts_numbers_including_negative_and_fractional() {
    assert_eq!("23.5".parse::<Gain>().expect("frac"), Gain::Db(23.5));
    assert_eq!("0".parse::<Gain>().expect("zero"), Gain::Db(0.0));
    assert_eq!("-10".parse::<Gain>().expect("negative"), Gain::Db(-10.0));
    assert_eq!(" 42 ".parse::<Gain>().expect("padded"), Gain::Db(42.0));
}

#[test]
fn gain_from_str_rejects_junk() {
    for junk in ["", "loud", "auto-ish", "12db", "NaN-ish-typo", "1,5"] {
        assert!(junk.parse::<Gain>().is_err(), "{junk:?} should be rejected");
    }
}

#[test]
fn gain_display_shows_units() {
    assert_eq!(Gain::Auto.to_string(), "auto");
    assert_eq!(Gain::Db(28.0).to_string(), "28 dB");
}

// ---------------------------------------------------------------------------
// SampleFormat
// ---------------------------------------------------------------------------

#[test]
fn sample_format_from_str_accepts_every_documented_alias() {
    for (text, want) in [
        ("cu8", SampleFormat::Cu8),
        ("u8", SampleFormat::Cu8),
        ("uint8", SampleFormat::Cu8),
        ("cs8", SampleFormat::Cs8),
        ("s8", SampleFormat::Cs8),
        ("int8", SampleFormat::Cs8),
        ("i8", SampleFormat::Cs8),
        ("cs16", SampleFormat::Cs16),
        ("s16", SampleFormat::Cs16),
        ("int16", SampleFormat::Cs16),
        ("i16", SampleFormat::Cs16),
        ("complex16", SampleFormat::Cs16),
        ("cf32", SampleFormat::Cf32),
        ("f32", SampleFormat::Cf32),
        ("float32", SampleFormat::Cf32),
        ("complex", SampleFormat::Cf32),
        ("complex64", SampleFormat::Cf32),
        ("CF32", SampleFormat::Cf32),
    ] {
        assert_eq!(
            text.parse::<SampleFormat>()
                .unwrap_or_else(|e| panic!("{text:?}: {e}")),
            want,
            "{text:?}"
        );
    }
}

#[test]
fn sample_format_from_str_rejects_junk() {
    for junk in ["", "cs32", "u16", "bytes", "cq7"] {
        assert!(junk.parse::<SampleFormat>().is_err(), "{junk:?}");
    }
}

#[test]
fn sample_format_from_path_covers_every_extension_and_the_bare_iq_gap() {
    let p = |s: &str| SampleFormat::from_path(std::path::Path::new(s));
    assert_eq!(p("capture.cu8"), Some(SampleFormat::Cu8));
    assert_eq!(p("capture.cs8"), Some(SampleFormat::Cs8));
    assert_eq!(p("capture.cs16"), Some(SampleFormat::Cs16));
    assert_eq!(p("capture.cf32"), Some(SampleFormat::Cf32));
    assert_eq!(p("/a/b/CAPTURE.CS16"), Some(SampleFormat::Cs16));
    // `.iq` is the one deliberate gap: no format information at all.
    assert_eq!(p("capture.iq"), None);
    // No extension, and an unrecognized one.
    assert_eq!(p("capture"), None);
    assert_eq!(p("capture.wav"), None);
}

// ---------------------------------------------------------------------------
// DeviceArgs
// ---------------------------------------------------------------------------

#[test]
fn device_args_parse_get_and_flags_round_trip() {
    let args = DeviceArgs::parse("driver = hackrf , serial=ABC123, bias, rate=2400000");
    assert_eq!(args.get("driver"), Some("hackrf"));
    assert_eq!(args.get("serial"), Some("ABC123"));
    assert!(args.contains("bias"));
    assert_eq!(args.parse_flag("bias").expect("bare flag"), Some(true));
    assert_eq!(
        args.parse_value::<u32>("rate").expect("rate"),
        Some(2_400_000)
    );
    assert_eq!(args.get("nope"), None);
    assert!(!args.contains("nope"));

    // Round-trip through `iter()`: every parsed key shows up exactly once.
    let keys: Vec<&str> = args.iter().map(|(k, _)| k).collect();
    assert!(keys.contains(&"driver"));
    assert!(keys.contains(&"serial"));
    assert!(keys.contains(&"bias"));
    assert!(keys.contains(&"rate"));
    assert_eq!(keys.len(), 4);
}

#[test]
fn device_args_boolean_flag_spellings() {
    for (text, want) in [
        ("1", true),
        ("true", true),
        ("TRUE", true),
        ("yes", true),
        ("on", true),
        ("0", false),
        ("false", false),
        ("no", false),
        ("off", false),
    ] {
        let args = DeviceArgs::parse(&format!("loop={text}"));
        assert_eq!(args.parse_flag("loop").expect(text), Some(want), "{text:?}");
    }
    let junk = DeviceArgs::parse("loop=maybe");
    assert!(junk.parse_flag("loop").is_err());
}

#[test]
fn device_args_empty_string_parses_to_nothing() {
    let args = DeviceArgs::parse("");
    assert_eq!(args.iter().count(), 0);
    assert_eq!(args.get("anything"), None);
    assert_eq!(args.parse_flag("anything").expect("absent"), None);
}

// ---------------------------------------------------------------------------
// SampleRateSupport / GainSupport tie-breaking
// ---------------------------------------------------------------------------

#[test]
fn sample_rate_support_discrete_ties_break_low() {
    use tetra::sdr::SampleRateSupport;
    let rates = SampleRateSupport::Discrete(vec![1_000, 2_000, 3_000, 4_000]);
    // Exactly between 2000 and 3000: must snap to the lower value.
    assert_eq!(rates.nearest(2_500), Some(2_000));
    // Exactly between 1000 and 2000.
    assert_eq!(rates.nearest(1_500), Some(1_000));
    assert_eq!(rates.nearest(2_000), Some(2_000));
}

#[test]
fn sample_rate_support_range_ties_break_toward_the_grid() {
    use tetra::sdr::SampleRateSupport;
    let rates = SampleRateSupport::Range {
        min_hz: 0,
        max_hz: 100,
        step_hz: 10,
    };
    // Exactly between grid points 40 and 50: the rounding formula
    // `(offset + step/2) / step` rounds the tie up.
    assert_eq!(rates.nearest(45), Some(50));
    assert_eq!(rates.nearest(44), Some(40));
    assert_eq!(rates.nearest(46), Some(50));
}

#[test]
fn gain_support_nearest_db_picks_the_closer_step() {
    let gains = GainSupport::Steps(vec![0.0, 10.0, 20.0]);
    // Exactly between two steps: `min_by` keeps the first minimum found while
    // scanning in order, i.e. the lower of an exact tie.
    assert_eq!(gains.nearest_db(5.0), Some(0.0));
    assert_eq!(gains.nearest_db(15.0), Some(10.0));
    assert_eq!(gains.nearest_db(19.9), Some(20.0));
    assert_eq!(GainSupport::None.nearest_db(5.0), None);
}

#[test]
fn gain_support_range_snaps_to_the_step_grid() {
    let gains = GainSupport::Range {
        min_db: -5.0,
        max_db: 25.0,
        step_db: 5.0,
    };
    assert_eq!(gains.nearest_db(-100.0), Some(-5.0));
    assert_eq!(gains.nearest_db(100.0), Some(25.0));
    assert_eq!(gains.nearest_db(7.0), Some(5.0));
}

// ---------------------------------------------------------------------------
// enumerate_all() / open(): graceful degradation, with and without hardware
// ---------------------------------------------------------------------------

/// Serializes every test below that can touch a vendor SDR library or real
/// USB hardware, so at most one runs at a time even though `cargo test`
/// otherwise executes test functions concurrently. Belt-and-braces on top of
/// [`HARDWARE_PROBE`], which already performs its one live enumeration pass
/// under its own internal exclusion (see there): this additionally rules out
/// a *different* live call — e.g. `opening_a_fabricated_hardware_device_is_a_clean_sdr_error`'s
/// `open()` for a backend the probe found empty — overlapping with anything
/// else in this file that also touches the same vendor library.
static HARDWARE_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Acquire [`HARDWARE_TEST_LOCK`], tolerating a poisoned mutex — a panic
/// inside one hardware test must not cascade into every later one failing to
/// even start.
fn hardware_test_lock() -> MutexGuard<'static, ()> {
    HARDWARE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether a backend refers to locally attached hardware that this suite may
/// probe in its SDK-less degradation checks.
///
/// Network sources deliberately stay out: they are always compiled and naming one with
/// no explicit endpoint means `localhost:1234`, so a generic seam test must
/// never accidentally contact a user's receiver. Its loopback protocol tests
/// live in `tests/sdr_rtl_tcp.rs` instead.
const fn locally_enumerable_backend(backend: Backend) -> bool {
    !matches!(
        backend,
        Backend::File | Backend::RtlTcp | Backend::SpyServer
    )
}

/// One enumeration pass per locally attached hardware backend, per **process**, shared by
/// every test below.
///
/// `cargo test` runs test functions concurrently by default, and two
/// independent `enumerate_backend` calls a few microseconds apart were
/// observed, on a machine with a real Airspy attached, to disagree about it
/// (evidently open/close contention inside libairspy's own enumeration path):
/// one call saw the device, a concurrent one did not. `LazyLock` guarantees
/// the closure below runs to completion on exactly one thread, with every
/// other caller blocking for that same result — so probing once and sharing
/// the answer removes the disagreement outright, rather than papering over
/// it: every test in this binary now agrees on one hardware snapshot.
///
/// Accepted residual risk (noted rather than worked around): this probe *is*
/// the same `enumerate_backend` call the "hermetic" assertions below exist to
/// pin, so a hypothetical regression that fabricates a phantom `DeviceInfo`
/// when a backend's `dlopen` fails would flip every test's branch, not just
/// fail one. A real fix would need a check independent of the function under
/// test, which is not something this suite has a cheap, non-contrived way to
/// construct — the per-device `d.backend == backend` tagging check that
/// *does* run unconditionally below is the closest available cross-check.
static HARDWARE_PROBE: LazyLock<Vec<(Backend, Vec<DeviceInfo>)>> = LazyLock::new(|| {
    Backend::ALL
        .iter()
        .copied()
        .filter(|&backend| locally_enumerable_backend(backend))
        .map(|backend| (backend, tetra::sdr::enumerate_backend(backend)))
        .collect()
});

/// Devices [`HARDWARE_PROBE`] found for `backend` — empty on a hermetic
/// machine; [`Backend::File`] and [`Backend::RtlTcp`] are never probed.
fn probed_devices(backend: Backend) -> &'static [DeviceInfo] {
    HARDWARE_PROBE
        .iter()
        .find(|(b, _)| *b == backend)
        .map_or(&[], |(_, devices)| devices.as_slice())
}

#[test]
fn enumerate_all_yields_no_devices_without_any_vendor_sdk() {
    let _guard = hardware_test_lock();
    let has_real_device = Backend::ALL
        .iter()
        .copied()
        .filter(|&backend| locally_enumerable_backend(backend))
        .any(|backend| !probed_devices(backend).is_empty());
    if has_real_device {
        // Real hardware/vendor SDK is present on this machine — that is the
        // correct behavior, not a regression (mod.rs docs, "Runtime
        // loading, not link-time"), so soften rather than fail. Logged, not
        // silently ignored.
        eprintln!(
            "enumerate_all_yields_no_devices_without_any_vendor_sdk: the shared hardware \
             probe found a real device on this machine, so the SDK-less-machine assertion \
             does not apply this run"
        );
        return;
    }
    // The shared probe found nothing anywhere, so this machine is hermetic
    // for every hardware backend: a fresh, still-lock-protected call to the
    // actual function under test must degrade to "no devices" rather than
    // erroring — the whole point of runtime (dlopen) loading.
    let devices = tetra::sdr::enumerate_all();
    assert!(
        devices.is_empty(),
        "expected no devices on an SDK-less machine, got {devices:?}"
    );
}

#[test]
fn enumerate_backend_is_empty_for_every_hardware_backend_here() {
    let _guard = hardware_test_lock();
    for &backend in Backend::ALL {
        if !locally_enumerable_backend(backend) {
            // A capture is named, never discovered; an RTL-TCP endpoint is
            // likewise named and must never be contacted from this generic
            // no-hardware loop.
            continue;
        }
        if !probed_devices(backend).is_empty() {
            // Real hardware and/or its vendor library is present on this
            // machine — enumeration finding it is the *correct* behavior
            // (mod.rs docs, "Runtime loading, not link-time"), not a
            // regression, so the "nothing here" assertion does not apply to
            // this backend this run. What still holds unconditionally: every
            // device a backend reports is tagged with that same backend.
            eprintln!(
                "{backend}: the shared hardware probe found real device(s) {:?} on this \
                 machine; skipping the SDK-less-machine assertion for {backend}",
                probed_devices(backend)
            );
            for d in probed_devices(backend) {
                assert_eq!(
                    d.backend, backend,
                    "{backend} enumeration returned a device tagged for another backend"
                );
            }
            continue;
        }
        // Hermetic for this backend per the shared probe: a fresh,
        // lock-protected call must still agree.
        let devices = tetra::sdr::enumerate_backend(backend);
        assert!(
            devices.is_empty(),
            "{backend} enumerated devices on an SDK-less machine: {devices:?}"
        );
    }
}

/// Opening a *fabricated* device on a hardware backend must fail cleanly with
/// `TetraEarError::Sdr`, never panic — this pins the graceful-degradation
/// contract for the case where a caller (e.g. a stale config file) names a
/// device index that was never actually enumerated here.
///
/// On a machine that genuinely has a device at index 0 (per [`HARDWARE_PROBE`]),
/// "fabricated" is a misnomer: `open` would reach the *real* device instead.
/// This backend is skipped entirely rather than opened: the project
/// confines real-hardware exercise to `tests/sdr_hw.rs` behind `#[ignore]` +
/// `TETRA_HW_TESTS=1`, and a plain `cargo test` must never claim an
/// operator's radio (it could be mid-stream to the GUI at the same time).
#[test]
fn opening_a_fabricated_hardware_device_is_a_clean_sdr_error() {
    let _guard = hardware_test_lock();
    for &backend in Backend::ALL {
        if !locally_enumerable_backend(backend) {
            // File errors are covered in `sdr_file.rs`; all RTL-TCP open
            // coverage supplies an ephemeral loopback endpoint in
            // `sdr_rtl_tcp.rs`, so a plain seam test never dials localhost.
            continue;
        }

        if !probed_devices(backend).is_empty() {
            eprintln!(
                "{backend}: the shared hardware probe found a real device on this machine; \
                 skipping the fabricated-open assertions for {backend} rather than opening \
                 the operator's radio (see tests/sdr_hw.rs for the gated hardware suite)"
            );
            continue;
        }

        // Hermetic for this backend per the shared probe: opening index 0
        // must fail, cleanly, still lock-protected.
        let info = DeviceInfo::new(backend, 0, "fabricated");
        let err = tetra::sdr::open(&info)
            .expect_err(&format!("{backend}: opening a fabricated device must fail"));
        assert!(
            matches!(err, TetraEarError::Sdr(_)),
            "{backend}: expected TetraEarError::Sdr, got {err:?}"
        );
        // Whether the backend is compiled in (and reports "no such device"
        // or a driver-specific open failure) or left out of this build (and
        // names the missing cargo feature), the message must be about
        // *this* backend, not a generic failure. Both the stable id
        // (`rtlsdr`, `airspy`, `soapy`) and the human-readable form a
        // backend's own error text may use instead (`RTL-SDR`, `SoapySDR`)
        // are accepted — `rtlsdr::open_failure_hint`'s device-layer failure
        // text says "RTL-SDR", never "rtlsdr".
        let text = err.to_string().to_ascii_lowercase();
        let names_backend = match backend {
            Backend::RtlSdr => text.contains("rtlsdr") || text.contains("rtl-sdr"),
            Backend::Soapy => text.contains("soapy"),
            other => text.contains(other.id()),
        };
        assert!(
            names_backend,
            "{backend}: error {text:?} does not mention the library/backend"
        );
    }
}

#[test]
fn file_backend_is_never_returned_by_enumeration() {
    // A capture is named explicitly (`--device file:capture.cs16`), never
    // discovered — `Backend::File` must not show up in either the aggregate
    // or the per-backend view. `enumerate_all()` internally queries every
    // hardware backend too, so this is guarded by the same lock as the
    // hardware-touching tests above even though its own assertions do not
    // depend on what those backends report.
    let _guard = hardware_test_lock();
    assert!(tetra::sdr::enumerate_backend(Backend::File).is_empty());
    assert!(
        tetra::sdr::enumerate_all()
            .iter()
            .all(|d| d.backend != Backend::File)
    );
}
