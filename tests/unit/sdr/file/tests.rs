// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/sdr/file/tests.rs.
//! Unit coverage uses in-memory readers so it stays hermetic and fast;
//! the on-disk path and a committed fixture are exercised end-to-end by
//! `tests/sdr_file.rs`.

use std::io::Cursor;

use super::*;

/// Four cs16 samples: (1,2), (3,4), (5,6), (7,8) in raw i16 units.
fn cs16_fixture() -> Vec<u8> {
    let mut bytes = Vec::new();
    for v in 1i16..=8 {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}

fn source(bytes: Vec<u8>, looping: bool) -> FileSource {
    let config = FileSourceConfig::new("fixture.cs16", SampleFormat::Cs16, 2_400_000)
        .with_center_freq(392_500_000)
        .with_loop(looping);
    FileSource::from_reader(Cursor::new(bytes), &config).expect("build source")
}

#[test]
fn streams_all_samples_then_reports_end_of_stream() {
    let mut src = source(cs16_fixture(), false);
    assert_eq!(src.total_samples(), 4);
    assert!(!src.is_streaming());

    src.start_stream().expect("start");
    assert!(src.is_streaming());

    let mut buf = [Complex::new(0.0, 0.0); 8];
    assert_eq!(src.read(&mut buf).expect("read"), 4);
    assert_eq!(buf[0], Complex::new(1.0 / 32_768.0, 2.0 / 32_768.0));
    assert_eq!(buf[3], Complex::new(7.0 / 32_768.0, 8.0 / 32_768.0));
    // Untouched tail.
    assert_eq!(buf[4], Complex::new(0.0, 0.0));

    assert_eq!(src.read(&mut buf).expect("eof"), 0);
    assert_eq!(src.samples_read(), 4);
    src.stop().expect("stop");
    assert!(!src.is_streaming());
}

#[test]
fn short_reads_reassemble_into_the_same_stream() {
    let mut whole = source(cs16_fixture(), false);
    whole.start_stream().expect("start");
    let mut all = [Complex::new(0.0, 0.0); 4];
    assert_eq!(whole.read(&mut all).expect("read"), 4);

    // Reading one sample at a time must yield an identical sequence.
    let mut piecemeal = source(cs16_fixture(), false);
    piecemeal.start_stream().expect("start");
    let mut got = Vec::new();
    let mut one = [Complex::new(0.0, 0.0); 1];
    while piecemeal.read(&mut one).expect("read") == 1 {
        got.push(one[0]);
    }
    assert_eq!(got, all.to_vec());
}

#[test]
fn chunking_never_splits_a_sample() {
    // A chunk cap of 1 sample forces the reader to wrap repeatedly.
    let config =
        FileSourceConfig::new("fixture.cf32", SampleFormat::Cf32, 48_000).with_max_chunk_samples(1);
    let mut bytes = Vec::new();
    for v in [1.0f32, -1.0, 0.5, -0.5, 0.25, -0.25] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    let mut src = FileSource::from_reader(Cursor::new(bytes), &config).expect("build");
    src.start_stream().expect("start");

    let mut buf = [Complex::new(0.0, 0.0); 3];
    assert_eq!(src.read(&mut buf).expect("read"), 1);
    assert_eq!(buf[0], Complex::new(1.0, -1.0));
    assert_eq!(src.read(&mut buf).expect("read"), 1);
    assert_eq!(buf[0], Complex::new(0.5, -0.5));
}

#[test]
fn looping_wraps_and_stays_aligned_across_laps() {
    let mut src = source(cs16_fixture(), true);
    assert!(src.is_looping());
    src.start_stream().expect("start");

    let mut buf = [Complex::new(0.0, 0.0); 10];
    assert_eq!(src.read(&mut buf).expect("read"), 10);
    // Lap boundary at index 4: the sequence repeats exactly, so I never
    // slides into Q.
    for i in 0..6 {
        assert_eq!(buf[i], buf[i + 4], "sample {i} differs across the lap");
    }
    assert_eq!(src.samples_read(), 10);
}

#[test]
fn trailing_partial_sample_is_dropped_and_looping_stays_aligned() {
    let mut bytes = cs16_fixture();
    bytes.push(0xff); // one stray byte: not a whole cs16 sample
    let mut src = source(bytes, true);
    assert_eq!(src.total_samples(), 4);

    src.start_stream().expect("start");
    let mut buf = [Complex::new(0.0, 0.0); 8];
    assert_eq!(src.read(&mut buf).expect("read"), 8);
    assert_eq!(buf[0], buf[4]);
    assert_eq!(buf[3], buf[7]);
}

#[test]
fn restarting_replays_from_the_top() {
    let mut src = source(cs16_fixture(), false);
    src.start_stream().expect("start");
    let mut first = [Complex::new(0.0, 0.0); 4];
    assert_eq!(src.read(&mut first).expect("read"), 4);
    src.stop().expect("stop");

    src.start_stream().expect("restart");
    assert_eq!(src.samples_read(), 0);
    let mut second = [Complex::new(0.0, 0.0); 4];
    assert_eq!(src.read(&mut second).expect("read"), 4);
    assert_eq!(first, second);
}

#[test]
fn read_before_start_is_an_error() {
    let mut src = source(cs16_fixture(), false);
    let mut buf = [Complex::new(0.0, 0.0); 4];
    assert!(src.read(&mut buf).is_err());
}

#[test]
fn empty_read_buffer_is_not_end_of_stream() {
    let mut src = source(cs16_fixture(), false);
    src.start_stream().expect("start");
    assert_eq!(src.read(&mut []).expect("empty"), 0);
    let mut buf = [Complex::new(0.0, 0.0); 4];
    assert_eq!(src.read(&mut buf).expect("read"), 4);
}

#[test]
fn inert_controls_are_recorded_and_reported() {
    let mut src = source(cs16_fixture(), false);
    assert_eq!(src.center_freq(), 392_500_000);
    assert_eq!(src.sample_rate(), 2_400_000);
    assert_eq!(src.backend(), Backend::File);
    assert_eq!(src.capabilities().native_format, SampleFormat::Cs16);
    assert_eq!(src.capabilities().gain, GainSupport::None);

    src.set_center_freq(393_162_500).expect("tune");
    src.set_gain(Gain::Db(28.0)).expect("gain");
    src.set_freq_correction_ppm(-7).expect("ppm");
    src.set_bias_tee(true).expect("bias tee");
    src.set_sample_rate(1_800_000).expect("rate");

    assert_eq!(src.center_freq(), 393_162_500);
    assert_eq!(src.gain(), Gain::Db(28.0));
    assert_eq!(src.freq_correction_ppm(), -7);
    assert_eq!(src.sample_rate(), 1_800_000);
}

#[test]
fn sample_rate_is_locked_while_streaming() {
    let mut src = source(cs16_fixture(), false);
    src.start_stream().expect("start");
    assert!(src.set_sample_rate(1_800_000).is_err());
    assert!(src.set_center_freq(400_000_000).is_ok());
    src.stop().expect("stop");
    assert!(src.set_sample_rate(1_800_000).is_ok());
}

#[test]
fn rejects_captures_shorter_than_one_sample() {
    let config = FileSourceConfig::new("tiny.cs16", SampleFormat::Cs16, 48_000);
    let err =
        FileSource::from_reader(Cursor::new(vec![1u8, 2, 3]), &config).expect_err("too short");
    assert!(err.to_string().contains("less than one complete"));

    let empty = FileSource::from_reader(Cursor::new(Vec::new()), &config);
    assert!(empty.is_err());
}

#[test]
fn rejects_a_zero_sample_rate() {
    let config = FileSourceConfig::new("fixture.cs16", SampleFormat::Cs16, 0);
    assert!(FileSource::from_reader(Cursor::new(cs16_fixture()), &config).is_err());
}

#[test]
fn config_infers_format_from_extension() {
    let cfg = FileSourceConfig::from_path("cap.cu8", 2_048_000).expect("infer");
    assert_eq!(cfg.format, SampleFormat::Cu8);
    assert!(FileSourceConfig::from_path("cap.iq", 2_048_000).is_err());
}

#[test]
fn device_info_round_trips_a_bare_path() {
    let info = FileSource::device_info(Path::new("/captures/tetra.cs16"));
    assert_eq!(info.backend, Backend::File);
    assert_eq!(info.label, "tetra.cs16");
    assert_eq!(info.args.as_deref(), Some("/captures/tetra.cs16"));
    // Opening fails on I/O (no such file), not on argument parsing.
    let err = FileSource::open(&info).expect_err("missing file");
    assert!(
        matches!(err, TetraEarError::Io(_)),
        "unexpected error: {err}"
    );
}

#[test]
fn open_rejects_missing_or_unusable_args() {
    let bare = DeviceInfo::new(Backend::File, 0, "none");
    assert!(FileSource::open(&bare).is_err());

    // Known-good keys but an unknown format id.
    let bad = DeviceInfo::new(Backend::File, 0, "x").with_args("path=cap.iq,format=cq7");
    assert!(FileSource::open(&bad).is_err());

    // `.iq` gives no format and none was supplied.
    let no_format = DeviceInfo::new(Backend::File, 0, "x").with_args("path=cap.iq,rate=1");
    assert!(FileSource::open(&no_format).is_err());

    // Non-numeric rate.
    let bad_rate = DeviceInfo::new(Backend::File, 0, "x").with_args("path=cap.cs16,rate=fast");
    assert!(FileSource::open(&bad_rate).is_err());
}

#[test]
fn source_is_object_safe_and_send() {
    fn takes_boxed(_: Box<dyn SdrSource>) {}
    fn assert_send<T: Send>(_: &T) {}
    let src = source(cs16_fixture(), false);
    assert_send(&src);
    takes_boxed(Box::new(src));
}

#[test]
fn debug_output_names_the_device() {
    let src = source(cs16_fixture(), false);
    let text = format!("{src:?}");
    assert!(text.contains("FileSource"), "{text}");
    assert!(text.contains("fixture.cs16"), "{text}");
}
