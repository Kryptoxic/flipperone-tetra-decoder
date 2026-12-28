// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/sdr/mod/tests.rs.
use super::*;

#[test]
fn backend_ids_round_trip() {
    for &backend in Backend::ALL {
        assert_eq!(backend.id().parse::<Backend>().expect("parse"), backend);
        assert_eq!(backend.to_string(), backend.id());
    }
    assert_eq!(
        "SoapySDR".parse::<Backend>().expect("alias"),
        Backend::Soapy
    );
    assert_eq!(
        " RTL-SDR ".parse::<Backend>().expect("alias"),
        Backend::RtlSdr
    );
    assert!("hackrf".parse::<Backend>().is_err());
}

#[test]
fn sdrplay_is_a_named_backend_with_aliases() {
    // Every documented spelling parses to the same variant, and the id
    // round-trips.
    for text in ["sdrplay", "SDRplay", "sdr-play", "rsp", "RSP", " sdrplay "] {
        assert_eq!(
            text.parse::<Backend>().expect(text),
            Backend::SdrPlay,
            "{text:?}"
        );
    }
    assert_eq!(Backend::SdrPlay.id(), "sdrplay");
    assert_eq!(Backend::SdrPlay.to_string(), "sdrplay");
    assert_eq!(
        Backend::SdrPlay
            .id()
            .parse::<Backend>()
            .expect("round trip"),
        Backend::SdrPlay
    );
    // It is discoverable through the shared list.
    assert!(Backend::ALL.contains(&Backend::SdrPlay));
    // It is a native backend with its own cargo feature, *not* a scoping of
    // the SoapySDR one — that is the whole point of `src/sdr/sdrplay.rs`.
    assert_eq!(Backend::SdrPlay.is_compiled_in(), cfg!(feature = "sdrplay"));
}

#[test]
fn file_backend_is_always_compiled_in() {
    assert!(Backend::File.is_compiled_in());
}

#[test]
fn captures_are_never_enumerated() {
    assert!(enumerate_backend(Backend::File).is_empty());
    assert!(enumerate_all().iter().all(|d| d.backend != Backend::File));
}

/// Only meaningful in a build that left a backend out — under
/// `--all-features` there is no "not compiled in" path to exercise.
#[cfg(not(feature = "sdrplay"))]
#[test]
fn opening_an_absent_backend_names_the_cargo_feature() {
    for &backend in Backend::ALL {
        if backend.is_compiled_in() {
            continue;
        }
        assert!(enumerate_backend(backend).is_empty());
        let info = DeviceInfo::new(backend, 0, "absent");
        let err = open(&info)
            .expect_err("backend is not compiled in")
            .to_string();
        assert!(err.contains(feature_name(backend)), "{err}");
    }
}

#[test]
fn sample_format_ids_and_sizes() {
    for &f in SampleFormat::ALL {
        assert_eq!(f.id().parse::<SampleFormat>().expect("parse"), f);
    }
    assert_eq!(SampleFormat::Cu8.bytes_per_sample(), 2);
    assert_eq!(SampleFormat::Cs8.bytes_per_sample(), 2);
    assert_eq!(SampleFormat::Cs16.bytes_per_sample(), 4);
    assert_eq!(SampleFormat::Cf32.bytes_per_sample(), 8);
    assert!("cq7".parse::<SampleFormat>().is_err());
}

#[test]
fn sample_format_from_path() {
    let p = |s: &str| SampleFormat::from_path(std::path::Path::new(s));
    assert_eq!(p("cap.cs16"), Some(SampleFormat::Cs16));
    assert_eq!(p("/tmp/CAP.CF32"), Some(SampleFormat::Cf32));
    assert_eq!(p("cap.cu8"), Some(SampleFormat::Cu8));
    // `.iq` carries no format information and must be stated explicitly.
    assert_eq!(p("cap.iq"), None);
    assert_eq!(p("cap"), None);
}

#[test]
fn gain_parses_like_the_python_original() {
    assert_eq!("auto".parse::<Gain>().expect("auto"), Gain::Auto);
    assert_eq!("AUTO".parse::<Gain>().expect("auto"), Gain::Auto);
    assert_eq!("28".parse::<Gain>().expect("num"), Gain::Db(28.0));
    assert_eq!("19.7".parse::<Gain>().expect("num"), Gain::Db(19.7));
    assert!("loud".parse::<Gain>().is_err());
    assert_eq!(Gain::Auto.as_db(), None);
    assert_eq!(Gain::Db(3.0).as_db(), Some(3.0));
}

#[test]
fn discrete_sample_rates_snap_like_capture_py() {
    // The RTL-SDR list from `capture.py`.
    let rates = SampleRateSupport::Discrete(vec![
        225_000, 900_000, 1_024_000, 1_536_000, 1_800_000, 1_920_000, 2_048_000, 2_400_000,
        2_560_000, 2_880_000, 3_200_000,
    ]);
    assert_eq!(rates.nearest(1_800_000), Some(1_800_000));
    assert_eq!(rates.nearest(2_000_000), Some(2_048_000));
    // Exactly between two supported rates: ties break toward the lower one.
    assert_eq!(rates.nearest(1_860_000), Some(1_800_000));
    assert_eq!(rates.nearest(10), Some(225_000));
    assert_eq!(rates.nearest(u32::MAX), Some(3_200_000));
    assert!(rates.accepts(2_400_000));
    assert!(!rates.accepts(2_500_000));
}

#[test]
fn ranged_sample_rates_snap_to_the_grid() {
    let rates = SampleRateSupport::Range {
        min_hz: 1_000_000,
        max_hz: 10_000_000,
        step_hz: 1_000_000,
    };
    assert_eq!(rates.nearest(2_400_000), Some(2_000_000));
    assert_eq!(rates.nearest(2_600_000), Some(3_000_000));
    assert_eq!(rates.nearest(0), Some(1_000_000));
    assert_eq!(rates.nearest(u32::MAX), Some(10_000_000));

    let fixed = SampleRateSupport::Fixed(2_048_000);
    assert_eq!(fixed.nearest(999), Some(2_048_000));
}

/// A driver-supplied range must never overflow or panic the snapper.
/// `SoapySDRDevice_getSampleRateRange` really does report wide-open ranges,
/// and the grid arithmetic used to overflow `u32` on the way to `max_hz`.
#[test]
fn wide_ranges_snap_without_overflowing() {
    let wide = SampleRateSupport::Range {
        min_hz: 1,
        max_hz: u32::MAX,
        step_hz: 1_000_000,
    };
    assert_eq!(wide.nearest(u32::MAX), Some(u32::MAX));
    assert_eq!(wide.nearest(u32::MAX - 1), Some(u32::MAX));
    assert_eq!(wide.nearest(0), Some(1));
    assert_eq!(wide.nearest(2_400_000), Some(2_000_001));

    // The same shape with a step as wide as the range itself.
    let coarse = SampleRateSupport::Range {
        min_hz: 0,
        max_hz: u32::MAX,
        step_hz: u32::MAX,
    };
    assert_eq!(coarse.nearest(u32::MAX), Some(u32::MAX));
    assert_eq!(coarse.nearest(1), Some(0));

    // A degenerate single-point range, and a zero step (treated as 1).
    let point = SampleRateSupport::Range {
        min_hz: 2_048_000,
        max_hz: 2_048_000,
        step_hz: 0,
    };
    assert_eq!(point.nearest(0), Some(2_048_000));
    assert_eq!(point.nearest(u32::MAX), Some(2_048_000));

    // An inverted range is normalized rather than panicking in `clamp`.
    let inverted = SampleRateSupport::Range {
        min_hz: 10_000_000,
        max_hz: 1_000_000,
        step_hz: 1_000_000,
    };
    assert_eq!(inverted.nearest(4_000_000), Some(4_000_000));
    assert_eq!(inverted.nearest(u32::MAX), Some(10_000_000));
}

#[test]
fn gain_steps_snap_to_the_nearest_tuner_value() {
    // A slice of the E4000 tuner gain table librtlsdr reports.
    let gains = GainSupport::Steps(vec![0.0, 9.0, 14.0, 27.0, 37.2, 42.1, 49.6]);
    assert_eq!(gains.nearest_db(0.0), Some(0.0));
    assert_eq!(gains.nearest_db(28.0), Some(27.0));
    assert_eq!(gains.nearest_db(100.0), Some(49.6));
    assert_eq!(gains.nearest_db(-5.0), Some(0.0));
    assert_eq!(GainSupport::None.nearest_db(10.0), None);

    let ranged = GainSupport::Range {
        min_db: 0.0,
        max_db: 21.0,
        step_db: 3.0,
    };
    assert_eq!(ranged.nearest_db(10.0), Some(9.0));
    assert_eq!(ranged.nearest_db(11.0), Some(12.0));
    assert_eq!(ranged.nearest_db(99.0), Some(21.0));
}

#[test]
fn device_args_parse_soapy_style_strings() {
    let args = DeviceArgs::parse("driver=hackrf, serial = 0000abc ,bias");
    assert_eq!(args.get("driver"), Some("hackrf"));
    assert_eq!(args.get("serial"), Some("0000abc"));
    assert!(args.contains("bias"));
    assert_eq!(args.get("missing"), None);
    assert_eq!(args.parse_flag("bias").expect("flag"), Some(true));
    assert_eq!(args.parse_flag("missing").expect("flag"), None);
    assert_eq!(args.parse_value::<u32>("missing").expect("absent"), None);
    assert_eq!(args.iter().count(), 3);

    let numeric = DeviceArgs::parse("rate=2048000,loop=false,bad=x");
    assert_eq!(
        numeric.parse_value::<u32>("rate").expect("rate"),
        Some(2_048_000)
    );
    assert_eq!(numeric.parse_flag("loop").expect("loop"), Some(false));
    assert!(numeric.parse_value::<u32>("bad").is_err());
    assert!(numeric.parse_flag("bad").is_err());
    assert_eq!(DeviceArgs::parse("").iter().count(), 0);
}

#[test]
fn device_info_display_and_builders() {
    let info = DeviceInfo::new(Backend::RtlSdr, 0, "Realtek RTL2838UHIDIR")
        .with_serial("00000001")
        .with_args("bias=1");
    assert_eq!(
        info.to_string(),
        "rtlsdr:0 Realtek RTL2838UHIDIR [00000001]"
    );
    assert_eq!(
        info.parsed_args().parse_flag("bias").expect("flag"),
        Some(true)
    );

    let bare = DeviceInfo::new(Backend::File, 0, "capture.cs16");
    assert_eq!(bare.to_string(), "file:0 capture.cs16");
    assert_eq!(bare.parsed_args().iter().count(), 0);
}

#[test]
fn freq_range_contains_is_inclusive() {
    let range = FreqRange::new(24_000_000, 1_766_000_000);
    assert!(range.contains(24_000_000));
    assert!(range.contains(1_766_000_000));
    assert!(range.contains(392_500_000));
    assert!(!range.contains(23_999_999));
}

#[test]
fn unsupported_error_names_backend_and_operation() {
    let err = unsupported(Backend::File, "bias tee");
    assert_eq!(
        err.to_string(),
        "sdr error: file backend does not support bias tee"
    );
}

/// `Box<dyn SdrSource>` must keep compiling — object safety is the whole
/// reason construction lives on the separate `SdrBackend` trait.
#[test]
fn sdr_source_is_object_safe() {
    fn assert_boxable(_: &dyn SdrSource) {}
    fn assert_send<T: Send>() {}
    assert_send::<Box<dyn SdrSource>>();
    let _ = assert_boxable;
}
