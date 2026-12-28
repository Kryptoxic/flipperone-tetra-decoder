//! Calls as files: a WAV with what was received, and a JSON beside it that says what it is.

use std::ffi::CString;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use crate::audio::level::TETRA_SPEECH_SAMPLE_RATE;
use crate::audio::speech::{ENHANCED_SAMPLE_RATE, SpeechEnhancer, SpeechProcessing};
use crate::audio::wav::{SilentClipPolicy, WavRecorder};
use crate::error::{Result, TetraEarError};

/// For whoever switches recording on.
pub const NOTICE: &str =
    "Saves clear calls as sound files. Recording what others say is forbidden in many countries.";

/// Recording stops when less is free.
pub const KEEP_FREE_BYTES: u64 = 200_000_000;

/// Samples between two looks at the free space: ten seconds.
const LOOK_EVERY: u64 = 80_000;

/// What to record. There is no recording without one of these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Where to.
    pub dir: PathBuf,
    /// Every clear call, and not only the one that is heard.
    pub every_call: bool,
    /// So many files are written at once.
    pub at_once: usize,
    /// So much is left free, in bytes.
    pub keep_free: u64,
    /// Clean the speech up as for playing, which makes files of 16 kHz. Without it they hold exactly what was decoded.
    pub clean_up: bool,
}

impl Settings {
    /// The call that is heard, into `dir`.
    #[must_use]
    pub const fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            every_call: false,
            at_once: 4,
            keep_free: KEEP_FREE_BYTES,
            clean_up: true,
        }
    }
}

/// `~/Recordings/TETRA`. `None` without a home directory.
#[must_use]
pub fn default_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
    Some(PathBuf::from(home).join("Recordings/TETRA"))
}

/// Frames of 30 ms by what became of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Frames {
    /// Received well.
    pub good: u64,
    /// Received damaged.
    pub bad: u64,
    /// Not received, or not sent.
    pub lost: u64,
}

/// Who began to talk when.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Talker {
    /// Seconds from the beginning of the file.
    pub at: f64,
    /// The radio's number, if it was told.
    pub radio: Option<u32>,
}

/// What a recording is of. Written beside it.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct About {
    /// When it began: a date with time, or the time since the beginning of what was decoded.
    pub started: String,
    /// Country code.
    pub mcc: u16,
    /// Network code.
    pub mnc: u16,
    /// Colour code.
    pub colour_code: u8,
    /// The carrier it began on, in Hz.
    pub frequency_hz: Option<u64>,
    /// The timeslot it began in.
    pub timeslot: u8,
    /// The group.
    pub group: Option<u32>,
    /// The radio that was called, if it was no group.
    pub called: Option<u32>,
    /// Who called.
    pub caller: Option<u32>,
    /// Who talked.
    pub talkers: Vec<Talker>,
    /// The frames in it.
    pub frames: Frames,
    /// Its length.
    pub seconds: f64,
    /// Whether the sound was cleaned up, and is not exactly what was decoded.
    pub cleaned_up: bool,
}

/// A call that is being written.
#[derive(Debug)]
pub struct Recording {
    wav: WavRecorder,
    enhancer: Option<SpeechEnhancer>,
    about: About,
    /// Without its ending.
    name: PathBuf,
    keep_free: u64,
    until_look: u64,
}

impl Recording {
    /// Begins a file. `stamp` is the time as it goes into the name.
    ///
    /// # Errors
    ///
    /// If it cannot be written, or too little space is left.
    pub fn create(settings: &Settings, stamp: &str, mut about: About) -> Result<Self> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&settings.dir)?;
        check_space(&settings.dir, settings.keep_free)?;
        let whom = match (about.group, about.called) {
            (Some(group), _) => format!("g{group}"),
            (None, Some(radio)) => format!("r{radio}"),
            (None, None) => "unknown".to_owned(),
        };
        let base = format!("{stamp}_{}-{}_{whom}", about.mcc, about.mnc);
        let (name, part) = reserve(&settings.dir, &base)?;
        about.cleaned_up = settings.clean_up;
        let rate_hz = if settings.clean_up {
            ENHANCED_SAMPLE_RATE
        } else {
            TETRA_SPEECH_SAMPLE_RATE
        };
        Ok(Self {
            enhancer: settings.clean_up.then(SpeechEnhancer::new),
            // It keeps the mode of the file that is there.
            wav: WavRecorder::create_at(part, SilentClipPolicy::KeepAll, rate_hz)?,
            about,
            name,
            keep_free: settings.keep_free,
            until_look: LOOK_EVERY,
        })
    }

    /// Adds sound at 8 kHz, and counts its frames.
    ///
    /// # Errors
    ///
    /// If it cannot be written, or too little space is left.
    pub fn write(&mut self, pcm: &[i16], frames: Frames) -> Result<()> {
        self.until_look = self.until_look.saturating_sub(pcm.len() as u64);
        if self.until_look == 0 {
            check_space(&self.name, self.keep_free)?;
            self.until_look = LOOK_EVERY;
        }
        if let Some(enhancer) = &mut self.enhancer {
            let mut cleaned = Vec::with_capacity(2 * pcm.len());
            enhancer.process(pcm, SpeechProcessing::default(), &mut cleaned);
            self.wav.write(&cleaned)?;
        } else {
            self.wav.write(pcm)?;
        }
        self.about.frames.good += frames.good;
        self.about.frames.bad += frames.bad;
        self.about.frames.lost += frames.lost;
        Ok(())
    }

    /// Changes how much is left free.
    pub const fn keep_free(&mut self, bytes: u64) {
        self.keep_free = bytes;
    }

    /// Whether nothing was written yet.
    #[must_use]
    pub fn is_new(&self) -> bool {
        self.wav.samples() == 0
    }

    /// Somebody talks from here on. Says nothing if it is who talked before.
    pub fn talker(&mut self, radio: Option<u32>) {
        let before = self.about.talkers.last();
        if before.is_none_or(|before| before.radio != radio) {
            self.about.talkers.push(Talker {
                at: seconds(self.wav.duration()),
                radio,
            });
        }
    }

    /// Fills in whom the call is for, once that is known. The name of the file stays.
    pub fn learn(&mut self, group: Option<u32>, called: Option<u32>, caller: Option<u32>) {
        self.about.group = self.about.group.or(group);
        self.about.called = self.about.called.or(called);
        self.about.caller = self.about.caller.or(caller);
    }

    /// Closes it and gives it its name. `None` if there was nothing in it that was received well: such a file is
    /// removed.
    ///
    /// # Errors
    ///
    /// If it cannot be written. What there is stays under its temporary name.
    pub fn finish(mut self) -> Result<Option<(PathBuf, Duration)>> {
        let length = self.wav.duration();
        self.about.seconds = seconds(length);
        let part = self.wav.path().to_owned();
        self.wav.finish()?;
        if self.about.frames.good == 0 {
            fs::remove_file(&part)?;
            return Ok(None);
        }
        let text = serde_json::to_string_pretty(&self.about)
            .map_err(|error| TetraEarError::Audio(error.to_string()))?;
        let mut json = private(&with_ending(&self.name, "json"))?;
        json.write_all(text.as_bytes())?;
        json.write_all(b"\n")?;
        let wav = with_ending(&self.name, "wav");
        fs::rename(&part, &wav)?;
        Ok(Some((wav, length)))
    }
}

/// With three decimals.
fn seconds(time: Duration) -> f64 {
    time.as_millis() as f64 / 1_000.0
}

fn with_ending(name: &Path, ending: &str) -> PathBuf {
    let mut name = name.as_os_str().to_owned();
    name.push(".");
    name.push(ending);
    name.into()
}

/// A new file that nobody else can read.
fn private(path: &Path) -> io::Result<fs::File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Finds a name that is not taken, and makes the temporary file for it.
fn reserve(dir: &Path, base: &str) -> Result<(PathBuf, PathBuf)> {
    for number in 1..1_000 {
        let name = match number {
            1 => dir.join(base),
            _ => dir.join(format!("{base}_{number}")),
        };
        if with_ending(&name, "wav").exists() || with_ending(&name, "json").exists() {
            continue;
        }
        let part = with_ending(&name, "wav.part");
        match private(&part) {
            Ok(_) => return Ok((name, part)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(TetraEarError::Audio(format!(
        "{}: there are too many files of this name",
        dir.join(base).display()
    )))
}

fn check_space(path: &Path, keep_free: u64) -> Result<()> {
    let dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let free = free_bytes(dir)?;
    if free < keep_free {
        return Err(TetraEarError::Audio(format!(
            "recording stopped: only {} MB are free",
            free / 1_000_000
        )));
    }
    Ok(())
}

#[allow(
    clippy::unnecessary_cast,
    reason = "the types of the fields differ between systems"
)]
fn free_bytes(dir: &Path) -> io::Result<u64> {
    let path = CString::new(dir.as_os_str().as_bytes())?;
    // SAFETY: all zeros is a valid `statvfs`, and both pointers are valid for the call.
    let (result, stats) = unsafe {
        let mut stats: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &raw mut stats), stats)
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}
