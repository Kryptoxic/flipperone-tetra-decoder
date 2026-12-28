//! The layer that tells the protocols apart, and what the network says about its cells:
//! EN 300 392-2 clause 18.

use super::bits::{BitReader, Short};
use super::elements::{Field, Optional};

/// A message of layer 3 by its protocol: table 18.87.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mle<'a> {
    /// Mobility: where radios are and which groups they belong to.
    Mobility(&'a [u8]),
    /// Calls and short messages.
    CallControl(&'a [u8]),
    /// Packet data.
    PacketData,
    /// About the network's cells.
    Broadcast(NetworkBroadcast),
    /// Another message of the MLE itself, by its type: table 18.85.
    Other(u8),
    /// Network management.
    Management,
    /// Reserved, with the value.
    Reserved(u8),
}

impl<'a> Mle<'a> {
    /// Reads the protocol, and the message if it is the MLE's own.
    ///
    /// # Errors
    ///
    /// If it ends before anything was said.
    pub fn parse(bits: &'a [u8]) -> Result<Self, Short> {
        let mut r = BitReader::new(bits);
        Ok(match r.small(3)? {
            1 => Self::Mobility(r.rest()),
            2 => Self::CallControl(r.rest()),
            4 => Self::PacketData,
            5 => match r.small(3)? {
                D_NEW_CELL => {
                    // Clause 18.4.1.4.2: a message for the mobility layer may follow without its
                    // discriminator.
                    r.take(2)?;
                    if r.flag()? || r.left() == 0 {
                        Self::Other(D_NEW_CELL)
                    } else {
                        Self::Mobility(r.rest())
                    }
                }
                D_NWRK_BROADCAST => Self::Broadcast(NetworkBroadcast::parse(&mut r)?),
                other => Self::Other(other),
            },
            6 => Self::Management,
            other => Self::Reserved(other),
        })
    }
}

const D_NEW_CELL: u8 = 0;
const D_NWRK_BROADCAST: u8 = 2;

/// D-NWRK-BROADCAST: table 18.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkBroadcast {
    /// How busy this cell is.
    pub load: Load,
    /// The network's clock.
    pub time: Option<NetworkTime>,
    /// The cells nearby, as far as they were readable. `None` if nothing was said about them.
    pub neighbours: Option<Vec<Neighbour>>,
    /// It ended too early.
    pub truncated: bool,
}

/// How busy a cell is: table 18.35.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Load {
    /// Not told.
    Unknown,
    /// Low.
    Low,
    /// Medium.
    Medium,
    /// High.
    High,
}

impl Load {
    const fn from_bits(value: u8) -> Self {
        match value {
            1 => Self::Low,
            2 => Self::Medium,
            3 => Self::High,
            _ => Self::Unknown,
        }
    }
}

impl NetworkBroadcast {
    fn parse(r: &mut BitReader<'_>) -> Result<Self, Short> {
        // When to change cells.
        r.take(16)?;
        let load = Load::from_bits(r.small(2)?);
        let optional = Optional::without_m_bit(r, &[Field::Bits(48), Field::Bits(3)]);
        let mut truncated = optional.truncated;
        let neighbours = optional.value(1).map(|count| {
            // No P-bits between them: note 3 of the table.
            let found: Vec<_> = (0..count).map_while(|_| Neighbour::parse(r)).collect();
            truncated |= found.len() < count as usize;
            found
        });
        Ok(Self {
            load,
            time: optional.field(0).and_then(NetworkTime::parse),
            neighbours,
            truncated,
        })
    }
}

/// A cell nearby: table 18.64. What is `None` is the same as in the cell that said this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Neighbour {
    /// The name this cell uses for it, 1 to 31.
    pub id: u8,
    /// Whether their frames run together.
    pub synchronised: bool,
    /// How busy it is.
    pub load: Load,
    /// The number of its main carrier.
    pub main_carrier: u16,
    /// Band, offset, duplex spacing and direction of the main carrier.
    pub extension: Option<super::pdu::Extension>,
    /// Country.
    pub mcc: Option<u16>,
    /// Network.
    pub mnc: Option<u16>,
    /// Location area.
    pub location_area: Option<u16>,
}

impl Neighbour {
    fn parse(r: &mut BitReader<'_>) -> Option<Self> {
        let id = r.small(5).ok()?;
        // Ways to change to it.
        r.take(2).ok()?;
        let synchronised = r.flag().ok()?;
        let load = Load::from_bits(r.small(2).ok()?);
        let main_carrier = r.take(12).ok()? as u16;
        // Extension, MCC, MNC, LA, then power, access level, subscriber class, services, sharing
        // or security, frame offset.
        const FIELDS: [usize; 10] = [10, 10, 14, 14, 3, 4, 16, 12, 5, 6];
        let optional = Optional::without_m_bit(r, &FIELDS.map(Field::Bits));
        if optional.truncated {
            return None;
        }
        let extension = optional.field(0).and_then(|mut e| {
            Some(super::pdu::Extension {
                band: e.small(4).ok()?,
                offset: e.small(2).ok()?,
                duplex_spacing: e.small(3).ok()?,
                reverse: e.flag().ok()?,
            })
        });
        let short = |index| optional.value(index).map(|value| value as u16);
        Some(Self {
            id,
            synchronised,
            load,
            main_carrier,
            extension,
            mcc: short(1),
            mnc: short(2),
            location_area: short(3),
        })
    }
}

/// The network's clock: table 18.100.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkTime {
    /// 2000 to 2062.
    pub year: u16,
    /// Seconds since that year began in UTC. Always even.
    pub second_of_year: u32,
    /// What local time adds to UTC, in minutes, if it is told.
    pub local_offset_minutes: Option<i16>,
}

impl NetworkTime {
    fn parse(mut r: BitReader<'_>) -> Option<Self> {
        let steps = r.take(24).ok()?;
        let west = r.flag().ok()?;
        let quarters = r.take(6).ok()? as i16;
        let year = r.take(6).ok()? as u16;
        // A number that no year has, or one that says "invalid", is not a time.
        if steps >= 0xF1_42FF || year == 0x3F {
            return None;
        }
        let year = 2000 + year;
        let second_of_year = steps * 2;
        if second_of_year >= days_in(year) * 86_400 {
            return None;
        }
        // At most 14 hours either way.
        let offset = (quarters <= 14 * 4).then_some(quarters * 15);
        Some(Self {
            year,
            second_of_year,
            local_offset_minutes: offset.map(|minutes| if west { -minutes } else { minutes }),
        })
    }

    /// Seconds since 1970 in UTC.
    #[must_use]
    pub fn unix_seconds(&self) -> u64 {
        let days: u64 = (1970..self.year).map(|year| u64::from(days_in(year))).sum();
        days * 86_400 + u64::from(self.second_of_year)
    }
}

const fn days_in(year: u16) -> u32 {
    // Right from 1901 to 2099.
    if year.is_multiple_of(4) { 366 } else { 365 }
}

/// The network of a neighbour, given that of the cell that named it.
#[must_use]
pub fn network_of(neighbour: &Neighbour, own: (u16, u16)) -> (u16, u16) {
    (
        neighbour.mcc.unwrap_or(own.0),
        neighbour.mnc.unwrap_or(own.1),
    )
}
