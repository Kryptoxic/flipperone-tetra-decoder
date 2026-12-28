//! What is known about a call.

use std::fmt;
use std::time::Duration;

use crate::lower_mac::downlink::Identity;
use crate::mac::cmce::{Reach, Traffic};
use crate::mac::subscriber::{Party, Subscriber};

/// Frequencies closer than this are the same carrier, in Hz. The nearest real ones are 25 kHz
/// apart, and a receiver can be off by a few kHz.
const SAME_CARRIER_HZ: f64 = 10_000.0;

/// Whether two frequencies are those of the same carrier. Nothing is the same as an unknown one.
#[must_use]
pub fn is_same_carrier(a: f64, b: f64) -> bool {
    (a - b).abs() < SAME_CARRIER_HZ
}

/// A number for a call that is never used again while the program runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CallId(pub u64);

/// Whether the traffic of an allocated channel can be heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reception {
    /// The channel is within what is being received.
    Within,
    /// It is elsewhere in the band.
    Outside,
    /// Its frequency cannot be told, because the cell has not said which band it is in.
    Unknown,
}

/// The channel of a call.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// The carrier's frequency in Hz, if it can be told.
    pub hz: Option<f64>,
    /// Its timeslots. Bit 0 is timeslot 1.
    pub slots: u8,
    /// The mark of the call's traffic, 4 to 63.
    pub marker: Option<u8>,
    /// Whether it can be heard.
    pub reception: Reception,
}

impl Place {
    /// The first timeslot, 1 to 4.
    #[must_use]
    pub const fn first_slot(&self) -> u8 {
        self.slots.trailing_zeros() as u8 % 8 + 1
    }

    /// Whether it includes this timeslot, 1 to 4.
    #[must_use]
    pub const fn has_slot(&self, timeslot: u8) -> bool {
        timeslot >= 1 && timeslot <= 4 && self.slots >> (timeslot - 1) & 1 == 1
    }
}

/// Why a call is taken to be over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndReason {
    /// D-RELEASE, with its cause: table 14.55.
    Released(u8),
    /// D-DISCONNECT, with its cause.
    Disconnected(u8),
    /// The network gave its channel to another call.
    Reallocated,
    /// Other traffic was heard in its timeslot.
    OtherTraffic,
    /// Its timeslot was used for signalling or not at all, for a second.
    SlotFreed,
    /// Its carrier was not heard for five seconds.
    CarrierLost,
    /// Nothing was heard of it for a minute.
    NoNews,
    /// We stopped listening to its cell.
    NotListening,
}

impl EndReason {
    /// Whether the network said so. Otherwise it was concluded, and the call may still be going on.
    #[must_use]
    pub const fn is_certain(self) -> bool {
        matches!(
            self,
            Self::Released(_) | Self::Disconnected(_) | Self::Reallocated
        )
    }
}

impl fmt::Display for EndReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Released(_) => "released",
            Self::Disconnected(_) => "disconnected",
            Self::Reallocated => "channel given to another call",
            Self::OtherTraffic => "other traffic in its slot",
            Self::SlotFreed => "slot freed",
            Self::CarrierLost => "carrier lost",
            Self::NoNews => "no more news",
            Self::NotListening => "no longer listening",
        })
    }
}

/// A call, as far as it is known. Everything can be missing when the start was not heard.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// Ours.
    pub id: CallId,
    /// Where it was heard.
    pub cell: Identity,
    /// The network's number for it. Used again for other calls.
    pub number: Option<u16>,
    /// Between whom, once that was told.
    pub reach: Option<Reach>,
    /// The group, or the radio that was called. Which of them, [`Call::reach`] says.
    pub to: Option<Subscriber>,
    /// Who called.
    pub caller: Option<Party>,
    /// Who is talking.
    pub talker: Option<Party>,
    /// Speech or data.
    pub traffic: Option<Traffic>,
    /// 0 to 15. 12 and more can take channels away from others, 15 is an emergency: table 14.46.
    pub priority: Option<u8>,
    /// Whether the air interface encrypts it.
    pub air_encrypted: Option<bool>,
    /// Whether the radios encrypt it themselves.
    pub end_to_end_encrypted: Option<bool>,
    /// Its channel, once it has one.
    pub place: Option<Place>,
    /// When it was first heard of, since the start of the capture.
    pub since: Duration,
    /// The call that this one seems to go on from. Its end was concluded wrongly.
    pub resumes: Option<CallId>,
}

/// What stands between a listener and the words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Protection {
    /// Nothing: both kinds of encryption are known to be off.
    Clear,
    /// The air interface encrypts.
    Air,
    /// The radios encrypt.
    EndToEnd,
    /// Both.
    Both,
    /// It was not told.
    Unknown,
}

impl fmt::Display for Protection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Clear => "clear",
            Self::Air => "encrypted",
            Self::EndToEnd => "end-to-end encrypted",
            Self::Both => "encrypted twice",
            Self::Unknown => "protection unknown",
        })
    }
}

impl Call {
    /// How it is protected. Never [`Protection::Clear`] unless both kinds are known to be off.
    #[must_use]
    pub const fn protection(&self) -> Protection {
        match (self.air_encrypted, self.end_to_end_encrypted) {
            (Some(true), Some(true)) => Protection::Both,
            (Some(true), _) => Protection::Air,
            (_, Some(true)) => Protection::EndToEnd,
            (Some(false), Some(false)) => Protection::Clear,
            _ => Protection::Unknown,
        }
    }

    /// Whether it is a call to a group. `None` if that was not told.
    #[must_use]
    pub fn is_group(&self) -> Option<bool> {
        self.reach.map(|reach| reach != Reach::Individual)
    }
}
