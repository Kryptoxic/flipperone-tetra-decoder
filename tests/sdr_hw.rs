// Ported from Rust-TETRA-Decoder 12780f6, tests/sdr_hw.rs.
//! Hardware-gated SDR tests — RTL-SDR, Airspy, and SoapySDR, on real devices.
//!
//! Every test in this file is `#[ignore]`d and additionally checks
//! `TETRA_HW_TESTS=1` at runtime before doing anything with a device, so that
//! nothing here runs by default or is needed for a passing check.
//!
//! This file **compiles** with and without the
//! `rtlsdr`/`airspy`/`soapysdr`/`sdrplay` features (the device-specific tests
//! are behind matching
//! `#[cfg(feature = "...")]` gates), and it compiles — but does not
//! meaningfully run anything — on a machine with no vendor library installed
//! at all, since backend construction only touches the library at
//! `enumerate`/`open` time (see `src/sdr/mod.rs`, "Runtime loading, not
//! link-time").
//!
//! # Manual steps to actually run these
//!
//! ```text
//! # RTL-SDR: plug in a dongle (release it from the kernel DVB driver first).
//! sudo modprobe -r dvb_usb_rtl28xxu   # Linux only, if the kernel claimed it
//! TETRA_HW_TESTS=1 cargo test --no-default-features --features sdrplay --test sdr_hw -- --ignored rtlsdr
//!
//! # Airspy: plug in an Airspy R2 or Mini.
//! TETRA_HW_TESTS=1 cargo test --no-default-features --features sdrplay --test sdr_hw -- --ignored airspy
//!
//! # SoapySDR: plug in any Soapy-supported radio (HackRF One, LimeSDR, …) and
//! # confirm a driver module sees it first (see `src/sdr/soapy.rs`'s own
//! # manual-test docs for `SoapySDRUtil --find` / `--probe`).
//! TETRA_HW_TESTS=1 cargo test --no-default-features --features sdrplay --test sdr_hw -- --ignored soapy
//!
//! # SDRplay (RSP): install SDRplay's own API package (no SoapySDR needed) and
//! # make sure its background service is running, then:
//! TETRA_HW_TESTS=1 cargo test --no-default-features --features sdrplay --test sdr_hw -- --ignored sdrplay
//!
//! # If sdrplay_api.dll is neither on PATH nor in the default directory:
//! SDRPLAY_API_DIR="E:\Program Files\SDRplay\API" TETRA_HW_TESTS=1 \
//!   cargo test --no-default-features --features sdrplay --test sdr_hw -- --ignored sdrplay
//!
//! # All four at once:
//! TETRA_HW_TESTS=1 cargo test --no-default-features --features sdrplay \
//!   --test sdr_hw -- --ignored
//! ```
//!
//! A local radio isn't tuned to a live TETRA carrier in general, so these
//! assert only that streaming produces **non-zero, sane-power** samples
//! (noise floor, not silence and not a saturated/clipped rail) — a live-air
//! test that must locate an actual TETRA signal belongs to the `phy`
//! suites, once demod/sync exist.

use std::env;

use num_complex::Complex;
use tetra::sdr::SdrBackend;
use tetra::sdr::SdrSource;

/// Read the hardware-test gate. `Ok` only for exactly `"1"`, matching every
/// other gated check in this codebase; anything else (unset, `"0"`, `"true"`,
/// typos) is treated as "hardware tests are off".
fn hardware_tests_enabled() -> bool {
    env::var("TETRA_HW_TESTS").as_deref() == Ok("1")
}

/// Skip helper: prints why and returns, rather than failing, when the gate is
/// closed — so `cargo test -- --ignored` without the env var reports a clean
/// pass-through instead of a false failure.
macro_rules! require_hw_gate {
    ($name:expr) => {
        if !hardware_tests_enabled() {
            eprintln!(
                "skipping {}: set TETRA_HW_TESTS=1 and plug in the device to run this test \
                 (see the module docs in tests/sdr_hw.rs for exact steps)",
                $name
            );
            return;
        }
    };
}

/// Roughly the noise floor a receiver on AGC should read with an antenna
/// connected but no strong local signal — well above digital silence, well
/// below a saturated front end. Loose on purpose: this is a sanity check, not
/// a calibrated measurement.
const SANE_POWER_DB_MIN: f32 = -90.0;
const SANE_POWER_DB_MAX: f32 = 0.0;

/// Mean power of a block of samples, in dB — plain arithmetic,
/// kept here.
fn power_db(samples: &[Complex<f32>]) -> f32 {
    if samples.is_empty() {
        return f32::NEG_INFINITY;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(s.norm_sqr())).sum();
    let mean = sum / samples.len() as f64;
    (10.0 * (mean + 1e-12).log10()) as f32
}

/// Stream roughly one second of samples at the source's current rate.
fn stream_one_second(source: &mut dyn SdrSource) -> Vec<Complex<f32>> {
    let rate = source.sample_rate().max(1) as usize;
    source.start_stream().expect("start_stream");
    let capture_started = std::time::Instant::now();
    let mut out = Vec::with_capacity(rate);
    let mut buf = vec![Complex::new(0.0, 0.0); 65_536];
    while out.len() < rate {
        let n = source.read(&mut buf).expect("read");
        assert!(
            n > 0,
            "a live hardware source must never signal end of stream"
        );
        out.extend_from_slice(&buf[..n]);
    }
    eprintln!(
        "collected {} samples at declared {} Hz in {:?}",
        out.len(),
        rate,
        capture_started.elapsed()
    );
    let stop_started = std::time::Instant::now();
    source.stop().expect("stop");
    eprintln!("stream stop completed in {:?}", stop_started.elapsed());
    out
}

/// Common assertions once a device has produced a second of samples: not
/// silent, not saturated, and normalized as every backend promises.
fn assert_stream_is_sane(samples: &[Complex<f32>]) {
    assert!(
        !samples.is_empty(),
        "expected at least one second of samples"
    );
    assert!(
        samples
            .iter()
            .all(|s| s.re.abs() <= 1.0 && s.im.abs() <= 1.0),
        "a sample escaped the documented [-1.0, 1.0] envelope"
    );
    assert!(
        samples.iter().any(|s| s.norm_sqr() > 0.0),
        "stream was all-zero: check the antenna/USB connection"
    );
    let db = power_db(samples);
    assert!(
        (SANE_POWER_DB_MIN..=SANE_POWER_DB_MAX).contains(&db),
        "measured power {db} dB is outside the sane range \
         [{SANE_POWER_DB_MIN}, {SANE_POWER_DB_MAX}] dB — check antenna/gain"
    );
}

mod rtlsdr {
    use tetra::sdr::rtlsdr::RtlSdrSource;
    use tetra::sdr::{Backend, DeviceInfo, Gain};

    use super::*;

    /// Center frequency to tune to for the smoke test: inside the TETRA
    /// downlink band (EN 300 392-2), not tied to any specific live network.
    const TEST_FREQ_HZ: u64 = 392_500_000;
    const TEST_RATE_HZ: u32 = 2_048_000;

    #[test]
    #[ignore = "requires a real RTL-SDR dongle; set TETRA_HW_TESTS=1"]
    fn enumerate_tune_gain_and_stream() {
        require_hw_gate!("rtlsdr::enumerate_tune_gain_and_stream");

        let devices: Vec<DeviceInfo> = RtlSdrSource::enumerate();
        assert!(
            !devices.is_empty(),
            "no RTL-SDR dongle found: is one plugged in and released from the kernel driver?"
        );
        assert_eq!(devices[0].backend, Backend::RtlSdr);
        eprintln!("testing {}", devices[0]);

        let mut source = RtlSdrSource::open(&devices[0]).expect("open the first RTL-SDR dongle");
        source
            .set_sample_rate(TEST_RATE_HZ)
            .expect("set_sample_rate");
        source
            .set_center_freq(TEST_FREQ_HZ)
            .expect("set_center_freq");
        source.set_gain(Gain::Auto).expect("set_gain(Auto)");
        assert_eq!(source.gain(), Gain::Auto);

        // A concrete manual gain too, since AGC alone would not catch a
        // regression in the tuner-gain snapping path.
        source.set_gain(Gain::Db(20.0)).expect("set_gain(20 dB)");

        let samples = stream_one_second(&mut source);
        assert_stream_is_sane(&samples);
        // Exercise the same stop/reconfigure/start path used by the runner.
        source
            .set_freq_correction_ppm(0)
            .expect("apply zero PPM correction");
        source
            .set_freq_correction_ppm(0)
            .expect("reapply unchanged PPM correction");
        source.set_sample_rate(1_024_000).expect("change rate");
        assert_eq!(source.sample_rate(), 1_024_000);
        source.start_stream().expect("restart at changed rate");
        source.set_center_freq(390_562_500).expect("live retune");
        assert_eq!(source.center_freq(), 390_562_500);
        source.set_gain(Gain::Auto).expect("live automatic gain");
        let mut buffer = vec![Complex::new(0.0, 0.0); 16_384];
        assert!(source.read(&mut buffer).expect("read after live controls") > 0);
        source.set_gain(Gain::Db(30.0)).expect("live manual gain");
        assert!(source.read(&mut buffer).expect("read after manual gain") > 0);
        source.stop().expect("stop after live controls");
        source.set_sample_rate(TEST_RATE_HZ).expect("restore rate");
        let samples = stream_one_second(&mut source);
        assert_stream_is_sane(&samples);
    }
}

mod airspy {
    use tetra::sdr::airspy::AirspySource;
    use tetra::sdr::{Backend, DeviceInfo, Gain};

    use super::*;

    const TEST_FREQ_HZ: u64 = 392_500_000;

    #[test]
    #[ignore = "requires a real Airspy device; set TETRA_HW_TESTS=1"]
    fn enumerate_tune_gain_and_stream() {
        require_hw_gate!("airspy::enumerate_tune_gain_and_stream");

        let devices: Vec<DeviceInfo> = AirspySource::enumerate();
        assert!(
            !devices.is_empty(),
            "no Airspy device found: is an R2 or Mini plugged in?"
        );
        assert_eq!(devices[0].backend, Backend::Airspy);

        let mut source = AirspySource::open(&devices[0]).expect("open the first Airspy device");
        eprintln!("testing {}: {:?}", source.device(), source.capabilities());
        source
            .set_center_freq(TEST_FREQ_HZ)
            .expect("set_center_freq");
        source.set_gain(Gain::Auto).expect("set_gain(Auto)");
        assert_eq!(source.gain(), Gain::Auto);

        // Airspy's linearity-gain curve, per the backend's module docs.
        source.set_gain(Gain::Db(12.0)).expect("set_gain(12 dB)");

        let samples = stream_one_second(&mut source);
        assert_stream_is_sane(&samples);

        let initial_rate = source.sample_rate();
        let tetra::sdr::SampleRateSupport::Discrete(rates) =
            source.capabilities().sample_rates.clone()
        else {
            panic!("Airspy must report its discrete hardware rates");
        };
        for rate in rates {
            source
                .set_sample_rate(rate)
                .expect("select advertised rate");
            assert_eq!(source.sample_rate(), rate);
            source.start_stream().expect("restart at advertised rate");
            assert!(source.set_sample_rate(rate).is_err());
            source
                .set_center_freq(390_562_500)
                .expect("live retune to MCCH");
            assert_eq!(source.center_freq(), 390_562_500);
            let mut buffer = vec![Complex::new(0.0, 0.0); 16_384];
            for gain in [Gain::Auto, Gain::Db(0.0), Gain::Db(21.0), Gain::Db(12.0)] {
                source.set_gain(gain).expect("live gain change");
                assert_eq!(source.gain(), gain);
                assert!(source.read(&mut buffer).expect("read after live controls") > 0);
            }
            source.stop().expect("stop after live controls");
            let samples = stream_one_second(&mut source);
            assert_stream_is_sane(&samples);
        }
        source
            .set_sample_rate(initial_rate)
            .expect("restore initial rate");
        let samples = stream_one_second(&mut source);
        assert_stream_is_sane(&samples);
    }
}

mod soapy {
    use tetra::sdr::soapy::SoapySource;
    use tetra::sdr::{Backend, DeviceInfo, Gain};

    use super::*;

    // Values from `src/sdr/soapy.rs`'s own "Manual smoke sequence on real
    // hardware (HackRF One / SDRplay RSP1A)" doc comment, reproduced exactly
    // so this test and that documentation cannot silently drift apart.
    const TEST_RATE_HZ: u32 = 2_048_000;
    const TEST_FREQ_HZ: u64 = 392_000_000;
    const TEST_GAIN_DB: f32 = 30.0;

    #[test]
    #[ignore = "requires a real SoapySDR-supported device; set TETRA_HW_TESTS=1"]
    fn enumerate_tune_gain_and_stream() {
        require_hw_gate!("soapy::enumerate_tune_gain_and_stream");

        let devices: Vec<DeviceInfo> = SoapySource::enumerate();
        assert!(
            !devices.is_empty(),
            "no SoapySDR device found: run `SoapySDRUtil --find` first to confirm a driver \
             module sees it (see src/sdr/soapy.rs's own manual-test docs)"
        );
        assert_eq!(devices[0].backend, Backend::Soapy);

        let mut source = SoapySource::open(&devices[0]).expect("open the first SoapySDR device");
        source
            .set_sample_rate(TEST_RATE_HZ)
            .expect("set_sample_rate");
        source
            .set_center_freq(TEST_FREQ_HZ)
            .expect("set_center_freq");
        source
            .set_gain(Gain::Db(TEST_GAIN_DB))
            .expect("set_gain(30 dB)");

        // AGC too, if this driver reports it — not every Soapy driver does.
        if source.capabilities().supports_agc {
            source.set_gain(Gain::Auto).expect("set_gain(Auto)");
            assert_eq!(source.gain(), Gain::Auto);
        }

        let samples = stream_one_second(&mut source);
        assert_stream_is_sane(&samples);
    }
}

#[cfg(feature = "sdrplay")]
mod sdrplay {
    use tetra::sdr::sdrplay::{GainStep, SdrplaySource};
    use tetra::sdr::{self, Backend, DeviceInfo, Gain, GainSupport};

    use super::*;

    // The RSP's own default rate, and a TETRA downlink frequency.
    const TEST_RATE_HZ: u32 = 2_000_000;
    const TEST_FREQ_HZ: u64 = 392_000_000;
    /// A retune far enough to cross no band edge, so the gain ladder is
    /// unchanged and a re-applied rung must be identical.
    const RETUNE_FREQ_HZ: u64 = 390_562_500;

    /// Exercise the native `sdrplay` backend end-to-end on a real RSP through
    /// the public seam (`enumerate_backend`/`open` with `Backend::SdrPlay`),
    /// so this covers the exact path production uses.
    #[test]
    #[ignore = "requires a real SDRplay RSP + running SDRplay API service; set TETRA_HW_TESTS=1"]
    fn enumerate_tune_gain_and_stream() {
        require_hw_gate!("sdrplay::enumerate_tune_gain_and_stream");
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();

        let devices: Vec<DeviceInfo> = sdr::enumerate_backend(Backend::SdrPlay);
        assert!(
            !devices.is_empty(),
            "no SDRplay RSP found: install SDRplay's API package, make sure its background \
             service is running, and check the device is not already claimed by another \
             application (set SDRPLAY_API_DIR if the library is in a non-default directory)"
        );
        for d in &devices {
            assert_eq!(d.backend, Backend::SdrPlay);
            // Enumeration names the model and carries a reopenable serial.
            assert!(d.label.starts_with("SDRplay"), "{}", d.label);
            if let Some(serial) = &d.serial {
                assert_eq!(d.parsed_args().get("serial"), Some(serial.as_str()));
            }
        }

        let mut source = sdr::open(&devices[0]).expect("open the first SDRplay RSP");
        assert_eq!(source.backend(), Backend::SdrPlay);
        // The API is a zero-IF 16-bit source, tunes the whole TETRA band, and
        // has a real ppm trim (unlike libairspy).
        assert!(source.capabilities().supports_agc);
        assert!(source.capabilities().supports_ppm_correction);
        assert!(source.capabilities().freq.contains(TEST_FREQ_HZ));
        // The advertised gain range must be the real ladder, not the
        // placeholder the source is constructed with.
        let GainSupport::Range { max_db, .. } = source.capabilities().gain else {
            panic!("the SDRplay backend advertises a stepped gain range");
        };
        assert!(
            max_db > 1.0,
            "capabilities still carry the placeholder gain range (max_db = {max_db})"
        );

        source
            .set_sample_rate(TEST_RATE_HZ)
            .expect("set_sample_rate");
        assert_eq!(source.sample_rate(), TEST_RATE_HZ);
        source
            .set_center_freq(TEST_FREQ_HZ)
            .expect("set_center_freq");
        assert_eq!(source.center_freq(), TEST_FREQ_HZ);

        // A manual rung on the gain ladder. `Gain::Db` is a ladder index here,
        // not calibrated dB (see src/sdr/sdrplay.rs, "Gain"), and whatever is
        // applied must be exactly what `gain()` reports back. Before
        // `start_stream` these only stage the parameter block — the hardware
        // sees them at `sdrplay_api_Init`, and the streaming path below is
        // what exercises `sdrplay_api_Update`.
        source.set_gain(Gain::Db(40.0)).expect("set_gain(rung 40)");
        assert_eq!(source.gain(), Gain::Db(40.0));
        // A request past the top of the ladder clamps rather than failing.
        source.set_gain(Gain::Db(1e6)).expect("set_gain(saturated)");
        let Gain::Db(applied) = source.gain() else {
            panic!("a manual gain must not read back as auto");
        };
        assert!(applied > 0.0 && applied < 1e6);
        assert!(
            applied <= max_db,
            "a saturated request landed on rung {applied}, past the advertised {max_db}"
        );

        // Back to the API's AGC, which is the default and what `--gain auto`
        // selects.
        source.set_gain(Gain::Auto).expect("set_gain(Auto)");
        assert_eq!(source.gain(), Gain::Auto);

        // `devParams->ppm`, a real control on this family.
        source
            .set_freq_correction_ppm(2)
            .expect("set_freq_correction_ppm");
        assert_eq!(source.freq_correction_ppm(), 2);
        source.set_freq_correction_ppm(0).expect("reset ppm");

        let samples = stream_one_second(source.as_mut());
        assert_stream_is_sane(&samples);

        // Retuning and changing gain *while streaming* is what a scan
        // needs, and is the path that goes through `sdrplay_api_Update`.
        source.start_stream().expect("restart");
        source
            .set_center_freq(RETUNE_FREQ_HZ)
            .expect("retune while streaming");
        assert_eq!(source.center_freq(), RETUNE_FREQ_HZ);
        source
            .set_gain(Gain::Db(30.0))
            .expect("set_gain while streaming");
        let mut buf = vec![Complex::new(0.0, 0.0); 65_536];
        let n = source.read(&mut buf).expect("read after retune");
        assert!(
            n > 0,
            "a live hardware source must never signal end of stream"
        );
        source.stop().expect("stop");

        // Stop is idempotent, and a stopped source can be reconfigured.
        source.stop().expect("second stop is a no-op");
        assert!(!source.is_streaming());

        // Release the device before reopening it below: the API hands an RSP
        // to one client at a time.
        drop(source);
        gain_ladder_is_accepted_by_the_device(&devices[0]);
        if devices[0].label.contains("RSPdx") {
            rspdx_front_end_restart_retune_and_rate(&devices[0]);
            rspdx_hdr_bandwidths(&devices[0]);
        }
    }

    /// Keep this inside the single SDRplay test so the harness cannot open
    /// the same receiver concurrently. Bias voltage stays off on the attached
    /// passive antenna; antenna B/C reception needs separate connections.
    fn rspdx_front_end_restart_retune_and_rate(info: &DeviceInfo) {
        for options in [
            "antenna=A,rf_notch=on,dab_notch=on,bias_t=off,lna_state=0,agc=50hz,agc_setpoint=-30",
            "antenna=A,rf_notch=off,dab_notch=off,bias_t=off,lna_state=3,if_gr=35,agc=off",
            "antenna=A,lna_state=0,agc=100hz,agc_setpoint=-40,bias_t=off",
            "antenna=A,hdr=on,hdr_bw=1700,bias_t=off,lna_state=0,agc=5hz",
        ] {
            let mut configured = info.clone();
            configured.args = Some(format!(
                "{},{}",
                info.args.as_deref().unwrap_or_default(),
                options
            ));
            let mut source = sdr::open(&configured).expect("open RSPdx with front-end options");
            source.set_center_freq(RETUNE_FREQ_HZ).expect("tune MCCH");
            source.set_sample_rate(TEST_RATE_HZ).expect("initial rate");
            // Runner startup also sets gain after open; explicit front-end
            // fields must survive that path.
            source.set_gain(Gain::Auto).expect("apply runner gain");
            let expected_gain = source.gain();
            let samples = stream_one_second(source.as_mut());
            assert_stream_is_sane(&samples);
            source
                .start_stream()
                .expect("restart with front-end options");
            for frequency in [430_000_000, RETUNE_FREQ_HZ] {
                source
                    .set_center_freq(frequency)
                    .expect("cross LNA band boundary");
                let mut buffer = vec![Complex::new(0.0, 0.0); 16_384];
                assert!(source.read(&mut buffer).expect("read after band crossing") > 0);
            }
            assert_eq!(source.gain(), expected_gain);
            source.stop().expect("stop before rate change");
            source.set_sample_rate(3_000_000).expect("rate change");
            assert_eq!(source.sample_rate(), 3_000_000);
            source.start_stream().expect("start at changed rate");
            source.stop().expect("stop before restoring rate");
            source.set_sample_rate(TEST_RATE_HZ).expect("restore rate");
            assert_eq!(source.gain(), expected_gain);
            source.start_stream().expect("restart at original rate");
            let mut buffer = vec![Complex::new(0.0, 0.0); 16_384];
            assert!(source.read(&mut buffer).expect("read after rate changes") > 0);
            source.stop().expect("stop configured source");
            if options.contains("hdr=on") {
                // API 3.15 section 3.15 names 875 kHz as an HDR center.
                // This checks stream/lifecycle acceptance, not LF decoding.
                source
                    .set_center_freq(875_000)
                    .expect("select documented HDR center");
                assert!(source.set_center_freq(1_000_000).is_err());
                assert_eq!(source.center_freq(), 875_000);
                assert!(source.set_sample_rate(3_000_000).is_err());
                assert_eq!(source.sample_rate(), TEST_RATE_HZ);
                let started = std::time::Instant::now();
                let samples = stream_one_second(source.as_mut());
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(6),
                    "HDR must deliver the declared rate, not an internally divided rate"
                );
                assert_stream_is_sane(&samples);
                source.start_stream().expect("restart in HDR");
                source
                    .set_center_freq(RETUNE_FREQ_HZ)
                    .expect("leave HDR for MCCH");
                assert!(source.read(&mut buffer).expect("read after leaving HDR") > 0);
                source
                    .set_center_freq(875_000)
                    .expect("enter HDR from a live UHF stream");
                assert!(source.read(&mut buffer).expect("read after entering HDR") > 0);
                source
                    .set_center_freq(RETUNE_FREQ_HZ)
                    .expect("return to MCCH after live HDR entry");
                source.stop().expect("stop after HDR transition");
            }
            eprintln!("RSPdx front-end lifecycle passed: {options}");
        }
    }

    fn rspdx_hdr_bandwidths(info: &DeviceInfo) {
        for (bandwidth_khz, center_hz) in [(200, 135_000), (500, 250_000), (1200, 1_125_000)] {
            let mut configured = info.clone();
            configured.args = Some(format!(
                "{},antenna=A,hdr=on,hdr_bw={bandwidth_khz},lna_state=0,agc=50hz,bias_t=off",
                info.args.as_deref().unwrap_or_default()
            ));
            let mut source = sdr::open(&configured).expect("open RSPdx HDR bandwidth profile");
            source
                .set_center_freq(center_hz)
                .expect("tune documented HDR center");
            let started = std::time::Instant::now();
            let samples = stream_one_second(source.as_mut());
            assert!(
                started.elapsed() < std::time::Duration::from_secs(6),
                "HDR must deliver the declared rate, not an internally divided rate"
            );
            assert_stream_is_sane(&samples);
            eprintln!("RSPdx HDR stream accepted: {bandwidth_khz} kHz at {center_hz} Hz");
        }
    }

    /// Every rung the ladder advertises must be one the real device accepts —
    /// including both ends, which is where an LNA-state table off by one would
    /// surface as `sdrplay_api_OutOfRange`.
    ///
    /// Opened as a concrete [`SdrplaySource`] rather than through `sdr::open`,
    /// because the ladder is a backend detail the object-safe seam deliberately
    /// does not expose. Called inline from the test above rather than being a
    /// second `#[test]`: there is one radio, and the harness runs tests in
    /// parallel.
    fn gain_ladder_is_accepted_by_the_device(info: &DeviceInfo) {
        let mut source = SdrplaySource::open(info).expect("reopen as a concrete SdrplaySource");
        source
            .set_center_freq(TEST_FREQ_HZ)
            .expect("set_center_freq");

        let ladder: Vec<GainStep> = source.gain_ladder().to_vec();
        assert!(!ladder.is_empty());
        // Strictly increasing in gain, which is what makes the index usable.
        for pair in ladder.windows(2) {
            assert!(pair[1].total_gr_db < pair[0].total_gr_db, "{pair:?}");
        }
        // The advertised capability must describe this exact ladder.
        assert_eq!(
            source.capabilities().gain,
            GainSupport::Range {
                min_db: 0.0,
                max_db: (ladder.len() - 1) as f32,
                step_db: 1.0,
            }
        );

        // **Streaming**, because `set_gain` only reaches the hardware through
        // `sdrplay_api_Update` once the device is initialised; on a stopped
        // source it would merely stage the parameter block and could not fail.
        source.start_stream().expect("start_stream");
        let mut buf = vec![Complex::new(0.0, 0.0); 16_384];
        for index in [0usize, ladder.len() / 2, ladder.len() - 1] {
            let db = index as f32;
            source
                .set_gain(Gain::Db(db))
                .unwrap_or_else(|e| panic!("ladder rung {index} rejected by the device: {e}"));
            assert_eq!(source.gain(), Gain::Db(db));
            // Read after each rung: `Update` is asynchronous inside the API,
            // and a rung it refused shows up as a failed read rather than as a
            // failed call.
            let n = source
                .read(&mut buf)
                .unwrap_or_else(|e| panic!("stream died on ladder rung {index}: {e}"));
            assert!(n > 0, "rung {index} produced no samples");
        }
        source.stop().expect("stop");
    }
}

#[cfg(not(feature = "sdrplay"))]
mod sdrplay {
    #[test]
    #[ignore = "requires the `sdrplay` feature and a real SDRplay RSP"]
    fn enumerate_tune_gain_and_stream() {
        eprintln!(
            "skipping: this build was not compiled with `--features sdrplay`; \
             rerun with that feature to exercise the SDRplay hardware test"
        );
    }
}

/// The env-var gate itself is testable without any hardware — this is not
/// `#[ignore]`d, so it runs in the normal hermetic suite and catches a
/// regression in `hardware_tests_enabled`/the macro without needing a device.
#[test]
fn hardware_gate_reads_only_the_exact_opt_in_value() {
    // We deliberately do not call `std::env::set_var` (documented as
    // read-only in this suite); this only exercises the parsing helper
    // against whatever the ambient environment happens to be, plus the
    // documented exact-match semantics.
    let enabled = hardware_tests_enabled();
    match env::var("TETRA_HW_TESTS") {
        Ok(v) if v == "1" => assert!(enabled),
        _ => assert!(!enabled),
    }
}

/// Exercise an explicitly named remote rtl_tcp endpoint. This is separate
/// from local-radio enumeration because network endpoints must never be
/// discovered or dialled by a normal test run.
mod rtl_tcp {
    use super::*;
    use tetra::sdr::{self, Backend, DeviceInfo, Gain};

    const FIRST_RATE_HZ: u32 = 1_024_000;
    const SECOND_RATE_HZ: u32 = 2_048_000;
    const TEST_FREQ_HZ: u64 = 421_387_500;

    fn endpoint_from_env() -> DeviceInfo {
        let host = env::var("TETRA_RTL_TCP_HOST")
            .expect("set TETRA_RTL_TCP_HOST to the authorised rtl_tcp server address");
        let port = env::var("TETRA_RTL_TCP_PORT")
            .expect("set TETRA_RTL_TCP_PORT to the authorised rtl_tcp server port")
            .parse::<u16>()
            .expect("TETRA_RTL_TCP_PORT must be a u16");
        DeviceInfo::new(Backend::RtlTcp, 0, format!("rtl_tcp://{host}:{port}"))
            .with_args(format!("host={host},port={port}"))
    }

    fn read_some(source: &mut dyn SdrSource) {
        let mut out = [Complex::new(0.0, 0.0); 16_384];
        let count = source.read(&mut out).expect("read rtl_tcp samples");
        assert!(
            count > 0,
            "a live rtl_tcp source must not return end of stream"
        );
        assert!(
            out[..count]
                .iter()
                .all(|sample| sample.re.abs() <= 1.0 && sample.im.abs() <= 1.0),
            "rtl_tcp sample escaped normalized range"
        );
    }

    #[test]
    #[ignore = "requires an authorised rtl_tcp endpoint and TETRA_HW_TESTS=1"]
    fn rate_change_stop_restart_and_final_tune() {
        require_hw_gate!("rtl_tcp::rate_change_stop_restart_and_final_tune");

        let mut source = sdr::open(&endpoint_from_env()).expect("open rtl_tcp endpoint");
        assert_eq!(source.backend(), Backend::RtlTcp);
        source
            .set_sample_rate(FIRST_RATE_HZ)
            .expect("set initial 1.024 MS/s");
        source.set_gain(Gain::Auto).expect("set automatic gain");
        source.start_stream().expect("first start");
        read_some(source.as_mut());
        source.stop().expect("first stop");

        source
            .set_sample_rate(SECOND_RATE_HZ)
            .expect("set 2.048 MS/s while stopped");
        source.start_stream().expect("second start");
        read_some(source.as_mut());
        source.stop().expect("second stop");

        source
            .set_sample_rate(FIRST_RATE_HZ)
            .expect("restore 1.024 MS/s while stopped");
        source.start_stream().expect("third start");
        source
            .set_center_freq(TEST_FREQ_HZ)
            .expect("final 421.3875 MHz tune");
        read_some(source.as_mut());
        source.stop().expect("final stop");
    }
}
