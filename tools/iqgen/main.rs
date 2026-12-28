//! Writes made-up recordings of TETRA cells, for trying the program without a receiver.
//!
//! The signal comes from the transmitter model in `tests/support/tx`. This program writes files and
//! does nothing else: it is not a transmitter, and must not be connected to one. All cells carry the
//! network code 901/9999, which belongs to nobody, and the sidecar says that the recording is
//! synthetic. The cells broadcast who they are and where their main carrier is, and otherwise say
//! nothing. With `--traffic`, a timeslot is in use, and carries random bits in place of speech.
//!
//! With `--story`, something happens: calls, messages and registrations, as written down in
//! `tests/support/tx/stories.rs`.

#[path = "../../tests/support/tx/mod.rs"]
#[allow(dead_code, unused_imports, reason = "shared with the tests")]
mod tx;

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use num_complex::Complex;
use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::SeedableRng;
use tetra::sdr::SampleFormat;
use tetra::sdr::capture::FileSink;
use tx::coding::{Cell, MainCarrier};
use tx::script::Script;
use tx::speech::{FRAME, Pair};
use tx::{Carrier, Downlink, Fading, Modulator, SYMBOL_RATE, Scene, Site, stories, uniform};

/// Symbols in a slot, clause 9.4.4.
const SLOT: f64 = 255.0;

/// Room between the mean power and the largest value of the format.
const HEADROOM_DB: f64 = 12.0;

#[derive(Parser)]
#[command(about = "Write a synthetic recording of TETRA cells to a file")]
struct Options {
    /// Where to write. The sidecar goes beside it
    #[arg(long)]
    out: PathBuf,
    /// cu8, cs8, cs16 or cf32
    #[arg(long, default_value = "cs16")]
    format: SampleFormat,
    /// Samples per second. 2400000, or 1000000 for a story
    #[arg(long)]
    rate: Option<u32>,
    /// Centre frequency to put in the sidecar, in Hz. 392500000, or 390450000 for a story
    #[arg(long)]
    freq: Option<u64>,
    /// Length in seconds. 5, or as long as the story
    #[arg(long)]
    seconds: Option<f64>,
    /// Something that happens, in place of silent cells: talkers, moved, late, messages, twins, full, encrypted, cipher, end-to-end,
    /// unreleased, reused
    #[arg(long, conflicts_with_all = ["carriers", "traffic", "seconds"])]
    story: Option<String>,
    /// A carrier: its distance from the centre in Hz, and after a colon its level in dB. May be
    /// repeated
    #[arg(long = "carrier", value_name = "HZ[:DB]", default_value = "100000",
          allow_hyphen_values = true, value_parser = carrier)]
    carriers: Vec<(f64, f64)>,
    /// Energy per bit over noise density of a carrier at 0 dB
    #[arg(long, default_value_t = 20.0, allow_hyphen_values = true)]
    ebn0: f64,
    /// Error of the receiver's sample clock in ppm. A true receiver's tuning is off by as much;
    /// carrier offsets do not follow by themselves
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    clock: f64,
    /// tu50 (city, 50 km/h) or ht200 (hills, 200 km/h)
    #[arg(long, value_parser = fading)]
    fading: Option<Fading>,
    /// Mark timeslot 3 of every cell as used by a call
    #[arg(long)]
    traffic: bool,
    /// What is said in the calls of a story: frames as the encoder of EN 300 395-2 writes them. 138 words of 16 bits
    /// each, the first a flag and the others one bit each, low byte first. Without it, random ones, which are
    /// noise
    #[arg(long, requires = "story")]
    speech: Option<PathBuf>,
    /// The same seed gives the same file
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

fn carrier(text: &str) -> Result<(f64, f64), String> {
    let (hz, db) = text.split_once(':').unwrap_or((text, "0"));
    let number = |text: &str| match text.parse::<f64>() {
        Ok(value) if value.is_finite() => Ok(value),
        _ => Err(format!("{text:?} is not a number")),
    };
    Ok((number(hz)?, number(db)?))
}

fn fading(text: &str) -> Result<Fading, String> {
    match text {
        "tu50" => Ok(Fading::TU50),
        "ht200" => Ok(Fading::HT200),
        _ => Err("must be tu50 or ht200".to_owned()),
    }
}

fn main() -> ExitCode {
    let options = Options::parse();
    match run(&options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("iqgen: {}: {error}", options.out.display());
            ExitCode::FAILURE
        }
    }
}

/// One carrier on its way: signal, distance from the centre, level, and when its first slot was.
type Sent = (Modulator, f64, f64, f64);

/// Cells that say who they are.
fn silent_cells(
    options: &Options,
    centre: u64,
    seconds: f64,
    rng: &mut ChaCha8Rng,
) -> Result<Vec<Sent>, Box<dyn Error>> {
    if options.carriers.len() > 63 {
        return Err("there are only 63 colour codes".into());
    }
    let mut all = Vec::new();
    for (index, (offset, level)) in options.carriers.iter().enumerate() {
        let cell = Cell {
            mcc: 901,
            mnc: 9999,
            colour: index as u8 + 1,
        };
        // Cells start at different moments, before the recording does.
        let early = uniform(rng) * 72.0 * SLOT;
        let slots = ((seconds * SYMBOL_RATE + early) / SLOT) as usize + 2;
        // The nearest channel. What is left is the error of the receiver.
        let place = centre as f64 + offset;
        let site = Site {
            cell,
            main: MainCarrier::at((place / 6_250.0).round() as u64 * 6_250),
            location_area: 100 + index as u16,
            first: 0,
            traffic: [0, 0, if options.traffic { 10 } else { 0 }, 0],
            encrypts: false,
            security: None,
        };
        let signal = Modulator::new(&Downlink::of_site(&site, slots, rng).bits);
        all.push((signal, *offset, *level, -early));
    }
    Ok(all)
}

/// Pairs of frames from a file of the speech encoder.
fn frames(path: &Path) -> Result<Vec<Pair>, Box<dyn Error>> {
    let bytes = std::fs::read(path)?;
    let words: Vec<u8> = bytes
        .chunks(2)
        .map(|word| match word {
            [0, 0] => Ok(0),
            [1, 0] => Ok(1),
            _ => Err("not a file of speech frames: a word is neither 0 nor 1"),
        })
        .collect::<Result<_, _>>()?;
    let (frames, rest) = words.as_chunks::<{ 1 + FRAME }>();
    if frames.len() < 2 || !rest.is_empty() {
        return Err("not a file of speech frames: the length is wrong".into());
    }
    let (pairs, _) = frames.as_chunks::<2>();
    let pairs = pairs.iter();
    Ok(pairs
        .map(|pair| pair.each_ref().map(|frame| frame[1..].to_vec()))
        .collect())
}

fn run(options: &Options) -> Result<(), Box<dyn Error>> {
    let mut story = match &options.story {
        None => None,
        Some(name) => {
            let found = stories::all().into_iter().find(|story| story.name == name);
            Some(found.ok_or_else(|| {
                let names: Vec<_> = stories::all().iter().map(|story| story.name).collect();
                format!("there is no story {name:?}, only {}", names.join(", "))
            })?)
        }
    };
    if let (Some(path), Some(story)) = (&options.speech, &mut story) {
        let frames = frames(path).map_err(|error| format!("{}: {error}", path.display()))?;
        for script in &mut story.carriers {
            script.speak(frames.clone());
        }
    }
    let (rate_hz, centre, seconds) = match &story {
        Some(story) => (
            1_000_000,
            390_450_000,
            story.slots as f64 * SLOT / SYMBOL_RATE,
        ),
        None => (2_400_000, 392_500_000, 5.0),
    };
    let rate_hz = options.rate.unwrap_or(rate_hz);
    let centre = options.freq.unwrap_or(centre);
    let seconds = options.seconds.unwrap_or(seconds);
    let rate = f64::from(rate_hz);
    if !(seconds > 0.0 && seconds <= 3600.0) {
        return Err("the length must be between 0 and 3600 seconds".into());
    }
    if rate < 50_000.0 {
        return Err("the rate must be at least 50000".into());
    }
    let mut rng = ChaCha8Rng::seed_from_u64(options.seed);
    let carriers = match &story {
        None => silent_cells(options, centre, seconds, &mut rng)?,
        Some(story) => {
            eprintln!("{}", story.about);
            let one = |script: &Script| {
                let signal = Modulator::new(&script.downlink(story.slots, &mut rng).bits);
                (signal, script.hz as f64 - centre as f64, 0.0, 0.0)
            };
            story.carriers.iter().map(one).collect()
        }
    };
    let mut scene = Scene::new(rate)
        .noise(options.ebn0)
        .clock(options.clock)
        .seed(options.seed);
    let mut power = rate / SYMBOL_RATE * 0.5 / 10_f64.powf(options.ebn0 / 10.0);
    for (signal, offset, level, start) in carriers {
        if offset.abs() > rate / 2.0 - 12_500.0 {
            return Err(format!("a carrier at {offset} Hz does not fit into the rate").into());
        }
        let mut one = Carrier::new(signal)
            .offset(offset)
            .level(level)
            .start(start);
        if let Some(fading) = options.fading {
            one = one.fading(fading);
        }
        scene = scene.carrier(one);
        power += 10_f64.powf(level / 10.0);
    }
    let scene = scene.gain(0.0, -HEADROOM_DB - 10.0 * power.log10());

    let mut sink = FileSink::create(&options.out, options.format, rate_hz, centre)?;
    sink.mark_synthetic()?;
    let mut stream = scene.stream();
    let mut left = (seconds * rate).round() as usize;
    let mut block = vec![Complex::new(0.0, 0.0); 65_536];
    while left > 0 {
        let count = left.min(block.len());
        stream.fill(&mut block[..count]);
        sink.write(&block[..count], 0)?;
        left -= count;
    }
    let (written, clipped) = (sink.written(), sink.clipped());
    sink.finish()?;
    eprintln!("{written} samples in {}", options.out.display());
    if clipped > 0 {
        eprintln!("{clipped} values were too large for {}", options.format);
    }
    Ok(())
}
