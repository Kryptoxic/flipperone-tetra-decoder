//! What a cell broadcasts about itself.

use super::security::SecurityInformation;
use crate::lower_mac::bits_to_uint;
use crate::lower_mac::downlink::Identity;
use crate::phy::burst::TdmaTime;
use crate::phy::frequency::FrequencyPlan;

/// Reads fields one after the other.
struct Fields<'a> {
    bits: &'a [u8],
    at: usize,
}

impl Fields<'_> {
    /// The next `len` bits, at most 32, highest first. The caller has checked the total length.
    fn take(&mut self, len: usize) -> u32 {
        let value = bits_to_uint(self.bits, self.at, len);
        self.at += len;
        value
    }

    fn flag(&mut self) -> bool {
        self.take(1) == 1
    }
}

/// The SYNC PDU with its D-MLE-SYNC PDU: EN 300 392-2 tables 21.76 and 18.17.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sync {
    /// Which edition of the standard the network follows, 0 to 7.
    pub system_code: u8,
    /// Who sends.
    pub identity: Identity,
    /// When. The hyperframe is not told, and 0 here.
    pub time: TdmaTime,
    /// How the carrier's timeslots are shared between cells, 0: not at all.
    pub sharing_mode: u8,
    /// Whether traffic slots may be left empty while nobody speaks.
    pub discontinuous: bool,
    /// Whether radios may join a call that is under way.
    pub late_entry: bool,
}

/// What a block on the synchronisation channel says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bsch {
    /// A cell.
    Sync(Sync),
    /// Radios that talk to each other directly. Not followed.
    DirectMode,
}

impl Bsch {
    /// Length in bits.
    pub const BITS: usize = 60;

    /// From the 60 bits of a block that passed its check. `None` if they are too few or a field
    /// has a reserved value.
    #[must_use]
    pub fn parse(bits: &[u8]) -> Option<Self> {
        if bits.len() < Self::BITS {
            return None;
        }
        let f = &mut Fields { bits, at: 0 };
        let system_code = f.take(4) as u8;
        if system_code >= 8 {
            return Some(Self::DirectMode);
        }
        let colour_code = f.take(6) as u8;
        let time = TdmaTime::from_sync_pdu_type1(bits)?;
        f.at = 23;
        let sharing_mode = f.take(2) as u8;
        // Reserved frames.
        f.take(3);
        let discontinuous = f.flag();
        // Frame 18 extension, reserved.
        f.take(2);
        let mcc = f.take(10) as u16;
        let mnc = f.take(14) as u16;
        // Neighbour cell broadcast, cell load.
        f.take(4);
        Some(Self::Sync(Sync {
            system_code,
            identity: Identity {
                mcc,
                mnc,
                colour_code,
            },
            time,
            sharing_mode,
            discontinuous,
            late_entry: f.flag(),
        }))
    }
}

/// The SYSINFO PDU with its D-MLE-SYSINFO PDU: EN 300 392-2 tables 21.65 and 18.19.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sysinfo {
    /// Where the cell's main carrier is. That need not be the carrier this was heard on. `None` if
    /// the cell has none.
    pub main_carrier: Option<FrequencyPlan>,
    /// How many timeslots of the main carrier after the first are control channels too, 0 to 3.
    pub secondary_control_channels: u8,
    /// The hyperframe, if it was told and not the number of a key.
    pub hyperframe: Option<u16>,
    /// Location area.
    pub location_area: u16,
    /// Which classes of subscribers may use the cell, a bit for each.
    pub subscriber_class: u16,
    /// The services of the cell.
    pub services: Services,
    /// How it protects itself. Told only now and then.
    pub security: Option<SecurityInformation>,
}

/// The services of a cell: EN 300 392-2 table 18.26.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Services(u16);

impl Services {
    const fn bit(self, number_from_1: u16) -> bool {
        self.0 >> (12 - number_from_1) & 1 == 1
    }

    /// Radios must register.
    #[must_use]
    pub const fn registration(self) -> bool {
        self.bit(1)
    }

    /// The cell is connected to the rest of the network.
    #[must_use]
    pub const fn system_wide(self) -> bool {
        self.bit(6)
    }

    /// Speech.
    #[must_use]
    pub const fn voice(self) -> bool {
        self.bit(7)
    }

    /// Data on traffic channels.
    #[must_use]
    pub const fn circuit_data(self) -> bool {
        self.bit(8)
    }

    /// Packet data.
    #[must_use]
    pub const fn packet_data(self) -> bool {
        self.bit(10)
    }

    /// Encryption over the air is in use, or can be.
    #[must_use]
    pub const fn encryption(self) -> bool {
        self.bit(11)
    }
}

impl Sysinfo {
    /// Length in bits.
    pub const BITS: usize = 124;

    /// From a block that passed its check. `None` if it is something else.
    #[must_use]
    pub fn parse(bits: &[u8]) -> Option<Self> {
        if bits.len() < Self::BITS {
            return None;
        }
        let f = &mut Fields { bits, at: 0 };
        // MAC PDU type "broadcast", broadcast type "SYSINFO".
        if f.take(4) != 0b1000 {
            return None;
        }
        let carrier = f.take(12) as u16;
        let band = f.take(4) as u8;
        let offset = f.take(2) as u8;
        let duplex = f.take(3) as u8;
        let reverse = f.flag();
        let plan = FrequencyPlan::new(band, carrier, offset, duplex, reverse);
        let secondary_control_channels = f.take(2) as u8;
        // Powers and levels for the uplink: 3 + 4 + 4 + 4.
        f.take(15);
        let is_key = f.flag();
        let number = f.take(16) as u16;
        // An optional field, and which one it is. 3 is the extended services: table 21.67.
        let option = f.take(2);
        let field = f.take(20);
        Some(Self {
            main_carrier: (band != 0 || carrier != 0).then_some(plan),
            secondary_control_channels,
            hyperframe: (!is_key).then_some(number),
            location_area: f.take(14) as u16,
            subscriber_class: f.take(16) as u16,
            services: Services(f.take(12) as u16),
            security: (option == 3).then(|| SecurityInformation::from_bits((field >> 12) as u8)),
        })
    }

    /// The part that stays the same from one to the next.
    #[must_use]
    pub const fn settings(self) -> Self {
        Self {
            hyperframe: None,
            security: None,
            ..self
        }
    }
}
