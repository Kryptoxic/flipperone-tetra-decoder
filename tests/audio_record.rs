//! Calls as files.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use serde_json::Value;
use support::scratch::Scratch;
use tetra::app::live::Config;
use tetra::audio::record::{About, Frames, NOTICE, Recording, Settings};

const GOOD: Frames = Frames {
    good: 2,
    bad: 0,
    lost: 0,
};

fn about() -> About {
    About {
        started: "2026-12-27T12:04:31".to_owned(),
        mcc: 901,
        mnc: 9999,
        colour_code: 1,
        frequency_hz: Some(390_212_500),
        timeslot: 3,
        group: Some(4711),
        ..About::default()
    }
}

/// Files that hold exactly what was decoded.
fn raw(scratch: &Scratch) -> Settings {
    Settings {
        clean_up: false,
        ..Settings::new(scratch.path().to_owned())
    }
}

fn names(scratch: &Scratch) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(scratch.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn it_is_off_by_default_and_says_what_it_does() {
    assert_eq!(Config::default().record, None);
    assert_eq!(Config::default().play, None);
    assert!(NOTICE.contains("forbidden") && !NOTICE.contains('\n'));
}

#[test]
fn a_call_becomes_a_wav_and_a_json() {
    let scratch = Scratch::new("files");
    let settings = raw(&scratch);
    let mut recording = Recording::create(&settings, "2026-12-27_120431", about()).unwrap();
    recording.talker(Some(1_234_567));
    for _ in 0..10 {
        recording.write(&[1_000; 480], GOOD).unwrap();
    }
    recording.talker(Some(1_234_567));
    recording.talker(Some(1_234_570));
    let damaged = Frames {
        good: 0,
        bad: 1,
        lost: 1,
    };
    recording.write(&[0; 480], damaged).unwrap();
    let base = "2026-12-27_120431_901-9999_g4711";
    assert_eq!(names(&scratch), [format!("{base}.wav.part")]);
    let (path, length) = recording.finish().unwrap().unwrap();
    assert_eq!(
        names(&scratch),
        [format!("{base}.json"), format!("{base}.wav")]
    );
    assert_eq!(length.as_millis(), 660);

    for name in names(&scratch) {
        let mode = fs::metadata(scratch.path().join(name))
            .unwrap()
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }
    let wav = hound::WavReader::open(&path).unwrap();
    let spec = wav.spec();
    assert_eq!(
        (spec.channels, spec.sample_rate, spec.bits_per_sample),
        (1, 8_000, 16)
    );
    assert_eq!(wav.duration(), 11 * 480);

    let text = fs::read_to_string(path.with_extension("json")).unwrap();
    let json: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["group"], 4711);
    assert_eq!(json["frequency_hz"], 390_212_500);
    assert_eq!(json["frames"]["good"], 20);
    assert_eq!(json["frames"]["lost"], 1);
    assert_eq!(json["talkers"].as_array().unwrap().len(), 2);
    assert_eq!(json["talkers"][1]["radio"], 1_234_570);
    assert_eq!(json["talkers"][1]["at"], 0.6);
}

#[test]
fn cleaned_up_files_have_twice_the_rate_and_the_same_length() {
    let scratch = Scratch::new("clean");
    let clean = Settings::new(scratch.path().to_owned());
    assert!(clean.clean_up, "it is on unless switched off");
    let raw = raw(&scratch);
    let tone = |n: usize| (f64::from(n as u32) * 0.4).sin() * 2_000.0;
    let speech: Vec<i16> = (0..480 * 50).map(|n| tone(n) as i16).collect();
    let mut made = Vec::new();
    for settings in [raw, clean] {
        let mut recording = Recording::create(&settings, "1", about()).unwrap();
        for slot in speech.chunks(480) {
            recording.write(slot, GOOD).unwrap();
        }
        let (path, length) = recording.finish().unwrap().unwrap();
        assert_eq!(length.as_millis(), 3_000);
        let json = fs::read_to_string(path.with_extension("json")).unwrap();
        let json: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json["cleaned_up"], settings.clean_up);
        assert_eq!(json["seconds"], 3.0);
        let wav = hound::WavReader::open(path).unwrap();
        let rate = wav.spec().sample_rate;
        made.push((
            rate,
            wav.into_samples().map(Result::unwrap).collect::<Vec<i16>>(),
        ));
    }
    assert_eq!(made[0], (8_000, speech));
    assert_eq!((made[1].0, made[1].1.len()), (16_000, 48_000));
    // A quiet talker is turned up.
    let loudest = |samples: &[i16]| samples[24_000..].iter().map(|s| s.abs()).max().unwrap();
    assert!(loudest(&made[1].1) > 3_000);
}

#[test]
fn a_name_that_is_taken_gets_a_number() {
    let scratch = Scratch::new("names");
    let settings = Settings::new(scratch.path().to_owned());
    let mut open = Vec::new();
    for _ in 0..2 {
        let mut recording = Recording::create(&settings, "120431", about()).unwrap();
        recording.write(&[1; 480], GOOD).unwrap();
        open.push(recording);
    }
    for recording in open {
        recording.finish().unwrap().unwrap();
    }
    let base = "120431_901-9999_g4711";
    let expected = ["", "_2"].map(|n| [format!("{base}{n}.json"), format!("{base}{n}.wav")]);
    assert_eq!(names(&scratch), expected.concat());
}

#[test]
fn a_file_without_speech_is_removed() {
    let scratch = Scratch::new("empty");
    let settings = Settings::new(scratch.path().to_owned());
    let mut recording = Recording::create(&settings, "1", about()).unwrap();
    let damaged = Frames {
        good: 0,
        bad: 2,
        lost: 0,
    };
    recording.write(&[7; 480], damaged).unwrap();
    assert!(recording.finish().unwrap().is_none());
    assert!(names(&scratch).is_empty());
}

#[test]
fn a_full_disk_is_noticed_before_and_during() {
    let scratch = Scratch::new("full");
    let mut settings = raw(&scratch);
    settings.keep_free = u64::MAX;
    let error = Recording::create(&settings, "1", about()).unwrap_err();
    assert!(error.to_string().contains("free"), "{error}");
    assert!(names(&scratch).is_empty());

    settings.keep_free = 0;
    let mut recording = Recording::create(&settings, "1", about()).unwrap();
    recording.write(&[1; 480], GOOD).unwrap();
    recording.keep_free(u64::MAX);
    // It looks every ten seconds of sound: 80 000 samples.
    let failed = (0..200).find(|_| recording.write(&[1; 480], GOOD).is_err());
    assert_eq!(failed, Some(165));
    // What was written until then is a proper file.
    let (path, _) = recording.finish().unwrap().unwrap();
    assert_eq!(hound::WavReader::open(path).unwrap().duration(), 166 * 480);
}
