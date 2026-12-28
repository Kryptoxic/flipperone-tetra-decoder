// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/sdr/rtlsdr/tests.rs.
//! Hardware-free coverage only: the pure conversion/snapping helpers, the
//! capability descriptors, and the no-vendor-library paths. Anything that
//! needs a real dongle lives in `tests/sdr_hw.rs` behind `#[ignore]` +
//! `TETRA_HW_TESTS`.

use super::*;

#[test]
fn sample_rates_match_capture_py_and_are_sorted() {
    assert!(SAMPLE_RATES.windows(2).all(|w| w[0] < w[1]));
    assert!(SAMPLE_RATES.contains(&1_800_000)); // capture.py default
    assert!(SAMPLE_RATES.contains(&2_048_000));
    assert_eq!(SAMPLE_RATES.len(), 11);
}

#[test]
fn sample_rate_snapping_matches_capture_py() {
    // Exact rates pass through and never warn.
    for &rate in SAMPLE_RATES {
        assert_eq!(snap_sample_rate(rate), (rate, false));
    }
    // Within 100 kHz: snapped quietly.
    assert_eq!(snap_sample_rate(2_000_000), (2_048_000, false));
    assert_eq!(snap_sample_rate(1_850_000), (1_800_000, false));
    // Further than 100 kHz: snapped *and* flagged for the warning.
    assert_eq!(snap_sample_rate(2_200_000), (2_048_000, true));
    assert_eq!(snap_sample_rate(500_000), (225_000, true));
    // Out-of-range requests clamp to the ends of the table.
    assert_eq!(snap_sample_rate(0), (225_000, true));
    assert_eq!(snap_sample_rate(u32::MAX), (3_200_000, true));
    // Exactly halfway between two rates: ties break toward the lower.
    assert_eq!(snap_sample_rate(1_860_000).0, 1_800_000);
}

#[test]
fn tenths_of_a_db_round_trip() {
    // librtlsdr's own R820T table entries.
    for &tenths in &[0, 9, 14, 207, 372, 421, 496] {
        assert_eq!(db_to_tenths(tenths_to_db(tenths)), tenths);
    }
    assert!((tenths_to_db(407) - 40.7).abs() < 1e-4);
    assert_eq!(db_to_tenths(40.7), 407);
    // Rounding, not truncation: the f32 nearest to 49.6 is 49.599998…, so
    // truncating 10× that would yield step 495; rounding must give 496.
    assert_eq!(db_to_tenths(49.6), 496);
    assert_eq!(db_to_tenths(0.0), 0);
    // Negative gains exist on some tuners.
    assert_eq!(db_to_tenths(-1.0), -10);
    assert!((tenths_to_db(-10) - -1.0).abs() < 1e-6);
}

#[test]
fn gain_requests_snap_to_the_devices_own_table() {
    // The path `set_gain` takes: nearest table entry, then to tenths.
    let caps = RtlSdrSource::default_capabilities();
    let snap = |db: f32| caps.gain.nearest_db(db).map(db_to_tenths);
    assert_eq!(snap(28.0), Some(280));
    assert_eq!(snap(28.4), Some(280)); // 28.0 is nearer than 29.7
    assert_eq!(snap(29.0), Some(297));
    assert_eq!(snap(1_000.0), Some(496)); // clamped to the top step
    assert_eq!(snap(-50.0), Some(0)); // clamped to the bottom step
    // A tuner with no table refuses manual gain rather than guessing.
    assert_eq!(GainSupport::None.nearest_db(20.0), None);
}

#[test]
fn default_capabilities_cover_the_tetra_band() {
    let caps = RtlSdrSource::default_capabilities();
    // EN 300 392-2: European TETRA allocations sit in 380-430 MHz.
    assert!(caps.freq.contains(380_000_000));
    assert!(caps.freq.contains(430_000_000));
    assert_eq!(caps.native_format, SampleFormat::Cu8);
    assert!(caps.supports_agc);
    assert!(caps.supports_ppm_correction);
    // Only raised once `rtlsdr_set_bias_tee` resolves in the loaded library.
    assert!(!caps.supports_bias_tee);
    // A rate librtlsdr cannot do snaps to the closest one it can.
    assert_eq!(caps.sample_rates.nearest(2_000_000), Some(2_048_000));
    assert_eq!(caps.sample_rates.nearest(2_500_000), Some(2_560_000));
}

#[test]
fn every_tuner_range_covers_the_tetra_band() {
    // 0 unknown, 1 E4000, 2 FC0012, 3 FC0013, 4 FC2580, 5 R820T, 6 R828D.
    for tuner in 0..=6 {
        let range = tuner_freq_range(tuner);
        assert!(
            range.contains(392_500_000),
            "tuner {tuner} cannot reach 392.5 MHz"
        );
        assert!(range.min_hz < range.max_hz);
    }
    // Unknown values fall back to the R820T range rather than an empty one.
    assert_eq!(tuner_freq_range(99), FREQ_RANGE);
    assert_eq!(tuner_freq_range(5), FREQ_RANGE);
    // The FC0012's ceiling really is below 1 GHz — the fallback would hide
    // that and let a doomed tune through.
    assert!(!tuner_freq_range(2).contains(1_000_000_000));
}

#[test]
fn usb_failures_carry_actionable_advice() {
    for code in [LIBUSB_ERROR_ACCESS, LIBUSB_ERROR_BUSY, RTLSDR_OPEN_FAILED] {
        let hint = open_failure_hint(code);
        assert!(!hint.is_empty(), "code {code} produced no hint");
        // One condensed sentence, not the Python original's 15-line banner.
        assert!(hint.len() < 300, "hint for {code} is too long: {hint}");
    }
    // Codes that are not permission problems must not mislead.
    assert!(open_failure_hint(-4).is_empty());
    assert!(open_failure_hint(0).is_empty());
}

#[test]
fn read_buffer_is_a_whole_number_of_bulk_transfers_and_samples() {
    assert_eq!(READ_BUFFER_BYTES % BULK_GRANULARITY_BYTES, 0);
    assert_eq!(READ_BUFFER_BYTES % SampleFormat::Cu8.bytes_per_sample(), 0);
    const { assert!(READ_BUFFER_BYTES > BULK_GRANULARITY_BYTES) };
}

#[test]
fn source_label_keeps_what_the_caller_knew() {
    let enumerated =
        DeviceInfo::new(Backend::RtlSdr, 3, "Realtek RTL2838UHIDIR").with_serial("00000001");
    let opened = source_label(&enumerated, 3);
    assert_eq!(opened.label, "Realtek RTL2838UHIDIR");
    assert_eq!(opened.serial.as_deref(), Some("00000001"));
    assert_eq!(opened.index, 3);

    // A device named by bare index still gets a usable label.
    let bare = DeviceInfo::new(Backend::RtlSdr, 1, "");
    let opened = source_label(&bare, 1);
    assert_eq!(opened.label, "RTL-SDR #1");
    assert!(opened.serial.is_none());
}

#[test]
fn enumeration_is_empty_without_the_vendor_library() {
    // The environment gate: no librtlsdr installed must mean an empty list,
    // never a panic or an error.
    let devices = <RtlSdrSource as SdrBackend>::enumerate();
    assert!(
        devices
            .iter()
            .all(|device| device.backend == Backend::RtlSdr)
    );
    if NativeLibrary::open("librtlsdr", LIBRARY_CANDIDATES).is_err() {
        assert!(devices.is_empty());
    }
}

#[test]
fn open_without_the_vendor_library_is_a_clean_error() {
    if NativeLibrary::open("librtlsdr", LIBRARY_CANDIDATES).is_ok() {
        // Opening could claim the operator's receiver. Real hardware belongs
        // only in the explicitly opted-in suite, as for the Airspy backend.
        return;
    }
    let info = DeviceInfo::new(Backend::RtlSdr, 0, "test");
    let err = <RtlSdrSource as SdrBackend>::open(&info).expect_err("no librtlsdr installed");
    assert!(matches!(err, TetraEarError::Sdr(_)), "unexpected: {err}");
}

/// A librtlsdr that exists only here, with a dongle that does what the test says.
mod fake {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        /// Microseconds. Every transfer lets the time pass that its samples last.
        static TIME: Cell<u64> = const { Cell::new(0) };
        static ATTACHED: Cell<bool> = const { Cell::new(true) };
        static HZ: Cell<u32> = const { Cell::new(0) };
    }

    pub const RATE: u32 = 2_000_000;

    pub fn wait(us: u64) {
        TIME.set(TIME.get() + us);
    }

    pub fn unplug() {
        ATTACHED.set(false);
    }

    fn clock() -> Duration {
        Duration::from_micros(TIME.get())
    }

    unsafe extern "C" fn count() -> u32 {
        u32::from(ATTACHED.get())
    }
    unsafe extern "C" fn name(_: u32) -> *const c_char {
        ptr::null()
    }
    unsafe extern "C" fn strings(_: u32, _: *mut c_char, _: *mut c_char, _: *mut c_char) -> c_int {
        -1
    }
    unsafe extern "C" fn open(_: *mut RtlDev, _: u32) -> c_int {
        -1
    }
    unsafe extern "C" fn ok(_: RtlDev) -> c_int {
        0
    }
    unsafe extern "C" fn tune(_: RtlDev, hz: u32) -> c_int {
        // The tuner has its own idea of a step.
        HZ.set(hz + 7);
        0
    }
    unsafe extern "C" fn tuned(_: RtlDev) -> u32 {
        HZ.get()
    }
    unsafe extern "C" fn set(_: RtlDev, _: c_int) -> c_int {
        0
    }
    unsafe extern "C" fn set_rate(_: RtlDev, _: u32) -> c_int {
        0
    }
    unsafe extern "C" fn rate(_: RtlDev) -> u32 {
        RATE
    }
    unsafe extern "C" fn gains(_: RtlDev, _: *mut c_int) -> c_int {
        0
    }
    unsafe extern "C" fn read(_: RtlDev, _: *mut c_void, wanted: c_int, got: *mut c_int) -> c_int {
        if !ATTACHED.get() {
            return -1;
        }
        wait(u64::try_from(wanted).expect("a length") / 2 * 1_000_000 / u64::from(RATE));
        // SAFETY: the caller passes a live integer.
        unsafe { *got = wanted };
        0
    }

    pub fn source() -> RtlSdrSource {
        RtlSdrSource {
            api: RtlApi {
                // Any library will do; nothing is taken from it.
                library: NativeLibrary::open("libc", &["libc.so.6"]).expect("a C library"),
                get_device_count: count,
                get_device_name: name,
                get_device_usb_strings: strings,
                open,
                close: ok,
                set_center_freq: tune,
                get_center_freq: tuned,
                set_freq_correction: set,
                set_sample_rate: set_rate,
                get_sample_rate: rate,
                set_tuner_gain_mode: set,
                set_tuner_gain: set,
                get_tuner_gain: ok,
                get_tuner_gains: gains,
                reset_buffer: ok,
                read_sync: read,
                get_index_by_serial: None,
                get_freq_correction: None,
                get_tuner_type: None,
                set_bias_tee: None,
            },
            dev: ptr::null_mut(),
            info: DeviceInfo::new(Backend::RtlSdr, 0, "fake"),
            caps: RtlSdrSource::default_capabilities(),
            center_freq_hz: 0,
            sample_rate_hz: RATE,
            gain: Gain::Auto,
            freq_correction_ppm: 0,
            streaming: false,
            scratch: Vec::new(),
            scratch_pos: 0,
            scratch_len: 0,
            arrivals: DirectReads::default(),
            clock,
            lost: 0,
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_consumer_that_pauses_loses_samples_and_hears_about_it_with_the_next_read() {
    let mut source = fake::source();
    source.start_stream().expect("start");
    let mut out = vec![Complex::new(0.0, 0.0); READ_BUFFER_BYTES / 2];
    for _ in 0..3 {
        source.read(&mut out).expect("read");
        assert_eq!(source.lost_samples(), 0);
    }
    fake::wait(10_000);
    source.read(&mut out).expect("read");
    assert_eq!(source.lost_samples(), 20_000);
    source.read(&mut out).expect("read");
    assert_eq!(source.lost_samples(), 20_000);
}

#[cfg(target_os = "linux")]
#[test]
fn a_retune_reports_what_the_tuner_did_and_what_it_threw_away() {
    let mut source = fake::source();
    source.start_stream().expect("start");
    let mut out = vec![Complex::new(0.0, 0.0); 1_000];
    source.read(&mut out).expect("read");
    source.set_center_freq(392_000_000).expect("tune");
    assert_eq!(source.center_freq(), 392_000_007);
    source.read(&mut out).expect("read");
    assert_eq!(source.lost_samples(), READ_BUFFER_BYTES as u64 / 2 - 1_000);
}

#[cfg(target_os = "linux")]
#[test]
fn a_dongle_that_is_pulled_out_is_reported_as_unplugged() {
    let mut source = fake::source();
    source.start_stream().expect("start");
    let mut out = vec![Complex::new(0.0, 0.0); READ_BUFFER_BYTES / 2];
    source.read(&mut out).expect("read");
    fake::unplug();
    let error = source.read(&mut out).expect_err("nothing there");
    assert!(
        matches!(error.sdr(), Some(crate::error::SdrError::Unplugged(_))),
        "{error}"
    );
}
