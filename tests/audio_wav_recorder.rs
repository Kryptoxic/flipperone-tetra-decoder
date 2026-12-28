// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/audio/wav/tests.rs.
//! The recorder of the existing decoder, with the tests that were inside it.

mod support;

use std::fs;
use std::path::Path;
use std::time::Duration;

use support::scratch::Scratch;
use tetra::audio::wav::{
    ClipOutcome, SilentClipPolicy, WAV_BITS_PER_SAMPLE, WAV_CHANNELS, WAV_SAMPLE_RATE, WavRecorder,
};
use tetra::error::TetraEarError;

/// Read a WAV back with `hound` and return its spec plus every sample.
fn read_back(path: &Path) -> (hound::WavSpec, Vec<i16>) {
    let mut reader = hound::WavReader::open(path).expect("recorded file opens");
    let spec = reader.spec();
    let samples = reader
        .samples::<i16>()
        .collect::<std::result::Result<Vec<_>, _>>()
        .expect("samples decode");
    (spec, samples)
}

#[test]
fn policy_maps_the_original_setting() {
    // `save_silence` defaults to False in the original settings manager.
    assert_eq!(SilentClipPolicy::default(), SilentClipPolicy::DeleteSilent);
    assert_eq!(
        SilentClipPolicy::from_save_silence(false),
        SilentClipPolicy::DeleteSilent
    );
    assert_eq!(
        SilentClipPolicy::from_save_silence(true),
        SilentClipPolicy::KeepAll
    );
    assert!(SilentClipPolicy::DeleteSilent.deletes_silence());
    assert!(!SilentClipPolicy::KeepAll.deletes_silence());
}

#[test]
fn writes_an_8k_mono_16_bit_file() {
    let scratch = Scratch::new("headers");
    let path = scratch.path().join("voice.wav");

    let mut recorder =
        WavRecorder::create(&path, SilentClipPolicy::DeleteSilent).expect("recorder");
    let block: Vec<i16> = (0..240).map(|i| (i * 100 - 12_000) as i16).collect();
    recorder.write(&block).expect("write");
    let summary = recorder.finish().expect("finish");

    assert_eq!(summary.outcome, ClipOutcome::Saved);
    assert_eq!(summary.samples, 240);
    assert!(summary.has_audio());

    let (spec, samples) = read_back(&path);
    assert_eq!(spec.channels, WAV_CHANNELS);
    assert_eq!(spec.sample_rate, WAV_SAMPLE_RATE);
    assert_eq!(spec.bits_per_sample, WAV_BITS_PER_SAMPLE);
    assert_eq!(spec.sample_format, hound::SampleFormat::Int);
    assert_eq!(samples, block);
}

#[test]
fn creates_missing_parent_directories() {
    let scratch = Scratch::new("nested");
    let path = scratch.path().join("a").join("b").join("voice.wav");
    let mut recorder = WavRecorder::create(&path, SilentClipPolicy::KeepAll).expect("recorder");
    recorder.write(&[1, 2, 3]).expect("write");
    recorder.finish().expect("finish");
    assert!(path.is_file());
}

#[test]
fn summary_reports_duration_peak_and_rms() {
    let scratch = Scratch::new("summary");
    let path = scratch.path().join("voice.wav");
    let mut recorder = WavRecorder::create(&path, SilentClipPolicy::KeepAll).expect("recorder");

    // A square wave at +/-16384 has peak 0.5 and RMS 0.5 exactly.
    let block: Vec<i16> = (0..8_000)
        .map(|i| if i % 2 == 0 { 16_384 } else { -16_384 })
        .collect();
    recorder.write(&block).expect("write");
    assert_eq!(recorder.samples(), 8_000);
    assert_eq!(recorder.duration(), Duration::from_secs(1));

    let summary = recorder.finish().expect("finish");
    assert_eq!(summary.duration, Duration::from_secs(1));
    assert!((summary.peak - 0.5).abs() < 1e-6, "peak {}", summary.peak);
    assert!((summary.rms - 0.5).abs() < 1e-6, "rms {}", summary.rms);
}

#[test]
fn full_scale_negative_sample_reports_unit_peak() {
    let scratch = Scratch::new("full-scale");
    let path = scratch.path().join("voice.wav");
    let mut recorder = WavRecorder::create(&path, SilentClipPolicy::KeepAll).expect("recorder");
    recorder.write(&[i16::MIN]).expect("write");
    let summary = recorder.finish().expect("finish");
    assert_eq!(summary.peak, 1.0);
}

#[test]
fn deletes_a_recording_that_never_received_audio() {
    let scratch = Scratch::new("silent-delete");
    let path = scratch.path().join("silent.wav");

    let mut recorder =
        WavRecorder::create(&path, SilentClipPolicy::DeleteSilent).expect("recorder");
    recorder.write(&[0; 800]).expect("write");
    assert!(!recorder.has_audio());
    assert!(path.is_file(), "file exists while recording");

    let summary = recorder.finish().expect("finish");
    assert_eq!(summary.outcome, ClipOutcome::DeletedSilent);
    assert!(!summary.has_audio());
    assert_eq!(summary.samples, 800);
    assert!(!path.exists(), "silent recording must be removed from disk");
}

#[test]
fn deletes_a_recording_that_received_nothing_at_all() {
    let scratch = Scratch::new("empty-delete");
    let path = scratch.path().join("empty.wav");
    let recorder = WavRecorder::create(&path, SilentClipPolicy::DeleteSilent).expect("recorder");
    let summary = recorder.finish().expect("finish");
    assert_eq!(summary.outcome, ClipOutcome::DeletedSilent);
    assert_eq!(summary.samples, 0);
    assert_eq!(summary.duration, Duration::ZERO);
    assert_eq!(summary.rms, 0.0);
    assert!(!path.exists());
}

#[test]
fn keeps_a_silent_recording_when_save_silence_is_set() {
    let scratch = Scratch::new("silent-keep");
    let path = scratch.path().join("silent.wav");

    let mut recorder = WavRecorder::create(&path, SilentClipPolicy::KeepAll).expect("recorder");
    recorder.write(&[0; 400]).expect("write");
    let summary = recorder.finish().expect("finish");

    assert_eq!(summary.outcome, ClipOutcome::Saved);
    assert!(path.is_file());
    let (_, samples) = read_back(&path);
    assert_eq!(samples.len(), 400);
    assert!(samples.iter().all(|&s| s == 0));
}

#[test]
fn a_single_non_zero_sample_saves_the_recording() {
    // The original's gate is `max_amp <= 0`, so one non-zero sample in an
    // otherwise silent block is enough to keep the clip.
    let scratch = Scratch::new("one-sample");
    let path = scratch.path().join("voice.wav");
    let mut recorder =
        WavRecorder::create(&path, SilentClipPolicy::DeleteSilent).expect("recorder");
    let mut block = [0i16; 240];
    block[120] = 1;
    recorder.write(&block).expect("write");
    let summary = recorder.finish().expect("finish");
    assert_eq!(summary.outcome, ClipOutcome::Saved);
    assert!(path.is_file());
}

#[test]
fn write_checked_skips_blocks_the_original_would_skip() {
    let scratch = Scratch::new("checked");
    let path = scratch.path().join("voice.wav");
    let mut recorder =
        WavRecorder::create(&path, SilentClipPolicy::DeleteSilent).expect("recorder");

    assert!(!recorder.write_checked(&[]).expect("empty block"));
    assert!(!recorder.write_checked(&[0; 240]).expect("silent block"));
    assert_eq!(recorder.samples(), 0);
    assert!(recorder.write_checked(&[100, -200]).expect("audible block"));
    assert_eq!(recorder.samples(), 2);

    let summary = recorder.finish().expect("finish");
    assert_eq!(summary.outcome, ClipOutcome::Saved);
    let (_, samples) = read_back(&path);
    assert_eq!(samples, vec![100, -200]);
}

#[test]
fn dropping_without_finish_leaves_a_playable_file() {
    let scratch = Scratch::new("drop");
    let path = scratch.path().join("voice.wav");
    {
        let mut recorder =
            WavRecorder::create(&path, SilentClipPolicy::DeleteSilent).expect("recorder");
        recorder.write(&[5, 6, 7]).expect("write");
        // Dropped here: header is fixed up, but nothing is deleted.
    }
    let (spec, samples) = read_back(&path);
    assert_eq!(spec.sample_rate, WAV_SAMPLE_RATE);
    assert_eq!(samples, vec![5, 6, 7]);
}

#[test]
fn create_reports_io_errors_as_io() {
    let scratch = Scratch::new("io-error");
    let blocker = scratch.path().join("blocker");
    fs::write(&blocker, b"not a directory").expect("write blocker");
    // A regular file cannot be a parent directory.
    let error = WavRecorder::create(blocker.join("voice.wav"), SilentClipPolicy::KeepAll)
        .expect_err("cannot create under a file");
    assert!(matches!(error, TetraEarError::Io(_)), "got {error:?}");
}
