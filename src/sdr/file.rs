// Ported from Rust-TETRA-Decoder 12780f6, src/sdr/file.rs.
//! IQ file replay — the always-available [`SdrSource`].
//!
//! [`FileSource`] streams a recorded capture through exactly the same seam as a
//! real radio, so the whole pipeline (`dsp` → `phy` → `lower_mac` → …) can be
//! driven end-to-end with **no hardware and no vendor library**. It is the
//! backend the hermetic test suite and every golden-vector fixture run against,
//! and it is compiled unconditionally — there is no cargo feature to forget.
//!
//! # Determinism
//!
//! Replay is byte-deterministic: given the same file and the same sequence of
//! [`read`](SdrSource::read) buffer sizes, the emitted samples are identical
//! run to run, machine to machine. Three details make that true:
//!
//! * The usable file length is truncated to a whole number of complex samples
//!   at open time, so a stray trailing byte can never shift the I/Q phasing —
//!   and, when looping, never accumulates a drift across laps.
//! * [`start_stream`](SdrSource::start_stream) rewinds to the start of data, so
//!   stop/start yields the same stream again.
//! * Nothing is timed. Replay runs as fast as the consumer asks for samples;
//!   it does **not** pace itself to the nominal sample rate. Tests therefore
//!   run at I/O speed, and a real-time consumer that wants wall-clock pacing
//!   applies it itself.
//!
//! # Inert controls
//!
//! A recording's center frequency, gain, ppm correction, and bias tee are fixed
//! at the moment of capture. Rather than fail, this backend **accepts and
//! records** those settings and reports them back from the getters, so code
//! written against a radio (including a scan) runs
//! unchanged against a capture. [`Capabilities`] describes it honestly:
//! [`GainSupport::None`] says there are no real gain steps, while the
//! `supports_*` flags stay `true` because the calls do succeed.
//!
//! # Format and rate
//!
//! Raw IQ files carry no header, so the sample format and sample rate must come
//! from outside: either from [`FileSourceConfig`], or — when opening through
//! [`SdrBackend::open`] — from the [`DeviceInfo::args`] string, with the format
//! inferred from the file extension when it is one of `cu8`/`cs8`/`cs16`/`cf32`.

use std::fmt;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use num_complex::Complex;

use super::{
    Backend, Capabilities, DeviceInfo, FreqRange, Gain, GainSupport, SampleFormat,
    SampleRateSupport, SdrBackend, SdrSource,
    capture::{Gap, Sidecar},
    samples,
};
use crate::error::{Result, TetraEarError};

/// Default replay sample rate when none is given, in Hz.
///
/// Matches the original program's default so a capture recorded with this
/// application's own defaults replays correctly without extra arguments.
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 2_048_000;

/// Default cap on how many samples one [`read`](SdrSource::read) call converts,
/// which bounds the internal byte buffer to 256 KiB at `cf32`.
pub const DEFAULT_MAX_CHUNK_SAMPLES: usize = 32_768;

/// How to replay a capture.
///
/// `#[non_exhaustive]`: build with [`FileSourceConfig::new`] or
/// [`FileSourceConfig::from_path`], then chain the `with_*` setters.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileSourceConfig {
    /// Path to the raw IQ capture. When the source is built from an in-memory
    /// reader ([`FileSource::from_reader`]) this is used only as a label.
    pub path: PathBuf,
    /// Sample format of the file's contents.
    pub format: SampleFormat,
    /// Rate the capture was recorded at, in Hz. Reported by
    /// [`SdrSource::sample_rate`] so downstream DSP is configured correctly.
    pub sample_rate_hz: u32,
    /// Center frequency the capture was recorded at, in Hz. Purely
    /// informational; reported by [`SdrSource::center_freq`].
    pub center_freq_hz: u64,
    /// Restart from the beginning at end of file instead of reporting
    /// end-of-stream, so a short fixture can feed a long-running test.
    pub loop_playback: bool,
    /// Upper bound on samples converted per [`read`](SdrSource::read) call.
    pub max_chunk_samples: usize,
    /// Whether I and Q are the wrong way round in the file.
    pub swapped: bool,
    /// Where samples are missing, in order.
    pub gaps: Vec<Gap>,
}

impl FileSourceConfig {
    /// Replay `path` as `format` at `sample_rate_hz`, not looping.
    pub fn new(path: impl Into<PathBuf>, format: SampleFormat, sample_rate_hz: u32) -> Self {
        Self {
            path: path.into(),
            format,
            sample_rate_hz,
            center_freq_hz: 0,
            loop_playback: false,
            max_chunk_samples: DEFAULT_MAX_CHUNK_SAMPLES,
            swapped: false,
            gaps: Vec::new(),
        }
    }

    /// Replay `path` as its [sidecar](Sidecar) describes it.
    pub fn from_sidecar(path: impl Into<PathBuf>, sidecar: Sidecar) -> Self {
        Self {
            center_freq_hz: sidecar.center_freq_hz,
            swapped: sidecar.swapped,
            gaps: sidecar.gaps,
            ..Self::new(path, sidecar.format, sidecar.sample_rate_hz)
        }
    }

    /// Replay `path`, inferring the format from its extension.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if the extension is not one of the known format
    /// ids (see [`SampleFormat::from_path`]) — notably a bare `.iq` file, whose
    /// format must be stated explicitly with [`FileSourceConfig::new`].
    pub fn from_path(path: impl Into<PathBuf>, sample_rate_hz: u32) -> Result<Self> {
        let path = path.into();
        let format = SampleFormat::from_path(&path).ok_or_else(|| {
            TetraEarError::invalid(format!(
                "cannot infer the IQ sample format of {}: name it with `format=` \
                 (one of cu8, cs8, cs16, cf32) or use a matching file extension",
                path.display()
            ))
        })?;
        Ok(Self::new(path, format, sample_rate_hz))
    }

    /// Record the capture's center frequency, in Hz.
    #[must_use]
    pub const fn with_center_freq(mut self, hz: u64) -> Self {
        self.center_freq_hz = hz;
        self
    }

    /// Restart at end of file instead of ending the stream.
    #[must_use]
    pub const fn with_loop(mut self, loop_playback: bool) -> Self {
        self.loop_playback = loop_playback;
        self
    }

    /// Cap the samples converted per [`read`](SdrSource::read) call.
    ///
    /// Clamped to at least 1 so a zero can never wedge the reader.
    #[must_use]
    pub const fn with_max_chunk_samples(mut self, samples: usize) -> Self {
        self.max_chunk_samples = if samples == 0 { 1 } else { samples };
        self
    }
}

/// Anything [`FileSource`] can replay from: a file, or an in-memory buffer.
///
/// `Seek` is required because rewinding is how looping and
/// [`start_stream`](SdrSource::start_stream) are implemented, and how the
/// usable length is measured at open time.
pub trait IqReader: Read + Seek + Send {}

impl<R: Read + Seek + Send> IqReader for R {}

/// Replays a recorded IQ capture through the [`SdrSource`] seam.
///
/// See the [module docs](self) for the determinism guarantees and the inert
/// tuning controls.
pub struct FileSource {
    info: DeviceInfo,
    caps: Capabilities,
    reader: Box<dyn IqReader>,
    format: SampleFormat,
    /// Byte offset the stream restarts from. Always 0 today; kept explicit so a
    /// future headered capture format only has to set it.
    data_start: u64,
    /// File length truncated to whole complex samples, in bytes.
    usable_bytes: u64,
    /// Bytes consumed since `data_start`, in `[0, usable_bytes]`.
    pos: u64,
    scratch: Vec<u8>,
    max_chunk_samples: usize,
    loop_playback: bool,
    streaming: bool,
    samples_read: u64,
    swapped: bool,
    gaps: Vec<Gap>,
    /// How many of `gaps` lie behind us on this lap, and what they add up to on all laps.
    gaps_passed: usize,
    lost: u64,
    // Requested-but-inert settings, recorded so the getters can report them.
    sample_rate_hz: u32,
    center_freq_hz: u64,
    gain: Gain,
    freq_correction_ppm: i32,
    bias_tee: bool,
}

impl FileSource {
    /// Open the capture named by `config`.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Io`] if the file cannot be opened or measured, and
    /// [`TetraEarError::Sdr`] if it holds less than one complete sample or the
    /// configured sample rate is zero.
    pub fn from_config(config: &FileSourceConfig) -> Result<Self> {
        let file = File::open(&config.path)?;
        let label = config.path.file_name().map_or_else(
            || config.path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        Self::build(Box::new(BufReader::new(file)), &label, config)
    }

    /// Replay from an already-open reader — an in-memory `Cursor`, a decompressed
    /// stream, a fixture embedded with `include_bytes!`.
    ///
    /// [`FileSourceConfig::path`] is used only as a label here. This exists so
    /// integration tests in `tests/` can exercise the full replay path without
    /// touching the filesystem.
    ///
    /// # Errors
    ///
    /// As [`FileSource::from_config`], minus the file-opening failures.
    pub fn from_reader<R: IqReader + 'static>(
        reader: R,
        config: &FileSourceConfig,
    ) -> Result<Self> {
        let label = config
            .path
            .file_name()
            .map_or_else(|| "memory".to_owned(), |n| n.to_string_lossy().into_owned());
        Self::build(Box::new(reader), &label, config)
    }

    fn build(
        mut reader: Box<dyn IqReader>,
        label: &str,
        config: &FileSourceConfig,
    ) -> Result<Self> {
        if config.sample_rate_hz == 0 {
            return Err(TetraEarError::invalid(
                "replay sample rate must be greater than zero",
            ));
        }

        let data_start = reader.stream_position()?;
        let end = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(data_start))?;

        let bps = config.format.bytes_per_sample() as u64;
        let raw_len = end.saturating_sub(data_start);
        // Truncate to whole samples up front: a trailing partial sample is
        // never emitted, and looping stays I/Q-aligned on every lap.
        let usable_bytes = raw_len - (raw_len % bps);
        if usable_bytes == 0 {
            return Err(TetraEarError::invalid(format!(
                "{}: holds {raw_len} byte(s), less than one complete {} sample ({bps} bytes)",
                config.path.display(),
                config.format
            )));
        }
        if raw_len != usable_bytes {
            tracing::warn!(
                path = %config.path.display(),
                dropped = raw_len - usable_bytes,
                "IQ capture length is not a whole number of samples; ignoring trailing bytes"
            );
        }

        let max_chunk_samples = config.max_chunk_samples.max(1);
        let info = DeviceInfo::new(Backend::File, 0, label).with_args(format!(
            "{},format={},rate={}",
            config.path.display(),
            config.format,
            config.sample_rate_hz
        ));

        // Honest capability report: any rate may be *declared* for a recording,
        // there is no real gain control, and the optional calls all succeed
        // (they are recorded and inert — see the module docs).
        let caps = Capabilities::new(
            FreqRange::new(0, u64::MAX),
            SampleRateSupport::Range {
                min_hz: 1,
                max_hz: u32::MAX,
                step_hz: 1,
            },
            GainSupport::None,
            config.format,
        )
        .with_agc(true)
        .with_ppm_correction(true)
        .with_bias_tee(true);

        Ok(Self {
            info,
            caps,
            reader,
            format: config.format,
            data_start,
            usable_bytes,
            pos: 0,
            scratch: Vec::new(),
            max_chunk_samples,
            loop_playback: config.loop_playback,
            streaming: false,
            samples_read: 0,
            swapped: config.swapped,
            gaps: config.gaps.clone(),
            gaps_passed: 0,
            lost: 0,
            sample_rate_hz: config.sample_rate_hz,
            center_freq_hz: config.center_freq_hz,
            gain: Gain::Auto,
            freq_correction_ppm: 0,
            bias_tee: false,
        })
    }

    /// Convenience: describe a capture path as a [`DeviceInfo`] for
    /// [`super::open`] / [`SdrBackend::open`].
    ///
    /// Equivalent to `DeviceInfo::new(Backend::File, 0, <file name>).with_args(path)`.
    #[must_use]
    pub fn device_info(path: &Path) -> DeviceInfo {
        let label = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        DeviceInfo::new(Backend::File, 0, label).with_args(path.display().to_string())
    }

    /// The capture's sample format.
    #[must_use]
    pub const fn format(&self) -> SampleFormat {
        self.format
    }

    /// Total complex samples in the capture (one lap, excluding any trailing
    /// partial sample).
    #[must_use]
    pub const fn total_samples(&self) -> u64 {
        self.usable_bytes / self.format.bytes_per_sample() as u64
    }

    /// Complex samples emitted since the stream last started, counting repeats
    /// when looping.
    #[must_use]
    pub const fn samples_read(&self) -> u64 {
        self.samples_read
    }

    /// Whether replay restarts at end of file.
    #[must_use]
    pub const fn is_looping(&self) -> bool {
        self.loop_playback
    }

    /// Turn looping on or off mid-stream.
    pub const fn set_looping(&mut self, loop_playback: bool) {
        self.loop_playback = loop_playback;
    }

    /// Rewind to the first sample and reset the [`samples_read`] counter.
    ///
    /// [`samples_read`]: FileSource::samples_read
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Io`] if the underlying reader cannot seek.
    pub fn rewind(&mut self) -> Result<()> {
        self.reader.seek(SeekFrom::Start(self.data_start))?;
        self.pos = 0;
        self.gaps_passed = 0;
        self.samples_read = 0;
        Ok(())
    }

    /// Fill `dst` from the capture, looping if configured, and return how many
    /// bytes were written. A short return means end of stream.
    fn fill(&mut self, dst: &mut [u8]) -> Result<usize> {
        let mut filled = 0;
        while filled < dst.len() {
            if self.pos >= self.usable_bytes {
                if !self.loop_playback {
                    break;
                }
                self.reader.seek(SeekFrom::Start(self.data_start))?;
                self.pos = 0;
                self.gaps_passed = 0;
                if !self.gaps.is_empty() && filled > 0 {
                    // The start of the lap may have a gap, and that belongs before a read.
                    break;
                }
            }
            // Never read past the truncated end, so I/Q alignment survives the
            // wrap even when the file has a trailing partial sample.
            let remaining = (self.usable_bytes - self.pos) as usize;
            let want = remaining.min(dst.len() - filled);
            let n = self.reader.read(&mut dst[filled..filled + want])?;
            if n == 0 {
                // The reader ended earlier than its measured length (truncated
                // underneath us). Treat it as end of data rather than spinning.
                self.usable_bytes = self.pos;
                break;
            }
            filled += n;
            self.pos += n as u64;
        }
        Ok(filled)
    }
}

impl fmt::Debug for FileSource {
    /// Hand-written because the boxed reader is not `Debug`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileSource")
            .field("device", &self.info)
            .field("format", &self.format)
            .field("sample_rate_hz", &self.sample_rate_hz)
            .field("center_freq_hz", &self.center_freq_hz)
            .field("total_samples", &self.total_samples())
            .field("samples_read", &self.samples_read)
            .field("loop_playback", &self.loop_playback)
            .field("streaming", &self.streaming)
            .finish()
    }
}

impl SdrSource for FileSource {
    fn backend(&self) -> Backend {
        Backend::File
    }

    fn device(&self) -> &DeviceInfo {
        &self.info
    }

    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// Records the requested frequency; a recording cannot be retuned.
    ///
    /// Accepted (never an error) so tuning logic and a scan run unchanged
    /// against a capture — see the module docs on inert controls.
    fn set_center_freq(&mut self, hz: u64) -> Result<()> {
        self.center_freq_hz = hz;
        Ok(())
    }

    fn center_freq(&self) -> u64 {
        self.center_freq_hz
    }

    /// Declares the rate the capture was recorded at.
    ///
    /// This does not resample: it corrects the metadata downstream DSP is
    /// configured from.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if the stream is running or `hz` is zero.
    fn set_sample_rate(&mut self, hz: u32) -> Result<()> {
        if self.streaming {
            return Err(TetraEarError::invalid(
                "cannot change the replay sample rate while streaming",
            ));
        }
        if hz == 0 {
            return Err(TetraEarError::invalid(
                "replay sample rate must be greater than zero",
            ));
        }
        self.sample_rate_hz = hz;
        Ok(())
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate_hz
    }

    /// Records the requested gain; replay amplitude is whatever was recorded.
    fn set_gain(&mut self, gain: Gain) -> Result<()> {
        self.gain = gain;
        Ok(())
    }

    fn usable_bandwidth_hz(&self) -> u32 {
        0 // tuning a recording does not move what it contains
    }

    /// What the sidecar says was lost while recording.
    fn lost_samples(&self) -> u64 {
        self.lost
    }

    fn gain(&self) -> Gain {
        self.gain
    }

    /// Records the requested correction; a recording's frequency error is baked in.
    fn set_freq_correction_ppm(&mut self, ppm: i32) -> Result<()> {
        self.freq_correction_ppm = ppm;
        Ok(())
    }

    fn freq_correction_ppm(&self) -> i32 {
        self.freq_correction_ppm
    }

    /// Records the requested bias-tee state; there is no antenna port here.
    fn set_bias_tee(&mut self, enabled: bool) -> Result<()> {
        self.bias_tee = enabled;
        Ok(())
    }

    /// Rewinds to the first sample and begins replay.
    ///
    /// Unlike a radio this *is* meaningful to call twice: the second call is a
    /// no-op, and stopping then starting replays the capture from the top.
    fn start_stream(&mut self) -> Result<()> {
        if self.streaming {
            return Ok(());
        }
        self.rewind()?;
        self.streaming = true;
        tracing::debug!(
            device = %self.info,
            samples = self.total_samples(),
            rate_hz = self.sample_rate_hz,
            looping = self.loop_playback,
            "IQ replay started"
        );
        Ok(())
    }

    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize> {
        if !self.streaming {
            return Err(TetraEarError::invalid(
                "IQ replay: read() called before start_stream()",
            ));
        }
        if out.is_empty() {
            return Ok(0);
        }

        let bps = self.format.bytes_per_sample();
        if self.loop_playback && self.pos >= self.usable_bytes {
            self.reader.seek(SeekFrom::Start(self.data_start))?;
            self.pos = 0;
            self.gaps_passed = 0;
        }
        let here = self.pos / bps as u64;
        let mut want_samples = out.len().min(self.max_chunk_samples);
        // A gap comes before a read, never into one.
        while let Some(gap) = self.gaps.get(self.gaps_passed) {
            if gap.before > here {
                let until = usize::try_from(gap.before - here).unwrap_or(usize::MAX);
                want_samples = want_samples.min(until);
                break;
            }
            self.lost = self.lost.saturating_add(gap.lost);
            self.gaps_passed += 1;
        }
        let want_bytes = want_samples * bps;
        if self.scratch.len() < want_bytes {
            self.scratch.resize(want_bytes, 0);
        }

        // `fill` only ever stops on a sample boundary (it clamps to the
        // truncated length), so the conversion never sees a partial sample.
        let mut scratch = std::mem::take(&mut self.scratch);
        let filled = self.fill(&mut scratch[..want_bytes]);
        let n = match filled {
            Ok(filled) => samples::bytes_to_complex(self.format, &scratch[..filled], out),
            Err(e) => {
                self.scratch = scratch;
                return Err(e);
            }
        };
        self.scratch = scratch;
        if self.swapped {
            for sample in &mut out[..n] {
                *sample = Complex::new(sample.im, sample.re);
            }
        }

        self.samples_read += n as u64;
        Ok(n)
    }

    /// Ends replay. The capture stays open and can be restarted.
    fn stop(&mut self) -> Result<()> {
        if self.streaming {
            self.streaming = false;
            tracing::debug!(device = %self.info, samples = self.samples_read, "IQ replay stopped");
        }
        Ok(())
    }

    fn is_streaming(&self) -> bool {
        self.streaming
    }
}

impl SdrBackend for FileSource {
    const BACKEND: Backend = Backend::File;

    /// Always empty: a capture is named, never discovered.
    ///
    /// Returning nothing here keeps [`super::enumerate_all`] a list of *radios*
    /// the operator can pick from, which is what the CLI and GUI device pickers
    /// want.
    fn enumerate() -> Vec<DeviceInfo> {
        Vec::new()
    }

    /// Open the capture described by [`DeviceInfo::args`].
    ///
    /// The argument string is either a bare path — `capture.cs16`, with the
    /// format taken from the extension and the rate defaulting to
    /// [`DEFAULT_SAMPLE_RATE_HZ`] — or a comma-separated list:
    ///
    /// | Key | Meaning | Default |
    /// |-----|---------|---------|
    /// | `path` | capture file (also accepted as a bare first token) | required |
    /// | `format` | `cu8` \| `cs8` \| `cs16` \| `cf32` | from the sidecar, else from the file extension |
    /// | `rate` | recorded sample rate in Hz | from the sidecar, else [`DEFAULT_SAMPLE_RATE_HZ`] |
    /// | `freq` | recorded center frequency in Hz | from the sidecar, else `0` |
    /// | `loop` | restart at end of file | `false` |
    /// | `swap` | I and Q are the wrong way round in the file | from the sidecar, else `false` |
    ///
    /// For example `path=/captures/tetra.cs16,rate=2400000,freq=392500000,loop`.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if `args` is absent or malformed, or the format
    /// cannot be determined; [`TetraEarError::Io`] if the file cannot be read.
    fn open(info: &DeviceInfo) -> Result<Self> {
        let raw = info.args.as_deref().unwrap_or_default().trim();
        if raw.is_empty() {
            return Err(TetraEarError::invalid(
                "the file backend needs a capture path, e.g. `--device file:capture.cs16`"
                    .to_owned(),
            ));
        }

        // A bare path is the common case and must survive Windows drive letters
        // and any character a path may contain, so it is taken verbatim rather
        // than run through the key/value parser.
        let (path, args) = if raw.contains('=') {
            let args = info.parsed_args();
            let path = args
                .get("path")
                .map(str::to_owned)
                .or_else(|| {
                    // Tolerate `capture.cs16,rate=…`: a valueless leading token
                    // that looks like a filename is the path.
                    raw.split(',')
                        .next()
                        .map(str::trim)
                        .filter(|t| !t.is_empty() && !t.contains('='))
                        .map(str::to_owned)
                })
                .ok_or_else(|| {
                    TetraEarError::invalid(format!(
                        "the file backend needs `path=<capture>` in device args {raw:?}"
                    ))
                })?;
            (PathBuf::from(path), args)
        } else {
            (PathBuf::from(raw), super::DeviceArgs::default())
        };

        // The sidecar describes the file, and an argument overrules it.
        let rate = args.parse_value::<u32>("rate")?;
        let format = args.parse_value::<SampleFormat>("format")?;
        let mut config = match (Sidecar::read(&path)?, format) {
            (Some(sidecar), _) => FileSourceConfig::from_sidecar(path, sidecar),
            (None, Some(format)) => FileSourceConfig::new(path, format, DEFAULT_SAMPLE_RATE_HZ),
            (None, None) => FileSourceConfig::from_path(path, DEFAULT_SAMPLE_RATE_HZ)?,
        };
        config.format = format.unwrap_or(config.format);
        config.sample_rate_hz = rate.unwrap_or(config.sample_rate_hz);
        config.center_freq_hz = args
            .parse_value::<u64>("freq")?
            .unwrap_or(config.center_freq_hz);
        config.swapped = args.parse_flag("swap")?.unwrap_or(config.swapped);
        let config = config.with_loop(args.parse_flag("loop")?.unwrap_or(false));

        Self::from_config(&config)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/file/tests.rs"]
mod tests;
