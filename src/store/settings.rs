//! What the user has set, kept in a file.
//!
//! TOML with a version number. It is written to a temporary file which then takes the place of the
//! old one, so that a flat battery leaves one or the other. A file that cannot be read is set
//! aside and never deleted: somebody may have edited it by hand.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The version this program writes.
pub const VERSION: u32 = 1;
/// The name of the file in [`super::log::data_dir`].
pub const FILE: &str = "settings.toml";

/// The highest SSI: 24 bits.
pub const MAX_SSI: u32 = 0xFF_FFFF;
/// Frequencies kept as recently used.
const RECENT: usize = 8;
/// The longest name of a group, in characters.
pub const NAME_LENGTH: usize = 24;

/// A band to search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Band {
    /// The lower edge in Hz.
    pub low_hz: u64,
    /// The upper edge in Hz.
    pub high_hz: u64,
    /// Whether it is searched.
    pub on: bool,
}

/// The bands offered at first: ETSI TS 100 392-15 V1.5.1 table 1, "TETRA frequency bands", radios and
/// base stations together. The lower half belongs to the radios in normal operation, but the same
/// table allows the reverse.
pub const BANDS: [Band; 4] = [
    Band::mhz(380, 400, true),
    Band::mhz(410, 430, true),
    Band::mhz(450, 470, true),
    // Radios are in 870 to 876 MHz, too far away to be the same band.
    Band::mhz(915, 921, false),
];

impl Band {
    const fn mhz(low: u64, high: u64, on: bool) -> Self {
        Self {
            low_hz: low * 1_000_000,
            high_hz: high * 1_000_000,
            on,
        }
    }

    /// Reads `380-400` or `380.5-385`, in MHz. `None` if it is no band of at least a channel and at
    /// most 200 MHz.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (low, high) = text.split_once('-')?;
        let (low_hz, high_hz) = (parse_mhz(low)?, parse_mhz(high)?);
        let width = high_hz.checked_sub(low_hz)?;
        (25_000..=200_000_000).contains(&width).then_some(Self {
            low_hz,
            high_hz,
            on: true,
        })
    }
}

/// Reads a frequency in MHz, digits and one point or comma only. `None` if no receiver could tune there.
#[must_use]
pub fn parse_mhz(text: &str) -> Option<u64> {
    let text = text.trim().replace(',', ".");
    let digits = text.chars().all(|c| c.is_ascii_digit() || c == '.');
    if !digits || text.len() > 12 {
        return None;
    }
    let hz = (text.parse::<f64>().ok()? * 1e6).round();
    (1e6..=6e9).contains(&hz).then_some(hz as u64)
}

/// Reads the number of a group or radio. 0 means nobody, and the highest is everybody.
#[must_use]
pub fn parse_ssi(text: &str) -> Option<u32> {
    let text = text.trim();
    if !text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let number = text.parse().ok()?;
    (1..=MAX_SSI).contains(&number).then_some(number)
}

/// What is set for one receiver. What is not set comes from its profile.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Radio {
    /// Samples per second.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    /// In dB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f32>,
    /// The device chooses its gain.
    pub automatic_gain: bool,
    /// How far off its crystal is.
    pub ppm: i32,
    /// Power for an amplifier at the antenna. Can destroy what is not made for it.
    pub bias_tee: bool,
}

/// For whom the main carrier is left when a call is on a carrier that cannot be received together with it. Nothing is
/// learnt about other calls in the meantime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Chase {
    /// For nobody.
    #[default]
    Off,
    /// For the held group.
    Held,
    /// For any call that is known to be clear, if there is none to hear here. While a group is held, only for that.
    Any,
}

/// The cell that was listened to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastCell {
    /// Its main carrier in Hz.
    pub hz: u64,
}

/// All of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Of the file.
    pub version: u32,
    /// The legal notice was read.
    pub notice_read: bool,
    /// The receiver to use, by its key. The first one found if none is chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receiver: Option<String>,
    /// A receiver on the network, `rtl_tcp://host:port`. Used instead of one on USB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// Take up the last cell when the program starts.
    pub resume: bool,
    /// 0 to 100.
    pub volume: u8,
    /// No sound.
    pub mute: bool,
    /// Make speech easier to listen to.
    pub clean_up: bool,
    /// Play encrypted calls too, as the noise that they are.
    pub play_encrypted: bool,
    /// Save clear calls as sound files.
    pub record: bool,
    /// Keep and show what messages say.
    pub content: bool,
    /// For whom to leave the main carrier.
    pub chase: Chase,
    /// After so many minutes unseen and unheard, the receiver is switched off. 0 for never.
    pub rest_after_minutes: u32,
    /// The group that comes before all others.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<u32>,
    /// Groups that are not followed.
    pub skipped: BTreeSet<u32>,
    /// Frequencies that were typed or listened to, in Hz, the latest first.
    pub recent: Vec<u64>,
    /// The cell that was listened to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<LastCell>,
    /// The bands to choose from.
    pub bands: Vec<Band>,
    /// By the key of the receiver.
    pub radios: BTreeMap<String, Radio>,
    /// What the user calls a group. TOML has only text for keys.
    pub names: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            notice_read: false,
            receiver: None,
            network: None,
            resume: true,
            volume: 70,
            mute: false,
            clean_up: true,
            play_encrypted: false,
            record: false,
            content: false,
            chase: Chase::Off,
            rest_after_minutes: 10,
            held: None,
            skipped: BTreeSet::new(),
            recent: Vec::new(),
            last: None,
            bands: BANDS.to_vec(),
            radios: BTreeMap::new(),
            names: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// What a group is called, if the user gave it a name.
    #[must_use]
    pub fn name(&self, group: u32) -> Option<&str> {
        self.names.get(&group.to_string()).map(String::as_str)
    }

    /// Names a group. An empty name takes the name away.
    pub fn set_name(&mut self, group: u32, name: &str) {
        let name: String = name.trim().chars().take(NAME_LENGTH).collect();
        if name.is_empty() {
            self.names.remove(&group.to_string());
        } else {
            self.names.insert(group.to_string(), name);
        }
    }

    /// Notes a frequency as used just now.
    pub fn used(&mut self, hz: u64) {
        self.recent.retain(|other| *other != hz);
        self.recent.insert(0, hz);
        self.recent.truncate(RECENT);
    }

    /// Brings values that make no sense back into their range.
    fn tidy(&mut self) {
        self.version = VERSION;
        self.volume = self.volume.min(100);
        self.recent.truncate(RECENT);
        self.held = self.held.filter(|group| (1..=MAX_SSI).contains(group));
        self.skipped.retain(|group| (1..=MAX_SSI).contains(group));
        self.names.retain(|group, _| parse_ssi(group).is_some());
        self.bands.retain(|band| band.low_hz < band.high_hz);
        for radio in self.radios.values_mut() {
            radio.ppm = radio.ppm.clamp(-200, 200);
            radio.gain_db = radio.gain_db.filter(|db| db.is_finite());
        }
    }
}

/// What came of reading the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The settings to use.
    pub settings: Settings,
    /// Something the user should know.
    pub notice: Option<String>,
}

fn aside(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    PathBuf::from(name)
}

/// Reads the settings. Without a file they are the defaults. This never fails: a program that does not start
/// because of its settings cannot be used to change them.
#[must_use]
pub fn load(path: &Path) -> Loaded {
    let with = |settings, notice| Loaded { settings, notice };
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return with(Settings::default(), None);
        }
        // Not UTF-8 is broken like anything else. For the rest, setting it aside would not help.
        Err(error) if error.kind() != io::ErrorKind::InvalidData => {
            let notice = format!("The settings cannot be read, so defaults are used: {error}");
            return with(Settings::default(), Some(notice));
        }
        Err(_) => "=".to_owned(),
    };
    let version = toml::from_str::<toml::Table>(&text)
        .ok()
        .and_then(|table| table.get("version").map(|v| v.as_integer().unwrap_or(-1)));
    // Settings that are missing, as in every older file, take their defaults.
    if let Ok(mut settings) = toml::from_str::<Settings>(&text) {
        settings.tidy();
        let is_newer = version.is_some_and(|version| version > i64::from(VERSION));
        if !is_newer {
            return with(settings, None);
        }
        // Saving would drop what we do not know.
        let copy = aside(path, ".newer");
        let kept = fs::copy(path, &copy).is_ok();
        let notice = if kept {
            "The settings are from a newer version of this app. What is not known here is ignored. \
             The file was kept beside the new one."
        } else {
            "The settings are from a newer version of this app. What is not known here is ignored."
        };
        return with(settings, Some(notice.to_owned()));
    }
    let broken = aside(path, ".broken");
    let notice = match fs::rename(path, &broken) {
        Ok(()) => {
            "The settings file was damaged. It was set aside, and defaults are used.".to_owned()
        }
        Err(error) => {
            format!("The settings file is damaged, and defaults are used. Not set aside: {error}")
        }
    };
    with(Settings::default(), Some(notice))
}

/// Writes the settings.
///
/// # Errors
///
/// If the file cannot be written. The old one is still there then.
pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    let text = toml::to_string(settings).map_err(io::Error::other)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let new = aside(path, ".new");
    let mut file = fs::File::create(&new)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&new, path)
}
