//! Recordings: raw samples in one file, and what is needed to read them in a second one beside it.
//!
//! The second file, the sidecar, is called like the first with `.toml` added:
//! `site.cs16.toml`. It is rewritten at every gap, so an interrupted recording is still readable.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use num_complex::Complex;
use serde::{Deserialize, Serialize};

use super::SampleFormat;
use crate::error::{Result, TetraEarError};

/// A sidecar larger than this is not one of ours.
const MAX_SIDECAR: u64 = 4 << 20;

/// What the samples in a recording mean.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sidecar {
    /// `cu8`, `cs8`, `cs16` or `cf32`.
    #[serde(with = "format_name")]
    pub format: SampleFormat,
    /// Samples per second.
    pub sample_rate_hz: u32,
    /// Where the receiver was tuned.
    pub center_freq_hz: u64,
    /// Whether the recording was made up by a program and never was on air.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub synthetic: bool,
    /// Whether I and Q are the wrong way round in the file, which mirrors the spectrum. Some
    /// programs record like that. Never set by us: whoever knows it writes it into the sidecar.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub swapped: bool,
    /// Where samples are missing, in order.
    #[serde(default, rename = "gap", skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<Gap>,
}

/// Samples missing from a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    /// The sample in the file directly behind the gap, counted from 0.
    pub before: u64,
    /// How many are missing.
    pub lost: u64,
}

mod format_name {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    use super::SampleFormat;

    pub fn serialize<S: Serializer>(format: &SampleFormat, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&format.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<SampleFormat, D::Error> {
        String::deserialize(from)?.parse().map_err(D::Error::custom)
    }
}

impl Sidecar {
    /// Where the sidecar of `capture` is.
    #[must_use]
    pub fn path_of(capture: &Path) -> PathBuf {
        let mut name = capture.as_os_str().to_owned();
        name.push(".toml");
        PathBuf::from(name)
    }

    /// The sidecar of `capture`, if it has one.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Io`] if it is there and cannot be read, `Invalid` if it makes no sense.
    pub fn read(capture: &Path) -> Result<Option<Self>> {
        let path = Self::path_of(capture);
        let wrong = |why: String| TetraEarError::invalid(format!("{}: {why}", path.display()));
        match fs::metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
            Ok(about) if about.len() > MAX_SIDECAR => {
                return Err(wrong("too large for a sidecar".to_owned()));
            }
            Ok(_) => {}
        }
        let sidecar: Self =
            toml::from_str(&fs::read_to_string(&path)?).map_err(|e| wrong(e.to_string()))?;
        if sidecar.sample_rate_hz == 0 {
            return Err(wrong("the sample rate is 0".to_owned()));
        }
        if !sidecar.gaps.is_sorted_by(|a, b| a.before < b.before) {
            return Err(wrong("the gaps are out of order".to_owned()));
        }
        Ok(Some(sidecar))
    }

    fn write(&self, capture: &Path) -> Result<()> {
        let text = toml::to_string(self)
            .map_err(|e| TetraEarError::device(format!("cannot write the sidecar: {e}")))?;
        // Replaced in one step: a recording that is cut short must not end up with half of one.
        let path = Self::path_of(capture);
        let mut fresh = path.clone().into_os_string();
        fresh.push(".new");
        fs::write(&fresh, text)?;
        fs::rename(&fresh, &path)?;
        Ok(())
    }
}

/// Writes a recording.
#[derive(Debug)]
pub struct FileSink {
    file: BufWriter<File>,
    path: PathBuf,
    sidecar: Sidecar,
    written: u64,
    clipped: u64,
    bytes: Vec<u8>,
}

impl FileSink {
    /// Start a recording at `path`, replacing whatever is there.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Io`] if either file cannot be written.
    pub fn create(
        path: &Path,
        format: SampleFormat,
        sample_rate_hz: u32,
        center_freq_hz: u64,
    ) -> Result<Self> {
        let sidecar = Sidecar {
            format,
            sample_rate_hz,
            center_freq_hz,
            synthetic: false,
            swapped: false,
            gaps: Vec::new(),
        };
        let file = BufWriter::new(File::create(path)?);
        sidecar.write(path)?;
        Ok(Self {
            file,
            path: path.to_owned(),
            sidecar,
            written: 0,
            clipped: 0,
            bytes: Vec::new(),
        })
    }

    /// Say in the sidecar that this was made up by a program.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Io`] if it cannot be written.
    pub fn mark_synthetic(&mut self) -> Result<()> {
        self.sidecar.synthetic = true;
        self.sidecar.write(&self.path)
    }

    /// Append `samples`, before which `lost` are missing.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Io`], for example when the disk is full.
    pub fn write(&mut self, samples: &[Complex<f32>], lost: u64) -> Result<()> {
        if lost > 0 {
            self.sidecar.gaps.push(Gap {
                before: self.written,
                lost,
            });
            self.sidecar.write(&self.path)?;
        }
        self.bytes.clear();
        for sample in samples {
            for value in [sample.re, sample.im] {
                self.clipped += u64::from(push(&mut self.bytes, self.sidecar.format, value));
            }
        }
        self.file.write_all(&self.bytes)?;
        self.written += samples.len() as u64;
        Ok(())
    }

    /// Samples written so far.
    #[must_use]
    pub const fn written(&self) -> u64 {
        self.written
    }

    /// Values that did not fit the format and were limited.
    #[must_use]
    pub const fn clipped(&self) -> u64 {
        self.clipped
    }

    /// Write out what is still in memory and return what the sidecar says.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Io`].
    pub fn finish(mut self) -> Result<Sidecar> {
        self.file.flush()?;
        Ok(self.sidecar)
    }
}

/// The inverse of the conversions in [`samples`](super::samples). Returns whether the value had to be
/// limited.
fn push(bytes: &mut Vec<u8>, format: SampleFormat, value: f32) -> bool {
    let (scaled, low, high) = match format {
        SampleFormat::Cu8 => (value * 127.5 + 127.5, 0.0, 255.0),
        SampleFormat::Cs8 => (value * 128.0, -128.0, 127.0),
        SampleFormat::Cs16 => (value * 32_768.0, -32_768.0, 32_767.0),
        SampleFormat::Cf32 => {
            bytes.extend(value.to_le_bytes());
            return false;
        }
    };
    let rounded = scaled.round();
    let limited = rounded.clamp(low, high);
    match format {
        SampleFormat::Cu8 => bytes.push(limited as u8),
        SampleFormat::Cs8 => bytes.push((limited as i8).cast_unsigned()),
        _ => bytes.extend((limited as i16).to_le_bytes()),
    }
    rounded != limited
}
