//! Who a message is for or from.

use std::fmt;

use super::bits::{BitReader, Short};

/// The short identity of a radio or a group, as it was received.
///
/// When signalling is encrypted, the network sends another number in place of the identity
/// (EN 300 392-7 clause 4.2.6). It looks the same and means nothing outside the location area. The
/// two cannot be mixed up here: only [`Subscriber::ssi`] gives a number that is a real identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Subscriber {
    /// A short subscriber identity.
    Clear(u32),
    /// What the network sent in place of one. The same radio or group has the same label until the
    /// key changes.
    Encrypted(Label),
}

/// The number that stands for an identity. Not printed as a plain number anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Label(u32);

impl Label {
    /// The six digits it is shown with.
    #[must_use]
    pub fn digits(self) -> String {
        format!("{:06X}", self.0)
    }
}

impl Subscriber {
    /// From an address field of a message that was or was not encrypted.
    #[must_use]
    pub const fn received(value: u32, encrypted: bool) -> Self {
        if encrypted {
            Self::Encrypted(Label(value))
        } else {
            Self::Clear(value)
        }
    }

    /// The identity, unless it is hidden.
    #[must_use]
    pub const fn ssi(self) -> Option<u32> {
        match self {
            Self::Clear(ssi) => Some(ssi),
            Self::Encrypted(_) => None,
        }
    }

    /// Whether this is the address of everybody: EN 300 392-1 clause 7.
    #[must_use]
    pub const fn is_everybody(self) -> bool {
        matches!(self, Self::Clear(0xFF_FFFF))
    }
}

impl fmt::Display for Subscriber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Clear(ssi) => write!(f, "{ssi}"),
            Self::Encrypted(label) => write!(f, "hidden:{}", label.digits()),
        }
    }
}

/// A radio or group of a certain network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Party {
    /// Its short identity.
    pub ssi: u32,
    /// Its network, if that was told: MCC and MNC.
    pub network: Option<(u16, u16)>,
}

impl Party {
    /// From the 24 bits of an address extension: EN 300 392-1 clause 7, MCC first.
    #[must_use]
    pub const fn network(extension: u32) -> (u16, u16) {
        (
            ((extension >> 14) & 0x3FF) as u16,
            (extension & 0x3FFF) as u16,
        )
    }
}

impl Party {
    /// Reads the type of an address and then the address: EN 300 392-2 table 14.39. `Ok(None)` for
    /// types that have no meaning from the network, after which no address follows.
    pub(super) fn read(r: &mut BitReader<'_>) -> Result<Option<Self>, Short> {
        let kind = r.take(2)?;
        if !matches!(kind, 1 | 2) {
            return Ok(None);
        }
        let ssi = r.take(24)?;
        let network = if kind == 2 {
            Some(Self::network(r.take(24)?))
        } else {
            None
        };
        Ok(Some(Self { ssi, network }))
    }
}

impl fmt::Display for Party {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.network {
            Some((mcc, mnc)) => write!(f, "{mcc}/{mnc}/{}", self.ssi),
            None => write!(f, "{}", self.ssi),
        }
    }
}
