//! The program at work: one thread that reads the receiver, and one that does the rest.
//!
//! The second takes commands, scans or listens, and sends [`Event`]s. It looks at the commands between
//! blocks of 10 ms, so a command is obeyed at once. See `docs/PLAN.md` section 3.4 for why there
//! are not more threads.

use std::any::Any;
use std::collections::VecDeque;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::events::{Events, Notice, Release, Sender, channel};
use super::follow::{Follower, Policy, TunePlanner};
use super::listener::Listener;
use super::pump::{Block, Pump, PumpConfig, Received, Receiver};
use super::scan::{Feed, Piece, Progress, Range, Survey, scan_with};
#[cfg(feature = "voice")]
use super::speech::{self, Speech};
use crate::audio::{play, record};
use crate::decode::call::{Call, CallId, Reception, is_same_carrier};
use crate::decode::carrier::Counts;
use crate::decode::reference::Reference;
use crate::decode::session::{self, Input, Session};
use crate::error::{Result, SdrError, TetraEarError};
use crate::lower_mac::downlink::Identity;
use crate::sdr::Gain;
#[cfg(feature = "voice")]
use crate::voice::program::Source;

/// A spectrum is sent this often, in ms.
const SPECTRUM_MS: u64 = 100;
/// Carriers are looked for, and figures are sent, once in so many spectra.
const LOOK_EVERY: u32 = 10;
/// Listening begins with a look at this much of the signal, which is then decoded as well.
const FIRST_LOOK_MS: u64 = 100;
/// A carrier that was not locked for this long is given up.
const GIVE_UP_AFTER: Duration = Duration::from_secs(10);
/// After a retune, blocks from the new frequency have to come within this time of samples, in ms.
const RETUNE_MS: u64 = 5_000;
/// How long to look for the cell on the carrier of a call that was gone after. It names itself once a second.
const ARRIVES_WITHIN: Duration = Duration::from_secs(4);
/// Why there is no sound.
#[cfg(not(feature = "voice"))]
const NO_VOICE: &str = "this program was built without the speech decoder";
/// How far a receiver may be from where it was tuned to, in Hz.
const TUNED_HZ: u64 = 10_000;

/// Settings that stay the same while it runs.
#[derive(Debug, Clone)]
pub struct Config {
    /// How samples are cut and queued.
    pub pump: PumpConfig,
    /// So many events may wait for the watcher.
    pub events: usize,
    /// What to follow, to begin with.
    pub policy: Policy,
    /// How to play the call that is chosen. Without it there is no sound.
    pub play: Option<play::Settings>,
    /// What to record. Nothing, unless somebody asks for it.
    pub record: Option<record::Settings>,
    /// Where the speech decoder comes from.
    #[cfg(feature = "voice")]
    pub speech: Source,
    /// How often the decoder may panic and be started again.
    pub restarts: u8,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            pump: PumpConfig::default(),
            events: 1_024,
            policy: Policy::default(),
            play: None,
            record: None,
            #[cfg(feature = "voice")]
            speech: Source::program(speech::program().as_deref()),
            restarts: 3,
        }
    }
}

/// What it is told to do. A new task ends the one before.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Search a band.
    Scan(Range),
    /// Listen to the cell whose main carrier is at this frequency in Hz, and to everything around
    /// it. A recording is played wherever it was made.
    Listen(u64),
    /// Do nothing, but keep the receiver.
    Rest,
    /// Change the gain.
    Gain(Gain),
    /// Change what to follow.
    Follow(Policy),
    /// Follow this group before others, or none.
    Hold(Option<u32>),
    /// Play from now on, or no more. Also changes the volume.
    Play(Option<play::Settings>),
    /// Record from now on, or no more.
    Record(Option<record::Settings>),
}

impl Command {
    const fn is_task(&self) -> bool {
        matches!(self, Self::Scan(_) | Self::Listen(_) | Self::Rest)
    }
}

/// How the receiver is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceState {
    /// It runs.
    Running,
    /// It did not take a setting, for this reason, and goes on as before.
    Refused(String),
    /// The recording is over.
    Ended,
    /// It failed, for this reason. It has been given back, and nothing more will come from it.
    Failed(String),
}

/// A carrier, for display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarrierStats {
    /// Its number, as in [`session::Event`].
    pub carrier: session::CarrierKey,
    /// Its frequency, corrected as far as possible.
    pub hz: f64,
    /// Its cell.
    pub cell: Option<Identity>,
    /// Whether it is the main carrier of the cell.
    pub is_main: bool,
    /// Whether it is locked.
    pub is_locked: bool,
    /// Strength over the noise when it was found, in dB. 0 if it was not found but announced.
    pub strength_db: f32,
    /// Its blocks.
    pub counts: Counts,
}

/// Figures, once a second.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stats {
    /// Time since the receiver was started.
    pub at: Duration,
    /// Samples lost since then.
    pub lost_samples: u64,
    /// The receiver's error in ppm, if known.
    pub ppm: Option<f64>,
    /// The carriers.
    pub carriers: Vec<CarrierStats>,
}

/// What there is to say about sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// This call is heard from now on, or none.
    Hearing(Option<CallId>),
    /// The sound output changed.
    Output(play::State),
    /// A recording was finished.
    Recorded {
        /// The file.
        path: PathBuf,
        /// Its length.
        length: Duration,
    },
    /// There is no working speech decoder, for this reason, or there is one again.
    Decoder(Option<String>),
    /// Recording was given up, for this reason.
    RecordingStopped(String),
}

/// Power over frequency.
#[derive(Debug, Clone, PartialEq)]
pub struct Spectrum {
    /// The centre in Hz.
    pub centre_hz: u64,
    /// Power per 500 Hz, the lowest frequency first.
    pub power: Vec<f32>,
}

/// What it says.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// About the receiver.
    Device(DeviceState),
    /// The scan has come so far.
    Scanning(Progress),
    /// What the scan has found so far. Only the newest is kept for a slow watcher.
    Found(Box<Survey>),
    /// The scan is over, or was broken off.
    Scanned(Box<Survey>),
    /// The radio was tuned.
    Tuned {
        /// Its centre in Hz.
        centre_hz: u64,
        /// Whether the main carrier is received. While it is not, other calls go unnoticed.
        hears_main: bool,
    },
    /// Something was heard.
    Heard {
        /// When, since the receiver was started.
        at: Duration,
        /// What.
        event: session::Event,
    },
    /// About sound and files.
    Speech(Report),
    /// The decoder failed and was started again. Calls that were going on may appear anew.
    Restarted,
    /// Figures. Only the newest are kept for a slow watcher.
    Stats(Box<Stats>),
    /// The spectrum. Only the newest is kept for a slow watcher.
    Spectrum(Spectrum),
}

impl Notice for Event {
    fn replaces(&self) -> Option<u8> {
        match self {
            Self::Spectrum(_) => Some(0),
            Self::Stats(_) => Some(1),
            Self::Scanning(_) => Some(2),
            Self::Found(_) => Some(3),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Orders {
    commands: VecDeque<Command>,
    stop: bool,
}

#[derive(Default)]
struct Desk {
    orders: Mutex<Orders>,
    changed: Condvar,
}

impl Desk {
    fn lock(&self) -> MutexGuard<'_, Orders> {
        self.orders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the present task shall end.
    fn wants_change(&self) -> bool {
        let orders = self.lock();
        orders.stop || orders.commands.iter().any(Command::is_task)
    }
}

/// Gives commands. Dropping it stops everything and waits until the receiver is given back.
pub struct Handle {
    desk: Arc<Desk>,
    release: Release<Event>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handle").finish_non_exhaustive()
    }
}

impl Handle {
    /// Gives a command. It is obeyed within a few blocks.
    pub fn send(&self, command: Command) {
        self.desk.lock().commands.push_back(command);
        self.desk.changed.notify_all();
    }

    /// Stops everything and waits until the receiver is given back. Events that are still waiting can be
    /// read afterwards.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.desk.lock().stop = true;
        self.desk.changed.notify_all();
        self.release.release();
        if let Some(thread) = self.thread.take() {
            // It catches its own panics.
            let _ = thread.join();
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.halt();
    }
}

/// Starts the program with an open receiver. It waits for a command.
///
/// # Errors
///
/// If there can be no thread.
pub fn start(receiver: Receiver, config: Config) -> Result<(Handle, Events<Event>)> {
    let (sender, events) = channel(config.events);
    let release = sender.release();
    let desk = Arc::new(Desk::default());
    let theirs = Arc::clone(&desk);
    let thread = thread::Builder::new()
        .name("decoder".to_owned())
        .spawn(move || Core::new(receiver, config, theirs, sender).run())?;
    let handle = Handle {
        desk,
        release,
        thread: Some(thread),
    };
    Ok((handle, events))
}

/// Runs something that may panic, a limited number of times.
#[derive(Debug, Clone, Copy)]
pub struct Guard {
    left: u8,
}

impl Guard {
    /// It may panic `restarts` times without consequences.
    #[must_use]
    pub const fn new(restarts: u8) -> Self {
        Self { left: restarts }
    }

    /// Runs `work`. `Ok(None)` if it panicked and may try again.
    ///
    /// # Errors
    ///
    /// Those of `work`, and [`TetraEarError::Decode`] if it has panicked too often.
    pub fn run<T>(&mut self, work: impl FnOnce() -> Result<T>) -> Result<Option<T>> {
        let payload = match panic::catch_unwind(AssertUnwindSafe(work)) {
            Ok(result) => return result.map(Some),
            Err(payload) => payload,
        };
        let text = message(payload.as_ref());
        tracing::error!(left = self.left, "the decoder panicked: {text}");
        if self.left == 0 {
            return Err(TetraEarError::Decode(format!(
                "the decoder failed again and again: {text}"
            )));
        }
        self.left -= 1;
        Ok(None)
    }
}

fn message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no reason given")
}

/// Whether an error is about what was asked for, and not about the receiver.
fn is_request(error: &TetraEarError) -> bool {
    matches!(
        error.sdr(),
        Some(SdrError::Invalid(_) | SdrError::Unsupported(_))
    )
}

enum Radio {
    /// Nothing was asked of it yet.
    Ready(Receiver),
    Running(Pump),
    Gone,
}

/// Everything about listening to a cell.
struct Listening {
    listener: Listener,
    follower: Follower,
    /// The main carrier of the chosen cell.
    main_hz: u64,
    /// Its network, once that is known. Others may be received at the same time, but the user chose this one.
    network: Option<(u16, u16)>,
    /// Samples until the next spectrum.
    until_spectrum: u64,
    spectra: u32,
    /// Samples that went by without being decoded.
    skipped: u64,
    /// The radio is on its way to a new centre.
    moving: bool,
    /// When it arrived there.
    arrived: Duration,
}

struct Core {
    radio: Radio,
    is_recording: bool,
    rate_hz: u32,
    usable_hz: u32,
    centre_hz: u64,
    config: Config,
    desk: Arc<Desk>,
    out: Sender<Event>,
    reference: Reference,
    session: Session,
    #[cfg(feature = "voice")]
    speech: Speech,
    listening: Option<Listening>,
    guard: Guard,
    /// The end of the last block, in samples.
    now: u64,
}

impl Core {
    fn new(receiver: Receiver, config: Config, desk: Arc<Desk>, out: Sender<Event>) -> Self {
        let source = receiver.source();
        #[cfg(feature = "voice")]
        let speech = Speech::new(config.speech.clone());
        Self {
            is_recording: source.usable_bandwidth_hz() == 0,
            rate_hz: source.sample_rate(),
            usable_hz: source.usable_bandwidth_hz(),
            centre_hz: source.center_freq(),
            guard: Guard::new(config.restarts),
            radio: Radio::Ready(receiver),
            config,
            desk,
            out,
            reference: Reference::new(),
            session: Session::new(),
            #[cfg(feature = "voice")]
            speech,
            listening: None,
            now: 0,
        }
    }

    fn run(mut self) {
        let (play, record) = (self.config.play.take(), self.config.record.take());
        if play.is_some() {
            self.play(play);
        }
        if record.is_some() {
            self.record(record);
        }
        while let Some(command) = self.next_command() {
            // Decoding has a guard of its own. This is for all the rest.
            let work = AssertUnwindSafe(|| match command {
                Some(command) => self.obey(command),
                None => self.advance(),
            });
            let result = panic::catch_unwind(work).unwrap_or_else(|payload| {
                Err(TetraEarError::Decode(message(payload.as_ref()).to_owned()))
            });
            if let Err(error) = result {
                self.fail(&error);
            }
        }
        // Files are closed properly. If that panics, they keep their temporary names.
        let _ = panic::catch_unwind(AssertUnwindSafe(|| self.rest()));
        // The receiver is given back before the watcher sees the end.
        self.radio = Radio::Gone;
    }

    /// `None` to stop, `Some(None)` to go on. Waits if there is nothing to go on with.
    fn next_command(&self) -> Option<Option<Command>> {
        let mut orders = self.desk.lock();
        loop {
            if orders.stop {
                return None;
            }
            if let Some(command) = orders.commands.pop_front() {
                return Some(Some(command));
            }
            // A receiver has to be read even at rest, or it would count losses. A recording waits.
            let has_work = self.listening.is_some() || !self.is_recording;
            if has_work && matches!(self.radio, Radio::Running(_)) {
                return Some(None);
            }
            orders = self
                .desk
                .changed
                .wait(orders)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn fail(&mut self, error: &TetraEarError) {
        self.rest();
        self.radio = Radio::Gone;
        self.device(DeviceState::Failed(error.to_string()));
    }

    fn device(&self, state: DeviceState) {
        self.out.send(Event::Device(state));
    }

    fn at(&self) -> Duration {
        Duration::from_secs_f64(self.now as f64 / f64::from(self.rate_hz))
    }

    fn obey(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Scan(range) => {
                self.rest();
                self.start_radio()?;
                self.scan(range)?;
            }
            Command::Listen(main_hz) => {
                self.rest();
                self.start_radio()?;
                self.listen(main_hz)?;
            }
            Command::Rest => self.rest(),
            Command::Gain(gain) => match &mut self.radio {
                Radio::Ready(receiver) => {
                    if let Err(error) = receiver.source_mut().set_gain(gain) {
                        self.device(DeviceState::Refused(error.to_string()));
                    }
                }
                Radio::Running(pump) => pump.set_gain(gain),
                Radio::Gone => {}
            },
            Command::Follow(policy) => self.config.policy = policy,
            Command::Hold(group) => self.config.policy.hold = group,
            Command::Play(settings) => self.play(settings),
            Command::Record(settings) => self.record(settings),
        }
        Ok(())
    }

    fn start_radio(&mut self) -> Result<()> {
        match std::mem::replace(&mut self.radio, Radio::Gone) {
            Radio::Ready(receiver) => {
                self.radio = Radio::Running(Pump::start(receiver, self.config.pump)?);
                #[cfg(feature = "voice")]
                if !self.is_recording {
                    self.speech.starts_now();
                }
                self.device(DeviceState::Running);
                Ok(())
            }
            Radio::Running(pump) => {
                self.radio = Radio::Running(pump);
                Ok(())
            }
            Radio::Gone => Err(TetraEarError::not_found("there is no receiver any more")),
        }
    }

    /// Ends the present task.
    fn rest(&mut self) {
        self.listening = None;
        let ended = self.session.reset(self.at());
        self.tell(ended);
        self.look_after_speech();
    }

    /// Changes playing.
    #[cfg(feature = "voice")]
    fn play(&mut self, settings: Option<play::Settings>) {
        if let Err(error) = self.speech.play(settings) {
            self.report(vec![Report::Output(play::State::Unavailable(
                error.to_string(),
            ))]);
        }
        self.look_after_speech();
    }

    #[cfg(not(feature = "voice"))]
    fn play(&mut self, settings: Option<play::Settings>) {
        if settings.is_some() {
            let why = Report::Decoder(Some(NO_VOICE.to_owned()));
            self.out.send(Event::Speech(why));
        }
    }

    /// Changes recording.
    #[cfg(feature = "voice")]
    fn record(&mut self, settings: Option<record::Settings>) {
        let mut reports = Vec::new();
        self.speech.record(settings, &mut reports);
        self.report(reports);
        self.look_after_speech();
    }

    #[cfg(not(feature = "voice"))]
    fn record(&mut self, settings: Option<record::Settings>) {
        if settings.is_some() {
            let why = Report::RecordingStopped(NO_VOICE.to_owned());
            self.out.send(Event::Speech(why));
        }
    }

    #[cfg(feature = "voice")]
    fn report(&self, reports: Vec<Report>) {
        for report in reports {
            self.out.send(Event::Speech(report));
        }
    }

    /// Ends the sound and the files of calls that ended.
    #[cfg(feature = "voice")]
    fn look_after_speech(&mut self) {
        let mut reports = Vec::new();
        let policy = &self.config.policy;
        self.speech
            .tick(self.at(), &self.session, policy, &mut reports);
        self.report(reports);
    }

    #[cfg(not(feature = "voice"))]
    fn look_after_speech(&mut self) {}

    fn tell(&self, events: Vec<session::Event>) {
        let at = self.at();
        for event in events {
            self.out.send(Event::Heard { at, event });
        }
    }

    fn scan(&mut self, range: Range) -> Result<()> {
        let Radio::Running(pump) = &self.radio else {
            return Ok(());
        };
        let mut feed = PumpFeed {
            pump,
            desk: &self.desk,
            rate_hz: self.rate_hz,
            usable_hz: self.usable_hz,
            centre_hz: self.centre_hz,
            block: None,
            now: self.now,
            ended: false,
            refused: false,
        };
        let out = &self.out;
        let (reference, guard) = (self.reference, &mut self.guard);
        let survey = guard.run(|| {
            scan_with(&mut feed, range, reference, &mut |progress, survey| {
                out.send(Event::Scanning(progress));
                out.send(Event::Found(Box::new(survey.clone())));
            })
        });
        let ended = feed.ended;
        (self.now, self.centre_hz) = (feed.now, feed.centre_hz);
        let survey = match survey {
            Err(error) if feed.refused || is_request(&error) => {
                self.device(DeviceState::Refused(error.to_string()));
                Some(Survey::default())
            }
            other => other?,
        };
        match survey {
            Some(survey) => {
                self.reference = survey.reference;
                self.out.send(Event::Scanned(Box::new(survey)));
            }
            // It would panic again at the same place.
            None => {
                self.out.send(Event::Restarted);
                self.out.send(Event::Scanned(Box::default()));
            }
        }
        if ended {
            self.radio = Radio::Gone;
            self.device(DeviceState::Ended);
        }
        Ok(())
    }

    fn listen(&mut self, main_hz: u64) -> Result<()> {
        let follower = Follower::new(TunePlanner::new(main_hz, self.usable_hz));
        let Radio::Running(pump) = &self.radio else {
            return Ok(());
        };
        let mut feed = PumpFeed {
            pump,
            desk: &self.desk,
            rate_hz: self.rate_hz,
            usable_hz: self.usable_hz,
            centre_hz: self.centre_hz,
            block: None,
            now: self.now,
            ended: false,
            refused: false,
        };
        if !self.is_recording {
            let tuned = feed.tune(follower.centre_hz());
            if feed.refused
                && let Err(error) = tuned
            {
                self.device(DeviceState::Refused(error.to_string()));
                return Ok(());
            }
            tuned?;
        }
        // Looked at with a listener of its own, so that nothing of it is missed.
        let mut scout = Listener::new(self.rate_hz, feed.centre_hz, self.reference)?;
        let mut first = Vec::new();
        let mut left = u64::from(self.rate_hz) * FIRST_LOOK_MS / 1_000;
        while left > 0 && feed.next(left)?.is_some() {
            if let Some(block) = feed.block.take() {
                left = left.saturating_sub(block.samples.len() as u64);
                scout.push(&block.samples, block.lost, &mut |_, _, _| {});
                first.push(block);
            }
        }
        let ended = feed.ended;
        self.centre_hz = feed.centre_hz;
        if self.desk.wants_change() {
            self.now = feed.now;
            return Ok(());
        }
        let mut listener = Listener::new(self.rate_hz, self.centre_hz, self.reference)?;
        for found in scout.find() {
            listener.add(&found)?;
        }
        if !self.is_recording {
            listener.add_at(main_hz as f64)?;
        }
        self.listening = Some(Listening {
            listener,
            follower,
            main_hz,
            network: None,
            until_spectrum: 0,
            spectra: 0,
            skipped: 0,
            moving: false,
            arrived: Duration::ZERO,
        });
        self.tell_window(true);
        for block in &first {
            self.decode(block)?;
        }
        if ended {
            self.end();
        }
        Ok(())
    }

    fn tell_window(&mut self, hears_main: bool) {
        let half = match self.usable_hz {
            // As far as the filters go.
            0 => self.rate_hz / 2,
            usable => usable / 2,
        };
        let centre = self.centre_hz as f64;
        let window = Input::Window {
            low_hz: centre - f64::from(half),
            high_hz: centre + f64::from(half),
        };
        let events = self.session.apply(self.at(), window);
        self.tell(events);
        self.out.send(Event::Tuned {
            centre_hz: self.centre_hz,
            hears_main,
        });
    }

    /// The recording is over.
    fn end(&mut self) {
        self.stats();
        self.rest();
        #[cfg(feature = "voice")]
        self.speech.finish_playing();
        self.radio = Radio::Gone;
        self.device(DeviceState::Ended);
    }

    /// Takes one block.
    fn advance(&mut self) -> Result<()> {
        let Radio::Running(pump) = &self.radio else {
            return Ok(());
        };
        let received = pump.recv();
        if let Some(refusal) = pump.take_refused() {
            self.device(DeviceState::Refused(refusal.error.to_string()));
            if let Some(listening) = &mut self.listening
                && refusal.center_hz == Some(listening.follower.centre_hz())
                && std::mem::take(&mut listening.moving)
            {
                listening.follower.stay(self.centre_hz);
            }
        }
        match received {
            Received::Block(block) if self.listening.is_some() => self.decode(&block),
            Received::Block(block) => {
                self.now = block.first + block.samples.len() as u64;
                Ok(())
            }
            Received::End => {
                self.end();
                Ok(())
            }
            Received::Failed(error) => Err(error),
        }
    }

    /// Decodes a block, and starts the decoder anew if it panics.
    fn decode(&mut self, block: &Block) -> Result<()> {
        self.now = block.first + block.samples.len() as u64;
        let mut guard = self.guard;
        let done = guard.run(|| self.decode_block(block));
        self.guard = guard;
        if done?.is_some() {
            return Ok(());
        }
        // Nothing of what it was working on can be trusted.
        let ended = self.session.reset(self.at());
        self.tell(ended);
        self.look_after_speech();
        self.out.send(Event::Restarted);
        if let Some(listening) = &mut self.listening {
            listening.listener.retune(self.centre_hz)?;
            let hears_main = listening.follower.is_home();
            self.tell_window(hears_main);
        }
        Ok(())
    }

    fn decode_block(&mut self, block: &Block) -> Result<()> {
        let at = self.at();
        let Some(listening) = &mut self.listening else {
            return Ok(());
        };
        let length = block.samples.len() as u64;
        if listening.moving {
            let is_there = block.settled
                && block.center_hz.abs_diff(listening.follower.centre_hz()) < TUNED_HZ;
            listening.skipped += block.lost + length;
            if !is_there {
                if listening.skipped > u64::from(self.rate_hz) * RETUNE_MS / 1_000 {
                    return Err(TetraEarError::device("the receiver does not tune"));
                }
                return Ok(());
            }
            listening.moving = false;
            listening.arrived = at;
            listening.skipped = 0;
            self.centre_hz = block.center_hz;
            listening.listener.retune(block.center_hz)?;
            let hears_main = listening.follower.is_home();
            self.tell_window(hears_main);
        }
        let Some(listening) = &mut self.listening else {
            return Ok(());
        };
        let listener = &mut listening.listener;
        let mut heard = Vec::new();
        listener.push(&block.samples, block.lost, &mut |key, _, one| {
            heard.push((key, one));
        });
        self.reference = listener.reference();
        if listening.network.is_none() {
            let main_hz = listening.main_hz as f64;
            listening.network = listener
                .carriers()
                .iter()
                .filter(|one| is_same_carrier(listener.received_hz(one), main_hz))
                .find_map(|one| one.decoder().identity())
                .map(Identity::network);
        }
        #[cfg(feature = "voice")]
        self.speech.only(listening.network);
        let mut events = Vec::new();
        #[cfg(feature = "voice")]
        let mut reports = Vec::new();
        for carrier in listener.carriers() {
            let input = Input::Carrier {
                carrier: carrier.key() as session::CarrierKey,
                hz: self.reference.correct(listener.received_hz(carrier)),
            };
            events.append(&mut self.session.apply(at, input));
        }
        for (key, heard) in &heard {
            let carrier = listener.carriers().iter().find(|one| one.key() == *key);
            let identity = carrier.and_then(|one| one.decoder().identity().copied());
            let input = Input::Block {
                carrier: *key as session::CarrierKey,
                identity,
                heard,
            };
            events.append(&mut self.session.apply(at, input));
            #[cfg(feature = "voice")]
            self.speech.hear(
                at,
                &self.session,
                *key as session::CarrierKey,
                heard,
                &self.config.policy,
                &mut reports,
            );
        }
        events.append(&mut self.session.apply(at, Input::Tick));
        // A carrier that a call is sent to is received at once, not when the next search finds it.
        for call in self.session.calls() {
            if let Some(place) = call.place
                && place.reception == Reception::Within
                && let Some(hz) = place.hz
            {
                listener.add_at(hz)?;
            }
        }
        self.tell(events);
        #[cfg(feature = "voice")]
        self.report(reports);
        self.look_after_speech();
        #[cfg(feature = "voice")]
        if self.is_recording {
            self.speech.keep_pace();
        }
        self.look(block.samples.len() as u64)?;
        self.follow();
        Ok(())
    }

    /// Shows the spectrum, and looks for new carriers now and then.
    fn look(&mut self, samples: u64) -> Result<()> {
        let Some(listening) = &mut self.listening else {
            return Ok(());
        };
        listening.until_spectrum = listening.until_spectrum.saturating_sub(samples);
        if listening.until_spectrum > 0 {
            return Ok(());
        }
        listening.until_spectrum = u64::from(self.rate_hz) * SPECTRUM_MS / 1_000;
        listening.spectra += 1;
        let listener = &mut listening.listener;
        let looks = listening.spectra.is_multiple_of(LOOK_EVERY);
        if looks {
            for found in listener.find() {
                listener.add(&found)?;
            }
            listener.forget_silent(GIVE_UP_AFTER);
        } else {
            listener.take_spectrum();
        }
        if !listener.spectrum().is_empty() {
            self.out.send(Event::Spectrum(Spectrum {
                centre_hz: self.centre_hz,
                power: listener.spectrum().to_vec(),
            }));
        }
        if looks {
            self.stats();
        }
        Ok(())
    }

    fn stats(&self) {
        let (Some(listening), Radio::Running(pump)) = (&self.listening, &self.radio) else {
            return;
        };
        let listener = &listening.listener;
        let carriers = listener.carriers().iter().map(|carrier| CarrierStats {
            carrier: carrier.key() as session::CarrierKey,
            hz: self.reference.correct(listener.received_hz(carrier)),
            cell: carrier.decoder().identity().copied(),
            is_main: carrier.is_main(),
            is_locked: carrier.is_locked(),
            strength_db: carrier.strength_db(),
            counts: carrier.decoder().counts(),
        });
        self.out.send(Event::Stats(Box::new(Stats {
            at: self.at(),
            lost_samples: pump.stats().lost_samples,
            ppm: self.reference.ppm(),
            carriers: carriers.collect(),
        })));
    }

    /// Moves the radio if that helps.
    fn follow(&mut self) {
        let at = self.at();
        let (Some(listening), Radio::Running(pump)) = (&mut self.listening, &self.radio) else {
            return;
        };
        if listening.moving {
            return;
        }
        let network = listening.network;
        let is_wanted = |call: &&Call| network.is_none_or(|network| call.cell.network() == network);
        let calls: Vec<&Call> = self.session.calls().filter(is_wanted).collect();
        if at.saturating_sub(listening.arrived) >= ARRIVES_WITHIN
            && let Some(id) = listening.follower.away()
        {
            let hz = calls.iter().find(|call| call.id == id);
            let hz = hz.and_then(|call| call.place?.hz);
            let listener = &listening.listener;
            let is_there = listener.carriers().iter().any(|one| {
                let is_ours =
                    |cell: &Identity| listening.network.is_none_or(|n| cell.network() == n);
                one.is_locked()
                    && one.decoder().identity().is_some_and(is_ours)
                    && hz.is_some_and(|hz| is_same_carrier(listener.received_hz(one), hz))
            });
            if !is_there {
                listening.follower.give_up();
            }
        }
        if let Some(centre_hz) = listening.follower.update(&calls, &self.config.policy) {
            pump.set_center_freq(centre_hz);
            listening.moving = true;
        }
    }
}

/// Lets a scan read from the running receiver.
struct PumpFeed<'a> {
    pump: &'a Pump,
    desk: &'a Desk,
    rate_hz: u32,
    usable_hz: u32,
    centre_hz: u64,
    /// The last block.
    block: Option<Block>,
    now: u64,
    ended: bool,
    /// The receiver did not want to tune there, and goes on where it was.
    refused: bool,
}

impl PumpFeed<'_> {
    fn receive(&mut self) -> Result<Option<Block>> {
        match self.pump.recv() {
            Received::Block(block) => {
                self.now = block.first + block.samples.len() as u64;
                Ok(Some(block))
            }
            Received::End => {
                self.ended = true;
                Ok(None)
            }
            Received::Failed(error) => Err(error),
        }
    }
}

impl Feed for PumpFeed<'_> {
    fn rate_hz(&self) -> u32 {
        self.rate_hz
    }

    fn usable_hz(&self) -> u32 {
        self.usable_hz
    }

    fn centre_hz(&self) -> u64 {
        self.centre_hz
    }

    fn tune(&mut self, centre_hz: u64) -> Result<()> {
        self.pump.set_center_freq(centre_hz);
        let mut left = u64::from(self.rate_hz) * RETUNE_MS / 1_000;
        while !self.is_interrupted() {
            let Some(block) = self.receive()? else {
                return Ok(());
            };
            // One that was meant for a command before this is none of ours.
            if let Some(refusal) = self.pump.take_refused()
                && refusal.center_hz == Some(centre_hz)
            {
                self.refused = true;
                return Err(refusal.error);
            }
            if block.settled && block.center_hz.abs_diff(centre_hz) < TUNED_HZ {
                self.centre_hz = block.center_hz;
                return Ok(());
            }
            left = left.saturating_sub(block.samples.len() as u64);
            if left == 0 {
                return Err(TetraEarError::device("the receiver does not tune"));
            }
        }
        Ok(())
    }

    fn next(&mut self, _: u64) -> Result<Option<Piece<'_>>> {
        if self.is_interrupted() {
            return Ok(None);
        }
        self.block = self.receive()?;
        Ok(self.block.as_ref().map(|block| Piece {
            samples: &block.samples,
            lost: block.lost,
        }))
    }

    fn is_interrupted(&self) -> bool {
        self.desk.wants_change()
    }
}
