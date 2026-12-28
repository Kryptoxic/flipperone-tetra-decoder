//! Short data: status numbers, texts, locations. EN 300 392-2 clauses 14.7.1.10, 14.7.1.11 and 29.

use super::bits::{BitReader, Short, octets};
use super::location::Location;
use super::text::{self, Text};

/// A status number: table 14.72.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Status(pub u16);

/// What the value of a status means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusMeaning {
    /// Somebody needs help.
    Emergency,
    /// It confirms a short message: table 29.13.
    Report {
        /// What became of it.
        outcome: ReportOutcome,
        /// The number of the message.
        reference: u8,
    },
    /// The users have agreed on a meaning.
    Agreed,
    /// Reserved.
    Reserved,
}

/// What became of a short message, in the short form: table 29.23.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReportOutcome {
    /// The radio does not know the protocol.
    NotSupported,
    /// The radio has no room for it.
    MemoryFull,
    /// It arrived.
    Received,
    /// It was read.
    Consumed,
}

impl Status {
    /// What it means.
    #[must_use]
    pub const fn meaning(self) -> StatusMeaning {
        match self.0 {
            0 => StatusMeaning::Emergency,
            31_744..=32_767 => StatusMeaning::Report {
                outcome: match (self.0 >> 8) & 3 {
                    0 => ReportOutcome::NotSupported,
                    1 => ReportOutcome::MemoryFull,
                    2 => ReportOutcome::Received,
                    _ => ReportOutcome::Consumed,
                },
                reference: (self.0 & 0xFF) as u8,
            },
            32_768.. => StatusMeaning::Agreed,
            _ => StatusMeaning::Reserved,
        }
    }
}

/// What a short message carries: table 14.76.
#[derive(Debug, Clone, PartialEq)]
pub enum ShortData {
    /// 16, 32 or 64 bits. The users have agreed on a meaning.
    Fixed(Vec<u8>),
    /// Any length, beginning with a protocol identifier.
    Message(Message),
}

/// A message with a protocol identifier: table 29.21.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// Which protocol.
    pub protocol: u8,
    /// What the transport service adds, for protocols that use it.
    pub transport: Option<Transport>,
    /// What it says.
    pub body: Body,
}

/// The transport service: tables 29.11 to 29.14.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    /// A message for a user.
    Transfer {
        /// Its number.
        reference: u8,
    },
    /// What became of a message.
    Report {
        /// The number of the message.
        reference: u8,
        /// Table 29.16.
        status: u8,
    },
    /// A report has arrived.
    Acknowledgement {
        /// The number of the message.
        reference: u8,
        /// Table 29.16.
        status: u8,
    },
    /// Reserved, or used by an application.
    Other(u8),
}

/// The contents of a message.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// Text.
    Text(Text),
    /// One part of a longer message.
    Part(Part),
    /// Where somebody or something is.
    Location(Location),
    /// The users encrypt it between themselves.
    EndToEndEncrypted,
    /// A protocol that is not read here, with what was sent.
    Raw(Vec<u8>),
    /// Nothing, as in a report.
    Empty,
    /// It does not follow its own rules.
    Malformed,
}

/// One part of a longer message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// The same in all parts.
    pub reference: u16,
    /// How many there are.
    pub total: u8,
    /// Which one this is, from 1.
    pub number: u8,
    /// What it holds.
    pub piece: Piece,
}

/// What a part holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// Text that can be read by itself: clause 29.5.10.
    Text(Text),
    /// Bits of a message that is read once it is whole: clause 29.5.14.
    Bits(Vec<u8>),
}

/// Protocols: table 29.21.
mod protocol {
    pub const SIMPLE_TEXT: u8 = 2;
    pub const SIMPLE_IMMEDIATE_TEXT: u8 = 9;
    pub const LOCATION: u8 = 10;
    pub const END_TO_END: u8 = 8;
    pub const CONCATENATED: u8 = 12;
    /// From here on the transport service is used.
    pub const TRANSPORTED: u8 = 128;
    pub const TEXT: u8 = 130;
    pub const TRANSPORTED_END_TO_END: u8 = 136;
    pub const IMMEDIATE_TEXT: u8 = 137;
    pub const TEXT_WITH_HEADER: u8 = 138;
    pub const TRANSPORTED_CONCATENATED: u8 = 140;
}

impl ShortData {
    /// Reads the type and the data.
    pub(super) fn read(r: &mut BitReader<'_>) -> Result<Self, Short> {
        let fixed = match r.take(2)? {
            0 => 16,
            1 => 32,
            2 => 64,
            _ => {
                let len = r.take(11)? as usize;
                // A message that is cut off is not shown as if it were whole.
                return Message::parse(r.slice(len)?).map(Self::Message);
            }
        };
        Ok(Self::Fixed(octets(r.slice(fixed)?)))
    }
}

impl Message {
    /// Reads a message from its protocol identifier on.
    ///
    /// # Errors
    ///
    /// If it has none, or ends inside the header of the transport service.
    pub fn parse(bits: &[u8]) -> Result<Self, Short> {
        let mut r = BitReader::new(bits);
        let protocol = r.small(8)?;
        let mut transport = None;
        if protocol >= protocol::TRANSPORTED {
            let header = Transport::read(&mut r)?;
            transport = Some(header);
            if !matches!(header, Transport::Transfer { .. }) {
                // Reports and acknowledgements can quote the message. Once is enough.
                return Ok(Self {
                    protocol,
                    transport,
                    body: Body::Empty,
                });
            }
        }
        Ok(Self {
            protocol,
            transport,
            body: Body::read(protocol, r),
        })
    }

    /// Reads a message that came in parts, and has the header of the transport service only once,
    /// in front of its parts: clause 29.5.14.12.2.
    fn from_parts(bits: &[u8], transport: Option<Transport>) -> Option<Self> {
        let mut r = BitReader::new(bits);
        let protocol = r.small(8).ok()?;
        let body = match Body::read(protocol, r) {
            // Parts within parts are not allowed.
            Body::Part(_) => Body::Malformed,
            body => body,
        };
        Some(Self {
            protocol,
            transport,
            body,
        })
    }
}

impl Transport {
    fn read(r: &mut BitReader<'_>) -> Result<Self, Short> {
        let (forwarded, header) = match r.small(4)? {
            0 => {
                // Report wanted, service selection.
                r.take(3)?;
                let forwarded = r.flag()?;
                let reference = r.small(8)?;
                (forwarded, Self::Transfer { reference })
            }
            1 => {
                // Acknowledgement wanted, reserved.
                r.take(3)?;
                let forwarded = r.flag()?;
                let status = r.small(8)?;
                let reference = r.small(8)?;
                (forwarded, Self::Report { reference, status })
            }
            2 => {
                r.take(4)?;
                let status = r.small(8)?;
                let reference = r.small(8)?;
                (false, Self::Acknowledgement { reference, status })
            }
            other => (false, Self::Other(other)),
        };
        if forwarded {
            // Validity, and whom it is forwarded to.
            r.take(5)?;
            match r.take(3)? {
                0 => {
                    r.take(8)?;
                }
                1 => {
                    r.take(24)?;
                }
                2 => {
                    r.slice(48)?;
                }
                3 => {
                    // Digits of four bits, and one more if their number is odd.
                    let digits = r.take(8)? as usize;
                    r.slice(digits.next_multiple_of(2) * 4)?;
                }
                _ => {}
            }
        }
        Ok(header)
    }
}

impl Body {
    fn read(protocol: u8, r: BitReader<'_>) -> Self {
        match protocol {
            protocol::SIMPLE_TEXT | protocol::SIMPLE_IMMEDIATE_TEXT => simple_text(r),
            protocol::TEXT | protocol::IMMEDIATE_TEXT => transported_text(r),
            protocol::TEXT_WITH_HEADER => text_with_header(r),
            protocol::CONCATENATED | protocol::TRANSPORTED_CONCATENATED => concatenated(r),
            protocol::LOCATION => Location::parse(r.rest()).ok().map(Body::Location),
            protocol::END_TO_END | protocol::TRANSPORTED_END_TO_END => {
                Some(Self::EndToEndEncrypted)
            }
            _ => Some(Self::Raw(octets(r.rest()))),
        }
        .unwrap_or(Self::Malformed)
    }
}

/// Table 29.27.
fn simple_text(mut r: BitReader<'_>) -> Option<Body> {
    r.flag().ok()?;
    let coding = r.small(7).ok()?;
    Some(Body::Text(text::read(coding, r.rest())))
}

/// Table 29.28: the coding, and a time stamp if the first bit says so.
fn coding_and_stamp(r: &mut BitReader<'_>) -> Option<u8> {
    let stamped = r.flag().ok()?;
    let coding = r.small(7).ok()?;
    if stamped {
        r.take(24).ok()?;
    }
    Some(coding)
}

fn transported_text(mut r: BitReader<'_>) -> Option<Body> {
    let coding = coding_and_stamp(&mut r)?;
    Some(Body::Text(text::read(coding, r.rest())))
}

/// Tables 29.45 to 29.48.
fn text_with_header(mut r: BitReader<'_>) -> Option<Body> {
    let coding = coding_and_stamp(&mut r)?;
    let len = r.take(8).ok()? as usize * 8;
    let mut header = BitReader::new(r.slice(len).ok()?);
    let text = text::read(coding, r.rest());
    while header.left() > 0 {
        let id = header.small(8).ok()?;
        let len = header.take(8).ok()? as usize * 8;
        let mut element = BitReader::new(header.slice(len).ok()?);
        let reference = match (id, len) {
            (0, 24) => element.take(8),
            (8, 32) => element.take(16),
            _ => continue,
        };
        let part = Part {
            reference: reference.ok()? as u16,
            total: element.small(8).ok()?,
            number: element.small(8).ok()?,
            piece: Piece::Text(text),
        };
        return Some(part.checked());
    }
    Some(Body::Text(text))
}

/// Table 29.60.
fn concatenated(mut r: BitReader<'_>) -> Option<Body> {
    if r.take(3).ok()? != 0 {
        return None;
    }
    let high = if r.flag().ok()? { r.take(8).ok()? } else { 0 };
    let part = Part {
        reference: ((high << 4) | r.take(4).ok()?) as u16,
        total: r.small(8).ok()?,
        number: r.small(8).ok()?,
        piece: Piece::Bits(r.rest().to_vec()),
    };
    Some(part.checked())
}

impl Part {
    fn checked(self) -> Body {
        if self.number == 0 || self.number > self.total {
            // The part is not one of a longer message then. What there is of it can be shown.
            return match self.piece {
                Piece::Text(text) => Body::Text(text),
                Piece::Bits(_) => Body::Malformed,
            };
        }
        Body::Part(self)
    }
}

/// How many unfinished messages are kept.
const UNFINISHED: usize = 32;

/// Longest message that is put together, in octets of text or eighths of bits.
const LONGEST: usize = 16_384;

/// Puts messages together from their parts, which can come in any order and more than once.
///
/// `K` is whatever tells one sender and receiver from another. Two messages of one sender with the
/// same reference and number of parts at the same time cannot be told apart.
#[derive(Debug, Clone)]
pub struct Joiner<K> {
    unfinished: Vec<Unfinished<K>>,
}

#[derive(Debug, Clone)]
struct Unfinished<K> {
    key: (K, u8, u16, u8),
    pieces: Vec<Option<Piece>>,
}

impl<K> Default for Joiner<K> {
    fn default() -> Self {
        Self {
            unfinished: Vec::new(),
        }
    }
}

impl<K: PartialEq> Joiner<K> {
    /// Takes a part, and returns the message if it was the last one missing.
    pub fn add(&mut self, key: K, message: &Message) -> Option<Message> {
        let Body::Part(part) = &message.body else {
            return None;
        };
        let key = (key, message.protocol, part.reference, part.total);
        let mut one = match self.unfinished.iter().position(|one| one.key == key) {
            Some(index) => self.unfinished.remove(index),
            None => Unfinished {
                key,
                pieces: vec![None; usize::from(part.total)],
            },
        };
        *one.pieces.get_mut(usize::from(part.number) - 1)? = Some(part.piece.clone());
        let size: usize = one.pieces.iter().flatten().map(Piece::size).sum();
        if size > LONGEST {
            return None;
        }
        if one.pieces.iter().any(Option::is_none) {
            // The one that waits longest is at the front.
            if self.unfinished.len() >= UNFINISHED {
                self.unfinished.remove(0);
            }
            self.unfinished.push(one);
            return None;
        }
        join(message, one.pieces.into_iter().flatten())
    }
}

impl Piece {
    fn size(&self) -> usize {
        match self {
            Self::Text(Text::Plain(text)) => text.len(),
            Self::Text(Text::Unknown { octets, .. }) => octets.len(),
            Self::Bits(bits) => bits.len() / 8,
        }
    }
}

fn join(last: &Message, pieces: impl Iterator<Item = Piece>) -> Option<Message> {
    let (mut plain, mut raw, mut all_bits, mut unknown) =
        (String::new(), Vec::new(), Vec::new(), None);
    for piece in pieces {
        match piece {
            Piece::Text(Text::Plain(text)) => plain.push_str(&text),
            Piece::Text(Text::Unknown { coding, octets }) => {
                unknown = Some(coding);
                raw.extend(octets);
            }
            Piece::Bits(bits) => all_bits.extend(bits),
        }
    }
    if !all_bits.is_empty() {
        return Message::from_parts(&all_bits, last.transport);
    }
    let text = match unknown {
        // Parts in several alphabets. Those that can be read win.
        Some(coding) if plain.is_empty() => Text::Unknown {
            coding,
            octets: raw,
        },
        _ => Text::Plain(plain),
    };
    Some(Message {
        protocol: last.protocol,
        transport: last.transport,
        body: Body::Text(text),
    })
}
