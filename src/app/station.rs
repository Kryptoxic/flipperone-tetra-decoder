//! Looks after the receiver for a program that runs for hours.
//!
//! One thread finds a receiver, borrows and opens it, starts [`live`](super::live) with it, and keeps the
//! [`Board`] up to date. When the receiver is pulled out it waits for it and goes on where it was. It
//! switches the receiver off when nobody has seen or heard anything for a while. The panel gives it
//! [`Order`]s, looks at the board, and is woken when there is something new, at most ten times a second and
//! never while nobody is looking.

use std::collections::VecDeque;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

#[cfg(feature = "voice")]
use super::board::Install;
use super::board::{Board, Device, Offer, Radio, Task, Trouble, main_hz};
use super::events::{Events, Next};
use super::live::{self, Command, DeviceState, Handle};
use super::pump::Receiver;
use super::receivers::{self, Found};
use super::scan::Range;
use crate::audio::{play, record};
use crate::decode::call::is_same_carrier;
use crate::error::{Result, SdrError, TetraEarError};
use crate::sdr::usb::{self, Family};
use crate::sdr::{Gain, SampleRateSupport};
use crate::store::log::Log;
use crate::store::settings::{self, Band, LastCell, Settings};
#[cfg(feature = "voice")]
use crate::voice::install::{Installer, Job};

/// Orders are looked for this often while the receiver is silent.
const TICK: Duration = Duration::from_millis(40);
/// The watcher is not woken more often than this.
const WAKE_EVERY: Duration = Duration::from_millis(100);
/// Time between two looks at what is plugged in.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// Time before a receiver that failed is tried again.
const AGAIN_AFTER: Duration = Duration::from_secs(3);
/// Lines of the installation that fit on the panel.
#[cfg(feature = "voice")]
const OUTPUT_LINES: usize = 6;
/// So long may switching off take. Borrowing a receiver cannot be broken off, and the end of the program
/// gives it back too.
const PATIENCE: Duration = Duration::from_millis(900);
/// Bands at least this wide have a half for radios and one for base stations.
const TWO_HALVES_HZ: u64 = 4_000_000;

/// Where receivers come from.
pub trait Shelf: Send {
    /// What is there now.
    ///
    /// # Errors
    ///
    /// If that cannot be found out.
    fn offers(&mut self) -> Result<Vec<Offer>>;

    /// Opens one of them. May take seconds.
    ///
    /// # Errors
    ///
    /// Whatever goes wrong.
    fn open(&mut self, key: &str) -> Result<Receiver>;

    /// Opens a receiver on the network.
    ///
    /// # Errors
    ///
    /// Whatever goes wrong.
    fn open_network(&mut self, address: &str) -> Result<Receiver> {
        receivers::open_named(&receivers::parse_source(address)?)
    }
}

/// The receivers on USB.
#[derive(Debug, Default)]
pub struct Usb {
    found: Vec<Found>,
}

/// The name of a receiver that stays the same when it is plugged in elsewhere, if it has a serial number.
fn key(found: &Found) -> String {
    let device = &found.device;
    let kind = match device.family {
        Family::Unknown => format!("{:04x}:{:04x}", device.ids.0, device.ids.1),
        family => family.name().to_owned(),
    };
    let which = device.serial.as_deref().filter(|serial| !serial.is_empty());
    format!("{kind} {}", which.unwrap_or(&device.port))
}

impl Shelf for Usb {
    fn offers(&mut self) -> Result<Vec<Offer>> {
        self.found = receivers::list(Path::new(usb::SYSFS))?;
        let offer = |found: &Found| {
            let trouble = if found.device.family == Family::SdrPlay {
                Trouble::NeedsSdrPlay
            } else {
                Trouble::DriverMissing
            };
            Offer {
                key: key(found),
                name: found.device.name().to_owned(),
                port: found.device.port.clone(),
                is_known: found.device.family != Family::Unknown,
                missing: found.missing.clone().map(|why| (trouble, why)),
            }
        };
        Ok(self.found.iter().map(offer).collect())
    }

    fn open(&mut self, wanted: &str) -> Result<Receiver> {
        let found = self.found.iter().find(|found| key(found) == wanted);
        let found = found.ok_or_else(|| TetraEarError::not_found("it was pulled out"))?;
        receivers::open_usb(&found.device)
    }
}

/// What it is told to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Order {
    /// Use these settings from now on, and keep them.
    Set(Box<Settings>),
    /// Search the bands that are switched on.
    Scan,
    /// Listen to the cell whose main carrier is at this frequency in Hz.
    Listen(u64),
    /// Do nothing.
    Rest,
    /// Hold this group while a key is down. `None` when it is up again.
    Press(Option<u32>),
    /// Look for a receiver, now.
    Retry,
    /// Empty the log.
    ClearLog,
    /// Write the log to a file.
    Export,
    /// Download and build the speech decoder.
    InstallSpeech,
    /// Whether anybody can see the panel.
    Visible(bool),
    /// Whether the spectrum is being looked at.
    Watch(bool),
}

/// What it needs to know from the start.
#[derive(Debug, Clone)]
pub struct Config {
    /// Where the settings are kept. Without it they are not.
    pub settings: Option<PathBuf>,
    /// Where exports go.
    pub exports: Option<PathBuf>,
    /// Where recordings go.
    pub recordings: Option<PathBuf>,
    /// The sound server, if it is not the usual one.
    pub server: Option<PathBuf>,
    /// In place of the setting, for tests.
    pub rest_after: Option<Duration>,
    /// Builds the speech decoder.
    #[cfg(feature = "voice")]
    pub installer: Option<Installer>,
    /// For the part below.
    pub live: live::Config,
}

impl Default for Config {
    /// Files go to the user's directories.
    fn default() -> Self {
        let dir = crate::store::log::data_dir().ok();
        Self {
            settings: dir.as_ref().map(|dir| dir.join(settings::FILE)),
            exports: dir.map(|dir| dir.join("exports")),
            recordings: record::default_dir(),
            server: None,
            rest_after: None,
            #[cfg(feature = "voice")]
            installer: super::speech::program().map(Installer::new),
            live: live::Config::default(),
        }
    }
}

enum Letter {
    Order(Order),
    /// The settings on the board are new. These were the ones before.
    Changed(Box<Settings>),
    Stop,
}

/// The station, seen from the panel. Dropping it switches everything off.
#[derive(Debug)]
pub struct Station {
    letters: mpsc::Sender<Letter>,
    board: Arc<Mutex<Board>>,
    ended: mpsc::Receiver<()>,
}

impl Station {
    /// Starts it. `wake` is called from its thread when there is something new to see.
    ///
    /// # Errors
    ///
    /// If there can be no thread.
    pub fn start(
        shelf: Box<dyn Shelf>,
        config: Config,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let loaded = config.settings.as_deref().map(settings::load);
        let (settings, notice) =
            loaded.map_or_else(Default::default, |loaded| (loaded.settings, loaded.notice));
        let task = settings
            .last
            .filter(|_| settings.resume && settings.notice_read)
            .map_or(Task::None, |last| Task::Listen(last.hz));
        let mut board = Board::new(settings);
        board.task = task;
        board.notices.extend(notice);
        let board = Arc::new(Mutex::new(board));
        let (letters, orders) = mpsc::channel();
        let (ending, ended) = mpsc::channel();
        let theirs = Arc::clone(&board);
        thread::Builder::new()
            .name("station".to_owned())
            .spawn(move || {
                let mut keeper = Keeper::new(shelf, config, theirs, Box::new(wake));
                keeper.run(&orders);
                drop(keeper);
                // Nobody may be waiting any more.
                let _ = ending.send(());
            })?;
        Ok(Self {
            letters,
            board,
            ended,
        })
    }

    /// Gives an order.
    pub fn send(&self, order: Order) {
        let letter = match order {
            // Shown at once, so that the next change is a change of these.
            Order::Set(mut new) => {
                let mut board = self.board();
                // What the station has noted in the meantime.
                new.last = board.settings.last;
                new.recent.clone_from(&board.settings.recent);
                Letter::Changed(Box::new(std::mem::replace(&mut board.settings, *new)))
            }
            order => Letter::Order(order),
        };
        // It only fails after the end.
        let _ = self.letters.send(letter);
    }

    /// What there is to show. Do not keep it for long.
    pub fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Station {
    /// Closes recordings, and gives the receiver back.
    fn drop(&mut self) {
        let _ = self.letters.send(Letter::Stop);
        let _ = self.ended.recv_timeout(PATIENCE);
    }
}

/// The parts of the spectrum to search, in this order: where base stations are in normal operation first.
#[must_use]
pub fn search_order(bands: &[Band]) -> Vec<Range> {
    let on = || bands.iter().filter(|band| band.on);
    let middle = |band: &Band| {
        let width = band.high_hz.saturating_sub(band.low_hz);
        if width < TWO_HALVES_HZ || band.low_hz < 380_000_000 || band.high_hz > 470_000_000 {
            band.low_hz
        } else {
            band.low_hz + width / 2
        }
    };
    let upper = on().map(|band| (middle(band), band.high_hz));
    let lower = on().map(|band| (band.low_hz, middle(band)));
    upper
        .chain(lower)
        .filter(|(low_hz, high_hz)| low_hz < high_hz)
        .map(|(low_hz, high_hz)| Range { low_hz, high_hz })
        .collect()
}

/// Decides when the receiver has been running for nobody.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unused {
    since: Option<Instant>,
}

impl Unused {
    /// Called again and again. Returns whether `limit` has passed since it was last of use to somebody.
    pub fn is_over(&mut self, now: Instant, is_of_use: bool, limit: Option<Duration>) -> bool {
        if is_of_use {
            self.since = None;
            return false;
        }
        let since = *self.since.get_or_insert(now);
        limit.is_some_and(|limit| now.duration_since(since) >= limit)
    }
}

/// What to show of it while it goes on.
#[cfg(feature = "voice")]
fn running(job: &Job) -> Install {
    Install::Running {
        seconds: job.elapsed().as_secs(),
        output: job.output(OUTPUT_LINES),
    }
}

/// The words of an error, for the user.
#[cfg(feature = "voice")]
fn reason(error: &TetraEarError) -> String {
    match error {
        TetraEarError::Voice(why) => why.clone(),
        other => other.to_string(),
    }
}

struct Running {
    handle: Handle,
    events: Events<live::Event>,
}

struct Keeper {
    shelf: Box<dyn Shelf>,
    config: Config,
    board: Arc<Mutex<Board>>,
    wake: Box<dyn Fn() + Send>,
    running: Option<Running>,
    #[cfg(feature = "voice")]
    installing: Option<Job>,
    /// What is left of a scan. The first is going on.
    ranges: VecDeque<Range>,
    all_ranges: usize,
    /// The next look at what is plugged in.
    look_at: Instant,
    /// What was plugged in when it was found useless to try again.
    given_up: Option<Vec<Offer>>,
    /// There was a receiver before.
    had_one: bool,
    is_visible: bool,
    is_watched: bool,
    is_resting: bool,
    unused: Unused,
    is_new: bool,
    woken: Instant,
}

impl Keeper {
    fn new(
        shelf: Box<dyn Shelf>,
        config: Config,
        board: Arc<Mutex<Board>>,
        wake: Box<dyn Fn() + Send>,
    ) -> Self {
        let now = Instant::now();
        Self {
            shelf,
            config,
            board,
            wake,
            running: None,
            #[cfg(feature = "voice")]
            installing: None,
            ranges: VecDeque::new(),
            all_ranges: 0,
            look_at: now,
            given_up: None,
            had_one: false,
            is_visible: true,
            is_watched: false,
            is_resting: false,
            unused: Unused::default(),
            is_new: true,
            woken: now,
        }
    }

    fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&mut self, letters: &mpsc::Receiver<Letter>) {
        loop {
            // With a receiver, its events set the pace.
            let wait = if self.running.is_some() {
                Duration::ZERO
            } else {
                TICK
            };
            let mut letter = letters.recv_timeout(wait);
            loop {
                match letter {
                    Ok(Letter::Order(order)) => self.obey(order),
                    Ok(Letter::Changed(old)) => self.changed(&old),
                    Err(RecvTimeoutError::Timeout) => break,
                    Ok(Letter::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                }
                letter = letters.recv_timeout(Duration::ZERO);
            }
            if self.running.is_some() {
                self.watch();
            } else if !self.is_resting && Instant::now() >= self.look_at {
                self.connect();
            }
            #[cfg(feature = "voice")]
            self.watch_install();
            self.rest_if_unused();
            if self.is_new && self.is_visible && self.woken.elapsed() >= WAKE_EVERY {
                self.is_new = false;
                self.woken = Instant::now();
                (self.wake)();
            }
        }
    }

    /// Takes in what has happened.
    fn watch(&mut self) {
        let mut wait = TICK;
        // Not without end, so that orders are obeyed when much is going on.
        for _ in 0..256 {
            let Some(running) = &self.running else { return };
            match running.events.recv_timeout(wait) {
                Next::Event(event) => self.take(&event),
                Next::Nothing => return,
                Next::Over => {
                    self.lost("the decoder has ended");
                    return;
                }
            }
            wait = Duration::ZERO;
        }
    }

    fn take(&mut self, event: &live::Event) {
        self.is_new |= !matches!(event, live::Event::Spectrum(_)) || self.is_watched;
        self.board().apply(event);
        match event {
            live::Event::Device(DeviceState::Failed(why)) => self.lost(why),
            live::Event::Device(DeviceState::Ended) => self.lost("the recording is over"),
            live::Event::Scanning(progress) => {
                let left = self.ranges.len();
                let before = self.all_ranges.saturating_sub(left) as f32;
                let part = progress.done as f32 / progress.steps.max(1) as f32;
                let mut board = self.board();
                if let Task::Scan { done, .. } = &mut board.task {
                    *done = (before + part) / self.all_ranges.max(1) as f32;
                }
            }
            live::Event::Scanned(survey) => {
                // One that was broken off belongs to a scan nobody waits for any more.
                if survey.is_complete && matches!(self.board().task, Task::Scan { .. }) {
                    self.ranges.pop_front();
                    self.scan_on();
                }
            }
            live::Event::Heard { .. } => self.remember_cell(),
            _ => {}
        }
    }

    /// Once the cell has said who it is, it is worth coming back to.
    fn remember_cell(&self) {
        let mut board = self.board();
        let Task::Listen(hz) = board.task else { return };
        let last = Some(LastCell { hz });
        let is_it = |cell: &super::board::Cell| {
            main_hz(cell.sysinfo.as_ref()).is_some_and(|main| is_same_carrier(main, hz as f64))
        };
        if board.settings.last != last && board.cells.iter().any(is_it) {
            board.settings.last = last;
            self.save(&mut board);
        }
    }

    fn save(&self, board: &mut Board) {
        if let Some(path) = &self.config.settings
            && let Err(error) = settings::save(path, &board.settings)
        {
            board.tell(format!("The settings cannot be saved: {error}"));
        }
    }

    /// The receiver is gone or useless.
    fn lost(&mut self, why: &str) {
        // Waits until the device is closed and given back.
        self.running = None;
        self.had_one = true;
        self.is_new = true;
        let key = self
            .board()
            .device
            .as_ref()
            .map(|device| device.key.clone());
        let offers = self.shelf.offers().unwrap_or_default();
        let is_there = offers.iter().any(|offer| Some(&offer.key) == key.as_ref());
        let trouble = if is_there || self.board().settings.network.is_some() {
            self.look_at = Instant::now() + AGAIN_AFTER;
            Trouble::Failed
        } else {
            self.look_at = Instant::now() + LOOK_EVERY;
            Trouble::Unplugged
        };
        let mut board = self.board();
        board.halt();
        board.offers = offers;
        board.radio = Radio::Trouble(trouble, why.to_owned());
    }

    fn trouble(&mut self, trouble: Trouble, why: impl Into<String>) {
        let radio = Radio::Trouble(trouble, why.into());
        let mut board = self.board();
        if board.radio != radio {
            board.radio = radio;
            drop(board);
            self.is_new = true;
        }
    }

    /// Looks for a receiver, and opens it.
    fn connect(&mut self) {
        self.look_at = Instant::now() + LOOK_EVERY;
        let network = self.board().settings.network.clone();
        let offers = match self.shelf.offers() {
            Ok(offers) => offers,
            Err(error) if network.is_none() => {
                self.trouble(Trouble::Failed, error.to_string());
                return;
            }
            Err(_) => Vec::new(),
        };
        if self.given_up.as_ref() == Some(&offers) {
            return;
        }
        self.given_up = None;
        {
            let mut board = self.board();
            if board.offers != offers {
                board.offers.clone_from(&offers);
                drop(board);
                self.is_new = true;
            }
        }
        if let Some(address) = network {
            self.open(&offers, &address, &address, true);
            return;
        }
        let chosen = self.board().settings.receiver.clone();
        let offer = match &chosen {
            Some(chosen) => offers.iter().find(|offer| offer.key == *chosen),
            None => {
                let known = || offers.iter().filter(|offer| offer.is_known);
                let ready = known().find(|offer| offer.missing.is_none());
                ready.or_else(|| known().next())
            }
        };
        let Some(offer) = offer else {
            let why = match (&chosen, offers.is_empty()) {
                (Some(chosen), _) => format!("{chosen} was chosen in the settings"),
                (None, true) => "Nothing is plugged in".to_owned(),
                (None, false) => "None of the USB devices is a known receiver".to_owned(),
            };
            let trouble = if self.had_one {
                Trouble::Unplugged
            } else {
                Trouble::NoReceiver
            };
            self.trouble(trouble, why);
            return;
        };
        if let Some((trouble, why)) = &offer.missing {
            self.trouble(*trouble, why.clone());
            self.given_up = Some(offers);
            return;
        }
        let (key, name) = (offer.key.clone(), offer.name.clone());
        self.open(&offers, &key, &name, false);
    }

    fn open(&mut self, offers: &[Offer], key: &str, name: &str, is_network: bool) {
        self.board().radio = Radio::Opening(name.to_owned());
        // This may take seconds.
        self.is_new = false;
        self.woken = Instant::now();
        (self.wake)();
        let opened = if is_network {
            self.shelf.open_network(key)
        } else {
            self.shelf.open(key)
        };
        let error = match opened.and_then(|receiver| self.start(receiver, key)) {
            Ok(()) => return,
            Err(error) => error,
        };
        let (trouble, is_final) = match error.sdr() {
            Some(SdrError::Refused(_)) => (Trouble::InUse, true),
            Some(SdrError::Unsupported(_)) => (Trouble::Unsuitable, true),
            Some(SdrError::DriverMissing(_)) => (Trouble::DriverMissing, true),
            Some(SdrError::Invalid(_)) => (Trouble::Failed, true),
            Some(SdrError::Unplugged(_)) => (Trouble::Unplugged, false),
            _ => (Trouble::Failed, false),
        };
        self.trouble(trouble, error.to_string());
        if is_final {
            self.given_up = Some(offers.to_vec());
        }
        self.look_at = Instant::now() + AGAIN_AFTER;
    }

    /// Sets the receiver up as the user wants it, and starts the decoder.
    fn start(&mut self, mut receiver: Receiver, key: &str) -> Result<()> {
        let radio = {
            let board = self.board();
            board.settings.radios.get(key).copied().unwrap_or_default()
        };
        let source = receiver.source_mut();
        // What a receiver of the same name does not have is no reason to do without it.
        if let Some(rate) = radio.sample_rate
            && source.capabilities().sample_rates.nearest(rate) == Some(rate)
        {
            source.set_sample_rate(rate)?;
        }
        let gain = if radio.automatic_gain {
            source.capabilities().supports_agc.then_some(Gain::Auto)
        } else {
            let gain = radio.gain_db;
            gain.and_then(|db| source.capabilities().gain.nearest_db(db).map(Gain::Db))
        };
        if let Some(gain) = gain {
            source.set_gain(gain)?;
        }
        if radio.ppm != 0 && source.capabilities().supports_ppm_correction {
            source.set_freq_correction_ppm(radio.ppm)?;
        }
        if radio.bias_tee && source.capabilities().supports_bias_tee {
            source.set_bias_tee(true)?;
        }
        let capabilities = source.capabilities();
        let device = Device {
            key: key.to_owned(),
            name: source.device().to_string(),
            sample_rate: source.sample_rate(),
            rates: rates(&capabilities.sample_rates),
            gain: source.gain(),
            gains: capabilities.gain.clone(),
            has_bias_tee: capabilities.supports_bias_tee,
            has_ppm: capabilities.supports_ppm_correction,
        };
        let mut config = self.config.live.clone();
        {
            let board = self.board();
            config.policy = board.policy();
            config.play = Some(self.play(&board.settings));
            config.record = self.record(&board.settings);
        }
        let (handle, events) = live::start(receiver, config)?;
        self.running = Some(Running { handle, events });
        self.had_one = true;
        self.is_new = true;
        let task = {
            let mut board = self.board();
            board.start(device, SystemTime::now());
            board.task
        };
        match task {
            Task::None => {}
            Task::Listen(hz) => self.command(Command::Listen(hz)),
            // The part that was going on is searched again.
            Task::Scan { .. } => self.scan_on(),
        }
        Ok(())
    }

    fn command(&self, command: Command) {
        if let Some(running) = &self.running {
            running.handle.send(command);
        }
    }

    fn play(&self, settings: &Settings) -> play::Settings {
        play::Settings {
            volume: if settings.mute { 0 } else { settings.volume },
            clean_up: settings.clean_up,
            server: self.config.server.clone(),
        }
    }

    fn record(&self, settings: &Settings) -> Option<record::Settings> {
        let dir = self.config.recordings.clone().filter(|_| settings.record)?;
        let mut record = record::Settings::new(dir);
        record.clean_up = settings.clean_up;
        Some(record)
    }

    /// Searches the next part, or ends the scan.
    fn scan_on(&mut self) {
        self.is_new = true;
        let next = self.ranges.front().copied();
        {
            let mut board = self.board();
            let done = self.all_ranges - self.ranges.len();
            board.task = next.map_or(Task::None, |range| Task::Scan {
                range,
                done: done as f32 / self.all_ranges.max(1) as f32,
            });
            board.was_scanned |= next.is_none();
        }
        self.command(next.map_or(Command::Rest, Command::Scan));
    }

    fn obey(&mut self, order: Order) {
        self.is_new = true;
        match order {
            // Went another way.
            Order::Set(_) => {}
            Order::Scan => {
                let ranges = search_order(&self.board().settings.bands);
                self.ranges = ranges.into();
                self.all_ranges = self.ranges.len();
                self.board().forget_stations();
                self.wake_up();
                self.scan_on();
            }
            Order::Listen(hz) => {
                self.ranges.clear();
                {
                    let mut board = self.board();
                    board.task = Task::Listen(hz);
                    board.settings.used(hz);
                    self.save(&mut board);
                }
                self.wake_up();
                self.command(Command::Listen(hz));
            }
            Order::Rest => {
                self.ranges.clear();
                self.board().task = Task::None;
                self.command(Command::Rest);
            }
            Order::Press(group) => {
                let mut board = self.board();
                board.pressed = group;
                let held = board.held();
                drop(board);
                self.command(Command::Hold(held));
            }
            Order::Retry => {
                self.given_up = None;
                self.look_at = Instant::now();
                self.wake_up();
            }
            Order::ClearLog => self.board().clear_log(),
            Order::Export => self.export(),
            Order::InstallSpeech => {
                #[cfg(feature = "voice")]
                self.install();
            }
            Order::Visible(is_visible) => {
                self.is_visible = is_visible;
                if is_visible && self.is_resting {
                    let mut board = self.board();
                    if let Radio::Resting(minutes) = board.radio {
                        board.tell(format!(
                            "The receiver was switched off after {minutes} min without a listener. \
                             It is being switched on again."
                        ));
                    }
                    drop(board);
                    self.wake_up();
                }
            }
            Order::Watch(is_watched) => self.is_watched = is_watched,
        }
    }

    #[cfg(feature = "voice")]
    fn install(&mut self) {
        if self.installing.is_some() {
            return;
        }
        let started = match &self.config.installer {
            Some(installer) => installer.start(),
            None => Err(TetraEarError::Voice(
                "there is no home directory".to_owned(),
            )),
        };
        let state = match started {
            Ok(job) => {
                let state = running(&job);
                self.installing = Some(job);
                state
            }
            Err(error) => Install::Failed(reason(&error)),
        };
        self.board().install = state;
    }

    #[cfg(feature = "voice")]
    fn watch_install(&mut self) {
        let Some(job) = &mut self.installing else {
            return;
        };
        let Some(result) = job.result() else {
            let state = running(job);
            let mut board = self.board();
            if board.install != state {
                board.install = state;
                drop(board);
                self.is_new = true;
            }
            return;
        };
        self.installing = None;
        self.is_new = true;
        self.board().install = match result {
            // The part below finds it by itself.
            Ok(()) => Install::Done,
            Err(error) => Install::Failed(reason(&error)),
        };
    }

    fn wake_up(&mut self) {
        if std::mem::take(&mut self.is_resting) {
            self.board().radio = Radio::Unknown;
            self.look_at = Instant::now();
        }
        self.unused = Unused::default();
    }

    /// Obeys changed settings. Those of the device need it to be opened anew.
    fn changed(&mut self, old: &Settings) {
        self.is_new = true;
        let mut board = self.board();
        self.save(&mut board);
        let new = board.settings.clone();
        let device = board.device.as_ref().map(|device| device.key.clone());
        let policy = board.policy();
        drop(board);
        if (&old.receiver, &old.network) != (&new.receiver, &new.network) {
            self.reopen();
            return;
        }
        let radio = |settings: &Settings| {
            let key = device.as_deref().unwrap_or_default();
            settings.radios.get(key).copied().unwrap_or_default()
        };
        let (before, after) = (radio(old), radio(&new));
        let slow = |r: &settings::Radio| (r.sample_rate, r.ppm, r.bias_tee);
        if slow(&before) != slow(&after) {
            let device = self.board().device.clone();
            self.reopen();
            // It stays on show. If it does not open like this, the user must be able to take it back.
            let mut board = self.board();
            board.device = device;
            if let (Some(device), Some(rate)) = (&mut board.device, after.sample_rate) {
                device.sample_rate = rate;
            }
            return;
        }
        if before != after {
            let gain = match after.gain_db {
                _ if after.automatic_gain => Gain::Auto,
                Some(db) => Gain::Db(db),
                None => Gain::Auto,
            };
            if let Some(device) = &mut self.board().device {
                device.gain = gain;
            }
            self.command(Command::Gain(gain));
        }
        let sound = |s: &Settings| (s.mute, s.volume, s.clean_up);
        if sound(old) != sound(&new) {
            self.command(Command::Play(Some(self.play(&new))));
        }
        if (old.record, old.clean_up) != (new.record, new.clean_up) {
            self.command(Command::Record(self.record(&new)));
        }
        let wishes = |s: &Settings| {
            let skipped = s.skipped.clone();
            (s.held, skipped, s.chase, s.play_encrypted)
        };
        if wishes(old) != wishes(&new) {
            self.command(Command::Follow(policy));
        }
    }

    fn reopen(&mut self) {
        self.running = None;
        self.had_one = false;
        self.given_up = None;
        self.look_at = Instant::now();
        let mut board = self.board();
        board.halt();
        board.radio = if self.is_resting {
            return;
        } else {
            Radio::Unknown
        };
    }

    fn export(&self) {
        let mut board = self.board();
        let done = self.config.exports.as_ref().map_or_else(
            || Err(TetraEarError::invalid("there is no place for files")),
            |dir| export(dir, &board),
        );
        match done {
            Ok((path, count)) => board.tell(format!("{count} events saved to {}", path.display())),
            Err(error) => board.tell(format!("Not saved: {error}")),
        }
    }

    /// Saves power when the receiver runs for nobody.
    fn rest_if_unused(&mut self) {
        let (is_of_use, minutes) = {
            let board = self.board();
            let is_scanning = matches!(board.task, Task::Scan { .. });
            (
                self.is_visible || is_scanning || board.is_sounding(),
                board.settings.rest_after_minutes,
            )
        };
        let limit = self
            .config
            .rest_after
            .or_else(|| (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60)));
        if self.unused.is_over(Instant::now(), is_of_use, limit) && !self.is_resting {
            self.running = None;
            self.is_resting = true;
            let mut board = self.board();
            board.halt();
            board.radio = Radio::Resting(minutes);
        }
    }
}

/// Writes the journal to a new file. Returns which, and how many events are in it.
fn export(dir: &Path, board: &Board) -> Result<(PathBuf, usize)> {
    let (lines, started) = board.journal();
    let now = super::clock::Local::at(SystemTime::now());
    let ((year, month, day), (hour, minute, second)) = (now.date, now.time);
    let path = dir.join(format!(
        "{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}.jsonl"
    ));
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let mut log = Log::create(&path, board.level(), started)?;
    for line in lines {
        log.write(line)?;
    }
    log.flush()?;
    Ok((path, lines.len()))
}

/// Rates worth offering: whole numbers of kHz that are wide enough for some carriers and not too much for a small computer.
fn rates(support: &SampleRateSupport) -> Vec<u32> {
    let usual = [
        1_024, 2_000, 2_048, 2_400, 2_500, 3_000, 4_000, 6_000, 8_000, 10_000,
    ];
    let usual = usual.map(|khz| khz * 1_000);
    let mut rates: Vec<u32> = match support {
        SampleRateSupport::Discrete(rates) => rates.clone(),
        SampleRateSupport::Fixed(rate) => vec![*rate],
        SampleRateSupport::Range { .. } => {
            let has = |rate: &u32| support.nearest(*rate) == Some(*rate);
            usual.into_iter().filter(has).collect()
        }
    };
    rates.retain(|rate| (1_000_000..=10_000_000).contains(rate) && rate.is_multiple_of(1_000));
    rates.sort_unstable();
    rates
}
