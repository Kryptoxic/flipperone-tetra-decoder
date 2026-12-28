// Ported from Rust-TETRA-Decoder 12780f6, src/error.rs.
//! Crate-wide error type.
//!
//! Library code returns [`Result`]; it never panics on recoverable conditions
//! and never calls `unwrap`/`expect` outside tests.
//! Variants and their `Display` messages are the single source of
//! truth — `thiserror` only derives the boilerplate (`Display`, `std::error::Error`,
//! and `From<std::io::Error>`) so this file doesn't drift from a hand-rolled copy.

use thiserror::Error;

/// Errors produced anywhere in the library.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum TetraEarError {
    /// An SDR device or backend failed (enumeration, tuning, streaming).
    #[error("sdr error: {0}")]
    Sdr(SdrError),
    /// A DSP / demodulation stage failed or was fed malformed input.
    #[error("dsp error: {0}")]
    Dsp(String),
    /// A decode stage (PHY/MAC/upper-layer) rejected or could not parse a frame.
    #[error("decode error: {0}")]
    Decode(String),
    /// Configuration or data-directory resolution failed.
    #[error("config error: {0}")]
    Config(String),
    /// An audio device / playback / recording failure (`audio` module).
    #[error("audio error: {0}")]
    Audio(String),
    /// A voice-codec failure (TCH framing, channel/speech decoder, FFI guard).
    #[error("voice error: {0}")]
    Voice(String),
    /// An underlying I/O error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenience alias used throughout the crate.
pub type Result<T> = std::result::Result<T, TetraEarError>;

/// What went wrong with a receiver.
///
/// The kind is for the program: it decides what the interface offers and whether trying again makes
/// sense. The text is for people, and nothing may take decisions from it.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}", message = self.message())]
pub enum SdrError {
    /// There is no such device or server.
    NotFound(String),
    /// The library or service that drives the device is missing or cannot be used.
    DriverMissing(String),
    /// The device exists, but we may not use it: no permission, or another program has it.
    Refused(String),
    /// The device was there and is gone, or no longer delivers anything.
    Unplugged(String),
    /// The device cannot do this.
    Unsupported(String),
    /// The request makes no sense for any device: a malformed argument, or calls in the wrong order.
    Invalid(String),
    /// Anything else the device or its driver reports.
    Device(String),
}

impl SdrError {
    /// The text without the kind.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::NotFound(text)
            | Self::DriverMissing(text)
            | Self::Refused(text)
            | Self::Unplugged(text)
            | Self::Unsupported(text)
            | Self::Invalid(text)
            | Self::Device(text) => text,
        }
    }
}

impl From<SdrError> for TetraEarError {
    fn from(error: SdrError) -> Self {
        Self::Sdr(error)
    }
}

/// Short ways to make each kind of [`SdrError`].
#[allow(missing_docs, reason = "each is named after the kind it makes")]
impl TetraEarError {
    pub fn not_found(text: impl Into<String>) -> Self {
        Self::Sdr(SdrError::NotFound(text.into()))
    }
    pub fn driver_missing(text: impl Into<String>) -> Self {
        Self::Sdr(SdrError::DriverMissing(text.into()))
    }
    pub fn refused(text: impl Into<String>) -> Self {
        Self::Sdr(SdrError::Refused(text.into()))
    }
    pub fn unplugged(text: impl Into<String>) -> Self {
        Self::Sdr(SdrError::Unplugged(text.into()))
    }
    pub fn unsupported(text: impl Into<String>) -> Self {
        Self::Sdr(SdrError::Unsupported(text.into()))
    }
    pub fn invalid(text: impl Into<String>) -> Self {
        Self::Sdr(SdrError::Invalid(text.into()))
    }
    pub fn device(text: impl Into<String>) -> Self {
        Self::Sdr(SdrError::Device(text.into()))
    }

    /// The kind of receiver fault, if it is one.
    #[must_use]
    pub fn sdr(&self) -> Option<&SdrError> {
        match self {
            Self::Sdr(error) => Some(error),
            _ => None,
        }
    }
}
