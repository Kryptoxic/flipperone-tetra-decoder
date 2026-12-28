//! What is known about cells, carriers and calls, and how it changes.
//!
//! Pure state. Time comes only with the input, as the time since the capture began, so every
//! scenario can be repeated exactly.
//!
//! Three things have to be tied together: call control names a call, a channel allocation sends it to
//! a timeslot with a usage marker, and the slot shows that marker while its traffic goes by. Any of
//! them can be missing, because we may have come late or because a block was damaged.

use std::collections::BTreeMap;
use std::time::Duration;

use super::call::{Call, CallId, EndReason, Place, Reception, is_same_carrier};
use super::carrier::{Heard, Info};
use super::reader::{Body, Reader, Received};
use crate::lower_mac::channels::Usage;
use crate::lower_mac::downlink::{Channel, Identity};
use crate::mac::broadcast::Sysinfo;
use crate::mac::cmce::{CallKind, CallMessage, Cmce, Grant, Reach};
use crate::mac::mle::{Load, Neighbour, NetworkBroadcast, NetworkTime};
use crate::mac::mm::{GroupEntry, Mm, Registration};
use crate::mac::pdu::{Allocation, Direction, Target};
use crate::mac::sds::{self, Joiner, ShortData, Status};
use crate::mac::security::EncryptionInfo;
use crate::mac::subscriber::{Party, Subscriber};
use crate::phy::frequency::Link;

/// A slot that shows no more traffic for this long has no call.
const FREED_AFTER: Duration = Duration::from_secs(1);
/// A carrier without a single good block for this long is lost.
const LOST_AFTER: Duration = Duration::from_secs(5);
/// A call of which nothing is heard for this long is over. The network repeats the set-up of a
/// group call every few seconds for those who come late.
const NO_NEWS_AFTER: Duration = Duration::from_secs(60);
/// For this long after a call was told to be over, its traffic may still trickle in.
const LINGERS_FOR: Duration = Duration::from_secs(1);
/// For this long a call whose end was only concluded can turn out to go on.
const RESUMES_WITHIN: Duration = Duration::from_secs(10);
/// So many calls are kept for a cell. A carrier has three or four slots for them.
const MOST_CALLS: usize = 256;
/// So many cells are kept.
const MOST_CELLS: usize = 256;

/// The caller's number for a carrier that is being received.
pub type CarrierKey = u32;

/// What a session is fed with.
#[derive(Debug, Clone, Copy)]
pub enum Input<'a> {
    /// The part of the band that is being received, in Hz. Carriers outside are forgotten.
    Window {
        /// The lower edge.
        low_hz: f64,
        /// The upper edge.
        high_hz: f64,
    },
    /// A carrier is received at this frequency. Repeated when it is known better.
    Carrier {
        /// Which.
        carrier: CarrierKey,
        /// Its frequency in Hz, corrected as well as possible.
        hz: f64,
    },
    /// A block was heard.
    Block {
        /// On which carrier.
        carrier: CarrierKey,
        /// The cell that sends it, if that is known.
        identity: Option<Identity>,
        /// The block.
        heard: &'a Heard,
    },
    /// Nothing, but time goes by.
    Tick,
}

/// What a timeslot is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SlotUse {
    /// Not known.
    #[default]
    Unknown,
    /// Nobody uses it.
    Idle,
    /// Signalling.
    Control,
    /// Speech or data.
    Traffic {
        /// Whose.
        marker: u8,
        /// The call that goes with it.
        call: Option<CallId>,
    },
}

/// Something that somebody sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    /// A number with an agreed meaning.
    Status(Status),
    /// Data without a header.
    Data(Vec<u8>),
    /// Text, a location, or anything else with a protocol.
    Message(sds::Message),
}

/// What happened to a radio's registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Membership {
    /// The network accepted it, with these groups.
    Accepted(Registration, Vec<GroupEntry>),
    /// The network refused, for this reason.
    Rejected(&'static str),
    /// Its groups change.
    Groups {
        /// These are all of them.
        replaces_all: bool,
        /// Which.
        groups: Vec<GroupEntry>,
    },
}

/// What changed.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A cell was found, or something about it changed.
    Cell(Box<Cell>),
    /// A carrier belongs to a cell.
    CarrierFound {
        /// Which.
        carrier: CarrierKey,
        /// Its frequency.
        hz: f64,
        /// Its cell.
        cell: Identity,
    },
    /// A carrier has not been heard for a while.
    CarrierLost {
        /// Which.
        carrier: CarrierKey,
        /// Its frequency.
        hz: f64,
    },
    /// A timeslot is used differently.
    Slot {
        /// The carrier.
        carrier: CarrierKey,
        /// 1 to 4.
        timeslot: u8,
        /// For what.
        used: SlotUse,
    },
    /// A call was heard of for the first time.
    CallStarted(Box<Call>),
    /// More is known about a call, or it moved.
    CallChanged(Box<Call>),
    /// Somebody else talks, or nobody.
    Talker {
        /// Where: all about the call.
        call: Box<Call>,
        /// Who. `None` in a pause.
        who: Option<Party>,
    },
    /// A call is over.
    CallEnded {
        /// All that was known of it.
        call: Box<Call>,
        /// Why.
        reason: EndReason,
    },
    /// A message was sent.
    Message {
        /// In which cell.
        cell: Identity,
        /// By whom.
        from: Option<Party>,
        /// To whom.
        to: Option<Subscriber>,
        /// What.
        content: Content,
    },
    /// A radio registered, was refused, or changed its groups.
    Registration {
        /// In which cell.
        cell: Identity,
        /// The radio.
        radio: Option<Subscriber>,
        /// What happened.
        what: Membership,
    },
}

/// What a cell told about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// Its network and colour code.
    pub identity: Identity,
    /// Its broadcast, without the part that changes all the time.
    pub sysinfo: Option<Sysinfo>,
    /// The cells around it.
    pub neighbours: Vec<Neighbour>,
    /// How busy it is.
    pub load: Option<Load>,
    /// Its clock, and when that was heard.
    pub time: Option<(NetworkTime, Duration)>,
    /// Which encryption it told a radio to use. From clear registrations only: nothing else names
    /// the algorithm.
    pub encryption: Option<EncryptionInfo>,
    /// It sent something encrypted, whatever it says about its services. No event tells of this.
    pub encrypts: bool,
}

#[derive(Debug, Clone)]
struct ActiveCall {
    call: Call,
    /// The number of the other half of a call between two radios, which can have its own.
    second_number: Option<u16>,
    /// Last sign of life.
    last_heard: Duration,
    /// Its marker was seen in its slot.
    is_on_air: bool,
}

/// A call that ended not long ago, as far as could be concluded.
#[derive(Debug, Clone)]
struct Past {
    call: Call,
    at: Duration,
}

#[derive(Debug)]
struct CellState {
    about: Cell,
    calls: Vec<ActiveCall>,
    past: Vec<Past>,
    /// Channels that a call has left for certain, and when.
    left: Vec<(Place, Duration)>,
    parts: Joiner<(Option<Party>, Option<Subscriber>)>,
    /// Channels that were given to somebody without call control: which address goes with which
    /// marker.
    reserved: Vec<(Place, Option<Subscriber>, bool, Duration)>,
    last_heard: Duration,
}

#[derive(Debug, Default)]
struct Slot {
    used: SlotUse,
    /// An unknown marker, seen once. A wrong one is not rare: the code of the AACH is short.
    doubt: Option<Usage>,
    /// Since when the traffic of its call is missing.
    missing_since: Option<Duration>,
}

#[derive(Debug)]
struct CarrierState {
    hz: f64,
    cell: Option<Identity>,
    reader: Reader,
    slots: [Slot; 4],
    /// Last good block.
    last_good: Option<Duration>,
}

/// Follows everything that is heard.
#[derive(Debug, Default)]
pub struct Session {
    window: Option<(f64, f64)>,
    carriers: BTreeMap<CarrierKey, CarrierState>,
    cells: Vec<CellState>,
    calls_so_far: u64,
}

impl CellState {
    fn new(identity: Identity, at: Duration) -> Self {
        Self {
            about: Cell {
                identity,
                sysinfo: None,
                neighbours: Vec::new(),
                load: None,
                time: None,
                encryption: None,
                encrypts: false,
            },
            calls: Vec::new(),
            past: Vec::new(),
            left: Vec::new(),
            parts: Joiner::default(),
            reserved: Vec::new(),
            last_heard: at,
        }
    }
}

fn is_same_hz(a: Option<f64>, b: Option<f64>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if is_same_carrier(a, b))
}

fn overlap(a: &Place, b: &Place) -> bool {
    a.slots & b.slots != 0 && is_same_hz(a.hz, b.hz)
}

/// Where a message was heard: carrier and timeslot.
#[derive(Clone, Copy)]
struct Spot {
    hz: f64,
    timeslot: u8,
}

impl Spot {
    fn is_in(self, place: &Place) -> bool {
        place.has_slot(self.timeslot) && is_same_hz(place.hz, Some(self.hz))
    }
}

impl Session {
    /// Starts with no knowledge.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The cells heard so far.
    pub fn cells(&self) -> impl Iterator<Item = &Cell> {
        self.cells.iter().map(|cell| &cell.about)
    }

    /// The calls that are going on, in the order they were heard of.
    pub fn calls(&self) -> impl Iterator<Item = &Call> {
        self.cells
            .iter()
            .flat_map(|cell| cell.calls.iter().map(|active| &active.call))
    }

    /// The use of a timeslot, 1 to 4, of a carrier.
    #[must_use]
    pub fn slot(&self, carrier: CarrierKey, timeslot: u8) -> SlotUse {
        self.carriers
            .get(&carrier)
            .and_then(|carrier| carrier.slots.get(usize::from(timeslot).wrapping_sub(1)))
            .map_or(SlotUse::Unknown, |slot| slot.used)
    }

    /// The message reader of a carrier, for its figures.
    #[must_use]
    pub fn reader(&self, carrier: CarrierKey) -> Option<&Reader> {
        self.carriers.get(&carrier).map(|carrier| &carrier.reader)
    }

    /// Takes in what was heard at `at`, the time since the capture began. Returns what changed.
    /// Time alone can end a call, so there may be news whatever the input is.
    #[must_use]
    pub fn apply(&mut self, at: Duration, input: Input<'_>) -> Vec<Event> {
        let mut out = Vec::new();
        match input {
            Input::Window { low_hz, high_hz } => self.set_window(low_hz, high_hz),
            Input::Carrier { carrier, hz } => {
                let state = self
                    .carriers
                    .entry(carrier)
                    .or_insert_with(|| CarrierState {
                        hz,
                        cell: None,
                        reader: Reader::new(),
                        slots: Default::default(),
                        last_good: None,
                    });
                state.hz = hz;
            }
            Input::Block {
                carrier,
                identity,
                heard,
            } => self.block(at, carrier, identity, heard, &mut out),
            Input::Tick => {}
        }
        self.expire(at, &mut out);
        out
    }

    /// Ends all calls and forgets everything but how many there were, so that no number is given
    /// twice.
    #[must_use]
    pub fn reset(&mut self, at: Duration) -> Vec<Event> {
        let mut out = Vec::new();
        for cell in 0..self.cells.len() {
            self.end_where(cell, at, EndReason::NotListening, &mut out, |_| true);
        }
        *self = Self {
            calls_so_far: self.calls_so_far,
            ..Self::default()
        };
        out
    }

    fn set_window(&mut self, low_hz: f64, high_hz: f64) {
        self.window = Some((low_hz, high_hz));
        self.carriers
            .retain(|_, carrier| carrier.hz >= low_hz && carrier.hz <= high_hz);
        for active in self.cells.iter_mut().flat_map(|cell| &mut cell.calls) {
            if let Some(place) = &mut active.call.place {
                place.reception = reception(self.window, place.hz);
            }
        }
    }

    fn block(
        &mut self,
        at: Duration,
        key: CarrierKey,
        identity: Option<Identity>,
        heard: &Heard,
        out: &mut Vec<Event>,
    ) {
        let Some(carrier) = self.carriers.get_mut(&key) else {
            return;
        };
        // The AACH has only a short code, and noise passes it now and then.
        if heard.decoded.channel != Channel::Aach && heard.decoded.check() == Some(true) {
            carrier.last_good = Some(at);
        }
        let Some(identity) = identity else { return };
        if carrier.cell != Some(identity) {
            carrier.cell = Some(identity);
            carrier.reader.forget();
            carrier.slots = Default::default();
            out.push(Event::CarrierFound {
                carrier: key,
                hz: carrier.hz,
                cell: identity,
            });
        }
        let cell = self.enter_cell(identity, at, out);
        self.cells[cell].last_heard = at;
        match heard.info {
            Some(Info::Sysinfo(sysinfo)) => {
                let about = &mut self.cells[cell].about;
                let known = about.sysinfo.and_then(|known| known.security);
                let mut settings = sysinfo.settings();
                settings.security = sysinfo.security.or(known);
                if about.sysinfo != Some(settings) {
                    about.sysinfo = Some(settings);
                    out.push(Event::Cell(Box::new(about.clone())));
                }
            }
            Some(Info::Bsch(_)) | None => {}
        }
        if !heard.time_known {
            // Which timeslot this is cannot be told yet.
            return;
        }
        if heard.decoded.channel == Channel::Aach
            && let Some(usage) = heard.usage()
        {
            self.slot_used(at, key, cell, heard.time.slot_number, usage, out);
        }
        let Some(carrier) = self.carriers.get_mut(&key) else {
            return;
        };
        let hz = carrier.hz;
        let mut messages = Vec::new();
        carrier
            .reader
            .read(at, heard, &mut |message| messages.push(message));
        for message in messages {
            let spot = Spot {
                hz,
                timeslot: message.timeslot,
            };
            self.message(at, cell, spot, message, out);
        }
    }

    fn enter_cell(&mut self, identity: Identity, at: Duration, out: &mut Vec<Event>) -> usize {
        let known = |cell: &CellState| cell.about.identity == identity;
        if let Some(index) = self.cells.iter().position(known) {
            return index;
        }
        if self.cells.len() == MOST_CELLS {
            // The one not heard for longest. It has no calls any more, or they are long dead.
            let oldest = (0..self.cells.len()).min_by_key(|&i| self.cells[i].last_heard);
            if let Some(index) = oldest {
                self.end_where(index, at, EndReason::NoNews, out, |_| true);
                self.cells.remove(index);
            }
        }
        self.cells.push(CellState::new(identity, at));
        let index = self.cells.len() - 1;
        out.push(Event::Cell(Box::new(self.cells[index].about.clone())));
        index
    }

    /// An AACH told the use of a slot.
    fn slot_used(
        &mut self,
        at: Duration,
        key: CarrierKey,
        cell: usize,
        timeslot: u8,
        usage: Usage,
        out: &mut Vec<Event>,
    ) {
        let Some(carrier) = self.carriers.get_mut(&key) else {
            return;
        };
        let spot = Spot {
            hz: carrier.hz,
            timeslot,
        };
        let slot = &mut carrier.slots[usize::from(timeslot.wrapping_sub(1) & 3)];
        let is_second_time = slot.doubt.replace(usage) == Some(usage);
        let marker = match usage {
            Usage::Traffic(marker) => marker,
            other => {
                let used = if other == Usage::Unallocated {
                    SlotUse::Idle
                } else {
                    SlotUse::Control
                };
                if let SlotUse::Traffic { .. } = slot.used
                    && !is_second_time
                {
                    slot.missing_since.get_or_insert(at);
                    return;
                }
                slot.missing_since.get_or_insert(at);
                if slot.used != used {
                    slot.used = used;
                    out.push(Event::Slot {
                        carrier: key,
                        timeslot,
                        used,
                    });
                }
                return;
            }
        };
        let cell_state = &mut self.cells[cell];
        let of_marker = |active: &&mut ActiveCall| {
            let place = active.call.place.as_ref();
            place.is_some_and(|p| spot.is_in(p) && p.marker.is_none_or(|m| m == marker))
        };
        let call = if let Some(active) = cell_state.calls.iter_mut().find(of_marker) {
            let is_told = active
                .call
                .place
                .is_some_and(|place| place.marker.is_some());
            if !is_told && !is_second_time {
                return;
            }
            active.last_heard = at;
            active.is_on_air = true;
            if let Some(place) = &mut active.call.place {
                place.marker = Some(marker);
            }
            Some(active.call.id)
        } else {
            let lingers = cell_state.left.iter().any(|(place, since)| {
                at.saturating_sub(*since) < LINGERS_FOR
                    && spot.is_in(place)
                    && place.marker.is_none_or(|m| m == marker)
            });
            if lingers || !is_second_time {
                return;
            }
            // Traffic of a call that is not known: we came late, or could not read the allocation.
            Some(self.anonymous(at, cell, spot, marker, out))
        };
        let Some(carrier) = self.carriers.get_mut(&key) else {
            return;
        };
        let slot = &mut carrier.slots[usize::from(timeslot.wrapping_sub(1) & 3)];
        slot.missing_since = None;
        let used = SlotUse::Traffic { marker, call };
        if slot.used != used {
            slot.used = used;
            out.push(Event::Slot {
                carrier: key,
                timeslot,
                used,
            });
        }
    }

    /// Starts a call of which only the traffic is known.
    fn anonymous(
        &mut self,
        at: Duration,
        cell: usize,
        spot: Spot,
        marker: u8,
        out: &mut Vec<Event>,
    ) -> CallId {
        self.end_where(cell, at, EndReason::OtherTraffic, out, |active| {
            active.call.place.is_some_and(|place| spot.is_in(&place))
        });
        let place = Place {
            hz: Some(spot.hz),
            slots: 1 << (spot.timeslot - 1),
            marker: Some(marker),
            reception: reception(self.window, Some(spot.hz)),
        };
        let state = &mut self.cells[cell];
        let before = state.past.iter().rposition(|past| {
            let place = past.call.place;
            place.is_some_and(|p| spot.is_in(&p) && p.marker == Some(marker))
        });
        let mut call = self.blank(cell, at);
        let state = &mut self.cells[cell];
        if let Some(index) = before {
            let past = state.past.remove(index);
            call = Call {
                id: call.id,
                resumes: Some(past.call.id),
                talker: None,
                ..past.call
            };
        }
        call.place = Some(place);
        let of_marker = |(p, ..): &(Place, Option<Subscriber>, bool, Duration)| {
            spot.is_in(p) && p.marker.is_none_or(|m| m == marker)
        };
        if let Some(index) = state.reserved.iter().position(of_marker) {
            let (_, to, encrypted, _) = state.reserved.remove(index);
            call.to = call.to.or(to);
            call.air_encrypted = Some(encrypted);
        }
        let id = call.id;
        state.calls.push(ActiveCall {
            call: call.clone(),
            second_number: None,
            last_heard: at,
            is_on_air: true,
        });
        out.push(Event::CallStarted(Box::new(call)));
        id
    }

    fn blank(&mut self, cell: usize, at: Duration) -> Call {
        self.calls_so_far += 1;
        Call {
            id: CallId(self.calls_so_far),
            cell: self.cells[cell].about.identity,
            number: None,
            reach: None,
            to: None,
            caller: None,
            talker: None,
            traffic: None,
            priority: None,
            air_encrypted: None,
            end_to_end_encrypted: None,
            place: None,
            since: at,
            resumes: None,
        }
    }

    fn message(
        &mut self,
        at: Duration,
        cell: usize,
        spot: Spot,
        message: Received,
        out: &mut Vec<Event>,
    ) {
        let to = match message.target {
            Some(Target::Subscriber(who)) => Some(who),
            _ => None,
        };
        let place = message
            .allocation
            .and_then(|allocation| self.place(cell, spot, &allocation, message.usage_marker));
        let identity = self.cells[cell].about.identity;
        match message.body {
            Body::CallControl(Cmce::Call(call)) => {
                let moves = message.allocation.is_some_and(|a| !is_uplink(&a));
                let header = Header {
                    to,
                    spot,
                    moves,
                    place,
                };
                self.call_control(at, cell, &header, &call, out);
                return;
            }
            Body::Encrypted => {
                self.cells[cell].about.encrypts = true;
                self.encrypted(cell, spot, to, message.usage_marker, out);
            }
            Body::CallControl(Cmce::Status { from, status }) if !message.repeated => {
                out.push(Event::Message {
                    cell: identity,
                    from,
                    to,
                    content: Content::Status(status),
                });
            }
            Body::CallControl(Cmce::ShortData { from, data }) if !message.repeated => {
                let content = match data {
                    ShortData::Fixed(octets) => Some(Content::Data(octets)),
                    ShortData::Message(message) => match message.body {
                        sds::Body::Part(_) => {
                            let parts = &mut self.cells[cell].parts;
                            parts.add((from, to), &message).map(Content::Message)
                        }
                        _ => Some(Content::Message(message)),
                    },
                };
                if let Some(content) = content {
                    out.push(Event::Message {
                        cell: identity,
                        from,
                        to,
                        content,
                    });
                }
            }
            Body::Mobility(mobility) if !message.repeated => {
                self.mobility(cell, to, mobility, out);
            }
            Body::Broadcast(broadcast) => self.broadcast(at, cell, broadcast, out),
            Body::UserSignal => self.user_signal(cell, spot, out),
            _ => {}
        }
        // A channel for something that is not a call yet, as far as we know.
        if let Some(place) = place.filter(|place| place.slots != 0) {
            let reserved = &mut self.cells[cell].reserved;
            reserved.retain(|(other, ..)| !overlap(other, &place));
            reserved.push((place, to, message.encrypted, at));
        }
    }

    /// The channel an allocation speaks of. `None` for the common control channel, and for one that
    /// is of no use here.
    fn place(
        &self,
        cell: usize,
        spot: Spot,
        allocation: &Allocation,
        marker: Option<u8>,
    ) -> Option<Place> {
        if allocation.slots == 0 || allocation.cell_change || is_uplink(allocation) {
            return None;
        }
        let main = self.cells[cell].about.sysinfo.and_then(|s| s.main_carrier);
        let hz = allocation
            .plan(main.as_ref())
            .and_then(|plan| plan.frequency_hz(Link::Downlink));
        // The measured frequency, if it is the carrier this came from.
        let hz = if is_same_hz(hz, Some(spot.hz)) {
            Some(spot.hz)
        } else {
            hz
        };
        Some(Place {
            hz,
            slots: allocation.slots,
            marker,
            reception: reception(self.window, hz),
        })
    }

    /// An encrypted message came. In a timeslot with traffic it tells who that is for.
    fn encrypted(
        &mut self,
        cell: usize,
        spot: Spot,
        to: Option<Subscriber>,
        marker: Option<u8>,
        out: &mut Vec<Event>,
    ) {
        let here = |active: &&mut ActiveCall| {
            active.is_on_air
                && active.call.place.is_some_and(|place| {
                    spot.is_in(&place) && marker.is_none_or(|m| Some(m) == place.marker)
                })
        };
        let Some(active) = self.cells[cell].calls.iter_mut().find(here) else {
            return;
        };
        let before = active.call.clone();
        // On a clear channel other signalling may be encrypted, so this does not undo what an
        // allocation has said: EN 300 392-7 clause 6.7.1.3.
        // One with a usage marker assigns the traffic, and so it does say it.
        if active.call.air_encrypted.is_none() || marker.is_some() {
            active.call.air_encrypted = Some(true);
        }
        if active.call.air_encrypted == Some(true) && active.call.to.is_none() {
            active.call.to = to;
        }
        if active.call != before {
            out.push(Event::CallChanged(Box::new(active.call.clone())));
        }
    }

    /// Radios spoke to each other in the slot of a call. That is how they keep encryption of their own in step. Unless
    /// call control said that there is none, it is taken to be on.
    fn user_signal(&mut self, cell: usize, spot: Spot, out: &mut Vec<Event>) {
        let here = |active: &&mut ActiveCall| {
            active.is_on_air && active.call.place.is_some_and(|place| spot.is_in(&place))
        };
        if let Some(active) = self.cells[cell].calls.iter_mut().find(here)
            && active.call.end_to_end_encrypted.is_none()
        {
            active.call.end_to_end_encrypted = Some(true);
            out.push(Event::CallChanged(Box::new(active.call.clone())));
        }
    }

    fn mobility(
        &mut self,
        cell: usize,
        to: Option<Subscriber>,
        mobility: Mm,
        out: &mut Vec<Event>,
    ) {
        let about = &mut self.cells[cell].about;
        if let Some(encryption) = mobility.encryption()
            && about.encryption != Some(encryption)
        {
            about.encryption = Some(encryption);
            out.push(Event::Cell(Box::new(about.clone())));
        }
        let what = match mobility {
            Mm::Accepted(accepted) => Membership::Accepted(accepted.kind, accepted.groups),
            Mm::Rejected(rejected) => Membership::Rejected(rejected.reason()),
            Mm::Groups(change) | Mm::GroupsConfirmed(change) if !change.groups.is_empty() => {
                Membership::Groups {
                    replaces_all: change.replaces_all,
                    groups: change.groups,
                }
            }
            _ => return,
        };
        out.push(Event::Registration {
            cell: about.identity,
            radio: to,
            what,
        });
    }

    fn broadcast(
        &mut self,
        at: Duration,
        cell: usize,
        broadcast: NetworkBroadcast,
        out: &mut Vec<Event>,
    ) {
        let about = &mut self.cells[cell].about;
        let mut changed = about.load.replace(broadcast.load) != Some(broadcast.load);
        if let Some(time) = broadcast.time {
            changed |= about.time.replace((time, at)).is_none();
        }
        if let Some(neighbours) = broadcast.neighbours
            && !broadcast.truncated
            && about.neighbours != neighbours
        {
            about.neighbours = neighbours;
            changed = true;
        }
        if changed {
            out.push(Event::Cell(Box::new(about.clone())));
        }
    }

    /// Which call a message is about.
    ///
    /// The number alone does not say it. It is the same for all members of a group, but the network
    /// gives it to another call at once when one is over, and we may have missed that. And in a
    /// group call the one who talks is addressed by its own number.
    fn find(&self, cell: usize, header: &Header, message: &CallMessage) -> Option<usize> {
        let calls = &self.cells[cell].calls;
        let to_ssi = header.to.and_then(Subscriber::ssi);
        let is_setup = message.kind == CallKind::Setup;
        let numbered = |active: &ActiveCall| {
            message.call != 0
                && (active.call.number == Some(message.call)
                    || active.second_number == Some(message.call))
        };
        // An allocation says which channel the message is about, otherwise it is the one it came on.
        let on_channel = |active: &ActiveCall| {
            active.call.place.is_some_and(|place| match header.place {
                Some(new) => {
                    overlap(&new, &place) && (new.marker == place.marker || new.marker.is_none())
                }
                None => active.is_on_air && header.spot.is_in(&place),
            })
        };
        let is_party = |active: &ActiveCall| {
            let is = |party: Option<Party>| party.is_some_and(|party| Some(party.ssi) == to_ssi);
            is(active.call.caller) || is(active.call.talker)
        };
        let by = |test: &dyn Fn(&ActiveCall) -> bool| calls.iter().position(test);
        by(&|active| numbered(active) && header.to.is_some() && active.call.to == header.to)
            .or_else(|| {
                by(&|active| {
                    let call = &active.call;
                    if !numbered(active) {
                        return false;
                    }
                    let is_group = message.service.map(|s| s.reach != Reach::Individual);
                    if is_group.is_some() && call.reach.is_some() && is_group != call.is_group() {
                        return false;
                    }
                    if is_setup {
                        // For somebody else with the same number it is another call.
                        return call.to.is_none()
                            && call.caller.is_none_or(|caller| {
                                message.party.is_none_or(|party| party.ssi == caller.ssi)
                            });
                    }
                    header.to.is_none()
                        || call.to.is_none()
                        || is_party(active)
                        || call.is_group() != Some(true)
                        // Only a single radio is told that it may talk.
                        || message.grant == Some(Grant::Granted)
                        || on_channel(active)
                })
            })
            // A call that was only known by its traffic.
            .or_else(|| by(&|active| active.call.number.is_none() && on_channel(active)))
            // The two halves of a call between two radios can have different numbers.
            .or_else(|| {
                by(&|active| {
                    let party = message.party.map(|party| Subscriber::Clear(party.ssi));
                    let related = is_party(active)
                        || (header.to.is_some() && active.call.to == header.to)
                        || (party.is_some() && active.call.to == party);
                    active.call.reach == Some(Reach::Individual)
                        && active.second_number.is_none()
                        && related
                        && on_channel(active)
                })
            })
    }

    fn call_control(
        &mut self,
        at: Duration,
        cell: usize,
        header: &Header,
        message: &CallMessage,
        out: &mut Vec<Event>,
    ) {
        use CallKind as K;
        let found = self.find(cell, header, message);
        if let (K::Release | K::Disconnect, Some(cause)) = (message.kind, message.cause) {
            let Some(index) = found else { return };
            let call = &self.cells[cell].calls[index].call;
            let to_one = call.is_group() == Some(true)
                && header.to.is_some()
                && call.to != header.to
                && !header.to.is_some_and(Subscriber::is_everybody);
            if to_one && call.to.is_some() {
                // Only this radio leaves the group call.
                return;
            }
            let reason = if message.kind == K::Release {
                EndReason::Released(cause)
            } else {
                EndReason::Disconnected(cause)
            };
            let id = call.id;
            self.end_where(cell, at, reason, out, |active| active.call.id == id);
            return;
        }
        let index = match found {
            Some(index) => index,
            None => {
                let begins = matches!(
                    message.kind,
                    K::Setup | K::Connect | K::ConnectAck | K::TxGranted | K::Restore
                );
                if !begins || message.call == 0 {
                    return;
                }
                self.begin(at, cell, header, message, out)
            }
        };
        let is_new = found.is_none();
        let active = &mut self.cells[cell].calls[index];
        active.last_heard = at;
        let before = active.call.clone();
        let speaks_for_channel = header.place.is_some()
            || active
                .call
                .place
                .is_some_and(|place| header.spot.is_in(&place));
        if speaks_for_channel {
            // This came in clear, so the traffic is: EN 300 392-7 clause 6.7.1.3.
            active.call.air_encrypted = Some(false);
        }
        learn(active, header, message);
        let mut left = None;
        if header.moves {
            // Without a place it is sent to the common control channel, or away.
            let place = header.place.map(|new| match before.place {
                // Told again. The frequency is a measurement, and never quite the same.
                Some(old)
                    if is_same_hz(new.hz, old.hz)
                        && (new.slots, new.marker, new.reception)
                            == (old.slots, old.marker, old.reception) =>
                {
                    old
                }
                // The same channel, told without its marker.
                Some(old) if overlap(&new, &old) && new.marker.is_none() => Place {
                    marker: old.marker,
                    ..new
                },
                _ => new,
            });
            active.call.place = place;
            if before.place.is_none_or(|old| {
                place.is_none_or(|new| !overlap(&old, &new) || old.marker != new.marker)
            }) {
                active.is_on_air = false;
                left = before.place;
            }
        }
        let call = active.call.clone();
        // Its traffic may trickle in there for a moment.
        self.cells[cell].left.extend(left.map(|place| (place, at)));
        if let Some(place) = call.place.filter(|_| header.moves) {
            let id = call.id;
            self.end_where(cell, at, EndReason::Reallocated, out, |other| {
                other.call.id != id && other.call.place.is_some_and(|old| overlap(&old, &place))
            });
            self.cells[cell]
                .reserved
                .retain(|(other, ..)| !overlap(other, &place));
        }
        if is_new {
            out.push(Event::CallStarted(Box::new(call)));
            return;
        }
        let talker = call.talker;
        let changed = Call {
            talker: before.talker,
            ..call.clone()
        } != before;
        if changed {
            out.push(Event::CallChanged(Box::new(call.clone())));
        }
        if talker != before.talker {
            out.push(Event::Talker {
                call: Box::new(call),
                who: talker,
            });
        }
    }

    /// Makes room and enters a call that was not known.
    fn begin(
        &mut self,
        at: Duration,
        cell: usize,
        header: &Header,
        message: &CallMessage,
        out: &mut Vec<Event>,
    ) -> usize {
        if self.cells[cell].calls.len() >= MOST_CALLS {
            let calls = self.cells[cell].calls.iter();
            if let Some(id) = calls.min_by_key(|a| a.last_heard).map(|a| a.call.id) {
                self.end_where(cell, at, EndReason::NoNews, out, |a| a.call.id == id);
            }
        }
        let mut call = self.blank(cell, at);
        let state = &mut self.cells[cell];
        let before = state.past.iter().rposition(|past| {
            past.call.number == Some(message.call)
                && (header.to.is_none() || past.call.to == header.to)
        });
        if let Some(index) = before {
            let past = state.past.remove(index);
            call = Call {
                id: call.id,
                resumes: Some(past.call.id),
                talker: None,
                // Where it is now, only its traffic or an allocation says.
                place: past.call.place.filter(|_| header.place.is_none()),
                ..past.call
            };
        }
        state.calls.push(ActiveCall {
            call,
            second_number: None,
            last_heard: at,
            is_on_air: false,
        });
        state.calls.len() - 1
    }

    /// Ends the calls of a cell that `which` picks.
    fn end_where(
        &mut self,
        cell: usize,
        at: Duration,
        reason: EndReason,
        out: &mut Vec<Event>,
        which: impl Fn(&ActiveCall) -> bool,
    ) {
        let state = &mut self.cells[cell];
        let mut index = 0;
        while index < state.calls.len() {
            if !which(&state.calls[index]) {
                index += 1;
                continue;
            }
            let call = state.calls.remove(index).call;
            if reason.is_certain() {
                state.left.extend(call.place.map(|place| (place, at)));
            } else {
                let call = call.clone();
                state.past.push(Past { call, at });
            }
            for slot in self.carriers.values_mut().flat_map(|c| &mut c.slots) {
                if let SlotUse::Traffic { call: of, .. } = &mut slot.used
                    && *of == Some(call.id)
                {
                    *of = None;
                }
            }
            out.push(Event::CallEnded {
                call: Box::new(call),
                reason,
            });
        }
    }

    /// Ends what has gone quiet.
    fn expire(&mut self, at: Duration, out: &mut Vec<Event>) {
        for index in 0..self.cells.len() {
            self.expire_calls(index, at, out);
            let state = &mut self.cells[index];
            state
                .past
                .retain(|past| at.saturating_sub(past.at) < RESUMES_WITHIN);
            state
                .left
                .retain(|(_, since)| at.saturating_sub(*since) < LINGERS_FOR);
            state
                .reserved
                .retain(|(.., since)| at.saturating_sub(*since) < RESUMES_WITHIN);
        }
        for (&key, carrier) in &mut self.carriers {
            let Some(last) = carrier.last_good else {
                continue;
            };
            if at.saturating_sub(last) < LOST_AFTER {
                continue;
            }
            carrier.last_good = None;
            carrier.cell = None;
            carrier.reader.forget();
            carrier.slots = Default::default();
            out.push(Event::CarrierLost {
                carrier: key,
                hz: carrier.hz,
            });
        }
    }

    fn expire_calls(&mut self, cell: usize, at: Duration, out: &mut Vec<Event>) {
        let identity = self.cells[cell].about.identity;
        let mut ended = Vec::new();
        for active in &self.cells[cell].calls {
            let place = active.call.place.filter(|_| active.is_on_air);
            let carrier = place.and_then(|place| {
                self.carriers.values().find(|carrier| {
                    carrier.cell == Some(identity) && is_same_hz(place.hz, Some(carrier.hz))
                })
            });
            if let (Some(place), Some(carrier)) = (place, carrier) {
                let is_lost = carrier
                    .last_good
                    .is_none_or(|last| at.saturating_sub(last) >= LOST_AFTER);
                if is_lost {
                    ended.push((active.call.id, EndReason::CarrierLost));
                    continue;
                }
                let is_free = (1..=4).filter(|&slot| place.has_slot(slot)).all(|slot| {
                    carrier.slots[usize::from(slot) - 1]
                        .missing_since
                        .is_some_and(|since| at.saturating_sub(since) >= FREED_AFTER)
                });
                if is_free {
                    ended.push((active.call.id, EndReason::SlotFreed));
                    continue;
                }
            }
            if at.saturating_sub(active.last_heard) >= NO_NEWS_AFTER {
                ended.push((active.call.id, EndReason::NoNews));
            }
        }
        for (id, reason) in ended {
            self.end_where(cell, at, reason, out, |active| active.call.id == id);
        }
    }
}

/// What came with a message of call control.
struct Header {
    to: Option<Subscriber>,
    spot: Spot,
    /// There was an allocation for the downlink.
    moves: bool,
    place: Option<Place>,
}

fn is_uplink(allocation: &Allocation) -> bool {
    allocation.direction == Direction::Uplink
}

fn reception(window: Option<(f64, f64)>, hz: Option<f64>) -> Reception {
    match (window, hz) {
        (_, None) => Reception::Unknown,
        (Some((low, high)), Some(hz)) if hz < low || hz > high => Reception::Outside,
        _ => Reception::Within,
    }
}

/// Fills in what a message says about its call.
fn learn(active: &mut ActiveCall, header: &Header, message: &CallMessage) {
    use CallKind as K;
    let call = &mut active.call;
    if call.number.is_some_and(|number| number != message.call) {
        if active.second_number != Some(message.call) {
            active.second_number = Some(message.call);
        }
    } else {
        call.number = Some(message.call);
    }
    if let Some(new) = message.new_call.filter(|&new| new != 0) {
        call.number = Some(new);
        active.second_number = None;
    }
    if let Some(service) = message.service {
        call.reach = Some(service.reach);
        call.traffic = Some(service.traffic);
        call.end_to_end_encrypted = Some(service.end_to_end_encrypted);
    }
    if let Some(encrypted) = message.end_to_end_encrypted {
        call.end_to_end_encrypted = Some(encrypted);
    }
    call.priority = message.priority.or(call.priority);
    let me = header
        .to
        .and_then(Subscriber::ssi)
        .map(|ssi| Party { ssi, network: None });
    let is_group = call.is_group() == Some(true);
    match message.kind {
        K::Setup => {
            // The network repeats the set-up of a group call for those who come late.
            call.to = header.to.or(call.to);
            if call.caller.is_none() && message.grant == Some(Grant::ToAnother) {
                call.talker = call.talker.or(message.party);
            }
            call.caller = message.party.or(call.caller);
        }
        K::Connect | K::Alert => {
            call.caller = call.caller.or(me);
            if message.grant == Some(Grant::Granted) {
                call.talker = me;
            }
        }
        K::ConnectAck if !is_group => call.to = call.to.or(header.to),
        K::TxGranted | K::TxInterrupt => {
            let who = match message.grant {
                Some(Grant::Granted) => message.party.or(me),
                Some(Grant::ToAnother) => message.party,
                _ => return,
            };
            if message.grant == Some(Grant::ToAnother)
                && header.to.is_some()
                && call.caller.map(|caller| caller.ssi) != me.map(|me| me.ssi)
            {
                call.to = call.to.or(header.to);
            }
            // Without a name somebody talks, but not who.
            call.talker = who;
        }
        K::TxCeased => call.talker = None,
        _ => {}
    }
}
