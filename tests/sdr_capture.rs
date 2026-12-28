//! Recordings written and read back.

mod support;

use std::fs;
use std::path::Path;

use num_complex::Complex;
use support::scratch::Scratch;
use tetra::app::receivers::{open_named, parse_source};
use tetra::sdr::capture::{FileSink, Gap, Sidecar};
use tetra::sdr::file::FileSource;
use tetra::sdr::{Backend, DeviceInfo, SampleFormat, SdrSource};

fn open(path: &Path) -> tetra::error::Result<Box<dyn SdrSource>> {
    tetra::sdr::open(&FileSource::device_info(path))
}

/// Values every format can hold to within half of its step.
fn signal(count: usize) -> Vec<Complex<f32>> {
    (0..count)
        .map(|n| Complex::from_polar(0.9, n as f32 * 0.37))
        .collect()
}

#[test]
fn every_format_comes_back_with_its_gaps() {
    let scratch = Scratch::new("formats");
    let signal = signal(1_000);
    for (format, tolerance) in [
        (SampleFormat::Cu8, 0.51 / 127.5),
        (SampleFormat::Cs8, 0.51 / 128.0),
        (SampleFormat::Cs16, 0.51 / 32_768.0),
        (SampleFormat::Cf32, 0.0),
    ] {
        // The ending says nothing about the format: the sidecar has to.
        let path = scratch.path().join(format!("{format}.iq"));
        let mut sink = FileSink::create(&path, format, 2_400_000, 392_512_500).expect("create");
        sink.write(&signal[..300], 5).expect("write");
        sink.write(&signal[300..400], 0).expect("write");
        sink.write(&signal[400..], 70_000).expect("write");
        assert_eq!((sink.written(), sink.clipped()), (1_000, 0));
        sink.finish().expect("finish");

        let mut source = open(&path).expect("open");
        assert_eq!(source.sample_rate(), 2_400_000);
        assert_eq!(source.center_freq(), 392_512_500);
        source.start_stream().expect("start");
        let mut out = vec![Complex::new(0.0, 0.0); 256];
        let mut back = Vec::new();
        let mut gaps = Vec::new();
        let mut lost = 0;
        loop {
            let count = source.read(&mut out).expect("read");
            if count == 0 {
                break;
            }
            if source.lost_samples() > lost {
                gaps.push((back.len(), source.lost_samples() - lost));
                lost = source.lost_samples();
            }
            back.extend_from_slice(&out[..count]);
        }
        assert_eq!(gaps, [(0, 5), (400, 70_000)], "{format}");
        assert_eq!(back.len(), signal.len());
        for (a, b) in back.iter().zip(&signal) {
            assert!(
                (a.re - b.re).abs() <= tolerance && (a.im - b.im).abs() <= tolerance,
                "{format}: {a} {b}"
            );
        }
    }
}

#[test]
fn values_that_do_not_fit_are_limited_and_counted() {
    let scratch = Scratch::new("limits");
    let path = scratch.path().join("loud.cs8");
    let mut sink = FileSink::create(&path, SampleFormat::Cs8, 1_000_000, 0).expect("create");
    sink.write(&[Complex::new(2.0, -3.0), Complex::new(0.5, f32::NAN)], 0)
        .expect("write");
    assert_eq!(sink.clipped() & !1, 2);
    sink.finish().expect("finish");
    assert_eq!(fs::read(&path).expect("read")[..3], [127, 128, 64]);
}

#[test]
fn an_interrupted_recording_is_readable() {
    let scratch = Scratch::new("interrupted");
    let path = scratch.path().join("cut.cs16");
    let mut sink = FileSink::create(&path, SampleFormat::Cs16, 1_024_000, 1).expect("create");
    sink.write(&signal(10), 0).expect("write");
    sink.write(&signal(10), 3).expect("write");
    // Not finished: this is how a crash leaves it, except that the samples may be fewer.
    let sidecar = Sidecar::read(&path).expect("readable").expect("there");
    assert_eq!(
        sidecar.gaps,
        [Gap {
            before: 10,
            lost: 3
        }]
    );
    drop(sink);
}

#[test]
fn an_argument_overrules_the_sidecar_and_no_sidecar_is_fine() {
    let scratch = Scratch::new("arguments");
    let path = scratch.path().join("a.cs16");
    let mut sink = FileSink::create(&path, SampleFormat::Cs16, 1_024_000, 7).expect("create");
    sink.write(&signal(10), 0).expect("write");
    sink.finish().expect("finish");
    let info = DeviceInfo::new(Backend::File, 0, "a")
        .with_args(format!("path={},rate=2048000", path.display()));
    let source = tetra::sdr::open(&info).expect("open");
    assert_eq!((source.sample_rate(), source.center_freq()), (2_048_000, 7));

    fs::remove_file(Sidecar::path_of(&path)).expect("remove");
    assert_eq!(open(&path).expect("open").center_freq(), 0);
}

#[test]
fn a_sidecar_that_makes_no_sense_is_an_error() {
    let scratch = Scratch::new("nonsense");
    let path = scratch.path().join("a.cs16");
    fs::write(&path, [0; 64]).expect("write");
    let good = "format = \"cs16\"\nsample_rate_hz = 1000\ncenter_freq_hz = 1\n";
    for text in [
        "",
        "\u{0}\u{1}",
        "format = \"mp3\"\nsample_rate_hz = 1\ncenter_freq_hz = 1\n",
        "format = \"cs16\"\nsample_rate_hz = 0\ncenter_freq_hz = 1\n",
        "format = \"cs16\"\nsample_rate_hz = -1\ncenter_freq_hz = 1\n",
        &format!("{good}[[gap]]\nbefore = 5\nlost = 1\n[[gap]]\nbefore = 5\nlost = 1\n"),
    ] {
        fs::write(Sidecar::path_of(&path), text).expect("write");
        assert!(open(&path).is_err(), "{text:?}");
    }
    // Large numbers are sense enough, and harmless.
    fs::write(
        Sidecar::path_of(&path),
        format!("{good}[[gap]]\nbefore = 3\nlost = 9223372036854775807\n[[gap]]\nbefore = 9223372036854775807\nlost = 1\n"),
    )
    .expect("write");
    let mut source = open(&path).expect("open");
    source.start_stream().expect("start");
    let mut out = [Complex::new(0.0, 0.0); 64];
    assert_eq!(source.read(&mut out).expect("read"), 3);
    assert_eq!(source.read(&mut out).expect("read"), 13);
}

#[test]
fn a_repeated_recording_has_its_gaps_on_every_lap() {
    let scratch = Scratch::new("laps");
    let path = scratch.path().join("a.cf32");
    let mut sink = FileSink::create(&path, SampleFormat::Cf32, 1_000_000, 0).expect("create");
    sink.write(&signal(4), 2).expect("write");
    sink.write(&signal(4), 1).expect("write");
    sink.finish().expect("finish");
    let info =
        DeviceInfo::new(Backend::File, 0, "a").with_args(format!("path={},loop", path.display()));
    let mut source = tetra::sdr::open(&info).expect("open");
    source.start_stream().expect("start");
    let mut out = [Complex::new(0.0, 0.0); 100];
    let seen: Vec<_> = (0..5)
        .map(|_| (source.read(&mut out).expect("read"), source.lost_samples()))
        .collect();
    assert_eq!(seen, [(4, 2), (4, 3), (4, 5), (4, 6), (4, 8)]);
}

#[test]
fn a_file_name_is_a_source() {
    let scratch = Scratch::new("named");
    let path = scratch.path().join("a.cu8");
    fs::write(&path, [127; 100]).expect("write");
    let info = parse_source(path.to_str().expect("UTF-8")).expect("a source");
    assert_eq!(
        open_named(&info).expect("open").source().sample_rate(),
        2_048_000
    );
}

#[test]
fn a_recording_with_i_and_q_swapped_is_put_right() {
    let scratch = Scratch::new("swapped");
    let path = scratch.path().join("swapped.cf32");
    let right = signal(500);
    let wrong: Vec<_> = right.iter().map(|z| Complex::new(z.im, z.re)).collect();
    let mut sink = FileSink::create(&path, SampleFormat::Cf32, 48_000, 0).expect("create");
    sink.write(&wrong, 0).expect("write");
    sink.finish().expect("finish");

    let read = |args: &str| {
        let info = DeviceInfo::new(Backend::File, 0, "swapped").with_args(args.to_owned());
        let mut source = tetra::sdr::open(&info).expect("open");
        source.start_stream().expect("start");
        let mut out = vec![Complex::new(0.0, 0.0); 600];
        let count = source.read(&mut out).expect("read");
        out.truncate(count);
        out
    };
    let plain = path.display().to_string();
    // Nothing is guessed.
    assert_eq!(read(&plain), wrong);
    assert_eq!(read(&format!("path={plain},swap")), right);

    // The sidecar can say it for good, and the argument overrules it.
    let beside = Sidecar::path_of(&path);
    let text = fs::read_to_string(&beside).expect("sidecar");
    fs::write(&beside, format!("swapped = true\n{text}")).expect("sidecar");
    assert_eq!(read(&plain), right);
    assert_eq!(read(&format!("path={plain},swap=false")), wrong);
}

#[test]
fn a_made_up_recording_says_so() {
    let scratch = Scratch::new("synthetic");
    let path = scratch.path().join("made.cs16");
    let mut sink = FileSink::create(&path, SampleFormat::Cs16, 48_000, 0).expect("create");
    sink.mark_synthetic().expect("mark");
    sink.write(&signal(10), 3).expect("write");
    sink.finish().expect("finish");
    let sidecar = Sidecar::read(&path).expect("read").expect("sidecar");
    assert!(sidecar.synthetic);
    assert_eq!(sidecar.gaps, [Gap { before: 0, lost: 3 }]);
}
