//! Settings on disk: they come back, and a bad file never keeps the program from starting.

mod support;

use std::fs;

use support::scratch::Scratch;
use tetra::store::settings::{
    BANDS, Band, Chase, Radio, Settings, VERSION, load, parse_mhz, parse_ssi, save,
};

fn full() -> Settings {
    let mut settings = Settings {
        notice_read: true,
        receiver: Some("HackRF 0000".to_owned()),
        network: Some("rtl_tcp://10.0.0.2:1234".to_owned()),
        volume: 35,
        mute: true,
        record: true,
        held: Some(4711),
        chase: Chase::Any,
        ..Settings::default()
    };
    settings.skipped.extend([4712, 9]);
    settings.set_name(4711, "Prüfgruppe \"A\"");
    settings.used(390_212_500);
    settings.bands.push(Band::parse("806-825").expect("a band"));
    let radio = Radio {
        gain_db: Some(28.0),
        ppm: -3,
        ..Radio::default()
    };
    settings.radios.insert("RTL-SDR 1".to_owned(), radio);
    settings
}

#[test]
fn nothing_that_needs_consent_is_on_at_first() {
    let settings = Settings::default();
    assert!(!settings.record && !settings.content && !settings.notice_read);
    assert!(!Radio::default().bias_tee);
    assert!(settings.clean_up && !settings.mute);
    assert_eq!(settings.bands, BANDS);
}

#[test]
fn they_survive_a_restart() {
    let dir = Scratch::new("restart");
    let path = dir.path().join("deeper/settings.toml");
    let missing = load(&path);
    assert_eq!(
        (missing.settings, missing.notice),
        (Settings::default(), None)
    );
    save(&path, &full()).expect("save");
    let loaded = load(&path);
    assert_eq!((loaded.settings, loaded.notice), (full(), None));
    // Nothing half-written is left beside it.
    let files = fs::read_dir(path.parent().expect("dir")).expect("list");
    assert_eq!(files.count(), 1);
}

#[test]
fn a_file_cut_off_anywhere_is_put_aside() {
    let dir = Scratch::new("cut");
    let path = dir.path().join("settings.toml");
    save(&path, &full()).expect("save");
    let whole = fs::read(&path).expect("read");
    let mut broken = 0;
    for length in 0..whole.len() {
        fs::write(&path, &whole[..length]).expect("cut");
        let loaded = load(&path);
        if loaded.notice.is_some() {
            broken += 1;
            assert_eq!(loaded.settings, Settings::default(), "{length}");
            let kept = fs::read(path.with_extension("toml.broken")).expect("kept");
            assert_eq!(kept, &whole[..length]);
        }
    }
    assert!(broken > whole.len() / 3, "{broken} of {}", whole.len());
    fs::write(&path, [0xff, 0xfe, 0]).expect("write");
    assert!(load(&path).notice.is_some());
}

#[test]
fn other_versions_are_read_as_far_as_possible() {
    let dir = Scratch::new("versions");
    let path = dir.path().join("settings.toml");
    // Version 0 had less in it.
    fs::write(
        &path,
        "version = 0\nvolume = 20\nsomething_dropped = true\n",
    )
    .expect("write");
    let old = load(&path);
    assert_eq!((old.settings.volume, old.settings.version), (20, VERSION));
    assert_eq!(old.settings.bands, BANDS);
    assert_eq!(old.notice, None);
    let text = "version = 99\nvolume = 30\n";
    fs::write(&path, text).expect("write");
    let new = load(&path);
    assert_eq!(new.settings.volume, 30);
    assert!(new.notice.is_some());
    let kept = fs::read_to_string(path.with_extension("toml.newer")).expect("a copy");
    assert_eq!(kept, text);
}

#[test]
fn numbers_out_of_range_are_brought_back() {
    let dir = Scratch::new("range");
    let path = dir.path().join("settings.toml");
    let text = "volume = 250\nheld = 99999999\n[[bands]]\nlow_hz = 9\nhigh_hz = 3\non = true\n";
    fs::write(&path, text).expect("write");
    let settings = load(&path).settings;
    assert_eq!((settings.volume, settings.held), (100, None));
    assert!(settings.bands.iter().all(|band| band.low_hz < band.high_hz));
}

#[test]
fn what_people_type_is_understood() {
    assert_eq!(parse_mhz(" 390.2125 "), Some(390_212_500));
    assert_eq!(parse_mhz("390,2125"), Some(390_212_500));
    for wrong in ["", "abc", "-390", "0", "1e9", "NaN", "inf", "39000000000"] {
        assert_eq!(parse_mhz(wrong), None, "{wrong}");
    }
    let band = Band::parse("380 - 400").expect("a band");
    assert_eq!((band.low_hz, band.high_hz), (380_000_000, 400_000_000));
    for wrong in ["", "380", "400-380", "380-380", "a-b", "1-2-3"] {
        assert_eq!(Band::parse(wrong), None, "{wrong}");
    }
    assert_eq!(parse_ssi("4711"), Some(4711));
    assert_eq!(parse_ssi("16777216"), None);
    assert_eq!(parse_ssi("x"), None);
}
