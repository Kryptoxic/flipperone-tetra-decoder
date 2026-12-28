//! The messages of the MAC layer: EN 300 392-2 clause 21.4.

use super::bits::{BitReader, Short};
use super::subscriber::Subscriber;
use crate::phy::frequency::FrequencyPlan;

/// Fewer bits than this at the end of a block hold no other PDU: clause 23.4.3.3.
const SMALLEST: usize = 16;

/// The kind of block a PDU came in. Some PDU types mean something else on another channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carriage {
    /// A half slot of signalling.
    HalfSlot,
    /// A full slot of signalling.
    FullSlot,
    /// A half slot taken from a traffic channel.
    Stolen,
}

/// The encryption mode element: EN 300 392-7 tables 6.5 to 6.7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EncryptionMode(pub u8);

impl EncryptionMode {
    /// Whether the message is encrypted on the air. Every value but 0 counts, the reserved one too.
    #[must_use]
    pub const fn is_encrypted(self) -> bool {
        self.0 != 0
    }
}

/// How far a PDU goes: tables 21.55 and 21.59.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Length {
    /// So many octets, the header included.
    Octets(u8),
    /// To the end of the block, and the second half slot is stolen as well.
    SecondHalfStolen,
    /// To the end of the block, and it continues in the next one.
    Fragmented,
    /// The value is reserved.
    Reserved,
}

impl Length {
    /// Whether the message goes on in another block.
    #[must_use]
    pub const fn is_fragmented(self) -> bool {
        matches!(self, Self::Fragmented)
    }

    const fn from_bits(value: u8) -> Self {
        match value {
            1..=58 => Self::Octets(value),
            0b11_1110 => Self::SecondHalfStolen,
            0b11_1111 => Self::Fragmented,
            _ => Self::Reserved,
        }
    }
}

/// Who a MAC-RESOURCE is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// A radio or a group.
    Subscriber(Subscriber),
    /// A radio, by an identity that belongs to nobody else but is not its number.
    Unexchanged(u32),
    /// A piece of the network's own equipment.
    Management(u32),
}

/// The address of a MAC-RESOURCE.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Address {
    /// Who. `None` if only an event label is given.
    pub target: Option<Target>,
    /// The short name for the target from now on, or in its place.
    pub event_label: Option<u16>,
    /// The mark of the target's traffic from now on. 4 to 63.
    pub usage_marker: Option<u8>,
}

/// The way traffic goes on an allocated channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// The form for other modulations, which names the direction elsewhere.
    Augmented,
    /// Only from the network.
    Downlink,
    /// Only to the network.
    Uplink,
    /// Both.
    Both,
}

impl Direction {
    const fn from_bits(value: u8) -> Self {
        match value {
            0 => Self::Augmented,
            1 => Self::Downlink,
            2 => Self::Uplink,
            _ => Self::Both,
        }
    }
}

/// The band and the rest of a carrier number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Extension {
    /// Hundreds of MHz.
    pub band: u8,
    /// 2-bit offset.
    pub offset: u8,
    /// 3-bit duplex spacing.
    pub duplex_spacing: u8,
    /// Whether uplink and downlink are swapped.
    pub reverse: bool,
}

/// Where terminals are sent: table 21.87.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allocation {
    /// 0 replaces the channel, 1 adds one, 2 tells them to go there and leave, 3 replaces and adds.
    pub kind: u8,
    /// The timeslots, bit 0 is timeslot 1. None at all: go to the common control channel.
    pub slots: u8,
    /// Which way.
    pub direction: Direction,
    /// It is on another cell.
    pub cell_change: bool,
    /// The carrier's number.
    pub carrier: u16,
    /// Its band, if that is told. If not, it is that of the cell this was heard from.
    pub extension: Option<Extension>,
}

impl Allocation {
    /// How to compute the frequency. Without an extension the band comes from the cell's own main
    /// carrier, and without that nothing can be computed.
    #[must_use]
    pub fn plan(&self, main: Option<&FrequencyPlan>) -> Option<FrequencyPlan> {
        match (self.extension, main) {
            (Some(own), _) => Some(FrequencyPlan::new(
                own.band,
                self.carrier,
                own.offset,
                own.duplex_spacing,
                own.reverse,
            )),
            (None, Some(main)) => Some(FrequencyPlan::new(
                main.frequency_band,
                self.carrier,
                main.offset,
                main.duplex_spacing,
                main.reverse_operation,
            )),
            (None, None) => None,
        }
    }

    /// Reads the element. `Ok(None)` for the forms of it that have to be ignored together with the
    /// message they came with.
    fn read(r: &mut BitReader<'_>) -> Result<Option<Self>, Short> {
        let kind = r.small(2)?;
        // Clause 23.5.4.3.2: the first bit is timeslot 1.
        let slots = r.small(4)?.reverse_bits() >> 4;
        let direction = Direction::from_bits(r.small(2)?);
        // Whether there will be a linearisation slot at once. Of no use to a listener.
        r.flag()?;
        let cell_change = r.flag()?;
        let carrier = r.take(12)? as u16;
        let extension = if r.flag()? {
            Some(Extension {
                band: r.small(4)?,
                offset: r.small(2)?,
                duplex_spacing: r.small(3)?,
                reverse: r.flag()?,
            })
        } else {
            None
        };
        // The monitoring pattern, and the one for frame 18 if there is no other.
        if r.take(2)? == 0 {
            r.take(2)?;
        }
        if direction == Direction::Augmented {
            let real = r.small(2)?;
            // Bandwidth, modulation, uplink limit, conformity, link imbalance, power.
            r.slice(3 + 3 + 3 + 3 + 4 + 5)?;
            if r.take(2)? == 1 {
                // Napping.
                r.slice(11)?;
            }
            r.slice(4)?;
            for _ in 0..2 {
                if r.flag()? {
                    r.slice(16)?;
                }
            }
            if r.flag()? || real == 0 {
                return Ok(None);
            }
        }
        Ok(Some(Self {
            kind,
            slots,
            direction,
            cell_change,
            carrier,
            extension,
        }))
    }
}

/// A MAC-RESOURCE: table 21.55.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resource<'a> {
    /// Whether what follows is encrypted.
    pub encryption: EncryptionMode,
    /// It answers a terminal that called at random.
    pub random_access: bool,
    /// How far it goes.
    pub length: Length,
    /// Who it is for.
    pub address: Address,
    /// There is a channel allocation.
    pub allocates: bool,
    /// The channel allocation, if it is there and can be read.
    pub allocation: Option<Allocation>,
    /// The message without fill bits. Of an encrypted one, everything after the header.
    pub sdu: &'a [u8],
    /// The length said more than the block holds.
    pub overruns: bool,
}

/// A MAC-END: table 21.59.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct End<'a> {
    /// There is a channel allocation.
    pub allocates: bool,
    /// The bits after the flag that says so. What they are depends on the encryption of the message
    /// they complete, see [`End::open`].
    pub body: &'a [u8],
}

impl<'a> End<'a> {
    /// Reads the channel allocation, and returns it with the last part of the message.
    #[must_use]
    pub fn open(&self, encryption: EncryptionMode) -> Option<(Option<Allocation>, &'a [u8])> {
        if !self.allocates || encryption.is_encrypted() {
            return Some((None, self.body));
        }
        let mut r = BitReader::new(self.body);
        let allocation = Allocation::read(&mut r).ok()??;
        Some((Some(allocation), r.rest()))
    }
}

/// An ACCESS-DEFINE: table 21.79. Rules for terminals that want to call, so only its length counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessDefine {
    /// For terminals on an assigned channel and not on the common one.
    pub assigned_channel: bool,
    /// One of four.
    pub access_code: u8,
    /// The group it is for, if it is for one.
    pub group: Option<u32>,
}

/// One PDU of the MAC layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pdu<'a> {
    /// Nothing more in this block.
    Null {
        /// The second half slot is stolen too.
        second_half_stolen: bool,
    },
    /// A message, or its beginning.
    Resource(Resource<'a>),
    /// The middle of a message.
    Fragment(&'a [u8]),
    /// The end of a message.
    End(End<'a>),
    /// What a cell says about itself. Read by [`Sysinfo`](super::broadcast::Sysinfo).
    Sysinfo,
    /// The rules for calling the network.
    AccessDefine(AccessDefine),
    /// Another broadcast.
    OtherBroadcast,
    /// A short message for the terminals that share an event label: table 21.61.
    ShortBlock {
        /// Whether it is encrypted.
        encryption: EncryptionMode,
        /// For whom.
        event_label: u16,
        /// The message.
        sdu: &'a [u8],
    },
    /// Signalling between users in place of speech: table 21.80. Its content is theirs.
    UserSignal {
        /// The second half slot is stolen too.
        second_half_stolen: bool,
    },
    /// Something that cannot be read. If its length was told, others can follow it.
    Unreadable,
}

/// Takes a block that has passed its check apart: clause 23.4.3.3.
#[must_use]
pub fn dissociate(block: &[u8], carriage: Carriage) -> Vec<Pdu<'_>> {
    let mut found = Vec::new();
    let mut left = block;
    while left.len() >= SMALLEST {
        let (pdu, used) = read(left, carriage).unwrap_or((Pdu::Unreadable, left.len()));
        found.push(pdu);
        // A readable PDU uses at least an octet.
        left = left.get(used.max(1)..).unwrap_or(&[]);
        if matches!(pdu, Pdu::Null { .. }) {
            break;
        }
    }
    found
}

/// The first PDU and how many bits it takes.
fn read(bits: &[u8], carriage: Carriage) -> Result<(Pdu<'_>, usize), Short> {
    let mut r = BitReader::new(bits);
    let all = bits.len();
    match r.take(2)? {
        0 => resource(bits),
        1 if !r.flag()? => {
            let fill = r.flag()?;
            Ok((Pdu::Fragment(without_fill(r.rest(), fill)), all))
        }
        1 => end(bits),
        2 => match r.take(2)? {
            0 => Ok((Pdu::Sysinfo, all)),
            1 => access_define(bits),
            _ => Ok((Pdu::OtherBroadcast, all)),
        },
        _ if carriage == Carriage::Stolen => {
            let second_half_stolen = r.flag()?;
            Ok((Pdu::UserSignal { second_half_stolen }, all))
        }
        _ if carriage == Carriage::FullSlot && !r.flag()? => {
            let fill = r.flag()?;
            let encryption = EncryptionMode(r.small(2)?);
            let event_label = r.take(10)? as u16;
            // Napping.
            r.flag()?;
            if r.flag()? {
                r.take(8)?;
            }
            let sdu = without_fill(r.rest(), fill);
            let pdu = Pdu::ShortBlock {
                encryption,
                event_label,
                sdu,
            };
            Ok((pdu, all))
        }
        _ => Err(Short),
    }
}

fn resource(bits: &[u8]) -> Result<(Pdu<'_>, usize), Short> {
    let mut r = BitReader::new(bits);
    r.take(2)?;
    let fill = r.flag()?;
    // The position of a slot grant.
    r.flag()?;
    let encryption = EncryptionMode(r.small(2)?);
    let random_access = r.flag()?;
    let length = Length::from_bits(r.small(6)?);
    let kind = r.take(3)?;
    if kind == 0 {
        let second_half_stolen = length == Length::SecondHalfStolen;
        return Ok((Pdu::Null { second_half_stolen }, SMALLEST));
    }
    let (used, overruns) = extent(length, bits.len())?;
    let header = bits.len() - r.left();
    let pdu = bits
        .get(header..used)
        .ok_or(Short)
        .and_then(|bits| addressed(BitReader::new(bits), kind, encryption, fill))
        .map_or(Pdu::Unreadable, |found| {
            Pdu::Resource(Resource {
                random_access,
                length,
                overruns,
                ..found
            })
        });
    Ok((pdu, used))
}

/// The part of a MAC-RESOURCE that begins with the address.
fn addressed(
    mut r: BitReader<'_>,
    kind: u32,
    encryption: EncryptionMode,
    fill: bool,
) -> Result<Resource<'_>, Short> {
    let mut address = Address::default();
    let short = |value| Target::Subscriber(Subscriber::received(value, encryption.is_encrypted()));
    match kind {
        1 => address.target = Some(short(r.take(24)?)),
        2 => address.event_label = Some(r.take(10)? as u16),
        3 => address.target = Some(Target::Unexchanged(r.take(24)?)),
        4 => address.target = Some(Target::Management(r.take(24)?)),
        5 => {
            address.target = Some(short(r.take(24)?));
            address.event_label = Some(r.take(10)? as u16);
        }
        6 => {
            address.target = Some(short(r.take(24)?));
            // 0 to 3 have other meanings in a slot's access assignment and mark no traffic.
            address.usage_marker = Some(r.small(6)?).filter(|&marker| marker > 3);
        }
        _ => {
            address.target = Some(Target::Management(r.take(24)?));
            address.event_label = Some(r.take(10)? as u16);
        }
    }
    // Power control, then a slot grant.
    if r.flag()? {
        r.take(4)?;
    }
    if r.flag()? {
        r.take(8)?;
    }
    let allocates = r.flag()?;
    let mut discard = false;
    let mut allocation = None;
    // EN 300 392-7 clause 6.7.1.2: the element is encrypted together with the message.
    if allocates && !encryption.is_encrypted() {
        allocation = Allocation::read(&mut r)?;
        discard = allocation.is_none();
    }
    let sdu = if discard {
        &[]
    } else {
        without_fill(r.rest(), fill)
    };
    Ok(Resource {
        encryption,
        random_access: false,
        length: Length::Reserved,
        address,
        allocates,
        allocation,
        sdu,
        overruns: false,
    })
}

fn end(bits: &[u8]) -> Result<(Pdu<'_>, usize), Short> {
    let mut r = BitReader::new(bits);
    r.take(3)?;
    let fill = r.flag()?;
    // The position of a slot grant.
    r.flag()?;
    let Length::Octets(octets) = Length::from_bits(r.small(6)?) else {
        return Err(Short);
    };
    let (used, _) = extent(Length::Octets(octets), bits.len())?;
    let header = bits.len() - r.left();
    let mut r = BitReader::new(bits.get(header..used).ok_or(Short)?);
    if r.flag()? {
        r.take(8)?;
    }
    let allocates = r.flag()?;
    let body = without_fill(r.rest(), fill);
    Ok((Pdu::End(End { allocates, body }), used))
}

fn access_define(bits: &[u8]) -> Result<(Pdu<'_>, usize), Short> {
    let mut r = BitReader::new(bits);
    r.take(4)?;
    let assigned_channel = r.flag()?;
    let access_code = r.small(2)?;
    // Immediate, waiting time, number of tries, frame length, timeslots, priority.
    r.slice(4 + 4 + 4 + 1 + 4 + 3)?;
    let mut group = None;
    match r.take(2)? {
        1 => {
            r.take(16)?;
        }
        2 => group = Some(r.take(24)?),
        _ => {}
    }
    r.take(3)?;
    let pdu = AccessDefine {
        assigned_channel,
        access_code,
        group,
    };
    Ok((Pdu::AccessDefine(pdu), bits.len() - r.left()))
}

/// How many bits a PDU takes of the `available` ones, and whether it wanted more.
fn extent(length: Length, available: usize) -> Result<(usize, bool), Short> {
    match length {
        Length::Octets(octets) => {
            let wanted = usize::from(octets) * 8;
            Ok((wanted.min(available), wanted > available))
        }
        Length::SecondHalfStolen | Length::Fragmented => Ok((available, false)),
        Length::Reserved => Err(Short),
    }
}

/// Fill bits are a 1 and then zeros, at the end of the PDU: clause 23.4.3.2.
fn without_fill(bits: &[u8], fill: bool) -> &[u8] {
    if !fill {
        return bits;
    }
    let one = bits.iter().rposition(|&bit| bit == 1);
    // Without a 1 there is nothing but fill bits.
    &bits[..one.unwrap_or(0)]
}
