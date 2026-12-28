// Ported from Rust-TETRA-Decoder 12780f6, src/audio/wav.rs.
//! WAV recording of decoded speech.
//!
//! # Silent-clip policy
//!
//! The original deletes a finished recording that never received audio, unless
//! the user opted in to keeping silence. See [`SilentClipPolicy`] for the exact
//! rule and how it maps onto this API.

use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::audio::level::{I16_FULL_SCALE, TETRA_SPEECH_SAMPLE_RATE, amplitude_check};
use crate::error::{Result, TetraEarError};

/// Sample rate of recorded voice files, in hertz (`setframerate(8000)`).
pub const WAV_SAMPLE_RATE: u32 = TETRA_SPEECH_SAMPLE_RATE;

/// Channel count of recorded voice files (`setnchannels(1)`).
pub const WAV_CHANNELS: u16 = 1;

/// Bit depth of recorded voice files (`setsampwidth(2)`).
pub const WAV_BITS_PER_SAMPLE: u16 = 16;

/// What to do with a recording that turned out to contain no audio.
///
/// The rule comes from the program that the existing decoder was ported from:
///
/// ```python
/// save_silence = self.settings_manager.get("save_silence", False)
/// if not save_silence and not self.recording_has_audio:
///     os.remove(self.current_wav_file)     # "Deleted silent recording: ..."
/// else:
///     ...                                  # keep, log duration, maybe export MP3
/// ```
///
/// Two things define the rule:
///
/// 1. **How "silent" is measured.** Not by inspecting the finished file: the
///    original tracks a `recording_has_audio` flag that is set the first time a
///    block is written, and blocks only ever reach the writer after passing the
///    amplitude gate in `on_voice_audio` (`max_amp <= 0` ⇒ skip). The
///    equivalent here is the recorder's own peak: a recording "has audio" iff
///    at least one written sample was non-zero, which is exactly the same
///    condition (see [`crate::audio::level::SILENCE_THRESHOLD`]).
/// 2. **Whether the file is deleted.** Yes — the file is removed from disk, not
///    merely reported. The config flag driving it is `save_silence`, which
///    defaults to `false`, so *deleting* silent clips is the default behaviour.
///
/// Use [`SilentClipPolicy::from_save_silence`] to map the original setting
/// directly.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SilentClipPolicy {
    /// Delete the file when nothing audible was ever written.
    ///
    /// Matches `save_silence = False`, the original's default.
    #[default]
    DeleteSilent,
    /// Always keep the file, even if it is pure silence (`save_silence = True`).
    KeepAll,
}

impl SilentClipPolicy {
    /// Map the original's `save_silence` setting onto a policy.
    #[must_use]
    pub fn from_save_silence(save_silence: bool) -> Self {
        if save_silence {
            Self::KeepAll
        } else {
            Self::DeleteSilent
        }
    }

    /// `true` when a silent recording should be removed from disk.
    #[must_use]
    pub fn deletes_silence(self) -> bool {
        matches!(self, Self::DeleteSilent)
    }
}

/// Fate of a finished recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClipOutcome {
    /// The file was kept on disk.
    Saved,
    /// The file contained no audio and was deleted per
    /// [`SilentClipPolicy::DeleteSilent`].
    DeletedSilent,
    /// The file should have been deleted but the removal failed, so it is still
    /// on disk.
    ///
    /// The original swallows this case (`except Exception: audio_logger.debug`);
    /// this port logs a warning and reports it instead of hiding it, because a
    /// silent clip left behind is a visible surprise for the user.
    DeleteFailed,
}

/// Statistics about a finished recording.
#[derive(Debug, Clone, PartialEq)]
pub struct WavSummary {
    /// Where the recording was written. Still valid even when the file was
    /// deleted, so the caller can log it.
    pub path: PathBuf,
    /// Total number of mono samples written.
    pub samples: u64,
    /// Playing time, derived from the sample count and rate.
    ///
    /// The original logged wall-clock elapsed time instead; sample-derived
    /// duration is used here because it is exact, reproducible in tests, and
    /// unaffected by gaps in the decode pipeline.
    pub duration: Duration,
    /// Peak magnitude over the whole recording, normalised to `[0.0, 1.0]`.
    pub peak: f32,
    /// Root-mean-square level over the whole recording, normalised to
    /// `[0.0, 1.0]`.
    pub rms: f32,
    /// Whether the file was kept or deleted.
    pub outcome: ClipOutcome,
}

impl WavSummary {
    /// `true` when at least one non-zero sample was recorded.
    ///
    /// This is the port of the original's `recording_has_audio` flag.
    #[must_use]
    pub fn has_audio(&self) -> bool {
        self.peak > 0.0
    }
}

/// Records decoded TETRA speech to a mono 16-bit WAV file, at 8 kHz unless told otherwise.
///
/// The recorder is created when a call starts and [`finish`](Self::finish)ed
/// when it ends; [`finish`](Self::finish) is what applies the
/// [`SilentClipPolicy`].
///
/// Dropping a recorder without calling [`finish`](Self::finish) still
/// finalises the WAV header so the file is playable, but it does **not** apply
/// the silent-clip policy — deletion is an explicit end-of-call action in the
/// original too.
pub struct WavRecorder {
    writer: Option<hound::WavWriter<BufWriter<fs::File>>>,
    path: PathBuf,
    policy: SilentClipPolicy,
    rate_hz: u32,
    samples: u64,
    /// Peak absolute sample value seen so far, in raw `i16` magnitude
    /// (`0..=32768`).
    peak_abs: u32,
    /// Running sum of squares for the RMS figure. `f64` keeps a long recording
    /// from losing precision (`i16::MIN²` is ~1.07e9 per sample).
    sum_squares: f64,
}

impl std::fmt::Debug for WavRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `hound::WavWriter` is not `Debug`; report the recording's state,
        // which is what a caller logging this actually wants.
        f.debug_struct("WavRecorder")
            .field("path", &self.path)
            .field("policy", &self.policy)
            .field("samples", &self.samples)
            .field("open", &self.writer.is_some())
            .field("has_audio", &self.has_audio())
            .finish()
    }
}

impl WavRecorder {
    /// Create a recording at `path`, creating parent directories as needed.
    ///
    /// Mirrors the original's `os.makedirs(records_dir, exist_ok=True)`
    /// followed by `wave.open(..., 'wb')`.
    ///
    /// # Errors
    ///
    /// Returns [`TetraEarError::Io`] if the directory or file cannot be
    /// created, and [`TetraEarError::Audio`] if `hound` rejects the WAV
    /// specification.
    pub fn create<P: AsRef<Path>>(path: P, policy: SilentClipPolicy) -> Result<Self> {
        Self::create_at(path, policy, WAV_SAMPLE_RATE)
    }

    /// The same for samples at another rate, in hertz.
    ///
    /// # Errors
    ///
    /// As [`create`](Self::create).
    pub fn create_at<P: AsRef<Path>>(
        path: P,
        policy: SilentClipPolicy,
        rate_hz: u32,
    ) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let spec = hound::WavSpec {
            channels: WAV_CHANNELS,
            sample_rate: rate_hz,
            bits_per_sample: WAV_BITS_PER_SAMPLE,
            sample_format: hound::SampleFormat::Int,
        };
        let writer = hound::WavWriter::create(&path, spec).map_err(map_hound)?;
        tracing::debug!(path = %path.display(), ?policy, "voice recording started");
        Ok(Self {
            writer: Some(writer),
            path,
            policy,
            rate_hz,
            samples: 0,
            peak_abs: 0,
            sum_squares: 0.0,
        })
    }

    /// Append a block of mono PCM.
    ///
    /// Everything given is written verbatim; use
    /// [`write_checked`](Self::write_checked) to reproduce the original's
    /// upstream amplitude gate.
    ///
    /// # Errors
    ///
    /// Returns [`TetraEarError::Audio`] if the recorder has already been
    /// finished, or if the underlying writer fails.
    pub fn write(&mut self, samples: &[i16]) -> Result<()> {
        let writer = self.writer.as_mut().ok_or_else(|| {
            TetraEarError::Audio(format!(
                "recording {} is already finished",
                self.path.display()
            ))
        })?;
        for &sample in samples {
            writer.write_sample(sample).map_err(map_hound)?;
            let magnitude = i32::from(sample).unsigned_abs();
            self.peak_abs = self.peak_abs.max(magnitude);
            self.sum_squares += f64::from(magnitude) * f64::from(magnitude);
        }
        self.samples += samples.len() as u64;
        Ok(())
    }

    /// Append a block only if it passes the original's amplitude validation.
    ///
    /// This is the faithful port of `on_voice_audio`, which skips empty and
    /// silent blocks before they ever reach the WAV writer. Returns `true` when
    /// the block was written.
    ///
    /// # Errors
    ///
    /// Same as [`write`](Self::write).
    pub fn write_checked(&mut self, samples: &[i16]) -> Result<bool> {
        if !amplitude_check(samples).is_audible() {
            return Ok(false);
        }
        self.write(samples)?;
        Ok(true)
    }

    /// Path the recording is being written to.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Silent-clip policy that [`finish`](Self::finish) will apply.
    #[must_use]
    pub fn policy(&self) -> SilentClipPolicy {
        self.policy
    }

    /// Number of mono samples written so far.
    #[must_use]
    pub fn samples(&self) -> u64 {
        self.samples
    }

    /// Playing time written so far.
    #[must_use]
    pub fn duration(&self) -> Duration {
        duration_for(self.samples, self.rate_hz)
    }

    /// `true` once a non-zero sample has been written.
    ///
    /// Port of the original's `recording_has_audio` flag.
    #[must_use]
    pub fn has_audio(&self) -> bool {
        self.peak_abs > 0
    }

    /// Close the file and apply the [`SilentClipPolicy`].
    ///
    /// Port of `save_recording`: the WAV is finalised first (so its header
    /// carries the real length), then a recording that never received audio is
    /// deleted unless the policy says otherwise.
    ///
    /// # Errors
    ///
    /// Returns [`TetraEarError::Audio`] if the WAV cannot be finalised. A
    /// failed *deletion* is not an error — it is reported as
    /// [`ClipOutcome::DeleteFailed`], matching the original's decision to keep
    /// going.
    pub fn finish(mut self) -> Result<WavSummary> {
        if let Some(writer) = self.writer.take() {
            writer.finalize().map_err(map_hound)?;
        }

        let peak = f64::from(self.peak_abs) as f32 / I16_FULL_SCALE;
        let rms = if self.samples == 0 {
            0.0
        } else {
            ((self.sum_squares / self.samples as f64).sqrt() as f32) / I16_FULL_SCALE
        };

        let silent = self.peak_abs == 0;
        let outcome = if silent && self.policy.deletes_silence() {
            match fs::remove_file(&self.path) {
                Ok(()) => {
                    tracing::info!(
                        path = %self.path.display(),
                        "deleted silent voice recording"
                    );
                    ClipOutcome::DeletedSilent
                }
                Err(error) => {
                    tracing::warn!(
                        path = %self.path.display(),
                        %error,
                        "failed to delete silent voice recording"
                    );
                    ClipOutcome::DeleteFailed
                }
            }
        } else {
            tracing::info!(
                path = %self.path.display(),
                samples = self.samples,
                "saved voice recording"
            );
            ClipOutcome::Saved
        };

        Ok(WavSummary {
            path: std::mem::take(&mut self.path),
            samples: self.samples,
            duration: duration_for(self.samples, self.rate_hz),
            peak,
            rms,
            outcome,
        })
    }
}

impl Drop for WavRecorder {
    fn drop(&mut self) {
        // Finalise so a recorder dropped on an error path still leaves a
        // playable file with a correct RIFF header. The silent-clip policy is
        // deliberately *not* applied here: deletion is an explicit end-of-call
        // action (`save_recording`), never a side effect of unwinding.
        if let Some(writer) = self.writer.take()
            && let Err(error) = writer.finalize()
        {
            tracing::warn!(
                path = %self.path.display(),
                %error,
                "voice recording was dropped without finish() and could not be finalised"
            );
        }
    }
}

/// Playing time of `samples` mono samples.
fn duration_for(samples: u64, rate_hz: u32) -> Duration {
    Duration::from_secs_f64(samples as f64 / f64::from(rate_hz))
}

/// Map a `hound` failure into the crate error type.
///
/// Genuine filesystem failures stay [`TetraEarError::Io`] so callers can match
/// on `ErrorKind`; malformed-WAV and unsupported-format failures become
/// [`TetraEarError::Audio`].
fn map_hound(error: hound::Error) -> TetraEarError {
    match error {
        hound::Error::IoError(io) => TetraEarError::Io(io),
        other => TetraEarError::Audio(format!("wav: {other}")),
    }
}
