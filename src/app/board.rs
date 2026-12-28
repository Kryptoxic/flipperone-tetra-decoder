//! What there is to show, gathered from the events.
//!
//! The panel can be looked at at any time, also after an hour in the background, so somebody has to keep
//! the present state of everything. The [`Board`] does. It takes events and settings, and answers
//! questions such as why a call cannot be heard. It has a bounded size, starts no threads and reads no clock.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use super::clock::Local;
use super::export;
pub use super::follow::GroupFilter;
pub use super::follow::group;
use super::follow::{HALF_CHANNEL_HZ, Policy};
use super::live::{self, CarrierStats, DeviceState, Report};
use super::policy::{Verdict, verdict};
use super::scan::{Range, Survey};
pub use crate::audio::play::State as Output;
pub use crate::audio::record::NOTICE as RECORD_NOTICE;
use crate::decode::call::Reception;
pub use crate::decode::call::{Call, CallId, EndReason, Protection, is_same_carrier};
use crate::decode::session::{CarrierKey, Content, Event, Membership};
pub use crate::decode::session::{Cell, SlotUse};
pub use crate::lower_mac::downlink::Identity;
pub use crate::mac::broadcast::Sysinfo;
pub use crate::mac::mle::Load;
pub use crate::mac::operators::country;
use crate::mac::sds::Body;
pub use crate::mac::security::{Algorithm, EncryptionInfo, SecurityInformation};
pub use crate::mac::subscriber::{Party, Subscriber};
use crate::mac::text::Text;
use crate::phy::frequency::Link;
pub use crate::sdr::{Gain, GainSupport};
use crate::store::log::Level;
pub use crate::store::settings::{self, Settings};

/// For whoever switches contents on.
pub const CONTENT_NOTICE: &str = Level::CONTENT_NOTICE;

/// Entries of the log that are kept.
pub const LOG_LENGTH: usize = 400;
/// Lines kept for an export.
const JOURNAL_LENGTH: usize = 5_000;
/// Talkers remembered of a call.
const TALKERS: usize = 16;
/// Carriers in the list.
const STATIONS: usize = 200;

/// What is wrong with the receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trouble {
    /// There is none.
    NoReceiver,
    /// Another program has it.
    InUse,
    /// It cannot receive TETRA.
    Unsuitable,
    /// SDRplay's software is not installed.
    NeedsSdrPlay,
    /// A driver that should have come with this program is not there.
    DriverMissing,
    /// It was there, and is gone.
    Unplugged,
    /// Anything else.
    Failed,
}

/// How the receiver is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Radio {
    /// Nobody has looked yet.
    #[default]
    Unknown,
    /// This one is being borrowed and opened.
    Opening(String),
    /// It runs.
    Ready,
    /// It does not, with what the driver said.
    Trouble(Trouble, String),
    /// It was switched off after so many minutes in which nobody saw or heard anything.
    Resting(u32),
}

/// A receiver that could be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// Names it from one time to the next: its kind and serial number.
    pub key: String,
    /// What to call it.
    pub name: String,
    /// Where it is plugged in.
    pub port: String,
    /// Whether it is known to be a receiver. Others are only tried when the user chooses them.
    pub is_known: bool,
    /// What is missing to use it, if anything.
    pub missing: Option<(Trouble, String)>,
}

/// The open receiver.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    /// Its key.
    pub key: String,
    /// What it calls itself.
    pub name: String,
    /// Samples per second.
    pub sample_rate: u32,
    /// The rates to choose from.
    pub rates: Vec<u32>,
    /// Its gain now.
    pub gain: Gain,
    /// The gains it has.
    pub gains: GainSupport,
    /// Whether it can feed an amplifier at the antenna.
    pub has_bias_tee: bool,
    /// Whether it can correct its frequency.
    pub has_ppm: bool,
}

/// What the receiver is used for.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Task {
    /// Nothing.
    #[default]
    None,
    /// Searching the bands.
    Scan {
        /// Which part.
        range: Range,
        /// How much is done of everything, 0 to 1.
        done: f32,
    },
    /// Listening to the cell whose main carrier is at this frequency in Hz.
    Listen(u64),
}

/// A carrier that was found.
#[derive(Debug, Clone, PartialEq)]
pub struct Station {
    /// Its frequency in Hz.
    pub hz: f64,
    /// Its cell.
    pub identity: Identity,
    /// What the cell says about itself.
    pub sysinfo: Option<Sysinfo>,
    /// Whether it is the main carrier of the cell.
    pub is_main: bool,
    /// Strength over the noise in dB.
    pub strength_db: f32,
    /// The share of blocks that were good.
    pub good: Option<f64>,
}

impl Station {
    /// Where the main carrier of its cell is.
    #[must_use]
    pub fn main_hz(&self) -> f64 {
        main_hz(self.sysinfo.as_ref()).unwrap_or(self.hz)
    }
}

/// Where the main carrier of a cell is, if it says.
#[must_use]
pub fn main_hz(sysinfo: Option<&Sysinfo>) -> Option<f64> {
    sysinfo?.main_carrier?.frequency_hz(Link::Downlink)
}

/// What the log can be reduced to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    /// Everything.
    #[default]
    All,
    /// Calls.
    Calls,
    /// Messages.
    Messages,
    /// Radios that register or change groups.
    Radios,
}

/// What an entry of the log is about.
#[derive(Debug, Clone, PartialEq)]
pub enum What {
    /// A call.
    Call {
        /// All that is known of it.
        call: Box<Call>,
        /// Who talked, in this order.
        talkers: Vec<Party>,
        /// How long it took, and why it ended, if it has.
        ended: Option<(Duration, EndReason)>,
    },
    /// A message.
    Message {
        /// By whom.
        from: Option<Party>,
        /// To whom.
        to: Option<Subscriber>,
        /// What kind of message.
        kind: &'static str,
        /// What it says, as it was sent. Only if the user wants contents.
        words: Option<String>,
    },
    /// A radio registered, was refused, or changed its groups.
    Radio {
        /// Which.
        radio: Option<Subscriber>,
        /// What happened.
        what: &'static str,
        /// The groups, and whether it is in them now.
        groups: Vec<(u32, bool)>,
    },
}

/// A line of the log.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Counts up, and never changes.
    pub number: u64,
    /// The time on the user's clock.
    pub time: (i32, i32, i32),
    /// What it is about.
    pub what: What,
}

impl Entry {
    const fn is_of(&self, filter: Filter) -> bool {
        matches!(
            (filter, &self.what),
            (Filter::All, _)
                | (Filter::Calls, What::Call { .. })
                | (Filter::Messages, What::Message { .. })
                | (Filter::Radios, What::Radio { .. })
        )
    }
}

/// Why a call is not heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Silence {
    /// What it carries is not for us.
    Verdict(Verdict),
    /// The program cannot decode speech.
    NoDecoder,
    /// The user skips this group.
    Skipped,
    /// The user holds another group.
    Held(u32),
    /// The receiver does not get there.
    Outside,
    /// Its frequency was not told.
    NoFrequency,
    /// Somebody else is heard.
    Busy,
    /// The user turned the sound off.
    Muted,
    /// There is no sound output.
    NoOutput,
    /// Nobody is talking.
    Pause,
}

impl fmt::Display for Silence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Verdict(Verdict::Encrypted(_)) => f.write_str("Encrypted"),
            Self::Verdict(Verdict::OtherCodec) => f.write_str("Unknown codec"),
            Self::Verdict(Verdict::Data) => f.write_str("Data"),
            Self::Verdict(_) => f.write_str("Maybe encrypted"),
            Self::NoDecoder => f.write_str("No speech decoder"),
            Self::Skipped => f.write_str("Skipped"),
            Self::Held(group) => write!(f, "Group {group} is held"),
            Self::Outside => f.write_str("Out of range"),
            Self::NoFrequency => f.write_str("Unknown channel"),
            Self::Busy => f.write_str("Other call on"),
            Self::Muted => f.write_str("Muted"),
            Self::NoOutput => f.write_str("No sound output"),
            Self::Pause => f.write_str("Nobody talks"),
        }
    }
}

/// How far installing the speech decoder has come.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Install {
    /// Nobody has asked for it.
    #[default]
    Idle,
    /// It is being downloaded and built.
    Running {
        /// For so many seconds.
        seconds: u64,
        /// The last lines of what is being said about it.
        output: Vec<String>,
    },
    /// It is there.
    Done,
    /// It did not work, and why.
    Failed(String),
}

/// Everything there is to show.
#[derive(Debug, Clone, Default)]
pub struct Board {
    /// What the user has set.
    pub settings: Settings,
    /// The group that is held as long as a key is down.
    pub pressed: Option<u32>,
    /// How the receiver is.
    pub radio: Radio,
    /// The receivers that are plugged in.
    pub offers: Vec<Offer>,
    /// The one in use.
    pub device: Option<Device>,
    /// What it is doing.
    pub task: Task,
    /// A scan was finished.
    pub was_scanned: bool,
    /// The carriers that were found, by frequency.
    pub stations: Vec<Station>,
    /// So many carriers looked like TETRA and were not identified.
    pub unidentified: usize,
    /// The cells that were heard since the receiver was started.
    pub cells: Vec<Cell>,
    /// The carriers that are received.
    pub carriers: Vec<CarrierStats>,
    /// How their timeslots are used.
    pub slots: BTreeMap<CarrierKey, [SlotUse; 4]>,
    /// The calls that go on.
    pub calls: BTreeMap<CallId, Call>,
    /// The call that is heard.
    pub hearing: Option<CallId>,
    /// The sound output.
    pub output: Output,
    /// There is no working speech decoder.
    pub lacks_decoder: bool,
    /// Offer to install the speech decoder, once.
    pub offers_speech: bool,
    /// Whether that is being done.
    pub install: Install,
    /// The spectrum.
    pub spectrum: Option<live::Spectrum>,
    /// Whether the main carrier is received.
    pub hears_main: bool,
    /// Samples lost since the receiver was started.
    pub lost_samples: u64,
    /// The receiver's error in ppm, if known.
    pub ppm: Option<f64>,
    /// Time since the receiver was started.
    pub now: Duration,
    /// What the user should be told once.
    pub notices: VecDeque<String>,
    /// When the receiver was started.
    started: Option<SystemTime>,
    /// When the first one was started. Exports count from there.
    first_started: Option<SystemTime>,
    log: VecDeque<Entry>,
    next_entry: u64,
    /// Which entry belongs to a call.
    entries: BTreeMap<CallId, u64>,
    journal: VecDeque<Value>,
}

impl Board {
    /// With nothing known but the settings.
    #[must_use]
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            hears_main: true,
            ..Self::default()
        }
    }

    /// A receiver was started at this moment. All times count from there, and calls get new numbers.
    pub fn start(&mut self, device: Device, started: SystemTime) {
        self.halt();
        self.device = Some(device);
        self.radio = Radio::Ready;
        self.started = Some(started);
        self.first_started.get_or_insert(started);
    }

    /// The receiver stopped. What was going on is over, as far as anybody can tell.
    pub fn halt(&mut self) {
        let now = self.now;
        for (call, number) in std::mem::take(&mut self.entries) {
            let since = self.calls.get(&call).map_or(now, |call| call.since);
            self.finish(number, now.saturating_sub(since), EndReason::NotListening);
        }
        self.calls.clear();
        self.slots.clear();
        self.carriers.clear();
        self.cells.clear();
        self.hearing = None;
        self.output = Output::Idle;
        self.spectrum = None;
        self.hears_main = true;
        self.lost_samples = 0;
        self.ppm = None;
        self.now = Duration::ZERO;
        self.device = None;
    }

    /// A new scan begins: what was found before is forgotten.
    pub fn forget_stations(&mut self) {
        self.stations.clear();
        self.unidentified = 0;
        self.was_scanned = false;
    }

    /// The policy that follows from the settings.
    #[must_use]
    pub fn policy(&self) -> Policy {
        let skipped: Vec<u32> = self.settings.skipped.iter().copied().collect();
        Policy {
            groups: if skipped.is_empty() {
                GroupFilter::All
            } else {
                GroupFilter::Block(skipped)
            },
            hold: self.held(),
            chase: self.settings.chase,
            clear_only: !self.settings.play_encrypted,
            ..Policy::default()
        }
    }

    /// The group that is held, by the key or by the setting.
    #[must_use]
    pub fn held(&self) -> Option<u32> {
        self.pressed.or(self.settings.held)
    }

    /// How much may be written down and shown.
    #[must_use]
    pub const fn level(&self) -> Level {
        if self.settings.content {
            Level::Content
        } else {
            Level::Activity
        }
    }

    /// The call that is heard.
    #[must_use]
    pub fn heard(&self) -> Option<&Call> {
        self.calls.get(&self.hearing?)
    }

    /// The cell with this identity.
    #[must_use]
    pub fn cell(&self, identity: Identity) -> Option<&Cell> {
        self.cells.iter().find(|cell| cell.identity == identity)
    }

    /// The cell that is listened to.
    #[must_use]
    pub fn listened(&self) -> Option<&Cell> {
        let Task::Listen(hz) = self.task else {
            return None;
        };
        let here = |other: f64| is_same_carrier(other, hz as f64);
        let main = self
            .cells
            .iter()
            .find(|cell| main_hz(cell.sysinfo.as_ref()).is_some_and(here));
        main.or_else(|| {
            let carrier = self.carriers.iter().find(|carrier| here(carrier.hz))?;
            self.cell(carrier.cell?)
        })
    }

    /// Why this call is not heard. `None` if it is.
    #[must_use]
    pub fn silence(&self, call: &Call) -> Option<Silence> {
        let verdict = verdict(call, self.cell(call.cell));
        if !verdict.may_be_heard(!self.settings.play_encrypted) {
            return Some(Silence::Verdict(verdict));
        }
        if self.lacks_decoder && self.hearing != Some(call.id) {
            return Some(Silence::NoDecoder);
        }
        let group = group(call);
        if group.is_some_and(|group| self.settings.skipped.contains(&group)) {
            return Some(Silence::Skipped);
        }
        match call.place.map(|place| place.reception) {
            Some(Reception::Outside) => return Some(Silence::Outside),
            Some(Reception::Unknown) => return Some(Silence::NoFrequency),
            Some(Reception::Within) | None => {}
        }
        if self.hearing != Some(call.id) {
            return Some(match self.held() {
                Some(held) if Some(held) != group && self.hearing.is_some() => Silence::Held(held),
                _ if self.hearing.is_some() => Silence::Busy,
                _ => Silence::Pause,
            });
        }
        if self.settings.mute || self.settings.volume == 0 {
            return Some(Silence::Muted);
        }
        if matches!(self.output, Output::Unavailable(_)) {
            return Some(Silence::NoOutput);
        }
        None
    }

    /// Whether everything in the cell seems to be encrypted: it says so, and no call that goes on is
    /// clear.
    #[must_use]
    pub fn is_all_encrypted(&self) -> bool {
        let Some(cell) = self.listened() else {
            return false;
        };
        let encrypts = cell.encrypts
            || cell.encryption.is_some()
            || self.calls.values().any(|call| {
                matches!(verdict(call, Some(cell)), Verdict::Encrypted(_))
                    && call.cell == cell.identity
            });
        let clear = |call: &Call| {
            call.cell.network() == cell.identity.network() && verdict(call, Some(cell)).is_clear()
        };
        encrypts && !self.calls.values().any(clear)
    }

    /// Whether anybody can hear something now.
    #[must_use]
    pub fn is_sounding(&self) -> bool {
        self.hearing.is_some()
            && self.output == Output::Playing
            && !self.settings.mute
            && self.settings.volume > 0
    }

    /// The log, the newest first.
    pub fn log(&self, filter: Filter) -> impl Iterator<Item = &Entry> {
        self.log
            .iter()
            .rev()
            .filter(move |entry| entry.is_of(filter))
    }

    /// An entry by its number.
    #[must_use]
    pub fn entry(&self, number: u64) -> Option<&Entry> {
        let first = self.log.front()?.number;
        self.log
            .get(usize::try_from(number.checked_sub(first)?).ok()?)
    }

    /// The entry of a call that goes on.
    #[must_use]
    pub fn entry_of(&self, call: CallId) -> Option<u64> {
        self.entries.get(&call).copied()
    }

    /// Empties the log, and forgets what an export would contain.
    pub fn clear_log(&mut self) {
        self.log.clear();
        self.journal.clear();
        self.entries.clear();
    }

    /// What an export contains, and the moment its times count from.
    #[must_use]
    pub fn journal(&self) -> (&VecDeque<Value>, Option<SystemTime>) {
        (&self.journal, self.first_started)
    }

    /// The groups that were seen or that something is set for.
    #[must_use]
    pub fn groups(&self) -> Vec<u32> {
        let mut groups: Vec<u32> = self.settings.skipped.iter().copied().collect();
        groups.extend(self.settings.held);
        groups.extend(
            self.settings
                .names
                .keys()
                .filter_map(|key| key.parse::<u32>().ok()),
        );
        groups.extend(self.log.iter().filter_map(|entry| match &entry.what {
            What::Call { call, .. } => group(call),
            _ => None,
        }));
        groups.sort_unstable();
        groups.dedup();
        groups
    }

    /// Takes in what a scan found.
    fn found(&mut self, survey: &Survey) {
        for one in &survey.stations {
            let station = Station {
                hz: survey.frequency_hz(one),
                identity: one.identity,
                sysinfo: one.sysinfo,
                is_main: one.is_main,
                strength_db: one.strength_db,
                good: one.counts.share(),
            };
            let near = |other: &Station| (other.hz - station.hz).abs() < HALF_CHANNEL_HZ as f64;
            match self.stations.iter().position(near) {
                Some(place) => self.stations[place] = station,
                None if self.stations.len() < STATIONS => self.stations.push(station),
                None => {}
            }
        }
        self.stations.sort_by(|a, b| a.hz.total_cmp(&b.hz));
    }

    /// Takes in an event. What a scan is about is known to whoever ordered it, and not here.
    pub fn apply(&mut self, event: &live::Event) {
        match event {
            live::Event::Found(survey) => self.found(survey),
            live::Event::Scanned(survey) => {
                self.found(survey);
                self.unidentified += survey.unidentified.len();
            }
            live::Event::Scanning(_) => {}
            live::Event::Tuned { hears_main, .. } => self.hears_main = *hears_main,
            live::Event::Heard { at, event } => self.heard_event(*at, event),
            live::Event::Speech(report) => self.sound(report),
            live::Event::Stats(stats) => {
                self.now = self.now.max(stats.at);
                self.lost_samples = stats.lost_samples;
                self.ppm = stats.ppm;
                self.carriers.clone_from(&stats.carriers);
            }
            live::Event::Spectrum(spectrum) => self.spectrum = Some(spectrum.clone()),
            live::Event::Device(DeviceState::Refused(why)) => {
                self.tell(format!("The receiver refused a setting: {why}"));
            }
            live::Event::Device(_) | live::Event::Restarted => {}
        }
    }

    /// Tells the user something once.
    pub fn tell(&mut self, notice: impl Into<String>) {
        let notice = notice.into();
        if self.notices.len() < 8 && !self.notices.contains(&notice) {
            self.notices.push_back(notice);
        }
    }

    fn sound(&mut self, report: &Report) {
        match report {
            Report::Hearing(call) => self.hearing = *call,
            Report::Output(state) => self.output = state.clone(),
            Report::Decoder(why) => {
                if let Some(why) = why
                    && !self.lacks_decoder
                {
                    // A program without the part for speech cannot use one.
                    if cfg!(feature = "voice") {
                        self.offers_speech = true;
                    } else {
                        self.tell(format!("No sound: {why}."));
                    }
                }
                if why.is_some() && self.install == Install::Done {
                    // What was installed does not work, so it can be tried again.
                    self.install = Install::Idle;
                }
                self.lacks_decoder = why.is_some();
            }
            // The log says that there was a call. The user guide says where the files are.
            Report::Recorded { .. } => {}
            Report::RecordingStopped(why) => self.tell(format!("Recording has stopped: {why}")),
        }
    }

    fn heard_event(&mut self, at: Duration, event: &Event) {
        self.now = self.now.max(at);
        self.write_down(at, event);
        match event {
            Event::Cell(cell) => {
                match self.cells.iter_mut().find(|c| c.identity == cell.identity) {
                    Some(known) => known.clone_from(cell),
                    None => self.cells.push((**cell).clone()),
                }
            }
            Event::CarrierFound { carrier, .. } => {
                self.slots.entry(*carrier).or_default();
            }
            Event::CarrierLost { carrier, .. } => {
                self.slots.remove(carrier);
            }
            Event::Slot {
                carrier,
                timeslot,
                used,
            } => {
                let slots = self.slots.entry(*carrier).or_default();
                if let Some(slot) = slots.get_mut(usize::from(*timeslot).wrapping_sub(1)) {
                    *slot = *used;
                }
            }
            Event::CallStarted(call) | Event::CallChanged(call) | Event::Talker { call, .. } => {
                self.know(at, call);
            }
            Event::CallEnded { call, reason } => {
                let number = self.know(at, call);
                self.finish(number, at.saturating_sub(call.since), *reason);
                self.calls.remove(&call.id);
                self.entries.remove(&call.id);
                if self.hearing == Some(call.id) {
                    self.hearing = None;
                }
            }
            Event::Message {
                from, to, content, ..
            } => {
                let words = self.settings.content.then(|| words(content));
                self.enter(
                    at,
                    What::Message {
                        from: *from,
                        to: *to,
                        kind: export::kind(content),
                        words: words.filter(|words| !words.is_empty()),
                    },
                );
            }
            Event::Registration { radio, what, .. } => {
                let (what, groups) = match what {
                    Membership::Accepted(_, groups) => ("registered", groups.as_slice()),
                    Membership::Rejected(_) => ("was refused", &[][..]),
                    Membership::Groups { groups, .. } => ("changes groups", groups.as_slice()),
                };
                let groups = groups.iter().map(|g| (g.group.ssi, g.attached)).collect();
                self.enter(
                    at,
                    What::Radio {
                        radio: *radio,
                        what,
                        groups,
                    },
                );
            }
        }
    }

    /// Keeps the event for an export.
    fn write_down(&mut self, at: Duration, event: &Event) {
        let Some(mut line) = export::record(at, event, self.level()) else {
            return;
        };
        let earlier = self
            .started
            .zip(self.first_started)
            .and_then(|(now, first)| now.duration_since(first).ok());
        if let Some(earlier) = earlier.filter(|earlier| !earlier.is_zero()) {
            line["at"] = json!((at + earlier).as_millis() as f64 / 1_000.0);
        }
        if self.journal.len() == JOURNAL_LENGTH {
            self.journal.pop_front();
        }
        self.journal.push_back(line);
    }

    fn enter(&mut self, at: Duration, what: What) -> u64 {
        let number = self.next_entry;
        self.next_entry += 1;
        if self.log.len() == LOG_LENGTH {
            self.log.pop_front();
        }
        let moment = self.started.unwrap_or(SystemTime::UNIX_EPOCH) + at;
        self.log.push_back(Entry {
            number,
            time: Local::at(moment).time,
            what,
        });
        number
    }

    fn entry_mut(&mut self, number: u64) -> Option<&mut Entry> {
        let first = self.log.front()?.number;
        self.log
            .get_mut(usize::try_from(number.checked_sub(first)?).ok()?)
    }

    /// Notes the present state of a call, and gives the number of its entry.
    fn know(&mut self, at: Duration, call: &Call) -> u64 {
        self.calls.insert(call.id, call.clone());
        let number = match self.entries.get(&call.id) {
            Some(number) => *number,
            None => {
                let number = self.enter(
                    at,
                    What::Call {
                        call: Box::new(call.clone()),
                        talkers: Vec::new(),
                        ended: None,
                    },
                );
                self.entries.insert(call.id, number);
                number
            }
        };
        if let Some(What::Call {
            call: known,
            talkers,
            ..
        }) = self.entry_mut(number).map(|entry| &mut entry.what)
        {
            known.as_mut().clone_from(call);
            if let Some(talker) = call.talker
                && talkers.last() != Some(&talker)
                && talkers.len() < TALKERS
            {
                talkers.push(talker);
            }
        }
        number
    }

    fn finish(&mut self, number: u64, took: Duration, why: EndReason) {
        if let Some(What::Call { ended, .. }) = self.entry_mut(number).map(|entry| &mut entry.what)
        {
            *ended = Some((took, why));
        }
    }
}

/// What a message says, exactly as it was sent if it is text.
fn words(content: &Content) -> String {
    if let Content::Message(message) = content
        && let Body::Text(Text::Plain(text)) = &message.body
    {
        return text.clone();
    }
    export::words(content)
}
