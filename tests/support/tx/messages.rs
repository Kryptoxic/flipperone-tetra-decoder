//! What a network says to its terminals, written from the tables of EN 300 392-2 and not from the
//! decoder. Everything is a list of fields in the order of its table.

use super::coding::put;

/// Bits from (value, length) pairs.
pub fn pack(fields: &[(u64, usize)]) -> Vec<u8> {
    let mut bits = Vec::new();
    for &(value, len) in fields {
        put(&mut bits, value as usize, len);
    }
    bits
}

/// A channel allocation: table 21.87.
#[derive(Clone, Copy, Debug)]
pub struct Channel {
    /// 0 replace, 1 add, 2 quit and go, 3 replace with carrier specific signalling.
    pub kind: u64,
    /// The bit map, timeslot 1 is the highest of four bits.
    pub timeslots: u64,
    /// 1 downlink, 2 uplink, 3 both.
    pub direction: u64,
    /// Carrier number.
    pub carrier: u64,
    /// Band, offset, duplex spacing, reverse.
    pub extension: Option<(u64, u64, u64, u64)>,
}

impl Channel {
    /// One timeslot, 1 to 4, of a carrier in the band of the cell.
    pub fn slot(timeslot: usize, carrier: u64) -> Self {
        Self {
            kind: 0,
            timeslots: 0b1000 >> (timeslot - 1),
            direction: 3,
            carrier,
            extension: None,
        }
    }

    pub fn bits(&self) -> Vec<u8> {
        let mut bits = pack(&[
            (self.kind, 2),
            (self.timeslots, 4),
            (self.direction, 2),
            // No linearisation slot, same cell.
            (0, 1),
            (0, 1),
            (self.carrier, 12),
            (u64::from(self.extension.is_some()), 1),
        ]);
        if let Some((band, offset, duplex, reverse)) = self.extension {
            bits.extend(pack(&[(band, 4), (offset, 2), (duplex, 3), (reverse, 1)]));
        }
        // Monitoring pattern 1.
        bits.extend(pack(&[(1, 2)]));
        bits
    }
}

/// The address of a MAC-RESOURCE.
#[derive(Clone, Copy, Debug)]
pub enum To {
    /// A radio or group.
    Ssi(u64),
    /// By event label.
    Label(u64),
    /// A radio, which gets an event label.
    SsiLabel(u64, u64),
    /// A radio or group, and the usage marker of its traffic.
    SsiMarker(u64, u64),
}

/// A MAC-RESOURCE before it is packed: table 21.55.
#[derive(Clone, Debug)]
pub struct Resource {
    pub to: To,
    /// Encryption mode, 0 to 3.
    pub encryption: u64,
    pub channel: Option<Channel>,
}

impl Resource {
    pub fn to(to: To) -> Self {
        Self {
            to,
            encryption: 0,
            channel: None,
        }
    }

    pub fn encrypted(mut self) -> Self {
        self.encryption = 2;
        self
    }

    pub fn sent_to(mut self, channel: Channel) -> Self {
        self.channel = Some(channel);
        self
    }

    fn after_length(&self) -> Vec<u8> {
        let mut bits = match self.to {
            To::Ssi(ssi) => pack(&[(1, 3), (ssi, 24)]),
            To::Label(label) => pack(&[(2, 3), (label, 10)]),
            To::SsiLabel(ssi, label) => pack(&[(5, 3), (ssi, 24), (label, 10)]),
            To::SsiMarker(ssi, marker) => pack(&[(6, 3), (ssi, 24), (marker, 6)]),
        };
        // No power control, no slot grant.
        bits.extend([0, 0, u8::from(self.channel.is_some())]);
        if let Some(channel) = self.channel {
            bits.extend(channel.bits());
        }
        bits
    }

    fn assemble(&self, length: u64, fill: bool, sdu: &[u8]) -> Vec<u8> {
        let mut bits = pack(&[
            (0, 2),
            (u64::from(fill), 1),
            (0, 1),
            (self.encryption, 2),
            (0, 1),
            (length, 6),
        ]);
        bits.extend(self.after_length());
        bits.extend(sdu);
        bits
    }

    /// The whole PDU with fill bits up to a whole octet.
    pub fn whole(&self, sdu: &[u8]) -> Vec<u8> {
        let len = 13 + self.after_length().len() + sdu.len();
        let octets = len.div_ceil(8);
        let mut bits = self.assemble(octets as u64, !len.is_multiple_of(8), sdu);
        fill(&mut bits, octets * 8);
        bits
    }

    /// The PDU for the start of a fragmented message, and what is left of the message. On the
    /// stealing channel it goes on in the other half of the slot: clause 23.8.4.2.1.
    pub fn first_part<'a>(&self, sdu: &'a [u8], block: usize) -> (Vec<u8>, &'a [u8]) {
        let room = block - 13 - self.after_length().len();
        let (now, later) = sdu.split_at(room);
        (self.assemble(0b11_1111, false, now), later)
    }
}

/// A 1 and then zeros up to `len` bits, or nothing if there are as many already.
pub fn fill(bits: &mut Vec<u8>, len: usize) {
    if bits.len() < len {
        bits.push(1);
        bits.resize(len, 0);
    }
}

/// MAC-FRAG with as much of a message as fits, and the rest: table 21.57.
pub fn mac_frag(sdu: &[u8], block: usize) -> (Vec<u8>, &[u8]) {
    let (now, later) = sdu.split_at(block - 4);
    let mut bits = pack(&[(1, 2), (0, 1), (0, 1)]);
    bits.extend(now);
    (bits, later)
}

/// MAC-END with the last part of a message: table 21.59.
pub fn mac_end(sdu: &[u8], channel: Option<Channel>) -> Vec<u8> {
    let allocation = channel.map(|c| c.bits()).unwrap_or_default();
    let len = 11 + 2 + allocation.len() + sdu.len();
    let octets = len.div_ceil(8);
    let mut bits = pack(&[
        (1, 2),
        (1, 1),
        (u64::from(!len.is_multiple_of(8)), 1),
        (0, 1),
        (octets as u64, 6),
        (0, 1),
        (u64::from(channel.is_some()), 1),
    ]);
    bits.extend(allocation);
    bits.extend(sdu);
    fill(&mut bits, octets * 8);
    bits
}

/// A block of `len` bits with these PDUs. What is left is a null PDU, or fill bits.
pub fn block(pdus: &[Vec<u8>], len: usize) -> Vec<u8> {
    let mut bits = pdus.concat();
    assert!(bits.len() <= len, "{} bits do not fit in {len}", bits.len());
    if len - bits.len() >= 16 {
        // Table 21.55 with address type 0, which ends there.
        bits.extend(pack(&[
            (0, 2),
            (1, 1),
            (0, 1),
            (0, 2),
            (0, 1),
            (2, 6),
            (0, 3),
        ]));
    }
    fill(&mut bits, len);
    bits
}

/// BL-UDATA: table 21.10.
pub fn udata(sdu: &[u8]) -> Vec<u8> {
    [&pack(&[(2, 4)]), sdu].concat()
}

/// BL-DATA with N(S): table 21.8.
pub fn data(number: u64, sdu: &[u8]) -> Vec<u8> {
    [&pack(&[(1, 4), (number, 1)]), sdu].concat()
}

/// BL-DATA with N(S) and a check sequence.
pub fn checked_data(number: u64, sdu: &[u8]) -> Vec<u8> {
    let mut bits = pack(&[(5, 4), (number, 1)]);
    bits.extend(sdu);
    bits.extend(check_sequence(sdu));
    bits
}

/// Annex C, step by step.
pub fn check_sequence(message: &[u8]) -> Vec<u8> {
    // x^32 + x^26 + x^23 + x^22 + x^16 + x^12 + x^11 + x^10 + x^8 + x^7 + x^5 + x^4 + x^2 + x + 1.
    let powers = [32, 26, 23, 22, 16, 12, 11, 10, 8, 7, 5, 4, 2, 1, 0];
    // 1) The first 32 bits, or all if there are fewer, are complemented.
    let mut dividend: Vec<u8> = message
        .iter()
        .enumerate()
        .map(|(i, bit)| if i < 32 { 1 - bit } else { *bit })
        .collect();
    // 3) Multiplied by x^32 and divided by G(x).
    dividend.extend([0; 32]);
    for at in 0..message.len() {
        if dividend[at] == 1 {
            for power in powers {
                dividend[at + 32 - power] ^= 1;
            }
        }
    }
    // 5) The remainder is complemented.
    dividend[message.len()..]
        .iter()
        .map(|bit| 1 - bit)
        .collect()
}

/// The optional part of a message: O-bit, P-bits with elements of type 2, M-bits with elements of
/// types 3 and 4, by annex E.1.1.
pub fn options(type2: &[Option<Vec<u8>>], type34: &[(u64, Vec<u8>)]) -> Vec<u8> {
    if type2.iter().all(Option::is_none) && type34.is_empty() {
        return vec![0];
    }
    let mut bits = vec![1];
    for element in type2 {
        bits.push(u8::from(element.is_some()));
        bits.extend(element.iter().flatten());
    }
    for (id, element) in type34 {
        bits.extend(pack(&[(1, 1), (*id, 4), (element.len() as u64, 11)]));
        bits.extend(element);
    }
    bits.push(0);
    bits
}

/// An address with its type: 1 for an SSI.
fn party(ssi: u64) -> Vec<u8> {
    pack(&[(1, 2), (ssi, 24)])
}

/// Basic service information for speech, table 14.50: to a group or to one radio.
fn speech(end_to_end: bool, group: bool) -> [(u64, usize); 4] {
    [
        (0, 3),
        (u64::from(end_to_end), 1),
        (u64::from(group), 2),
        (0, 2),
    ]
}

/// Call control messages, each with the discriminator of table 18.87 in front.
pub mod call {
    use super::{options, pack, party, speech};

    const CMCE: (u64, usize) = (2, 3);

    /// D-SETUP, table 14.15, for a group.
    pub fn setup(call: u64, from: u64, end_to_end: bool) -> Vec<u8> {
        setup_for(call, from, end_to_end, true)
    }

    /// D-SETUP for a group or for one radio.
    pub fn setup_for(call: u64, from: u64, end_to_end: bool, group: bool) -> Vec<u8> {
        let mut bits = pack(&[CMCE, (7, 5), (call, 14), (4, 4), (0, 1), (0, 1)]);
        bits.extend(pack(&speech(end_to_end, group)));
        // Granted to another, may ask, priority 0.
        bits.extend(pack(&[(3, 2), (0, 1), (0, 4)]));
        bits.extend(options(&[None, None, Some(party(from))], &[]));
        bits
    }

    /// D-CONNECT, table 14.7.
    pub fn connect(call: u64) -> Vec<u8> {
        let mut bits = pack(&[CMCE, (2, 5), (call, 14), (4, 4), (0, 1), (0, 1), (0, 2)]);
        bits.extend(pack(&[(0, 1), (1, 1)]));
        bits.extend(options(&[None, None, None, None], &[]));
        bits
    }

    /// D-TX GRANTED, table 14.18.
    pub fn granted(call: u64, to: u64) -> Vec<u8> {
        granted_with(call, to, false)
    }

    /// D-TX GRANTED that says whether the users encrypt.
    pub fn granted_with(call: u64, to: u64, end_to_end: bool) -> Vec<u8> {
        let mut bits = pack(&[
            CMCE,
            (11, 5),
            (call, 14),
            (3, 2),
            (0, 1),
            (u64::from(end_to_end), 1),
            (0, 1),
        ]);
        bits.extend(options(&[None, Some(party(to))], &[]));
        bits
    }

    /// D-TX CEASED, table 14.16.
    pub fn ceased(call: u64) -> Vec<u8> {
        pack(&[CMCE, (9, 5), (call, 14), (0, 1), (0, 1)])
    }

    /// D-RELEASE, table 14.12.
    pub fn release(call: u64, cause: u64) -> Vec<u8> {
        pack(&[CMCE, (6, 5), (call, 14), (cause, 5), (0, 1)])
    }

    /// D-DISCONNECT, table 14.9.
    pub fn disconnect(call: u64, cause: u64) -> Vec<u8> {
        pack(&[CMCE, (4, 5), (call, 14), (cause, 5), (0, 1)])
    }

    /// D-INFO that gives the call another number, table 14.11.
    pub fn renumber(call: u64, new: u64) -> Vec<u8> {
        let mut bits = pack(&[CMCE, (5, 5), (call, 14), (0, 1), (0, 1)]);
        let mut fields = vec![None; 10];
        fields[0] = Some(pack(&[(new, 14)]));
        bits.extend(options(&fields, &[]));
        bits
    }

    /// D-STATUS, table 14.14.
    pub fn status(from: u64, value: u64) -> Vec<u8> {
        let mut bits = pack(&[CMCE, (8, 5)]);
        bits.extend(party(from));
        bits.extend(pack(&[(value, 16), (0, 1)]));
        bits
    }

    /// D-SDS-DATA of type 4, table 14.13.
    pub fn short_data(from: u64, contents: &[u8]) -> Vec<u8> {
        let mut bits = pack(&[CMCE, (15, 5)]);
        bits.extend(party(from));
        bits.extend(pack(&[(3, 2), (contents.len() as u64, 11)]));
        bits.extend(contents);
        bits.push(0);
        bits
    }
}

/// Contents of short messages.
pub mod short {
    use super::pack;

    /// Text in ISO 8859-1 through the transport service: tables 29.14 and 29.28.
    pub fn text(reference: u64, text: &str) -> Vec<u8> {
        let mut bits = pack(&[
            (130, 8),
            (0, 4),
            (0, 2),
            (0, 1),
            (0, 1),
            (reference, 8),
            (0, 1),
            (1, 7),
        ]);
        for c in text.chars() {
            let octet = u8::try_from(c).expect("ISO 8859-1");
            bits.extend(pack(&[(u64::from(octet), 8)]));
        }
        bits
    }

    /// A short location report: TS 100 392-18-1 table 6.1. Longitude and latitude as sent.
    pub fn location(longitude: u64, latitude: u64) -> Vec<u8> {
        pack(&[
            (10, 8),
            (0, 2),
            (0, 2),
            (longitude, 25),
            (latitude, 24),
            (1, 3),
            (12, 7),
            (4, 4),
            (0, 1),
            (0, 8),
        ])
    }
}

/// Mobility messages.
pub mod mobility {
    use super::{options, pack};

    const MM: (u64, usize) = (1, 3);

    /// An entry of a list of groups, table 16.54: attached or detached.
    pub fn group(ssi: u64, attached: bool) -> Vec<u8> {
        if attached {
            pack(&[(0, 1), (1, 2), (4, 3), (0, 2), (ssi, 24)])
        } else {
            pack(&[(1, 1), (1, 2), (0, 2), (ssi, 24)])
        }
    }

    /// Element of type 4 with its count.
    fn list(groups: &[Vec<u8>]) -> Vec<u8> {
        [pack(&[(groups.len() as u64, 6)]), groups.concat()].concat()
    }

    /// D-LOCATION UPDATE ACCEPT, table 16.11, after switching on.
    pub fn accept(ssi: u64, groups: &[Vec<u8>]) -> Vec<u8> {
        let mut nested = pack(&[(0, 1), (0, 1)]);
        nested.extend(options(&[], &[(7, list(groups))]));
        let mut bits = pack(&[MM, (5, 4), (3, 3)]);
        bits.extend(options(
            &[Some(pack(&[(ssi, 24)])), None, None, None, None],
            &[(5, nested)],
        ));
        bits
    }

    /// D-ATTACH/DETACH GROUP IDENTITY, table 16.1.
    pub fn change(replaces_all: bool, groups: &[Vec<u8>]) -> Vec<u8> {
        let mut bits = pack(&[MM, (10, 4), (0, 1), (1, 1), (u64::from(replaces_all), 1)]);
        bits.extend(options(&[], &[(7, list(groups))]));
        bits
    }

    /// D-LOCATION UPDATE COMMAND, table 16.12, with an algorithm by its KSG number.
    pub fn command(ksg: u64) -> Vec<u8> {
        pack(&[MM, (6, 4), (1, 1), (1, 1), (ksg, 4), (1, 1), (0, 5), (0, 1)])
    }
}
