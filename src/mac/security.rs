//! The names of encryption: which algorithm a network says it uses, and what a cell offers.
//!
//! Labels only. Nothing here reads a key, derives one or looks for one.
//!
//! Ported from the existing decoder. What a listener can learn, and where:
//!
//! * **In every message**, whether it is encrypted, see
//!   [`EncryptionMode`](super::pdu::EncryptionMode). Never with what.
//! * **From the cell's broadcast**, whether radios without encryption are allowed and whether the
//!   key is a fixed one or changes: [`SecurityInformation`].
//! * **From the registration of a radio**, the algorithm, as a number: [`Algorithm`]. Only when that
//!   message itself is clear, so most networks never tell.
//!
//! Tables are those of TS 100 392-7 V4.2.1 and EN 300 392-2 V3.8.1.

use std::fmt;

use super::bits::{BitReader, Short};

/// The algorithm that encrypts what is sent over the air: table 6.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Algorithm {
    /// TEA1 to TEA7, by number.
    Tea(u8),
    /// The network's own. The number is 8 to 11, and says nothing more.
    Proprietary(u8),
    /// Reserved. Editions before V4.1.1 allowed 12 to 15 for proprietary ones, so old equipment may
    /// send them.
    Reserved(u8),
}

impl Algorithm {
    /// From the four bits of a KSG number. Higher bits are ignored.
    #[must_use]
    pub const fn from_ksg_number(ksg: u8) -> Self {
        match ksg & 0x0F {
            tea @ 0..=6 => Self::Tea(tea + 1),
            own @ 8..=11 => Self::Proprietary(own),
            other => Self::Reserved(other),
        }
    }
}

impl fmt::Display for Algorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tea(number) => write!(f, "TEA{number}"),
            Self::Proprietary(raw) => write!(f, "proprietary ({raw})"),
            Self::Reserved(raw) => write!(f, "reserved ({raw})"),
        }
    }
}

/// How a network protects itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityClass {
    /// Encrypted with keys that stay the same for a long time.
    Two,
    /// Encrypted with keys that change by themselves.
    Three,
}

impl fmt::Display for SecurityClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Two => "class 2",
            Self::Three => "class 3",
        })
    }
}

/// What a message to a radio said about encryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EncryptionInfo {
    /// With what.
    pub algorithm: Algorithm,
    /// Under which regime, if the message says.
    pub class: Option<SecurityClass>,
}

/// The ciphering parameters in the answers to a registration: table A.46.
pub(super) fn ciphering_parameters(r: &mut BitReader<'_>) -> Result<EncryptionInfo, Short> {
    let algorithm = Algorithm::from_ksg_number(r.small(4)?);
    let class = if r.flag()? {
        SecurityClass::Three
    } else {
        SecurityClass::Two
    };
    r.slice(5)?;
    Ok(EncryptionInfo {
        algorithm,
        class: Some(class),
    })
}

/// The algorithm in a "security downlink" element: table A.35a. It is there only if two flags are
/// set. The first was reserved and 0 before V4.1.1, so older networks tell nothing here.
pub(super) fn security_downlink(mut r: BitReader<'_>) -> Option<EncryptionInfo> {
    // Authentication, and questions to the radio.
    r.slice(5).ok()?;
    if !r.flag().ok()? || !r.flag().ok()? {
        return None;
    }
    Some(EncryptionInfo {
        algorithm: Algorithm::from_ksg_number(r.small(4).ok()?),
        class: None,
    })
}

/// What a cell broadcasts about its security: table A.104.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SecurityInformation {
    /// Radios have to prove who they are.
    pub authentication_required: bool,
    /// Radios without encryption are allowed.
    pub clear_allowed: bool,
    /// What the others use.
    pub class: SecurityClass,
}

impl SecurityInformation {
    /// From the eight bits of the element.
    #[must_use]
    pub const fn from_bits(value: u8) -> Self {
        Self {
            authentication_required: value & 0x80 != 0,
            clear_allowed: value & 0x40 != 0,
            class: if value & 0x20 != 0 {
                SecurityClass::Three
            } else {
                SecurityClass::Two
            },
        }
    }
}
