//! One carrier: from checked blocks to whole messages, with who they are for.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use crate::decode::carrier::Heard;
use crate::lower_mac::downlink::Channel;
use crate::mac::cmce::Cmce;
use crate::mac::llc::Llc;
use crate::mac::mle::{Mle, NetworkBroadcast};
use crate::mac::mm::Mm;
use crate::mac::pdu::{Address, Allocation, Carriage, EncryptionMode, Pdu, Target, dissociate};
use crate::mac::reassembly::{Pending, Reassembly, Tally};
use crate::phy::burst::TdmaTime;

/// Within this time an identical message is a repetition: one multiframe.
const REPEATS_FOR: Duration = Duration::from_millis(1_020);
/// Says that labels stay valid on the next channel. It stands for nobody: EN 300 392-2 clause
/// 23.4.1.2.3.
const NO_LABEL: u16 = 0x3FF;
/// So many messages are remembered to recognise repetitions. A carrier has 70 signalling slots in a
/// multiframe, and few of them hold more than two messages.
const REMEMBERED: usize = 128;

/// What a message was.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// Call control and short data.
    CallControl(Cmce),
    /// Registration and groups.
    Mobility(Mm),
    /// What the network says about itself and its neighbours.
    Broadcast(NetworkBroadcast),
    /// Packet data goes by.
    PacketData,
    /// Encrypted: nothing more is known.
    Encrypted,
    /// Signalling between users on a stolen channel: MAC-U-SIGNAL. What it says is theirs. Radios that encrypt
    /// speech themselves keep in step with it.
    UserSignal,
    /// Anything else, or cut off.
    Other,
}

/// A message, with what its header said.
#[derive(Debug, Clone, PartialEq)]
pub struct Received {
    /// The timeslot it came in, 1 to 4.
    pub timeslot: u8,
    /// Who it is for. A label that stood in place of the address is resolved if it is known.
    pub target: Option<Target>,
    /// The mark of the target's traffic.
    pub usage_marker: Option<u8>,
    /// Whether this message is encrypted. Traffic on an allocated channel is what the message with
    /// the allocation is: EN 300 392-7 clause 6.7.1.3.
    pub encrypted: bool,
    /// The channel to go to.
    pub allocation: Option<Allocation>,
    /// The content.
    pub body: Body,
    /// The same was sent to the same address a moment ago.
    pub repeated: bool,
}

/// What has to be kept of a header until the last piece is there.
#[derive(Debug, Clone, Copy)]
struct Head {
    target: Option<Target>,
    usage_marker: Option<u8>,
}

/// How many messages of the kinds that are not read further.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Unread {
    /// Of the advanced link, which carries packet data.
    pub advanced_link: u64,
    /// With a wrong check sequence.
    pub damaged: u64,
    /// Blocks or messages that did not follow the tables.
    pub malformed: u64,
}

/// Puts the messages of one carrier together.
#[derive(Debug, Default)]
pub struct Reader {
    pieces: Reassembly<Head>,
    /// For each timeslot, whom an event label stands for: EN 300 392-2 clause 23.4.1.2.3.
    labels: [HashMap<u16, Target>; 4],
    recent: VecDeque<(Duration, Option<Target>, Vec<u8>)>,
    slot: Option<TdmaTime>,
    unread: Unread,
}

impl Reader {
    /// Starts with nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes in the next block, heard at `at`. `out` gets the messages it completes.
    pub fn read(&mut self, at: Duration, heard: &Heard, out: &mut impl FnMut(Received)) {
        if let Some(before) = self.slot
            && before != heard.time
        {
            self.pieces.slot_over(before.slot_number);
            if heard.time.slots_since(before).is_none_or(|n| n > 72) {
                // The count of slots jumped, or a second is missing.
                self.pieces.forget();
            }
        }
        self.slot = Some(heard.time);
        let timeslot = heard.time.slot_number;
        let carriage = match heard.decoded.channel {
            Channel::SchHd => Carriage::HalfSlot,
            Channel::SchF => Carriage::FullSlot,
            Channel::Stch => Carriage::Stolen,
            _ => return,
        };
        let block = &heard.decoded.block;
        let Some(bits) = block.type1_bits.as_deref().filter(|_| block.crc_ok) else {
            self.pieces.damaged(timeslot, carriage);
            return;
        };
        for pdu in dissociate(bits, carriage) {
            self.take(at, timeslot, carriage, &pdu, out);
        }
    }

    fn take(
        &mut self,
        at: Duration,
        timeslot: u8,
        carriage: Carriage,
        pdu: &Pdu<'_>,
        out: &mut impl FnMut(Received),
    ) {
        let whole = match pdu {
            Pdu::Resource(resource) => {
                let head = self.head(timeslot, resource.address);
                if resource.length.is_fragmented() {
                    self.pieces.begin(timeslot, carriage, resource, head);
                    return;
                }
                if resource.overruns {
                    self.unread.malformed += 1;
                    return;
                }
                Pending::whole(head, resource)
            }
            Pdu::Fragment(bits) => {
                self.pieces.extend(timeslot, carriage, bits);
                return;
            }
            Pdu::End(end) => {
                let encryption = self
                    .pieces
                    .encryption(timeslot, carriage)
                    .unwrap_or(EncryptionMode(0));
                let Some((allocation, bits)) = end.open(encryption) else {
                    self.unread.malformed += 1;
                    self.pieces.damaged(timeslot, carriage);
                    return;
                };
                let Some(mut whole) = self.pieces.finish(timeslot, carriage, bits) else {
                    return;
                };
                whole.allocation = allocation.or(whole.allocation);
                whole
            }
            Pdu::ShortBlock {
                encryption,
                event_label,
                sdu,
            } => {
                let address = Address {
                    event_label: Some(*event_label),
                    ..Address::default()
                };
                Pending::plain(self.head(timeslot, address), *encryption, sdu.to_vec())
            }
            Pdu::UserSignal { .. } => {
                out(Received {
                    timeslot,
                    target: None,
                    usage_marker: None,
                    encrypted: false,
                    allocation: None,
                    body: Body::UserSignal,
                    repeated: false,
                });
                return;
            }
            Pdu::Unreadable => {
                self.unread.malformed += 1;
                return;
            }
            Pdu::Null { .. } | Pdu::Sysinfo | Pdu::AccessDefine(_) | Pdu::OtherBroadcast => return,
        };
        let encrypted = whole.encryption.is_encrypted();
        let body = if encrypted {
            Body::Encrypted
        } else {
            self.understand(&whole.bits)
        };
        let repeated = self.is_repeated(at, whole.head.target, whole.bits);
        out(Received {
            timeslot,
            target: whole.head.target,
            usage_marker: whole.head.usage_marker,
            encrypted,
            allocation: whole.allocation,
            body,
            repeated,
        });
    }

    /// Learns event labels and resolves them.
    fn head(&mut self, timeslot: u8, address: Address) -> Head {
        let labels = &mut self.labels[usize::from(timeslot.wrapping_sub(1) & 3)];
        let target = match (address.target, address.event_label) {
            (Some(target), Some(label)) => {
                if label != NO_LABEL {
                    labels.insert(label, target);
                }
                Some(target)
            }
            (None, Some(label)) => labels.get(&label).copied(),
            (target, None) => target,
        };
        Head {
            target,
            usage_marker: address.usage_marker,
        }
    }

    fn understand(&mut self, bits: &[u8]) -> Body {
        if bits.is_empty() {
            // A header alone, with an allocation or a grant.
            return Body::Other;
        }
        let sdu = match Llc::parse(bits) {
            Ok(Llc::Basic { sdu, .. }) => sdu,
            Ok(Llc::Advanced) => {
                self.unread.advanced_link += 1;
                return Body::PacketData;
            }
            Ok(Llc::Control) => return Body::Other,
            Ok(Llc::Damaged) => {
                self.unread.damaged += 1;
                return Body::Other;
            }
            Err(_) => {
                self.unread.malformed += 1;
                return Body::Other;
            }
        };
        if sdu.is_empty() {
            // An acknowledgement alone.
            return Body::Other;
        }
        let body = Mle::parse(sdu).and_then(|mle| {
            Ok(match mle {
                Mle::CallControl(bits) => Body::CallControl(Cmce::parse(bits)?),
                Mle::Mobility(bits) => Body::Mobility(Mm::parse(bits)?),
                Mle::Broadcast(broadcast) => Body::Broadcast(broadcast),
                Mle::PacketData => Body::PacketData,
                Mle::Other(_) | Mle::Management | Mle::Reserved(_) => Body::Other,
            })
        });
        body.unwrap_or_else(|_| {
            self.unread.malformed += 1;
            Body::Other
        })
    }

    /// An unacknowledged message is sent several times over, to make sure. N(S) is the same, so the
    /// whole of it is.
    fn is_repeated(&mut self, at: Duration, target: Option<Target>, bits: Vec<u8>) -> bool {
        while self
            .recent
            .front()
            .is_some_and(|(then, ..)| at.saturating_sub(*then) > REPEATS_FOR)
        {
            self.recent.pop_front();
        }
        let same = |(_, to, content): &(Duration, Option<Target>, Vec<u8>)| {
            *to == target && *content == bits
        };
        if self.recent.iter().any(same) {
            return true;
        }
        if self.recent.len() == REMEMBERED {
            self.recent.pop_front();
        }
        self.recent.push_back((at, target, bits));
        false
    }

    /// The carrier was lost: what was under way will not go on.
    pub fn forget(&mut self) {
        self.pieces.forget();
        self.labels = Default::default();
        self.recent.clear();
        self.slot = None;
    }

    /// How putting pieces together went.
    #[must_use]
    pub const fn tally(&self) -> Tally {
        self.pieces.tally()
    }

    /// What was not read further.
    #[must_use]
    pub const fn unread(&self) -> Unread {
        self.unread
    }
}
