//! A made-up receiver in a made-up band, for `tetra-app --demo`.
//!
//! The signal is the one of the tests, `tests/support/tx`, in the time it would take on the air. The rest of
//! the program cannot tell the difference, so this shows the real thing without a device. It is only in
//! development builds: `main.rs` leaves it out of a release.

#[path = "../../tests/support/tx/mod.rs"]
#[allow(dead_code, unused_imports, reason = "shared with the tests")]
mod tx;

#[cfg(feature = "voice")]
#[path = "../../tests/support/tones.rs"]
mod tones;

use std::path::Path;
use std::time::{Duration, Instant};

use num_complex::Complex;
use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::SeedableRng;
use tetra::app::board::{Offer, Settings};
use tetra::app::live;
use tetra::app::pump::Receiver;
use tetra::app::station::{Config, Shelf};
use tetra::error::{Result, TetraEarError};
use tetra::sdr::{
    Backend, Capabilities, DeviceInfo, FreqRange, Gain, GainSupport, SampleFormat,
    SampleRateSupport, SdrSource,
};
use tetra::store::settings::{self, Band};
use tx::messages::{Channel, Resource, To, call, mobility, short};
use tx::script::{Script, at};
#[cfg(not(feature = "voice"))]
use tx::speech::FRAME;
use tx::speech::Pair;
use tx::stories::{self, set_up, tell};
use tx::{Carrier, Modulator, Scene, Stream, random_bits};

const RATES: [u32; 3] = [1_000_000, 2_000_000, 4_000_000];
/// It starts again after a hyperframe, clause 7.3, so that the network's count goes on without a jump.
const MULTIFRAMES: usize = 60;
/// Samples until then: 4320 slots of 85/6 ms.
const LOOP: u64 = 61_200_000;
const SECOND: u64 = 3620;

/// A tune in place of speech, for the decoder in `tests/support/tones.rs`.
#[cfg(feature = "voice")]
fn tones() -> Vec<Pair> {
    let notes = [40, 60, 80, 60, 40, 30, 40, 100, 80, 60];
    let pair = |note: &u8| [tones::tone(*note), tones::tone(*note)];
    notes
        .iter()
        .flat_map(|note| std::iter::repeat_n(pair(note), 6))
        .collect()
}

#[cfg(not(feature = "voice"))]
fn tones() -> Vec<Pair> {
    vec![[vec![0; FRAME], vec![0; FRAME]]]
}

/// A call in one timeslot, with a talker every three seconds.
fn talk(
    main: &mut Script,
    second: Option<&mut Script>,
    (start, end): (usize, usize),
    (number, group, marker): (u64, u64, u8),
    slot: usize,
) {
    let from = 1_234_500 + group % 100;
    let carrier = if second.is_some() {
        SECOND
    } else {
        stories::MAIN
    };
    let here = Channel::slot(slot, carrier);
    // Repeated for whoever tunes in later, as networks do.
    for multiframe in (start..end).step_by(4) {
        let frame = 1 + 2 * (number as usize % 7);
        let control = at(multiframe, 2 + frame, 1);
        set_up(main, control, (number, group, from), here, marker);
    }
    let script = second.unwrap_or(main);
    script
        .marker(at(start, 4, slot), marker)
        .marker(at(end, 3, slot), 0);
    for (index, multiframe) in (start + 2..end).step_by(3).enumerate() {
        tell(
            script,
            at(multiframe, 5, slot),
            group,
            &call::ceased(number),
        );
        let next = from + 1 + index as u64 % 3;
        tell(
            script,
            at(multiframe, 8, slot),
            group,
            &call::granted(number, next),
        );
    }
    tell(script, at(end, 1, slot), group, &call::release(number, 13));
}

fn network() -> Vec<Script> {
    let (mut main, mut second) = (stories::main_carrier(), stories::second_carrier());
    main.speak(tones());
    second.speak(tones());
    talk(&mut main, None, (1, 14), (212, 4711, 10), 3);
    talk(&mut main, Some(&mut second), (9, 24), (213, 4712, 20), 2);
    talk(&mut main, None, (20, 38), (214, 4713, 11), 4);
    talk(&mut main, Some(&mut second), (30, 45), (215, 4714, 21), 3);
    talk(&mut main, None, (42, 57), (216, 4711, 12), 3);
    let groups = [mobility::group(4711, true), mobility::group(4713, true)];
    let accept = mobility::accept(1_234_567, &groups);
    for (multiframe, words) in [(5, "Test at gate 3"), (27, "Grüße!"), (50, "All clear")] {
        tell(&mut main, at(multiframe, 11, 1), 1_234_567, &accept);
        let text = call::short_data(1_234_570, &short::text(5, words));
        tell(&mut main, at(multiframe, 13, 1), 4711, &text);
    }

    // A second network, where everything is encrypted. Noise stands for what a cipher would give.
    let mut other = stories::main_carrier();
    other.hz = stories::NEIGHBOUR_HZ;
    other.site.main = tx::coding::MainCarrier::at(other.hz);
    (other.site.cell.mnc, other.site.cell.colour) = (9998, 7);
    other.site.encrypts = true;
    other.site.security = Some(0b0110_0000);
    // A radio registers in the clear, and is told to use TEA2.
    for multiframe in [1, 20, 40] {
        tell(
            &mut other,
            at(multiframe, 13, 1),
            1_234_567,
            &mobility::command(1),
        );
    }
    let mut noise = ChaCha8Rng::seed_from_u64(5);
    for (start, end, slot, marker) in [(2, 25, 2, 12), (15, 40, 3, 13), (44, 58, 4, 14)] {
        // First, because messages in a slot with traffic take only half of it.
        other
            .marker(at(start, 12, slot), marker)
            .marker(at(end, 3, slot), 0);
        for multiframe in (start..end).step_by(3) {
            let hidden = Resource::to(To::SsiMarker(0x12_3400, marker.into())).encrypted();
            let pdu = hidden.whole(&random_bits(&mut noise, 40));
            other.say(at(multiframe + 1, 6, slot), &[pdu]);
        }
    }
    vec![main, second, other]
}

/// The receiver. It gives samples as fast as a real one, and stands still while nobody reads.
#[derive(Debug)]
struct MadeUp {
    info: DeviceInfo,
    caps: Capabilities,
    stations: Vec<(u64, Modulator)>,
    centre: u64,
    gain: Gain,
    rate: u32,
    stream: Option<Stream>,
    /// Samples since the network's count began.
    now: u64,
    /// When the next sample is due.
    due: Instant,
}

impl MadeUp {
    fn new(stations: Vec<(u64, Modulator)>) -> Self {
        let steps = vec![0.0, 10.0, 20.0, 30.0, 40.0];
        Self {
            info: DeviceInfo::new(Backend::File, 0, "Made-up receiver"),
            caps: Capabilities::new(
                FreqRange::new(24_000_000, 1_700_000_000),
                SampleRateSupport::Discrete(RATES.to_vec()),
                GainSupport::Steps(steps),
                SampleFormat::Cf32,
            ),
            stations,
            centre: 100_000_000,
            gain: Gain::Db(30.0),
            rate: RATES[0],
            stream: None,
            now: 0,
            due: Instant::now(),
        }
    }

    /// Samples until the network begins again.
    fn length(&self) -> u64 {
        LOOP * u64::from(self.rate / RATES[0])
    }

    fn tune(&mut self) {
        let mut scene = Scene::new(f64::from(self.rate))
            .noise(18.0)
            .seed(self.centre);
        for (level, (hz, signal)) in [0.0, -4.0, -9.0].into_iter().zip(&self.stations) {
            let offset = *hz as f64 - self.centre as f64;
            if offset.abs() < 0.48 * f64::from(self.rate) {
                scene = scene.carrier(Carrier::new(signal.clone()).offset(offset).level(level));
            }
        }
        let mut stream = scene.stream();
        stream.skip(self.now);
        self.stream = Some(stream);
    }
}

impl SdrSource for MadeUp {
    fn backend(&self) -> Backend {
        self.info.backend
    }
    fn device(&self) -> &DeviceInfo {
        &self.info
    }
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    fn set_center_freq(&mut self, hz: u64) -> Result<()> {
        self.centre = hz;
        self.tune();
        Ok(())
    }
    fn center_freq(&self) -> u64 {
        self.centre
    }
    fn set_sample_rate(&mut self, hz: u32) -> Result<()> {
        self.rate = hz;
        Ok(())
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn set_gain(&mut self, gain: Gain) -> Result<()> {
        self.gain = gain;
        Ok(())
    }
    fn gain(&self) -> Gain {
        self.gain
    }
    fn start_stream(&mut self) -> Result<()> {
        self.due = Instant::now();
        Ok(())
    }
    fn usable_bandwidth_hz(&self) -> u32 {
        self.rate / 5 * 4
    }
    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize> {
        let count = out
            .len()
            .min(10_000)
            .min((self.length() - self.now) as usize);
        self.due += Duration::from_secs_f64(count as f64 / f64::from(self.rate));
        match self.due.checked_duration_since(Instant::now()) {
            Some(early) => std::thread::sleep(early),
            // A slow machine gets the signal slower, without gaps.
            None => self.due = Instant::now(),
        }
        match &mut self.stream {
            Some(stream) => stream.fill(&mut out[..count]),
            None => out[..count].fill(Complex::default()),
        }
        // The gain only moves the picture of the spectrum: the noise is in the signal already.
        let gain = 10_f32.powf((self.gain.as_db().unwrap_or(30.0) - 30.0) / 20.0);
        out[..count].iter_mut().for_each(|sample| *sample *= gain);
        self.now += count as u64;
        if self.now == self.length() {
            self.now = 0;
            self.tune();
        }
        Ok(count)
    }
    fn stop(&mut self) -> Result<()> {
        Ok(())
    }
    fn is_streaming(&self) -> bool {
        true
    }
}

/// Where the made-up receiver comes from.
#[derive(Debug)]
pub struct Demo {
    stations: Vec<(u64, Modulator)>,
}

impl Demo {
    /// Makes the signal, which takes a moment.
    #[must_use]
    pub fn new() -> Self {
        let slots = at(MULTIFRAMES, 1, 1);
        let signal = |(seed, script): (u64, Script)| {
            let bits = script
                .downlink(slots, &mut ChaCha8Rng::seed_from_u64(seed))
                .bits;
            (script.hz, Modulator::new(&bits))
        };
        Self {
            stations: (0..).zip(network()).map(signal).collect(),
        }
    }
}

impl Shelf for Demo {
    fn offers(&mut self) -> Result<Vec<Offer>> {
        Ok(vec![Offer {
            key: "Demo".to_owned(),
            name: "Made-up receiver".to_owned(),
            port: "demo".to_owned(),
            is_known: true,
            missing: None,
        }])
    }

    fn open(&mut self, _: &str) -> Result<Receiver> {
        Ok(Receiver::new(
            Box::new(MadeUp::new(self.stations.clone())),
            None,
        ))
    }
}

/// Settings and files of their own, so that a demo changes nothing of the user's.
///
/// # Errors
///
/// If `dir` cannot be written to.
pub fn config(dir: &Path) -> Result<Config> {
    let file = dir.join(settings::FILE);
    if !file.exists() {
        // As on the first day, but for the bands: the made-up one is small, and there is nothing elsewhere.
        let mut first = Settings {
            bands: Band::parse("389.8-391.2").into_iter().collect(),
            ..Settings::default()
        };
        first.set_name(4711, "Gate");
        settings::save(&file, &first).map_err(TetraEarError::from)?;
    }
    Ok(Config {
        settings: Some(file),
        exports: Some(dir.join("exports")),
        recordings: Some(dir.join("recordings")),
        live: live::Config {
            #[cfg(feature = "voice")]
            speech: tones::source(),
            ..live::Config::default()
        },
        ..Config::default()
    })
}
