// Ported from Rust-TETRA-Decoder 12780f6, src/audio/output.rs.
//! How loud a block of samples is, and whether it is silence.

/// Sample rate of decoded TETRA speech, in hertz.
///
/// ETSI TS 300 395-2 specifies an 8 kHz ACELP vocoder; the Python original
/// hard-codes the same value in `init_audio` (`samplerate=8000`) and when
/// writing WAV files.
pub const TETRA_SPEECH_SAMPLE_RATE: u32 = 8_000;

/// Full-scale magnitude used to normalise `i16` PCM into `[-1.0, 1.0]`.
///
/// The original divides by `32768.0` (`voice.py`: `audio_i16.astype(np.float32)
/// / 32768.0`), so the same divisor is used here to keep the amplitude
/// thresholds bit-comparable.
pub const I16_FULL_SCALE: f32 = 32_768.0;

/// Peak amplitude (normalised to `[0.0, 1.0]`) at or below which a block of
/// samples counts as silence.
///
/// Ported from `tetraear/audio/voice.py`, which rejects a decoded frame when
/// `max_amp < 1e-5` ("many bad/incorrect inputs produce 'valid' output files
/// that are all zeros"). The playback path in `modern.py::on_voice_audio` uses
/// the stricter-looking `max_amp <= 0`, but for `i16`-sourced audio the two
/// rules are *identical*: the smallest non-zero normalised magnitude is
/// `1 / 32768 ≈ 3.05e-5`, which is already above `1e-5`. So a single threshold
/// reproduces both gates exactly.
pub const SILENCE_THRESHOLD: f32 = 1e-5;

/// Verdict of the amplitude validation the original performs before playing or
/// recording a decoded voice frame.
///
/// See [`amplitude_check`] for the ported rule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AmplitudeCheck {
    /// The block contained no samples (`if len(data) == 0: return`).
    Empty,
    /// Every sample was at or below [`SILENCE_THRESHOLD`]; the original drops
    /// such blocks rather than playing or recording silence.
    Silent {
        /// Peak magnitude of the block, normalised to `[0.0, 1.0]`.
        peak: f32,
    },
    /// The block carries audio and should be played and recorded.
    Audible {
        /// Peak magnitude of the block, normalised to `[0.0, 1.0]`.
        peak: f32,
    },
}

impl AmplitudeCheck {
    /// `true` only for [`AmplitudeCheck::Audible`].
    #[must_use]
    pub fn is_audible(self) -> bool {
        matches!(self, Self::Audible { .. })
    }

    /// Peak magnitude of the checked block, normalised to `[0.0, 1.0]`.
    ///
    /// An empty block reports `0.0`.
    #[must_use]
    pub fn peak(self) -> f32 {
        match self {
            Self::Empty => 0.0,
            Self::Silent { peak } | Self::Audible { peak } => peak,
        }
    }
}

/// Peak magnitude of a block of 16-bit PCM, normalised to `[0.0, 1.0]`.
///
/// Equivalent to the original's `np.max(np.abs(audio))` after the
/// `/ 32768.0` normalisation. `i16::MIN` has magnitude `32768` and therefore
/// reports exactly `1.0`.
#[must_use]
pub fn peak_amplitude(samples: &[i16]) -> f32 {
    let peak = samples
        .iter()
        .map(|&s| i32::from(s).unsigned_abs())
        .max()
        .unwrap_or(0);
    peak as f32 / I16_FULL_SCALE
}

/// Validate a decoded voice block the way the Python original does.
///
/// Port of the program that the existing decoder came from:
///
/// ```python
/// if len(data) == 0:
///     return
/// max_amp = np.max(np.abs(data))
/// if max_amp <= 0:
///     return  # Skip silent/invalid frames
/// ```
///
/// combined with `voice.py`'s `max_amp < 1e-5` decode-failure gate — see
/// [`SILENCE_THRESHOLD`] for why one threshold reproduces both.
#[must_use]
pub fn amplitude_check(samples: &[i16]) -> AmplitudeCheck {
    if samples.is_empty() {
        return AmplitudeCheck::Empty;
    }
    let peak = peak_amplitude(samples);
    if peak < SILENCE_THRESHOLD {
        AmplitudeCheck::Silent { peak }
    } else {
        AmplitudeCheck::Audible { peak }
    }
}
