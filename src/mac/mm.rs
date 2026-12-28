//! Mobility: which radios are here and which groups they listen to. EN 300 392-2 clause 16.

use super::bits::{BitReader, Short};
use super::elements::{Field, Optional};
use super::security::{EncryptionInfo, ciphering_parameters, security_downlink};
use super::subscriber::Party;

/// A message about the whereabouts of a radio: table 16.75.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mm {
    /// Keys and authentication, by type, 0 to 4. Not read.
    Security(u8),
    /// The network knows the radio now.
    Accepted(Accepted),
    /// The radio is asked to register again.
    Commanded(Option<EncryptionInfo>),
    /// The network does not take the radio.
    Rejected(Rejected),
    /// The network asks another one about the radio. With its full address.
    Proceeding(Party),
    /// The network changes the radio's groups.
    Groups(GroupChange),
    /// The network confirms groups the radio has chosen.
    GroupsConfirmed(GroupChange),
    /// Another message.
    Other(u8),
}

/// D-LOCATION UPDATE ACCEPT: table 16.11.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    /// How the registration came about.
    pub kind: Registration,
    /// The radio's identity, if the network gave it one here.
    pub ssi: Option<u32>,
    /// The groups it is now attached to or detached from.
    pub groups: Vec<GroupEntry>,
    /// What the message says about encryption.
    pub encryption: Option<EncryptionInfo>,
    /// It ended too early.
    pub truncated: bool,
}

/// Why a radio registered: table 16.68.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Registration {
    /// It came from another area.
    Roaming,
    /// For a short while.
    Temporary,
    /// Because it does so from time to time.
    Periodic,
    /// It was switched on.
    SwitchedOn,
    /// It continues a call or a service in a new cell.
    Restoration,
    /// It came from another network.
    Migrating,
    /// It was asked to.
    Demanded,
    /// It is disabled.
    Disabled,
}

impl Registration {
    const fn from_bits(value: u8) -> Self {
        match value {
            0 => Self::Roaming,
            1 => Self::Temporary,
            2 => Self::Periodic,
            3 => Self::SwitchedOn,
            4 => Self::Restoration,
            5 => Self::Migrating,
            6 => Self::Demanded,
            _ => Self::Disabled,
        }
    }
}

/// D-LOCATION UPDATE REJECT: table 16.13.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rejected {
    /// Table 16.81.
    pub cause: u8,
    /// What the message says about encryption.
    pub encryption: Option<EncryptionInfo>,
}

impl Rejected {
    /// The cause in words, for those that have any.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        match self.cause {
            1 => "unknown radio",
            2 => "radio not allowed",
            3 => "location area not allowed",
            4 => "unknown location area",
            5 => "network failure",
            6 => "congestion",
            7 => "forward registration failed",
            8 => "service not subscribed",
            9 => "mandatory element missing",
            10 => "inconsistent message",
            11 => "roaming not supported",
            12 => "migration not supported",
            13 => "radio has no encryption",
            14 => "encryption algorithm not supported",
            15 => "key type not available",
            16 => "key not available",
            18 => "encryption required",
            19 => "authentication failed",
            20 | 21 => "cell not allowed",
            _ => "reserved cause",
        }
    }
}

/// D-ATTACH/DETACH GROUP IDENTITY and its acknowledgement: tables 16.1 and 16.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupChange {
    /// Everything before is void: the radio has the groups in the list and no others.
    pub replaces_all: bool,
    /// The groups.
    pub groups: Vec<GroupEntry>,
    /// It ended too early.
    pub truncated: bool,
}

/// One group in a list: table 16.54.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GroupEntry {
    /// The group. Of a visiting group, the number it has in this network.
    pub group: Party,
    /// Attached, or detached.
    pub attached: bool,
}

/// Names of elements: table 16.95.
const SECURITY_DOWNLINK: u8 = 3;
const GROUP_ACCEPT: u8 = 5;
const GROUPS_DOWNLINK: u8 = 7;

impl Mm {
    /// Reads a message, after the discriminator.
    ///
    /// # Errors
    ///
    /// If a mandatory field is missing.
    pub fn parse(bits: &[u8]) -> Result<Self, Short> {
        let mut r = BitReader::new(bits);
        Ok(match r.small(4)? {
            security @ 0..=4 => Self::Security(security),
            5 => Self::Accepted(Accepted::parse(&mut r)?),
            6 => {
                // Whether the radio has to name its groups.
                r.flag()?;
                Self::Commanded(ciphering(&mut r)?)
            }
            7 => {
                r.take(3)?;
                let cause = r.small(5)?;
                let encryption = ciphering(&mut r)?;
                Self::Rejected(Rejected { cause, encryption })
            }
            9 => {
                let ssi = r.take(24)?;
                let network = Some(Party::network(r.take(24)?));
                Self::Proceeding(Party { ssi, network })
            }
            10 => {
                // A report is wanted, an acknowledgement is wanted.
                r.take(2)?;
                let replaces_all = r.flag()?;
                Self::Groups(GroupChange::parse(&mut r, replaces_all))
            }
            11 => {
                r.take(2)?;
                Self::GroupsConfirmed(GroupChange::parse(&mut r, false))
            }
            other => Self::Other(other),
        })
    }

    /// What the message says about encryption.
    #[must_use]
    pub const fn encryption(&self) -> Option<EncryptionInfo> {
        match self {
            Self::Accepted(accepted) => accepted.encryption,
            Self::Commanded(encryption) => *encryption,
            Self::Rejected(rejected) => rejected.encryption,
            _ => None,
        }
    }
}

fn ciphering(r: &mut BitReader<'_>) -> Result<Option<EncryptionInfo>, Short> {
    r.flag()?.then(|| ciphering_parameters(r)).transpose()
}

impl Accepted {
    fn parse(r: &mut BitReader<'_>) -> Result<Self, Short> {
        let kind = Registration::from_bits(r.small(3)?);
        // SSI, its network, subscriber class, energy saving, control channels.
        const FIELDS: [usize; 5] = [24, 24, 16, 14, 6];
        let optional = Optional::read(r, &FIELDS.map(Field::Bits));
        let mut truncated = optional.truncated;
        let mut groups = Vec::new();
        if let Some(mut nested) = optional.element(GROUP_ACCEPT) {
            // Table 16.55: accepted or not, reserved, and then elements like those of a message.
            if nested.take(2).is_ok() {
                let inner = Optional::read(&mut nested, &[]);
                truncated |= inner.truncated;
                read_groups(&inner, &mut groups, &mut truncated);
            }
        }
        Ok(Self {
            kind,
            ssi: optional.value(0),
            groups,
            encryption: optional
                .element(SECURITY_DOWNLINK)
                .and_then(security_downlink),
            truncated,
        })
    }
}

impl GroupChange {
    fn parse(r: &mut BitReader<'_>, replaces_all: bool) -> Self {
        let optional = Optional::read(r, &[]);
        let mut groups = Vec::new();
        let mut truncated = optional.truncated;
        read_groups(&optional, &mut groups, &mut truncated);
        Self {
            replaces_all,
            groups,
            truncated,
        }
    }
}

fn read_groups(optional: &Optional<'_>, groups: &mut Vec<GroupEntry>, truncated: &mut bool) {
    let Some(mut list) = optional.element(GROUPS_DOWNLINK) else {
        return;
    };
    let count = list.take(6).unwrap_or(0);
    for _ in 0..count {
        let Ok(entry) = read_group(&mut list) else {
            *truncated = true;
            break;
        };
        groups.push(entry);
    }
}

fn read_group(r: &mut BitReader<'_>) -> Result<GroupEntry, Short> {
    let attached = !r.flag()?;
    // Lifetime and class of usage, or the reason of the detachment.
    r.take(if attached { 5 } else { 2 })?;
    let kind = r.take(2)?;
    let mut group = Party {
        ssi: r.take(24)?,
        network: None,
    };
    if matches!(kind, 1 | 3) {
        group.network = Some(Party::network(r.take(24)?));
    }
    if kind == 3 {
        group = Party {
            ssi: r.take(24)?,
            network: None,
        };
    }
    Ok(GroupEntry { group, attached })
}
