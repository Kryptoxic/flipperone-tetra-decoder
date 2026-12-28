// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/sdr/soapy/tests.rs.
use super::*;

fn range(minimum: f64, maximum: f64, step: f64) -> SoapySdrRange {
    SoapySdrRange {
        minimum,
        maximum,
        step,
    }
}

#[test]
fn placeholder_capabilities_never_reject_a_legitimate_tune() {
    let caps = SoapySource::unknown_capabilities();
    assert!(caps.freq.contains(380_000_000));
    assert!(caps.freq.contains(430_000_000));
    assert!(caps.sample_rates.accepts(2_048_000));
    // Nothing is claimed until the device has actually been asked.
    assert!(!caps.supports_agc);
    assert!(!caps.supports_bias_tee);
    assert!(!caps.supports_ppm_correction);
}

#[test]
fn placeholder_gain_refuses_rather_than_silently_applying_zero() {
    // A `Range { 0, 0, 0 }` placeholder would snap every request to 0 dB and
    // report success, so an un-probed source must instead have no manual
    // gain control at all.
    let caps = SoapySource::unknown_capabilities();
    assert_eq!(caps.gain, GainSupport::None);
    assert_eq!(caps.gain.nearest_db(30.0), None);
    assert_eq!(caps.gain.nearest_db(0.0), None);
}

#[test]
fn enumeration_never_fails_and_only_yields_soapy_devices() {
    // With libSoapySDR absent this is empty; with it installed it is
    // whatever is plugged in. Either way enumeration must not error or
    // panic, and must not claim to speak for another backend.
    let devices = <SoapySource as SdrBackend>::enumerate();
    assert!(devices.iter().all(|d| d.backend == Backend::Soapy));
}

#[test]
fn opening_without_the_vendor_library_names_it() {
    // Without libSoapySDR, `open` must fail at load time with a diagnosable
    // message rather than panicking.
    let info = DeviceInfo::new(Backend::Soapy, 0, "test").with_args("driver=hackrf");
    assert_eq!(info.parsed_args().get("driver"), Some("hackrf"));
    match <SoapySource as SdrBackend>::open(&info) {
        Err(TetraEarError::Sdr(crate::error::SdrError::DriverMissing(message))) => {
            assert!(
                message.to_ascii_lowercase().contains("soapysdr"),
                "{message}"
            );
        }
        // With the library and no such radio, SoapySDR itself says no.
        Err(TetraEarError::Sdr(crate::error::SdrError::NotFound(_))) => assert!(api().is_ok()),
        Err(other) => panic!("expected TetraEarError::Sdr, got {other:?}"),
        // A machine that does have libSoapySDR and a matching radio may
        // legitimately succeed; that path is covered by the hardware tests.
        Ok(_) => {}
    }
}

// -- library cache -------------------------------------------------------

#[test]
fn the_library_handle_is_cached_but_failures_are_not() {
    match api() {
        Err(_) => {
            // No libSoapySDR here. The failure must not have populated the
            // cache, so a later call retries the load — that is what lets a
            // user install SoapySDR and have the device picker start working
            // without restarting the application.
            assert!(lock(&API).is_none(), "a failed load must not be memoised");
            assert!(api().is_err(), "a failed load must be retried");
        }
        Ok(first) => {
            // Library present: every caller gets the *same* `Api`, so there
            // is exactly one mapping and it outlives every function pointer
            // resolved from it.
            let second = api().expect("already loaded");
            assert!(Arc::ptr_eq(&first, &second));
        }
    }
}

// -- ABI gate ------------------------------------------------------------

#[test]
fn abi_versions_map_to_the_two_supported_c_abis() {
    // Release strings, exactly as SOAPY_SDR_ABI_VERSION defines them.
    assert_eq!(parse_abi_version("0.7"), Some(SoapyAbi::V07));
    assert_eq!(parse_abi_version("0.8"), Some(SoapyAbi::V08));
    // Development branches append `-extra`.
    assert_eq!(parse_abi_version("0.8-3"), Some(SoapyAbi::V08));
    assert_eq!(parse_abi_version(" 0.7-git "), Some(SoapyAbi::V07));

    // 0.6 and older declare `setupStream` with an out-parameter *and* a
    // two-field `SoapySDRRange`; a future 0.9 could break anything. Both
    // must be refused rather than guessed at.
    for unsupported in ["0.6", "0.5", "0.9", "1.0", "", "garbage"] {
        assert_eq!(
            parse_abi_version(unsupported),
            None,
            "ABI {unsupported:?} must not be accepted"
        );
    }
}

// -- kwargs round-trip ---------------------------------------------------

#[test]
fn kwargs_round_trip_through_device_info() {
    // What `SoapySDRDevice_enumerate` reports for a HackRF, in the order
    // the driver lists it.
    let pairs = vec![
        ("driver".to_owned(), "hackrf".to_owned()),
        ("label".to_owned(), "HackRF One #0 909ab3".to_owned()),
        ("part_id".to_owned(), "a000cb3c".to_owned()),
        ("serial".to_owned(), "0000000000000000909abc".to_owned()),
        ("version".to_owned(), "2021.03.1".to_owned()),
    ];
    let info = device_info_from_kwargs(2, &pairs);

    assert_eq!(info.backend, Backend::Soapy);
    assert_eq!(info.index, 2);
    assert_eq!(info.label, "HackRF One #0 909ab3");
    assert_eq!(info.serial.as_deref(), Some("0000000000000000909abc"));

    // Every key survives the trip, so `open` can hand the driver back
    // exactly what it told us.
    let parsed = info.parsed_args();
    for (key, value) in &pairs {
        assert_eq!(parsed.get(key), Some(value.as_str()), "lost key {key}");
    }
    assert_eq!(parsed.iter().count(), pairs.len());

    // And `open` uses that string verbatim rather than rebuilding it.
    assert_eq!(open_args(&info).as_deref(), info.args.as_deref());
}

#[test]
fn format_device_args_matches_soapy_markup() {
    let pairs = vec![
        ("driver".to_owned(), "sdrplay".to_owned()),
        ("serial".to_owned(), "1809000000".to_owned()),
    ];
    assert_eq!(
        format_device_args(&pairs),
        "driver=sdrplay,serial=1809000000"
    );

    // A valueless key is a flag in both spellings; an empty key is dropped.
    let flags = vec![
        ("driver".to_owned(), "lime".to_owned()),
        ("skipCal".to_owned(), String::new()),
        (String::new(), "orphan".to_owned()),
    ];
    let text = format_device_args(&flags);
    assert_eq!(text, "driver=lime,skipCal");
    let parsed = super::super::DeviceArgs::parse(&text);
    assert!(parsed.contains("skipCal"));
    assert_eq!(parsed.parse_flag("skipCal").expect("flag"), Some(true));
    assert_eq!(parsed.iter().count(), 2);

    assert_eq!(format_device_args(&[]), "");
}

#[test]
fn labels_fall_back_from_label_to_driver_to_generic() {
    let driver_only = vec![("driver".to_owned(), "plutosdr".to_owned())];
    assert_eq!(device_info_from_kwargs(0, &driver_only).label, "plutosdr");

    let nothing_useful = vec![("uri".to_owned(), "ip:192.168.2.1".to_owned())];
    let info = device_info_from_kwargs(0, &nothing_useful);
    assert_eq!(info.label, "SoapySDR device");
    assert!(info.serial.is_none());
    // The unrecognised key is still preserved for reopening.
    assert_eq!(info.parsed_args().get("uri"), Some("ip:192.168.2.1"));

    // A key present but empty must not become a blank label or serial.
    let blank = vec![
        ("label".to_owned(), "   ".to_owned()),
        ("driver".to_owned(), "rtlsdr".to_owned()),
        ("serial".to_owned(), String::new()),
    ];
    let info = device_info_from_kwargs(1, &blank);
    assert_eq!(info.label, "rtlsdr");
    assert!(info.serial.is_none());
}

// -- open-args resolution ------------------------------------------------

#[test]
fn open_args_prefers_explicit_args_then_serial_then_index() {
    let explicit = DeviceInfo::new(Backend::Soapy, 3, "x")
        .with_args(" driver=hackrf,serial=abc ")
        .with_serial("abc");
    assert_eq!(
        open_args(&explicit).as_deref(),
        Some("driver=hackrf,serial=abc")
    );

    let by_serial = DeviceInfo::new(Backend::Soapy, 4, "x").with_serial("1809000000");
    assert_eq!(open_args(&by_serial).as_deref(), Some("serial=1809000000"));

    // Index 0 with nothing else means "whatever SoapySDR finds first".
    let first = DeviceInfo::new(Backend::Soapy, 0, "x");
    assert_eq!(open_args(&first).as_deref(), Some(""));

    // A bare non-zero index has no SoapySDR spelling; the caller must
    // enumerate to resolve it.
    let indexed = DeviceInfo::new(Backend::Soapy, 2, "x");
    assert_eq!(open_args(&indexed), None);

    // Whitespace-only args are treated as absent, not as an empty match.
    let blank = DeviceInfo::new(Backend::Soapy, 1, "x").with_args("   ");
    assert_eq!(open_args(&blank), None);
}

// -- return-code mapping -------------------------------------------------

#[test]
fn read_status_codes_map_to_the_documented_outcomes() {
    assert_eq!(classify_read_status(1024), ReadOutcome::Samples(1024));
    assert_eq!(classify_read_status(1), ReadOutcome::Samples(1));
    // A zero-element read is not an error; poll again.
    assert_eq!(classify_read_status(0), ReadOutcome::Retry);
    assert_eq!(classify_read_status(SOAPY_SDR_TIMEOUT), ReadOutcome::Retry);
    assert_eq!(
        classify_read_status(SOAPY_SDR_OVERFLOW),
        ReadOutcome::Dropped
    );
    for code in [
        SOAPY_SDR_STREAM_ERROR,
        SOAPY_SDR_CORRUPTION,
        SOAPY_SDR_NOT_SUPPORTED,
        SOAPY_SDR_TIME_ERROR,
        SOAPY_SDR_UNDERFLOW,
        -99,
    ] {
        assert_eq!(
            classify_read_status(code),
            ReadOutcome::Fatal(code),
            "code {code} must be terminal"
        );
    }
}

#[test]
fn the_read_budget_always_terminates_the_poll_loop() {
    // A driver that only ever times out.
    let mut budget = ReadBudget::default();
    for _ in 1..MAX_CONSECUTIVE_TIMEOUTS {
        budget.charge(ReadOutcome::Retry).expect("within budget");
    }
    assert!(budget.charge(ReadOutcome::Retry).is_err());

    // A driver that only ever overflows — the case that used to spin
    // forever, because overflows reset the timeout counter and return with
    // no delay to throttle the retry.
    let mut budget = ReadBudget::default();
    for _ in 1..MAX_CONSECUTIVE_OVERFLOWS {
        budget.charge(ReadOutcome::Dropped).expect("within budget");
    }
    let err = budget
        .charge(ReadOutcome::Dropped)
        .expect_err("overflows must be bounded too");
    assert!(err.to_string().contains("overflow"), "{err}");
}

#[test]
fn interleaved_timeouts_and_overflows_cannot_extend_the_budget() {
    // Neither counter resets the other, so the worst case is bounded by the
    // sum of the two limits however the driver alternates them.
    let mut budget = ReadBudget::default();
    let limit = MAX_CONSECUTIVE_TIMEOUTS + MAX_CONSECUTIVE_OVERFLOWS;
    let mut polls = 0u32;
    for i in 0..limit + 8 {
        let outcome = if i % 2 == 0 {
            ReadOutcome::Retry
        } else {
            ReadOutcome::Dropped
        };
        if budget.charge(outcome).is_err() {
            break;
        }
        polls += 1;
    }
    assert!(
        polls < limit,
        "poll loop ran {polls} times, limit is {limit}"
    );
}

#[test]
fn productive_and_fatal_outcomes_cost_no_budget() {
    // Both end the loop at the call site, so charging them must be inert —
    // otherwise a long-running stream would eventually fail on success.
    let mut budget = ReadBudget::default();
    for _ in 0..10_000 {
        budget.charge(ReadOutcome::Samples(4096)).expect("free");
        budget
            .charge(ReadOutcome::Fatal(SOAPY_SDR_STREAM_ERROR))
            .expect("free");
    }
    assert_eq!(budget, ReadBudget::default());
}

#[test]
fn error_codes_have_names_even_without_err_to_str() {
    assert_eq!(soapy_error_name(SOAPY_SDR_TIMEOUT), "SOAPY_SDR_TIMEOUT");
    assert_eq!(soapy_error_name(SOAPY_SDR_OVERFLOW), "SOAPY_SDR_OVERFLOW");
    assert_eq!(
        soapy_error_name(SOAPY_SDR_NOT_SUPPORTED),
        "SOAPY_SDR_NOT_SUPPORTED"
    );
    assert_eq!(soapy_error_name(0), "unknown SoapySDR error");
}

// -- capability translation ----------------------------------------------

#[test]
fn frequency_ranges_are_folded_into_one_span() {
    // SDRplay-style disjoint segments.
    let ranges = [
        range(1_000.0, 12_000_000.0, 0.0),
        range(12_000_000.0, 380_000_000.0, 0.0),
        range(380_000_000.0, 2_000_000_000.0, 0.0),
    ];
    let folded = freq_range_from_ranges(&ranges).expect("ranges");
    assert_eq!(folded, FreqRange::new(1_000, 2_000_000_000));
    assert!(folded.contains(392_000_000));

    assert_eq!(freq_range_from_ranges(&[]), None);
    assert_eq!(
        freq_range_from_ranges(&[range(f64::NAN, f64::INFINITY, 0.0)]),
        None
    );
}

#[test]
fn continuous_sample_rate_ranges_become_a_range() {
    // HackRF: 2–20 MS/s continuous, reported with a zero step.
    let support =
        sample_rate_support_from_ranges(&[range(2_000_000.0, 20_000_000.0, 0.0)]).expect("range");
    assert_eq!(
        support,
        SampleRateSupport::Range {
            min_hz: 2_000_000,
            max_hz: 20_000_000,
            step_hz: 1,
        }
    );
    // A zero step must not make `nearest` divide by zero.
    assert_eq!(support.nearest(2_048_000), Some(2_048_000));
    assert_eq!(support.nearest(1), Some(2_000_000));
}

#[test]
fn degenerate_sample_rate_ranges_become_a_discrete_table() {
    // A driver that only supports a fixed list reports each entry as a
    // zero-width range; the seam must snap like RTL-SDR's table does.
    let ranges = [
        range(2_400_000.0, 2_400_000.0, 0.0),
        range(1_024_000.0, 1_024_000.0, 0.0),
        range(2_048_000.0, 2_048_000.0, 0.0),
        range(2_048_000.0, 2_048_000.0, 0.0),
    ];
    let support = sample_rate_support_from_ranges(&ranges).expect("ranges");
    assert_eq!(
        support,
        SampleRateSupport::Discrete(vec![1_024_000, 2_048_000, 2_400_000])
    );
    assert_eq!(support.nearest(2_000_000), Some(2_048_000));

    assert_eq!(sample_rate_support_from_ranges(&[]), None);
}

#[test]
fn quantized_sample_rate_ranges_keep_their_step() {
    let support = sample_rate_support_from_ranges(&[range(1_000_000.0, 10_000_000.0, 500_000.0)])
        .expect("range");
    assert_eq!(
        support,
        SampleRateSupport::Range {
            min_hz: 1_000_000,
            max_hz: 10_000_000,
            step_hz: 500_000,
        }
    );
    assert_eq!(support.nearest(2_400_000), Some(2_500_000));
}

#[test]
fn list_sample_rates_is_sorted_and_deduplicated() {
    let support =
        sample_rate_support_from_list(&[2_400_000.0, 1_024_000.0, 2_400_000.0, -1.0, f64::NAN])
            .expect("list");
    assert_eq!(
        support,
        SampleRateSupport::Discrete(vec![1_024_000, 2_400_000])
    );
    assert_eq!(sample_rate_support_from_list(&[]), None);
    assert_eq!(sample_rate_support_from_list(&[0.0, -5.0]), None);
}

#[test]
fn gain_ranges_translate_and_degenerate_ones_mean_no_control() {
    let support = gain_support_from_range(range(0.0, 47.0, 1.0));
    assert_eq!(
        support,
        GainSupport::Range {
            min_db: 0.0,
            max_db: 47.0,
            step_db: 1.0,
        }
    );
    assert_eq!(support.nearest_db(28.4), Some(28.0));
    assert_eq!(support.nearest_db(1_000.0), Some(47.0));

    // Continuous gain: a zero step means "clamp only".
    let continuous = gain_support_from_range(range(-10.0, 62.0, 0.0));
    assert_eq!(continuous.nearest_db(33.7), Some(33.7));
    assert_eq!(continuous.nearest_db(-99.0), Some(-10.0));

    // A device with no manual gain reports an empty range.
    assert_eq!(
        gain_support_from_range(range(0.0, 0.0, 0.0)),
        GainSupport::None
    );
    assert_eq!(
        gain_support_from_range(range(f64::NAN, 1.0, 0.0)),
        GainSupport::None
    );
    assert_eq!(
        gain_support_from_range(range(0.0, 0.0, 0.0)).nearest_db(5.0),
        None
    );
}

// -- stream format negotiation -------------------------------------------

#[test]
fn stream_format_prefers_float_then_falls_back_to_cs16() {
    let cf32 = StreamFormat::choose(&["CS8".to_owned(), "CS16".to_owned(), "CF32".to_owned()]);
    assert_eq!(cf32, StreamFormat::Cf32);
    assert_eq!(cf32.soapy_name(), "CF32");
    assert_eq!(cf32.sample_format(), SampleFormat::Cf32);

    let cs16 = StreamFormat::choose(&["CS8".to_owned(), "cs16".to_owned()]);
    assert_eq!(cs16, StreamFormat::Cs16);
    assert_eq!(cs16.soapy_name(), "CS16");
    assert_eq!(cs16.sample_format(), SampleFormat::Cs16);

    // No list (the symbol is missing, or the driver reported nothing) and
    // an all-unknown list both fall back to CF32.
    assert_eq!(StreamFormat::choose(&[]), StreamFormat::Cf32);
    assert_eq!(
        StreamFormat::choose(&["CU8".to_owned()]),
        StreamFormat::Cf32
    );
}

// -- scratch buffer normalization ----------------------------------------

#[test]
fn scratch_normalizes_both_stream_formats() {
    let mut cf32 = Scratch::new(StreamFormat::Cf32);
    cf32.ensure(4);
    if let Scratch::Cf32(buf) = &mut cf32 {
        buf[..4].copy_from_slice(&[-1.0, 1.0, 0.0, 0.25]);
    } else {
        panic!("wrong scratch variant");
    }
    let mut out = [Complex::new(9.0, 9.0); 2];
    assert_eq!(cf32.to_complex(2, &mut out), 2);
    assert_eq!(out[0], Complex::new(-1.0, 1.0));
    assert_eq!(out[1], Complex::new(0.0, 0.25));

    let mut cs16 = Scratch::new(StreamFormat::Cs16);
    cs16.ensure(4);
    if let Scratch::Cs16(buf) = &mut cs16 {
        buf[..4].copy_from_slice(&[i16::MIN, 16_384, 0, -16_384]);
    } else {
        panic!("wrong scratch variant");
    }
    assert_eq!(cs16.to_complex(2, &mut out), 2);
    assert_eq!(out[0], Complex::new(-1.0, 0.5));
    assert_eq!(out[1], Complex::new(0.0, -0.5));
}

#[test]
fn scratch_never_reads_past_what_the_driver_filled() {
    // A driver claiming more samples than the buffer holds must clamp, not
    // panic — `read()` also caps the count, so this is belt and braces.
    let mut scratch = Scratch::new(StreamFormat::Cf32);
    scratch.ensure(4);
    let mut out = [Complex::new(0.0, 0.0); 8];
    assert_eq!(scratch.to_complex(64, &mut out), 2);

    // Growing never shrinks an already-large buffer.
    scratch.ensure(64);
    scratch.ensure(2);
    if let Scratch::Cf32(buf) = &scratch {
        assert_eq!(buf.len(), 64);
    }
}

#[test]
fn hz_conversions_saturate_instead_of_wrapping() {
    assert_eq!(hz_u32(2_048_000.4), 2_048_000);
    assert_eq!(hz_u32(2_047_999.6), 2_048_000);
    assert_eq!(hz_u32(-1.0), 0);
    assert_eq!(hz_u32(f64::NAN), 0);
    assert_eq!(hz_u32(1e30), u32::MAX);

    assert_eq!(hz_u64(392_000_000.0), 392_000_000);
    assert_eq!(hz_u64(f64::INFINITY), 0);
    assert_eq!(hz_u64(1e30), u64::MAX);
}

#[test]
fn a_hackrf_gets_its_gain_in_steps_it_has_and_never_from_the_amplifier() {
    for total in 0..=102u8 {
        let (lna, vga) = hackrf_stages(f32::from(total));
        assert!((0.0..=40.0).contains(&lna) && lna % 8.0 == 0.0, "LNA {lna}");
        assert!((0.0..=62.0).contains(&vga) && vga % 2.0 == 0.0, "VGA {vga}");
        assert!(
            (lna + vga - f32::from(total)).abs() <= 4.0,
            "{total}: {lna} + {vga}"
        );
    }
    assert_eq!(hackrf_stages(-10.0), (0.0, 0.0));
    assert_eq!(hackrf_stages(1_000.0), (40.0, 62.0));
}

/// A libSoapySDR that follows a script. Only what a stream and the settings need does anything.
mod fake {
    use std::cell::{Cell, RefCell};
    use std::ffi::CStr;

    use super::*;

    thread_local! {
        /// Microseconds.
        static TIME: Cell<i64> = const { Cell::new(0) };
        static HARDWARE_TIME: Cell<bool> = const { Cell::new(false) };
        /// What the next reads do: samples, or a status if negative.
        static SCRIPT: RefCell<Vec<c_int>> = const { RefCell::new(Vec::new()) };
        static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    pub const RATE: u32 = 1_000_000;

    pub fn wait(us: i64) {
        TIME.set(TIME.get() + us);
    }
    pub fn next(script: &[c_int]) {
        SCRIPT.set(script.iter().rev().copied().collect());
    }
    pub fn calls() -> Vec<String> {
        CALLS.take()
    }
    fn clock() -> Duration {
        Duration::from_micros(TIME.get().unsigned_abs())
    }
    fn text(pointer: *const c_char) -> String {
        // SAFETY: the source passes NUL-terminated strings.
        unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned()
    }

    unsafe extern "C" fn enumerate(
        _: *const SoapySdrKwargs,
        count: *mut usize,
    ) -> *mut SoapySdrKwargs {
        // SAFETY: the source passes a pointer to a number of its own.
        unsafe { *count = 0 };
        ptr::null_mut()
    }
    unsafe extern "C" fn clear(_: *mut SoapySdrKwargs, _: usize) {}
    unsafe extern "C" fn make(_: *const c_char) -> *mut SoapySdrDevice {
        ptr::null_mut()
    }
    unsafe extern "C" fn unmake(_: *mut SoapySdrDevice) -> c_int {
        0
    }
    unsafe extern "C" fn last_error() -> *const c_char {
        c"".as_ptr()
    }
    unsafe extern "C" fn set_frequency(
        _: *mut SoapySdrDevice,
        _: c_int,
        _: usize,
        _: c_double,
        _: *const SoapySdrKwargs,
    ) -> c_int {
        0
    }
    unsafe extern "C" fn number(_: *const SoapySdrDevice, _: c_int, _: usize) -> c_double {
        0.0
    }
    unsafe extern "C" fn ranges(
        _: *const SoapySdrDevice,
        _: c_int,
        _: usize,
        _: *mut usize,
    ) -> *mut SoapySdrRange {
        ptr::null_mut()
    }
    unsafe extern "C" fn set_rate(
        _: *mut SoapySdrDevice,
        _: c_int,
        _: usize,
        _: c_double,
    ) -> c_int {
        0
    }
    unsafe extern "C" fn no(_: *const SoapySdrDevice, _: c_int, _: usize) -> u8 {
        0
    }
    unsafe extern "C" fn set_mode(_: *mut SoapySdrDevice, _: c_int, _: usize, _: u8) -> c_int {
        0
    }
    unsafe extern "C" fn set_gain(
        _: *mut SoapySdrDevice,
        _: c_int,
        _: usize,
        db: c_double,
    ) -> c_int {
        CALLS.with_borrow_mut(|calls| calls.push(format!("total {db}")));
        0
    }
    unsafe extern "C" fn set_stage(
        _: *mut SoapySdrDevice,
        _: c_int,
        _: usize,
        name: *const c_char,
        db: c_double,
    ) -> c_int {
        CALLS.with_borrow_mut(|calls| calls.push(format!("{} {db}", text(name))));
        0
    }
    unsafe extern "C" fn gain_range(_: *const SoapySdrDevice, _: c_int, _: usize) -> SoapySdrRange {
        range(0.0, 116.0, 1.0)
    }
    unsafe extern "C" fn write(
        _: *mut SoapySdrDevice,
        key: *const c_char,
        value: *const c_char,
    ) -> c_int {
        CALLS.with_borrow_mut(|calls| calls.push(format!("{}={}", text(key), text(value))));
        0
    }
    unsafe extern "C" fn setup(
        _: *mut SoapySdrDevice,
        direction: c_int,
        _: *const c_char,
        _: *const usize,
        _: usize,
        _: *const SoapySdrKwargs,
    ) -> *mut SoapySdrStream {
        assert_eq!(direction, SOAPY_SDR_RX, "never a transmitter");
        ptr::dangling_mut::<u64>().cast()
    }
    unsafe extern "C" fn activate(
        _: *mut SoapySdrDevice,
        _: *mut SoapySdrStream,
        _: c_int,
        _: c_longlong,
        _: usize,
    ) -> c_int {
        0
    }
    unsafe extern "C" fn deactivate(
        _: *mut SoapySdrDevice,
        _: *mut SoapySdrStream,
        _: c_int,
        _: c_longlong,
    ) -> c_int {
        0
    }
    unsafe extern "C" fn close(_: *mut SoapySdrDevice, _: *mut SoapySdrStream) -> c_int {
        0
    }
    unsafe extern "C" fn read(
        _: *mut SoapySdrDevice,
        _: *mut SoapySdrStream,
        _: *const *mut c_void,
        _: usize,
        flags: *mut c_int,
        time_ns: *mut c_longlong,
        _: c_long,
    ) -> c_int {
        let status = SCRIPT.with_borrow_mut(|script| script.pop().expect("a scripted read"));
        if HARDWARE_TIME.get() {
            // SAFETY: the source passes pointers to numbers of its own.
            unsafe {
                *flags = SOAPY_SDR_HAS_TIME;
                *time_ns = TIME.get() * 1_000;
            }
        }
        // One sample lasts one microsecond.
        wait(i64::from(status.max(0)));
        status
    }

    pub fn source(driver: &str, hardware_time: bool) -> SoapySource {
        HARDWARE_TIME.set(hardware_time);
        let api = Api {
            // Never asked for a symbol. It is only here because the field wants a library.
            library: NativeLibrary::open("libc", &["libc.so.6"]).expect("every program has it"),
            abi: SoapyAbi::V08,
            enumerate,
            kwargs_list_clear: clear,
            free: None,
            make_str_args: make,
            unmake,
            last_error,
            err_to_str: None,
            set_frequency,
            get_frequency: number,
            get_frequency_range: ranges,
            has_frequency_correction: None,
            set_frequency_correction: None,
            set_sample_rate: set_rate,
            get_sample_rate: number,
            get_sample_rate_range: None,
            list_sample_rates: None,
            has_gain_mode: no,
            get_gain_mode: None,
            set_gain_mode: set_mode,
            set_gain,
            set_gain_element: Some(set_stage),
            get_gain: number,
            get_gain_range: gain_range,
            write_setting: write,
            read_setting: None,
            get_stream_formats: None,
            strings_clear: None,
            setup_stream: SetupStream::V08(setup),
            activate_stream: activate,
            read_stream: read,
            deactivate_stream: deactivate,
            close_stream: close,
            get_stream_mtu: None,
        };
        let mut source = SoapySource {
            api: Arc::new(api),
            info: DeviceInfo::new(Backend::Soapy, 0, "fake").with_args(format!("driver={driver}")),
            caps: SoapySource::unknown_capabilities(),
            device: ptr::dangling_mut::<u64>().cast(),
            stream: ptr::null_mut(),
            stream_format: StreamFormat::Cf32,
            scratch: Scratch::new(StreamFormat::Cf32),
            mtu: 0,
            center_freq_hz: 0,
            sample_rate_hz: RATE,
            gain: Gain::Db(0.0),
            freq_correction_ppm: 0,
            streaming: false,
            overflows: Overflows::default(),
            clock,
            lost: 0,
        };
        source.probe();
        source.sample_rate_hz = RATE;
        source
    }
}

#[test]
fn an_overflow_is_reported_with_the_samples_behind_it() {
    // By the clock, a gap is a little long by what the driver had buffered. Here that is nothing.
    for hardware_time in [false, true] {
        let mut source = fake::source("other", hardware_time);
        source.start_stream().expect("start");
        let mut out = vec![Complex::new(0.0, 0.0); 1_000];
        fake::next(&[1_000, 1_000]);
        source.read(&mut out).expect("read");
        // Late, but the driver says nothing is missing.
        fake::wait(5_000);
        source.read(&mut out).expect("read");
        assert_eq!(source.lost_samples(), 0);

        fake::wait(3_000);
        fake::next(&[SOAPY_SDR_OVERFLOW, 1_000, 1_000]);
        assert_eq!(source.read(&mut out).expect("read"), 1_000);
        assert_eq!(
            source.lost_samples(),
            3_000,
            "hardware time: {hardware_time}"
        );
        source.read(&mut out).expect("read");
        assert_eq!(source.lost_samples(), 3_000, "counted once");
        source.stop().expect("stop");
    }
}

#[test]
fn a_hackrf_is_never_asked_for_a_total_gain() {
    let mut source = fake::source("hackrf", false);
    // Its real driver answers when asked for the switch. This one has no answers.
    source.caps.supports_bias_tee = true;
    source.set_bias_tee(false).expect("bias tee");
    source.set_amplifier(false).expect("amplifier");
    source.set_gain(Gain::Db(1_000.0)).expect("gain");
    assert_eq!(source.gain(), Gain::Db(102.0));
    assert_eq!(
        fake::calls(),
        ["bias_tx=false", "AMP 0", "LNA 40", "VGA 62"]
    );

    let mut other = fake::source("other", false);
    other.set_gain(Gain::Db(20.0)).expect("gain");
    assert!(
        other.set_amplifier(false).is_err(),
        "it has none that we know of"
    );
    assert_eq!(fake::calls(), ["total 20"]);
}
