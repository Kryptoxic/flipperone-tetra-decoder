//! Calls and short messages: EN 300 392-2 clause 14.

use super::bits::{BitReader, Short};
use super::elements::{Field, Optional};
use super::sds::{ShortData, Status};
use super::subscriber::Party;

/// A message of call control: table 14.66.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmce {
    /// About a call.
    Call(CallMessage),
    /// D-STATUS.
    Status {
        /// Who sent it.
        from: Option<Party>,
        /// What it says.
        status: Status,
    },
    /// D-SDS-DATA.
    ShortData {
        /// Who sent it.
        from: Option<Party>,
        /// What it says.
        data: ShortData,
    },
    /// Supplementary services and everything else, by type.
    Other(u8),
}

/// What a message about a call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallKind {
    /// The other side is ringing.
    Alert,
    /// The network works on it.
    Proceeding,
    /// The other side has answered.
    Connect,
    /// The network confirms an answer.
    ConnectAck,
    /// The network ends the call and waits for the radio.
    Disconnect,
    /// Something about it changed.
    Info,
    /// The call is over.
    Release,
    /// A new call, or one that is under way and announced again.
    Setup,
    /// The talker has stopped.
    TxCeased,
    /// The talker can go on after an interruption.
    TxContinue,
    /// Somebody may talk now.
    TxGranted,
    /// The talker has to wait.
    TxWait,
    /// Somebody else may talk now.
    TxInterrupt,
    /// The call goes on in this cell.
    Restore,
}

/// Whether the receiver of the message may talk: table 14.80.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Grant {
    /// Yes.
    Granted,
    /// No.
    NotGranted,
    /// Later.
    Queued,
    /// Somebody else may.
    ToAnother,
}

/// What kind of call it is: table 14.50.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Service {
    /// What is carried.
    pub traffic: Traffic,
    /// The users encrypt between themselves, whatever the network does.
    pub end_to_end_encrypted: bool,
    /// For whom it is.
    pub reach: Reach,
}

/// What a circuit carries: table 14.52.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Traffic {
    /// Speech in TETRA's own code.
    Speech,
    /// Speech in another code.
    OtherSpeech,
    /// Data.
    Data,
}

/// For whom a call is: table 14.54.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reach {
    /// Two radios.
    Individual,
    /// A group.
    Group,
    /// A group whose members confirm.
    AcknowledgedGroup,
    /// A group that only listens.
    Broadcast,
}

impl Service {
    fn read(r: &mut BitReader<'_>) -> Result<Self, Short> {
        let mode = r.take(3)?;
        let end_to_end_encrypted = r.flag()?;
        let reach = match r.take(2)? {
            0 => Reach::Individual,
            1 => Reach::Group,
            2 => Reach::AcknowledgedGroup,
            _ => Reach::Broadcast,
        };
        // The kind of speech, or the slots of a data circuit.
        let last = r.take(2)?;
        let traffic = match (mode, last) {
            (0, 0) => Traffic::Speech,
            (0, _) => Traffic::OtherSpeech,
            _ => Traffic::Data,
        };
        Ok(Self {
            traffic,
            end_to_end_encrypted,
            reach,
        })
    }
}

/// A message about a call. Fields that its kind does not have are `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallMessage {
    /// What it is.
    pub kind: CallKind,
    /// The call's number in this cell, 1 to 16383. 0 names no call.
    pub call: u16,
    /// Whether the receiver may talk.
    pub grant: Option<Grant>,
    /// What kind of call.
    pub service: Option<Service>,
    /// 0 to 15. 15 is an emergency.
    pub priority: Option<u8>,
    /// Who calls in a set-up, who talks in the others.
    pub party: Option<Party>,
    /// The users encrypt what is said now.
    pub end_to_end_encrypted: Option<bool>,
    /// Why it ended: table 14.55.
    pub cause: Option<u8>,
    /// The number the call has from now on.
    pub new_call: Option<u16>,
    /// It ended too early. What is here came before that.
    pub truncated: bool,
}

impl CallMessage {
    const fn new(kind: CallKind, call: u16) -> Self {
        Self {
            kind,
            call,
            grant: None,
            service: None,
            priority: None,
            party: None,
            end_to_end_encrypted: None,
            cause: None,
            new_call: None,
            truncated: false,
        }
    }
}

/// Table 14.55 in words.
#[must_use]
pub const fn cause_name(cause: u8) -> &'static str {
    match cause {
        0 => "no reason given",
        1 => "ended by a user",
        2 => "busy",
        3 => "not reachable",
        4 => "no encryption",
        5 => "congestion",
        6 => "not allowed",
        7 => "incompatible",
        8 => "service not available",
        9 => "pre-empted",
        10 => "invalid call identifier",
        11 => "rejected",
        12 => "radio not ready",
        13 => "timer expired",
        14 => "ended by the network",
        15 => "not acknowledged",
        16 => "unknown number",
        17 => "supplementary service",
        18 => "unknown external number",
        19 => "restoration failed",
        20 => "encryption required",
        21 => "second call not supported",
        22 => "same gateway",
        23 => "ended by a guest",
        _ => "reserved reason",
    }
}

const SHORT: Field = Field::Bits(6);

impl Cmce {
    /// Reads a message, after the discriminator.
    ///
    /// # Errors
    ///
    /// If a mandatory field is missing.
    pub fn parse(bits: &[u8]) -> Result<Self, Short> {
        let mut r = BitReader::new(bits);
        let kind = match r.small(5)? {
            0 => CallKind::Alert,
            1 => CallKind::Proceeding,
            2 => CallKind::Connect,
            3 => CallKind::ConnectAck,
            4 => CallKind::Disconnect,
            5 => CallKind::Info,
            6 => CallKind::Release,
            7 => CallKind::Setup,
            8 => {
                let from = Party::read(&mut r)?;
                let status = Status(r.take(16)? as u16);
                return Ok(Self::Status { from, status });
            }
            9 => CallKind::TxCeased,
            10 => CallKind::TxContinue,
            11 => CallKind::TxGranted,
            12 => CallKind::TxWait,
            13 => CallKind::TxInterrupt,
            14 => CallKind::Restore,
            15 => {
                let from = Party::read(&mut r)?;
                let data = ShortData::read(&mut r)?;
                return Ok(Self::ShortData { from, data });
            }
            other => return Ok(Self::Other(other)),
        };
        let mut message = CallMessage::new(kind, r.take(14)? as u16);
        message.read(&mut r)?;
        Ok(Self::Call(message))
    }
}

fn grant(r: &mut BitReader<'_>) -> Result<Option<Grant>, Short> {
    Ok(Some(match r.take(2)? {
        0 => Grant::Granted,
        1 => Grant::NotGranted,
        2 => Grant::Queued,
        _ => Grant::ToAnother,
    }))
}

impl CallMessage {
    /// Reads what comes after the call identifier.
    fn read(&mut self, r: &mut BitReader<'_>) -> Result<(), Short> {
        match self.kind {
            // Table 14.4.
            CallKind::Alert => {
                // Set-up timer, reserved, duplex, queued.
                r.slice(3 + 1 + 1 + 1)?;
                let optional = Optional::read(r, &[Field::Bits(8), SHORT]);
                self.take_service(&optional, 0);
            }
            // Table 14.7.
            CallKind::Connect => {
                // Time limit, hook, duplex.
                r.slice(4 + 1 + 1)?;
                self.grant = grant(r)?;
                // Permission to ask, ownership.
                r.slice(1 + 1)?;
                let fields = [Field::Bits(4), Field::Bits(8), Field::Bits(24), SHORT];
                let optional = Optional::read(r, &fields);
                self.priority = optional.value(0).map(|value| value as u8);
                self.take_service(&optional, 1);
            }
            // Table 14.8.
            CallKind::ConnectAck => {
                r.slice(4)?;
                self.grant = grant(r)?;
                r.flag()?;
                self.truncated = Optional::read(r, &[SHORT]).truncated;
            }
            // Tables 14.9 and 14.12.
            CallKind::Disconnect | CallKind::Release => {
                self.cause = Some(r.small(5)?);
                self.truncated = Optional::read(r, &[SHORT]).truncated;
            }
            // Table 14.15.
            CallKind::Setup => {
                r.slice(4 + 1 + 1)?;
                self.service = Some(Service::read(r)?);
                self.grant = grant(r)?;
                r.flag()?;
                self.priority = Some(r.small(4)?);
                let optional = Optional::read(r, &[SHORT, Field::Bits(24), Field::Party]);
                self.take_party(&optional, 2);
            }
            // Tables 14.16 and 14.17.
            CallKind::TxCeased => {
                r.flag()?;
                self.truncated = Optional::read(r, &[SHORT]).truncated;
            }
            CallKind::TxContinue => {
                r.slice(2)?;
                self.truncated = Optional::read(r, &[SHORT]).truncated;
            }
            // Tables 14.18 and 14.19.
            CallKind::TxGranted | CallKind::TxInterrupt => {
                self.grant = grant(r)?;
                r.flag()?;
                self.end_to_end_encrypted = Some(r.flag()?);
                r.flag()?;
                let optional = Optional::read(r, &[SHORT, Field::Party]);
                self.take_party(&optional, 1);
            }
            // Table 14.11. The call can get another number, and losing track of it would end it.
            CallKind::Info => {
                r.slice(1 + 1)?;
                self.take_new_call(&Optional::read(r, &INFO_FIELDS));
            }
            // Table 14.6.
            CallKind::Restore => {
                self.grant = grant(r)?;
                r.slice(1 + 1)?;
                let fields = [14, 4, 3, 9, 6].map(Field::Bits);
                self.take_new_call(&Optional::read(r, &fields));
            }
            // The number of the call is all that is needed.
            CallKind::Proceeding | CallKind::TxWait => {}
        }
        Ok(())
    }

    fn take_service(&mut self, optional: &Optional<'_>, index: usize) {
        self.truncated = optional.truncated;
        self.service = optional
            .field(index)
            .and_then(|mut field| Service::read(&mut field).ok());
    }

    fn take_party(&mut self, optional: &Optional<'_>, index: usize) {
        self.truncated = optional.truncated;
        self.party = optional
            .field(index)
            .and_then(|mut field| Party::read(&mut field).ok().flatten());
    }

    fn take_new_call(&mut self, optional: &Optional<'_>) {
        self.truncated = optional.truncated;
        self.new_call = optional.value(0).map(|value| value as u16);
    }
}

/// The elements of type 2 of D-INFO. Only the first is used, but the others tell where the message
/// ends.
const INFO_FIELDS: [Field; 10] = [
    Field::Bits(14),
    Field::Bits(4),
    Field::Bits(3),
    Field::Bits(1),
    Field::Bits(9),
    Field::Bits(3),
    Field::Bits(24),
    Field::Bits(6),
    Field::Bits(6),
    Field::Bits(6),
];
