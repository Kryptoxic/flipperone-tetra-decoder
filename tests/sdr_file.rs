// Ported from Rust-TETRA-Decoder 12780f6, tests/sdr_file.rs.
//! End-to-end IQ replay through the public `SdrSource` seam — no hardware.
//!
//! Proves that the `file` backend streams a capture
//! from disk with nothing installed: no SDR SDK, no radio, no cargo feature.
//! Most of the captures below are generated on the fly rather than committed,
//! because captures are never committed. The `committed_fixture` module at the bottom is the
//! one deliberate exception: a small (4 KiB) `tests/fixtures/*.cs16` tone,
//! documented in `tests/fixtures/README.md`, exercised end-to-end with exact
//! expected values at the seams.
//!
//! Everything below goes through `tetra::sdr`'s public API only — including
//! `sdr::open`, which is the runtime-dispatch path the `--device` flag will
//! use — so it also guards the seam's object safety.

mod support;

use std::f32::consts::TAU;
use std::path::{Path, PathBuf};

use num_complex::Complex;
use tetra::sdr::{Backend, DeviceInfo, Gain, SampleFormat, SdrSource, file};

use support::scratch::Scratch;

/// Samples in the generated capture; a few thousand is enough to cover several
/// `read` calls without making the test slow.
const FIXTURE_SAMPLES: usize = 4_096;

/// Cycles of the test tone across the whole capture, chosen so the tone divides
/// the fixture length evenly and the sequence is exactly periodic.
const FIXTURE_CYCLES: usize = 8;

/// Write a `cs16` capture holding a complex exponential and return its path.
///
/// A deterministic tone (rather than random noise) makes a mis-scaled or
/// I/Q-swapped conversion obvious: the reconstructed samples must sit on the
/// unit circle scaled by the chosen amplitude.
fn write_tone_capture(dir: &Path, amplitude: f32) -> PathBuf {
    let path = dir.join("tone.cs16");
    let mut bytes = Vec::with_capacity(FIXTURE_SAMPLES * SampleFormat::Cs16.bytes_per_sample());
    for n in 0..FIXTURE_SAMPLES {
        let phase = TAU * (FIXTURE_CYCLES * n) as f32 / FIXTURE_SAMPLES as f32;
        // Q15 full scale; `i16::MAX` rather than 32768 so the round-trip stays
        // inside the format.
        let i = (amplitude * phase.cos() * f32::from(i16::MAX)) as i16;
        let q = (amplitude * phase.sin() * f32::from(i16::MAX)) as i16;
        bytes.extend_from_slice(&i.to_le_bytes());
        bytes.extend_from_slice(&q.to_le_bytes());
    }
    std::fs::write(&path, &bytes).expect("write capture");
    path
}

/// Drain a source until end of stream, returning everything it produced.
fn drain(source: &mut dyn SdrSource, chunk: usize, limit: usize) -> Vec<Complex<f32>> {
    let mut out = Vec::new();
    let mut buf = vec![Complex::new(0.0, 0.0); chunk];
    while out.len() < limit {
        let n = source.read(&mut buf).expect("read");
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

#[test]
fn replays_a_capture_from_disk_through_the_boxed_seam() {
    let scratch = Scratch::new("replays_a_capture_from_disk");
    let path = write_tone_capture(scratch.path(), 0.5);

    // The `--device file:<path>` path: a DeviceInfo carrying a bare path, opened
    // through the crate-level dispatcher into a trait object.
    let info = file::FileSource::device_info(&path);
    let mut source = tetra::sdr::open(&info).expect("open capture");
    assert_eq!(source.backend(), Backend::File);
    assert_eq!(source.capabilities().native_format, SampleFormat::Cs16);

    source.start_stream().expect("start");
    let samples = drain(source.as_mut(), 512, FIXTURE_SAMPLES * 2);
    source.stop().expect("stop");

    assert_eq!(
        samples.len(),
        FIXTURE_SAMPLES,
        "one pass, then end of stream"
    );
    // Normalized into the documented envelope, and on the expected circle:
    // amplitude 0.5 with a 1-LSB (1/32768) allowance for the i16 rounding.
    for (n, s) in samples.iter().enumerate() {
        assert!(
            s.re.abs() <= 1.0 && s.im.abs() <= 1.0,
            "sample {n} escaped [-1, 1]: {s}"
        );
        assert!(
            (s.norm() - 0.5).abs() < 1e-3,
            "sample {n} is off the circle: {s}"
        );
    }
}

#[test]
fn read_buffer_size_does_not_change_the_stream() {
    let scratch = Scratch::new("read_buffer_size_invariance");
    let path = write_tone_capture(scratch.path(), 0.9);

    let config = file::FileSourceConfig::from_path(&path, 2_400_000).expect("infer cs16");
    let mut big = file::FileSource::from_config(&config).expect("open");
    let mut small = file::FileSource::from_config(&config).expect("open");

    big.start_stream().expect("start");
    small.start_stream().expect("start");
    let from_big = drain(&mut big, 1_024, FIXTURE_SAMPLES * 2);
    let from_small = drain(&mut small, 7, FIXTURE_SAMPLES * 2);

    assert_eq!(from_big.len(), FIXTURE_SAMPLES);
    assert_eq!(from_big, from_small, "chunking must not perturb the stream");
}

#[test]
fn looping_replay_never_ends() {
    let scratch = Scratch::new("looping_replay");
    let path = write_tone_capture(scratch.path(), 0.25);

    let info = DeviceInfo::new(Backend::File, 0, "tone").with_args(format!(
        "path={},format=cs16,rate=2400000,freq=392500000,loop",
        path.display()
    ));
    let mut source = tetra::sdr::open(&info).expect("open with args");
    assert_eq!(source.sample_rate(), 2_400_000);
    assert_eq!(source.center_freq(), 392_500_000);

    source.start_stream().expect("start");
    let samples = drain(source.as_mut(), 333, FIXTURE_SAMPLES * 3);
    assert!(
        samples.len() >= FIXTURE_SAMPLES * 3,
        "looping stopped early at {} samples",
        samples.len()
    );
    // The capture repeats verbatim, so the stream is periodic in the file
    // length — that only holds if I/Q alignment survived every wrap.
    for n in 0..FIXTURE_SAMPLES {
        assert_eq!(
            samples[n],
            samples[n + FIXTURE_SAMPLES],
            "lap mismatch at {n}"
        );
    }
    source.stop().expect("stop");
}

#[test]
fn tuning_controls_are_accepted_and_reported_back() {
    let scratch = Scratch::new("inert_tuning_controls");
    let path = write_tone_capture(scratch.path(), 0.5);
    let info = file::FileSource::device_info(&path);
    let mut source = tetra::sdr::open(&info).expect("open");

    // Code written against a radio must run unchanged against a capture.
    source.set_center_freq(393_162_500).expect("tune");
    source.set_gain(Gain::Auto).expect("agc");
    source.set_sample_rate(1_800_000).expect("rate");
    source.set_freq_correction_ppm(-12).expect("ppm");
    source.set_bias_tee(false).expect("bias tee");

    assert_eq!(source.center_freq(), 393_162_500);
    assert_eq!(source.gain(), Gain::Auto);
    assert_eq!(source.sample_rate(), 1_800_000);
    assert_eq!(source.freq_correction_ppm(), -12);
    assert!(!source.is_streaming());
}

#[test]
fn a_missing_capture_is_a_clean_error() {
    let info = file::FileSource::device_info(Path::new("/nonexistent/capture.cs16"));
    assert!(tetra::sdr::open(&info).is_err());
}

#[test]
fn enumeration_needs_no_hardware_and_never_panics() {
    // On a machine with no radio and no vendor library this is empty; the point
    // is that it returns rather than failing. File sources are never listed —
    // a capture is named, not discovered.
    let devices = tetra::sdr::enumerate_all();
    assert!(devices.iter().all(|d| d.backend != Backend::File));
}

/// End-to-end coverage against the one **committed** fixture (as opposed to
/// the on-the-fly captures generated above), per `tests/fixtures/README.md`.
mod committed_fixture {
    use super::*;

    /// Path to the committed tone fixture, resolved relative to the crate so
    /// the test runs regardless of the process's working directory.
    const FIXTURE_PATH: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/tone_c8_n1024.cs16"
    );

    /// Total complex samples in the fixture (see `tests/fixtures/README.md`).
    const N: usize = 1024;
    /// Cycles of the tone across the whole fixture.
    const CYCLES: usize = 8;
    /// Tone amplitude, as a fraction of `cs16` full scale (`i16::MAX`).
    const AMPLITUDE: f64 = 0.5;

    /// Reproduce `tests/fixtures/README.md`'s generation formula in Rust so
    /// the expected values are derived, not copy-pasted magic numbers — the
    /// fixture and its assertions cannot silently drift apart.
    fn expected_sample(n: usize) -> Complex<f32> {
        let phase = std::f64::consts::TAU * (CYCLES * n) as f64 / N as f64;
        let i = (AMPLITUDE * f64::from(i16::MAX) * phase.cos()).round() as i16;
        let q = (AMPLITUDE * f64::from(i16::MAX) * phase.sin()).round() as i16;
        Complex::new(f32::from(i) / 32_768.0, f32::from(q) / 32_768.0)
    }

    /// One `cs16` LSB, in the normalized `[-1.0, 1.0]` domain — the only
    /// tolerance the seams need, since the fixture's integer samples convert
    /// exactly (see `samples.rs`'s `cs16` scaling: `x / 32768.0`).
    const LSB: f32 = 1.0 / 32_768.0;

    fn assert_close(got: Complex<f32>, want: Complex<f32>, ctx: &str) {
        assert!(
            (got.re - want.re).abs() <= LSB / 2.0 && (got.im - want.im).abs() <= LSB / 2.0,
            "{ctx}: got {got}, want {want}"
        );
    }

    #[test]
    fn streams_the_committed_fixture_end_to_end() {
        let info = DeviceInfo::new(Backend::File, 0, "tone_c8_n1024").with_args(format!(
            "path={FIXTURE_PATH},format=cs16,rate=2048000,freq=392500000"
        ));
        let mut source = tetra::sdr::open(&info).expect("open committed fixture");
        assert_eq!(source.capabilities().native_format, SampleFormat::Cs16);
        assert_eq!(source.sample_rate(), 2_048_000);
        assert_eq!(source.center_freq(), 392_500_000);

        source.start_stream().expect("start");
        let mut buf = vec![Complex::new(0.0, 0.0); N + 8];
        let got = source.read(&mut buf).expect("read");

        // Exact length: one full lap, no more, no less.
        assert_eq!(got, N, "fixture holds exactly {N} complex samples");

        // Exact values at the seams: the conversion's boundary conditions.
        assert_close(buf[0], expected_sample(0), "first sample");
        assert_close(buf[1], expected_sample(1), "second sample");
        assert_close(buf[N - 1], expected_sample(N - 1), "last sample");
        assert_close(buf[N - 2], expected_sample(N - 2), "second-to-last sample");

        // The scaling contract from `samples.rs`: cs16 normalizes into
        // [-1.0, 1.0], and every sample of a half-scale tone sits on the
        // amplitude-0.5 circle (within one LSB of i16 rounding).
        for (n, s) in buf[..N].iter().enumerate() {
            assert!(s.re.abs() <= 1.0 && s.im.abs() <= 1.0, "sample {n} = {s}");
            assert!((s.norm() - 0.5).abs() < 2.0 * LSB, "sample {n} = {s}");
        }

        // End of stream: a non-looping file never yields more than one lap.
        assert_eq!(source.read(&mut buf).expect("eof"), 0);
        source.stop().expect("stop");
    }

    #[test]
    fn loop_mode_wraps_the_committed_fixture_with_exact_continuity() {
        let info = DeviceInfo::new(Backend::File, 0, "tone_c8_n1024")
            .with_args(format!("path={FIXTURE_PATH},format=cs16,rate=2048000,loop"));
        let mut source = tetra::sdr::open(&info).expect("open looping fixture");

        source.start_stream().expect("start");
        // Read a chunk size that does not divide N, so at least one `read`
        // call straddles the wrap boundary and exercises the reassembly path
        // in `FileSource::fill`, not just a lap-aligned read.
        let total = N * 2 + 37;
        let mut out = Vec::with_capacity(total);
        let mut chunk = [Complex::new(0.0, 0.0); 97];
        while out.len() < total {
            let n = source.read(&mut chunk).expect("read");
            assert!(n > 0, "a looping source must never signal end of stream");
            out.extend_from_slice(&chunk[..n]);
        }
        source.stop().expect("stop");

        // Exact continuity across the wrap: sample `N` is sample `0` again,
        // and the run either side of the boundary matches the fixture exactly
        // (not just approximately — I/Q alignment must survive the wrap).
        for n in 0..40 {
            assert_close(out[n], expected_sample(n), "pre-wrap sample {n}");
            assert_close(out[N + n], expected_sample(n), "post-wrap sample {n}");
        }
        assert_close(out[N - 1], expected_sample(N - 1), "sample before the wrap");
        assert_close(out[N], expected_sample(0), "first sample of the second lap");

        // A full second lap plus a partial third: check the boundary of the
        // *second* wrap too, at `2 * N`.
        for n in 0..37 {
            assert_close(
                out[2 * N + n],
                expected_sample(n),
                "post-second-wrap sample {n}",
            );
        }
    }
}
