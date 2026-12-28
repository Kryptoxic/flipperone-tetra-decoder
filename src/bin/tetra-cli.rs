//! The decoder without a screen.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use clap::{Args, Parser, Subcommand};
use tetra::app::clock::Local;
use tetra::app::events::{Events, Next};
use tetra::app::export;
use tetra::app::follow::Policy;
use tetra::app::listener::Listener;
use tetra::app::live::{self, Config, DeviceState, Report, Stats};
use tetra::app::pump::{Pump, PumpConfig, Received, Receiver};
use tetra::app::receivers;
use tetra::app::scan::{Range, Station, Survey, scan};
use tetra::audio::{play, record};
use tetra::decode::carrier::{Heard, Info};
use tetra::decode::reference::Reference;
use tetra::decode::session;
use tetra::error::{Result, TetraEarError};
use tetra::lower_mac::channels::Usage;
use tetra::lower_mac::downlink::Identity;
use tetra::mac::broadcast::Bsch;
use tetra::phy::frequency::Link;
use tetra::sdr::capture::FileSink;
use tetra::sdr::usb::{Family, SYSFS};
use tetra::sdr::{self, Gain, LossCount, SampleFormat};
use tetra::store::log::{Level, Log};
use tetra::store::settings::Chase;

/// Receive-only TETRA decoder, without a screen
#[derive(Debug, Parser)]
#[command(name = "tetra-cli", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List the receivers that are plugged in
    Devices,
    /// Find the networks in a band
    Scan(Scan),
    /// Follow a network live
    Listen(Listen),
    /// Tell what happens in a recording of samples
    Decode(Decode),
    /// Record samples from a receiver
    Record(Record),
}

/// Which receiver to use, and how.
#[derive(Debug, Args)]
struct Choice {
    /// Samples per second, in millions. Without it, what suits the receiver
    #[arg(long, value_name = "MSPS", value_parser = megahertz)]
    rate: Option<u64>,
    /// Gain in dB, or "auto". Without it, a value to start from
    #[arg(long, value_name = "DB", value_parser = gain, allow_negative_numbers = true)]
    gain: Option<Gain>,
    /// The receiver at this USB port, as listed by "devices". Needed only if there are several
    #[arg(long, conflicts_with = "source")]
    port: Option<String>,
    /// A receiver on the network: rtl_tcp://host:port or sdr://host:port. Or a recording
    #[arg(long)]
    source: Option<String>,
}

/// A recording is searched where it was made, and what lies outside the band is left out.
#[derive(Debug, Args)]
struct Scan {
    /// From where to where, in MHz: 380-400
    #[arg(long, value_name = "MHZ-MHZ", value_parser = band)]
    band: Range,
    #[command(flatten)]
    receiver: Choice,
}

/// What to print.
#[derive(Debug, Args)]
struct Form {
    /// One JSON object per line
    #[arg(long)]
    json: bool,
    /// Also what messages say: texts, status numbers, locations. Reading what others wrote is
    /// forbidden in many countries
    #[arg(long)]
    content: bool,
}

impl Form {
    fn level(&self) -> Level {
        if self.content {
            eprintln!("{}", Level::CONTENT_NOTICE);
            return Level::Content;
        }
        Level::Activity
    }
}

/// Looks for the network in a band, and then follows it until interrupted.
#[derive(Debug, Args)]
struct Listen {
    /// Country and network code, and the colour code to choose one cell: 901/9999 or 901/9999/1
    #[arg(long, value_name = "MCC/MNC[/CC]", value_parser = wanted)]
    cell: Wanted,
    /// Where to look for it, in MHz
    #[arg(long, value_name = "MHZ-MHZ", value_parser = band, default_value = "380-400")]
    band: Range,
    /// Follow calls of this group first
    #[arg(long, value_name = "GSSI")]
    hold: Option<u32>,
    /// Leave the main carrier for calls that cannot be received together with it: those of the held group, or any
    /// clear one if no group is held. Others go unnoticed meanwhile
    #[arg(long, value_name = "held|any", value_parser = chase)]
    chase: Option<Chase>,
    /// Play clear speech, one call at a time
    #[arg(long)]
    play: bool,
    /// Play encrypted calls too. They are not decrypted, so this is noise. They are never saved
    #[arg(long, requires = "play")]
    encrypted: bool,
    /// Save the call that is heard to files in this directory. Recording what others say is forbidden in
    /// many countries
    #[arg(long, value_name = "DIR")]
    record: Option<PathBuf>,
    /// Save the speech exactly as it was decoded. Without this it is cleaned up: less buzz, even loudness, brighter
    #[arg(long, requires = "record")]
    raw: bool,
    /// Stop after this many seconds
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u32).range(1..))]
    seconds: Option<u32>,
    #[command(flatten)]
    form: Form,
    #[command(flatten)]
    receiver: Choice,
}

/// One line for each thing that happens: calls, talkers, messages, registrations. The time counts from
/// the beginning of the recording.
#[derive(Debug, Args)]
struct Decode {
    /// The recording. Rate and frequency come from the file beside it, see "record"
    file: String,
    #[command(flatten)]
    form: Form,
    /// Save every clear call to files in this directory. Recording what others say is forbidden in many
    /// countries
    #[arg(long, value_name = "DIR", conflicts_with = "blocks")]
    wav: Option<PathBuf>,
    /// Save the speech exactly as it was decoded. Without this it is cleaned up: less buzz, even loudness, brighter
    #[arg(long, requires = "wav")]
    raw: bool,
    /// Instead, one line for each block: frequency, time as hyperframe/multiframe/frame/timeslot,
    /// channel, and whether it passed its check
    #[arg(long, conflicts_with_all = ["json", "content"])]
    blocks: bool,
}

/// The cells of interest.
#[derive(Debug, Clone, Copy)]
struct Wanted {
    mcc: u16,
    mnc: u16,
    colour: Option<u8>,
}

impl Wanted {
    fn is(self, cell: &Identity) -> bool {
        (cell.mcc, cell.mnc) == (self.mcc, self.mnc)
            && self.colour.is_none_or(|colour| colour == cell.colour_code)
    }
}

fn chase(text: &str) -> std::result::Result<Chase, String> {
    match text {
        "held" => Ok(Chase::Held),
        "any" => Ok(Chase::Any),
        _ => Err("expected held or any".to_owned()),
    }
}

fn wanted(text: &str) -> std::result::Result<Wanted, String> {
    let mut parts = text.split('/').map(str::parse::<u16>);
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Ok(mcc @ 0..=1023)), Some(Ok(mnc @ 0..=16_383)), colour, None) => {
            let colour = match colour {
                None => None,
                Some(Ok(colour @ 0..=63)) => Some(colour as u8),
                Some(_) => return Err("a colour code is a number up to 63".to_owned()),
            };
            Ok(Wanted { mcc, mnc, colour })
        }
        _ => Err("not a network like 901/9999".to_owned()),
    }
}

/// Recordings can contain other people's communications. Keep them to yourself.
#[derive(Debug, Args)]
struct Record {
    /// Where to tune, in MHz: 392.5
    #[arg(long, value_name = "MHZ", value_parser = megahertz)]
    freq: u64,
    /// How long
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    seconds: u32,
    #[command(flatten)]
    receiver: Choice,
    /// The file. Its ending chooses the format: cu8, cs8, cs16 or cf32
    out: PathBuf,
}

fn megahertz(text: &str) -> std::result::Result<u64, String> {
    let value: f64 = text.parse().map_err(|_| "not a number".to_owned())?;
    if value.is_finite() && value > 0.0 && value < 100_000.0 {
        Ok((value * 1e6).round() as u64)
    } else {
        Err("not a frequency in MHz".to_owned())
    }
}

fn band(text: &str) -> std::result::Result<Range, String> {
    let (low, high) = text.split_once('-').ok_or("not a band like 380-400")?;
    let (low_hz, high_hz) = (megahertz(low)?, megahertz(high)?);
    if low_hz >= high_hz {
        return Err("the upper end has to be above the lower one".to_owned());
    }
    Ok(Range { low_hz, high_hz })
}

fn gain(text: &str) -> std::result::Result<Gain, String> {
    text.parse().map_err(|e: TetraEarError| e.to_string())
}

fn main() -> ExitCode {
    // SAFETY: nothing has started a thread yet.
    unsafe { sdr::loader::use_bundled_drivers() };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    let result = match Cli::parse().command {
        Command::Devices => devices(),
        Command::Record(options) => record(&options),
        Command::Scan(options) => find_networks(&options),
        Command::Decode(options) => decode(&options),
        Command::Listen(options) => listen(&options),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tetra-cli: {error}");
            ExitCode::FAILURE
        }
    }
}

fn devices() -> Result<()> {
    match receivers::list(Path::new(SYSFS)) {
        Ok(found) if found.is_empty() => println!("Nothing is plugged in."),
        Ok(found) => {
            for one in found {
                let device = &one.device;
                println!(
                    "{:<10} {:<12} {}{}",
                    device.port,
                    device.family.name(),
                    device.name(),
                    device
                        .serial
                        .as_ref()
                        .map(|serial| format!(", serial {serial}"))
                        .unwrap_or_default()
                );
                match one.missing {
                    Some(missing) => println!("{:<10} cannot be used: {missing}", ""),
                    None if device.family == Family::Unknown => {
                        println!("{:<10} not known to be a receiver", "");
                    }
                    None => println!("{:<10} ready", ""),
                }
            }
        }
        Err(error) => println!("USB devices cannot be listed: {error}"),
    }
    // Under flipctl the drivers see nothing before a device is lent, and that is no news.
    if std::env::var_os("FLIPCTL_SOCKET").is_none() {
        let offered = sdr::enumerate_all();
        if !offered.is_empty() {
            println!("\nThe drivers offer:");
        }
        for info in offered {
            println!("{info}");
        }
    }
    Ok(())
}

fn record(options: &Record) -> Result<()> {
    let format = SampleFormat::from_path(&options.out).ok_or_else(|| {
        TetraEarError::invalid(format!(
            "{}: the name has to end in .cu8, .cs8, .cs16 or .cf32",
            options.out.display()
        ))
    })?;
    let mut receiver = open(&options.receiver)?;
    let source = receiver.source_mut();
    source.set_center_freq(options.freq)?;
    // What the hardware made of it.
    let (rate, center) = (source.sample_rate(), source.center_freq());
    let count = source.loss_count();
    eprintln!(
        "{}: {:.6} MHz, {:.3} Msps, gain {}",
        source.device(),
        center as f64 / 1e6,
        f64::from(rate) / 1e6,
        source.gain()
    );

    let mut sink = FileSink::create(&options.out, format, rate, center)?;
    let wanted = u64::from(options.seconds) * u64::from(rate);
    let pump = Pump::start(receiver, PumpConfig::default())?;
    let mut failure = None;
    while sink.written() < wanted {
        match pump.recv() {
            Received::Block(block) => {
                let left = usize::try_from(wanted - sink.written()).unwrap_or(usize::MAX);
                let end = block.samples.len().min(left);
                sink.write(&block.samples[..end], block.lost)?;
            }
            Received::End => break,
            Received::Failed(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    pump.stop();

    let (written, clipped) = (sink.written(), sink.clipped());
    let sidecar = sink.finish()?;
    let lost: u64 = sidecar.gaps.iter().map(|gap| gap.lost).sum();
    eprintln!(
        "{written} samples, {:.3} s, in {}",
        written as f64 / f64::from(rate),
        options.out.display()
    );
    eprintln!(
        "{} gaps, {lost} samples lost{}",
        sidecar.gaps.len(),
        match count {
            LossCount::Exact => "",
            LossCount::Estimated => " (estimated: this driver does not count them)",
        }
    );
    if clipped > 0 {
        eprintln!("{clipped} values were too large for {format}. Try less gain");
    }
    failure.map_or(Ok(()), Err)
}

fn find_networks(options: &Scan) -> Result<()> {
    let mut receiver = open(&options.receiver)?;
    let source = receiver.source_mut();
    eprintln!(
        "{}: {:.3} Msps, gain {}",
        source.device(),
        f64::from(source.sample_rate()) / 1e6,
        source.gain()
    );
    let survey = scan(source, options.band)?;
    quietly(print_survey(&survey))
}

fn print_survey(survey: &Survey) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if survey.stations.is_empty() {
        writeln!(out, "No network found.")?;
    } else {
        writeln!(
            out,
            "{:<14} {:<4} {:<5} {:<3} {:<5} {:>3}  {:<9}  NOTE",
            "FREQUENCY", "MCC", "MNC", "CC", "LA", "dB", "BLOCKS OK"
        )?;
    }
    for station in &survey.stations {
        let area = station.sysinfo.map_or_else(
            || "?".to_owned(),
            |sysinfo| sysinfo.location_area.to_string(),
        );
        let good = station.counts.share().unwrap_or(0.0);
        writeln!(
            out,
            "{:.6} MHz {:<4} {:<5} {:<3} {:<5} {:>3.0}  {:<9}  {}",
            survey.frequency_hz(station) / 1e6,
            station.identity.mcc,
            station.identity.mnc,
            station.identity.colour_code,
            area,
            station.strength_db,
            format!("{:.0}%", good * 100.0),
            note(station)
        )?;
    }
    for hz in &survey.unidentified {
        let hz = survey.reference.correct(*hz);
        writeln!(out, "{:.6} MHz not identified", hz / 1e6)?;
    }
    drop(out);
    match survey.reference.ppm() {
        Some(ppm) => {
            eprintln!("Frequencies are corrected: the receiver shows them {ppm:+.1} ppm off.")
        }
        None if !survey.stations.is_empty() => {
            eprintln!("The receiver's own error is not known. Frequencies can be off by some kHz.");
        }
        None => {}
    }
    if survey.lost_samples > 0 {
        eprintln!("{} samples were lost on the way", survey.lost_samples);
    }
    Ok(())
}

fn note(station: &Station) -> String {
    if station.is_main {
        return "main carrier".to_owned();
    }
    match station.sysinfo.map(|sysinfo| sysinfo.main_carrier) {
        None => String::new(),
        Some(main) => match main.and_then(|plan| plan.frequency_hz(Link::Downlink)) {
            Some(hz) => format!("main carrier is {:.6} MHz", hz / 1e6),
            None => "names no main carrier".to_owned(),
        },
    }
}

/// A reader that has seen enough, as `head` has, is no failure.
fn quietly(result: io::Result<()>) -> Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => Ok(other?),
    }
}

/// Without a speech decoder it makes no sense to begin with something that is to be heard.
fn check_speech(config: &Config) -> Result<()> {
    if config.play.is_none() && config.record.is_none() {
        return Ok(());
    }
    #[cfg(feature = "voice")]
    return config.speech.start().map(drop);
    #[cfg(not(feature = "voice"))]
    Err(TetraEarError::invalid(
        "this program was built without the feature `voice`",
    ))
}

fn decode(options: &Decode) -> Result<()> {
    let info = receivers::parse_source(&options.file)?;
    if info.backend != sdr::Backend::File {
        return Err(TetraEarError::invalid("decode reads recordings only"));
    }
    let receiver = receivers::open_named(&info)?;
    if options.blocks {
        return decode_blocks(receiver);
    }
    let mut teller = Teller::new(&options.form, None, false);
    let record = options.wav.as_ref().map(|dir| {
        eprintln!("{}", record::NOTICE);
        record::Settings {
            every_call: true,
            at_once: usize::MAX,
            clean_up: !options.raw,
            ..record::Settings::new(dir.clone())
        }
    });
    let config = Config {
        record,
        ..Config::default()
    };
    check_speech(&config)?;
    let (handle, events) = live::start(receiver, config)?;
    handle.send(live::Command::Listen(0));
    let mut stats = None;
    let result = follow(&events, &mut teller, &mut stats, None);
    let stats = stats.unwrap_or_default();
    for carrier in &stats.carriers {
        eprintln!(
            "{:.6} MHz: {}, {} of {} blocks good",
            carrier.hz / 1e6,
            carrier
                .cell
                .map_or_else(|| "not identified".to_owned(), |cell| cell.to_string()),
            carrier.counts.good,
            carrier.counts.blocks
        );
    }
    if stats.carriers.is_empty() {
        eprintln!("No carrier found.");
    }
    if stats.lost_samples > 0 {
        eprintln!("{} samples are missing", stats.lost_samples);
    }
    result
}

/// Set by the interrupt key.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

/// The time of day where the user is.
fn local(time: SystemTime) -> String {
    let (hour, minute, second) = Local::at(time).time;
    format!("{hour:02}:{minute:02}:{second:02}")
}

/// Prints events.
struct Teller {
    level: Level,
    json: bool,
    /// Only what is about these cells.
    wanted: Option<Wanted>,
    /// Whether the time of day is that of the events.
    is_live: bool,
    started: Option<SystemTime>,
    log: Option<Log<io::Stdout>>,
}

impl Teller {
    fn new(form: &Form, wanted: Option<Wanted>, is_live: bool) -> Self {
        Self {
            level: form.level(),
            json: form.json,
            wanted,
            is_live,
            started: None,
            log: None,
        }
    }

    /// The receiver runs: times count from now.
    fn start(&mut self) -> Result<()> {
        self.started = self.is_live.then(SystemTime::now);
        if self.json {
            self.log = Some(Log::new(io::stdout(), self.level, self.started)?);
        }
        Ok(())
    }

    fn tell(&mut self, at: Duration, event: &session::Event) -> Result<()> {
        if let (Some(wanted), Some(cell)) = (self.wanted, export::cell_of(event))
            && !wanted.is(&cell)
        {
            return Ok(());
        }
        if let Some(log) = &mut self.log {
            if let Some(record) = export::record(at, event, self.level) {
                log.write(&record)?;
            }
            return Ok(());
        }
        if let Some(line) = export::sentence(at, event, self.level) {
            let time = match self.started {
                Some(started) => local(started + at),
                None => {
                    let at = at.as_secs();
                    format!("{:02}:{:02}:{:02}", at / 3_600, at / 60 % 60, at % 60)
                }
            };
            writeln!(io::stdout(), "{time}  {line}")?;
        }
        Ok(())
    }
}

/// Prints what happens until the end, the interrupt key, or `limit`.
fn follow(
    events: &Events<live::Event>,
    teller: &mut Teller,
    stats: &mut Option<Stats>,
    limit: Option<Duration>,
) -> Result<()> {
    let end = limit.map(|limit| Instant::now() + limit);
    let mut lost = 0;
    while !INTERRUPTED.load(Ordering::Relaxed) && end.is_none_or(|end| Instant::now() < end) {
        let event = match events.recv_timeout(Duration::from_millis(100)) {
            Next::Event(event) => event,
            Next::Nothing => continue,
            Next::Over => break,
        };
        match event {
            live::Event::Heard { at, event } => match teller.tell(at, &event) {
                // A reader that has seen enough, as `head` has, is no failure.
                Err(TetraEarError::Io(error)) if error.kind() == io::ErrorKind::BrokenPipe => break,
                other => other?,
            },
            live::Event::Device(DeviceState::Running) => teller.start()?,
            live::Event::Device(DeviceState::Refused(why)) => eprintln!("refused: {why}"),
            live::Event::Device(DeviceState::Failed(why)) => {
                return Err(TetraEarError::device(why));
            }
            live::Event::Device(DeviceState::Ended) => break,
            live::Event::Tuned {
                centre_hz,
                hears_main,
            } if teller.is_live => {
                let note = if hears_main {
                    ""
                } else {
                    ", away from the main carrier"
                };
                eprintln!("tuned to {:.6} MHz{note}", centre_hz as f64 / 1e6);
            }
            live::Event::Speech(report) => match report {
                Report::Recorded { path, length } => {
                    eprintln!("{:.1} s in {}", length.as_secs_f64(), path.display());
                }
                Report::RecordingStopped(why) => eprintln!("{why}"),
                Report::Output(play::State::Unavailable(why)) => eprintln!("no sound: {why}"),
                Report::Decoder(Some(why)) => eprintln!("no sound: {why}"),
                Report::Decoder(None) => eprintln!("the speech decoder works"),
                Report::Output(_) | Report::Hearing(_) => {}
            },
            live::Event::Restarted => eprintln!("the decoder failed and was started again"),
            live::Event::Stats(new) => {
                if teller.is_live && new.lost_samples > lost {
                    eprintln!("{} samples lost so far", new.lost_samples);
                }
                lost = new.lost_samples;
                *stats = Some(*new);
            }
            live::Event::Tuned { .. }
            | live::Event::Scanning(_)
            | live::Event::Found(_)
            | live::Event::Scanned(_)
            | live::Event::Spectrum(_) => {}
        }
    }
    Ok(())
}

fn listen(options: &Listen) -> Result<()> {
    if options.chase == Some(Chase::Held) && options.hold.is_none() {
        return Err(TetraEarError::invalid("--chase held needs a group: --hold"));
    }
    let receiver = open(&options.receiver)?;
    let is_recording = receiver.source().backend() == sdr::Backend::File;
    let mut teller = Teller::new(&options.form, Some(options.cell), !is_recording);
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        let handler = interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }
    let config = Config {
        policy: Policy {
            hold: options.hold,
            chase: options.chase.unwrap_or_default(),
            clear_only: !options.encrypted,
            ..Policy::default()
        },
        play: options.play.then(play::Settings::default),
        record: options.record.clone().map(|dir| {
            eprintln!("{}", record::NOTICE);
            record::Settings {
                clean_up: !options.raw,
                ..record::Settings::new(dir)
            }
        }),
        ..Config::default()
    };
    check_speech(&config)?;
    let (handle, events) = live::start(receiver, config)?;
    let main_hz = if is_recording {
        0
    } else {
        handle.send(live::Command::Scan(options.band));
        match find(&events, options.cell, &mut teller)? {
            Some(hz) => hz,
            None => return Ok(()),
        }
    };
    handle.send(live::Command::Listen(main_hz));
    let limit = options.seconds.map(|s| Duration::from_secs(s.into()));
    let result = follow(&events, &mut teller, &mut None, limit);
    handle.stop();
    result
}

/// Waits for the scan, and gives the frequency of the main carrier. `None` if interrupted.
fn find(events: &Events<live::Event>, wanted: Wanted, teller: &mut Teller) -> Result<Option<u64>> {
    while !INTERRUPTED.load(Ordering::Relaxed) {
        match events.recv_timeout(Duration::from_millis(100)) {
            Next::Event(live::Event::Device(DeviceState::Running)) => teller.start()?,
            Next::Event(live::Event::Device(
                DeviceState::Failed(why) | DeviceState::Refused(why),
            )) => return Err(TetraEarError::device(why)),
            Next::Event(live::Event::Scanning(progress)) => {
                eprintln!(
                    "searched {} of {} parts of the band",
                    progress.done, progress.steps
                );
            }
            Next::Event(live::Event::Scanned(survey)) => {
                let stations = survey.stations.iter().filter(|s| wanted.is(&s.identity));
                let best = stations.max_by(|a, b| {
                    (a.is_main, a.strength_db)
                        .partial_cmp(&(b.is_main, b.strength_db))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                let Some(best) = best else {
                    return Err(TetraEarError::not_found(
                        "that network was not found in this band",
                    ));
                };
                let announced = best.sysinfo.and_then(|sysinfo| sysinfo.main_carrier);
                let hz = announced
                    .and_then(|plan| plan.frequency_hz(Link::Downlink))
                    .unwrap_or_else(|| survey.frequency_hz(best));
                eprintln!("{} on {:.6} MHz", best.identity, hz / 1e6);
                return Ok(Some(hz.round() as u64));
            }
            Next::Event(_) | Next::Nothing => {}
            Next::Over => return Ok(None),
        }
    }
    Ok(None)
}

fn decode_blocks(mut receiver: Receiver) -> Result<()> {
    let source = receiver.source_mut();
    source.start_stream()?;
    let (rate, center) = (source.sample_rate(), source.center_freq());
    // Carriers are looked for in the first tenth of a second, and then again every second.
    let tenth = rate as usize / 10;
    let mut samples = vec![num_complex::Complex::default(); tenth];
    let mut listener = Listener::new(rate, center, Reference::new())?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut failure = Ok(());
    let mut counted = 0;
    for round in 0_u64.. {
        let mut filled = 0;
        // A gap has to come before the samples it is pushed with.
        let mut lost = 0;
        while filled < tenth && lost == 0 {
            let count = source.read(&mut samples[filled..])?;
            if count == 0 {
                break;
            }
            let total = source.lost_samples();
            if total > counted && filled > 0 {
                listener.push(&samples[..filled], 0, &mut |_, hz, heard| {
                    keep(&mut failure, print_block(&mut out, hz, &heard));
                });
                samples.copy_within(filled..filled + count, 0);
                filled = 0;
            }
            lost = total - counted;
            counted = total;
            filled += count;
        }
        if filled == 0 {
            break;
        }
        if round == 0 {
            // Looked at with a listener of its own, so that nothing of it is missed.
            let mut first = Listener::new(rate, center, Reference::new())?;
            first.push(&samples[..filled], lost, &mut |_, _, _| {});
            for found in first.find() {
                listener.add(&found)?;
            }
        } else if round % 10 == 0 || listener.carriers().is_empty() {
            for found in listener.find() {
                listener.add(&found)?;
            }
        }
        listener.push(&samples[..filled], lost, &mut |_, hz, heard| {
            keep(&mut failure, print_block(&mut out, hz, &heard));
        });
        if failure.is_err() {
            break;
        }
    }
    keep(&mut failure, out.flush());
    quietly(failure)?;
    for carrier in listener.carriers() {
        let hz = listener.reference().correct(listener.received_hz(carrier));
        let counts = carrier.decoder().counts();
        let cell = carrier.decoder().identity();
        eprintln!(
            "{:.6} MHz: {}, {} of {} blocks good",
            hz / 1e6,
            cell.map_or_else(|| "not identified".to_owned(), ToString::to_string),
            counts.good,
            counts.blocks
        );
    }
    if listener.carriers().is_empty() {
        eprintln!("No carrier found.");
    }
    Ok(())
}

/// Keeps the first failure.
fn keep(failure: &mut io::Result<()>, result: io::Result<()>) {
    if failure.is_ok() {
        *failure = result;
    }
}

fn print_block(out: &mut impl Write, hz: f64, heard: &Heard) -> io::Result<()> {
    let time = if heard.time_known {
        heard.time.to_string()
    } else {
        "?".to_owned()
    };
    let verdict = match heard.decoded.check() {
        Some(true) => "ok",
        Some(false) => "BAD",
        None => "-",
    };
    write!(
        out,
        "{:.4}  {time:<13} {:<7} {verdict:<4}",
        hz / 1e6,
        heard.channel_name()
    )?;
    match heard.info {
        Some(Info::Bsch(Bsch::Sync(sync))) => write!(out, "{}", sync.identity)?,
        Some(Info::Bsch(Bsch::DirectMode)) => write!(out, "Direct Mode")?,
        Some(Info::Sysinfo(sysinfo)) => {
            write!(out, "LA {}", sysinfo.location_area)?;
            if let Some(hz) = sysinfo
                .main_carrier
                .and_then(|plan| plan.frequency_hz(Link::Downlink))
            {
                write!(out, ", main carrier {:.6} MHz", hz / 1e6)?;
            }
        }
        None => match heard.usage() {
            Some(Usage::Unallocated) => write!(out, "not in use")?,
            Some(Usage::AssignedControl) => write!(out, "assigned control")?,
            Some(Usage::CommonControl) => write!(out, "common control")?,
            Some(Usage::CommonAndAssignedControl) => write!(out, "common and assigned control")?,
            Some(Usage::Traffic(marker)) => write!(out, "traffic, marker {marker}")?,
            None => {}
        },
    }
    writeln!(out)
}

/// Opens the receiver with the rate and the gain that were asked for.
fn open(choice: &Choice) -> Result<Receiver> {
    let mut receiver = choose(choice)?;
    let source = receiver.source_mut();
    if let Some(rate) = choice.rate {
        let rate = u32::try_from(rate)
            .map_err(|_| TetraEarError::invalid("no receiver has that sample rate"))?;
        source.set_sample_rate(rate)?;
    }
    if let Some(gain) = choice.gain {
        source.set_gain(gain)?;
    }
    Ok(receiver)
}

fn choose(options: &Choice) -> Result<Receiver> {
    if let Some(source) = &options.source {
        return receivers::open_named(&receivers::parse_source(source)?);
    }
    let mut found = receivers::list(Path::new(SYSFS)).map_err(|error| {
        TetraEarError::not_found(format!(
            "no receiver is plugged in, or USB devices cannot be listed: {error}"
        ))
    })?;
    match &options.port {
        Some(port) => found.retain(|one| &one.device.port == port),
        None => found.retain(|one| one.device.family != Family::Unknown),
    }
    match found.as_slice() {
        [one] => receivers::open_usb(&one.device),
        [] => Err(TetraEarError::not_found("no receiver is plugged in there")),
        _ => Err(TetraEarError::invalid(
            "there are several receivers, choose one with --port",
        )),
    }
}
