//! What may be heard.
//!
//! Encrypted speech passes its error check and decodes to loud noise, so only signalling can say whether there
//! is anything to hear: EN 300 392-7 clause 6.7.1.3. What it said is gathered in the
//! [`Call`]. This decides. Only [`Verdict::Clear`] is recorded, and no setting changes that. If the user wants
//! it, encrypted calls are played as they come: noise. Nothing is ever decrypted.

use std::fmt;

use crate::decode::call::{Call, Protection};
use crate::decode::session::Cell;
use crate::mac::cmce::Traffic;

/// Whether the traffic of a call can be turned into sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// It is clear speech, as far as anybody said.
    Clear,
    /// It is encrypted, in one way or both.
    Encrypted(Protection),
    /// It is speech for a codec that is not public: EN 300 392-2 table 14.79.
    OtherCodec,
    /// It is data.
    Data,
    /// Nothing was said about it yet.
    Unknown,
}

impl Verdict {
    /// Whether it may be played. `clear_only` is the user's wish not to hear the noise that encrypted speech
    /// decodes to. A codec that is not ours and data stay silent in any case.
    #[must_use]
    pub const fn may_be_heard(self, clear_only: bool) -> bool {
        match self {
            Self::Clear => true,
            Self::Encrypted(_) | Self::Unknown => !clear_only,
            Self::OtherCodec | Self::Data => false,
        }
    }

    /// Whether it is speech that anybody can understand. Nothing else is ever recorded.
    #[must_use]
    pub const fn is_clear(self) -> bool {
        matches!(self, Self::Clear)
    }
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Clear => f.write_str("clear"),
            Self::Encrypted(how) => how.fmt(f),
            Self::OtherCodec => f.write_str("unknown speech codec"),
            Self::Data => f.write_str("data"),
            Self::Unknown => f.write_str("not known to be clear"),
        }
    }
}

/// Decides about a call in `cell`.
#[must_use]
pub fn verdict(call: &Call, cell: Option<&Cell>) -> Verdict {
    let protection = call.protection();
    if matches!(
        protection,
        Protection::Air | Protection::EndToEnd | Protection::Both
    ) {
        return Verdict::Encrypted(protection);
    }
    match call.traffic {
        Some(Traffic::OtherSpeech) => return Verdict::OtherCodec,
        Some(Traffic::Data) => return Verdict::Data,
        Some(Traffic::Speech) | None => {}
    }
    if protection == Protection::Clear || cell.is_some_and(has_no_encryption) {
        return Verdict::Clear;
    }
    Verdict::Unknown
}

/// Whether the cell says that it does not encrypt, and nothing speaks against it.
fn has_no_encryption(cell: &Cell) -> bool {
    !cell.encrypts
        && cell.encryption.is_none()
        && cell
            .sysinfo
            .is_some_and(|sysinfo| !sysinfo.services.encryption())
}
