//! The link layer: EN 300 392-2 clause 21.2.

use super::bits::{BitReader, Short, number};

/// One PDU of the link layer: table 21.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Llc<'a> {
    /// The basic link, which carries all signalling: tables 21.4 to 21.11.
    Basic {
        /// N(R): which message of the terminal is acknowledged.
        acknowledges: Option<bool>,
        /// N(S): alternates between messages that have to be acknowledged.
        number: Option<bool>,
        /// The message for the layer above, without its check sequence.
        sdu: &'a [u8],
    },
    /// The advanced link, which carries packet data. Not followed.
    Advanced,
    /// Link control that is of no use to a listener.
    Control,
    /// The check sequence does not fit.
    Damaged,
}

impl<'a> Llc<'a> {
    /// Reads one PDU.
    ///
    /// # Errors
    ///
    /// If it ends too early.
    pub fn parse(bits: &'a [u8]) -> Result<Self, Short> {
        let mut r = BitReader::new(bits);
        let kind = r.take(4)?;
        let (acknowledges, number) = match kind & 3 {
            _ if kind >= 8 => {
                return Ok(if kind <= 12 {
                    Self::Advanced
                } else {
                    Self::Control
                });
            }
            0 => (Some(r.flag()?), Some(r.flag()?)),
            1 => (None, Some(r.flag()?)),
            2 => (None, None),
            _ => (Some(r.flag()?), None),
        };
        let mut sdu = r.rest();
        if kind >= 4 {
            let (message, check) = sdu
                .split_at_checked(sdu.len().wrapping_sub(CHECK_BITS))
                .ok_or(Short)?;
            if self::check_sequence(message) != self::number(check) {
                return Ok(Self::Damaged);
            }
            sdu = message;
        }
        Ok(Self::Basic {
            acknowledges,
            number,
            sdu,
        })
    }
}

/// Length of the check sequence.
const CHECK_BITS: usize = 32;

/// G(x) of annex C without its highest term.
const GENERATOR: u32 = 0x04C1_1DB7;

/// The check sequence of a message: annex C.
#[must_use]
pub fn check_sequence(message: &[u8]) -> u32 {
    // Complementing the first 32 bits is the same as starting with ones. A shorter message has
    // fewer bits to complement.
    let ones = u32::MAX
        .checked_shl(32_u32.saturating_sub(message.len() as u32))
        .unwrap_or(0);
    let remainder = message.iter().fold(ones, |register, &bit| {
        let out = (register >> 31) ^ u32::from(bit & 1);
        (register << 1) ^ (out * GENERATOR)
    });
    !remainder
}
