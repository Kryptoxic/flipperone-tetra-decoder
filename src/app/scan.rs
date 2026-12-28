//! Finding the networks in a band.
//!
//! The band is received in steps as wide as the receiver allows, and every carrier in a step is
//! decoded at once. A step takes a little over a second, because that is how often a cell says who
//! it is.

use num_complex::Complex;

use super::listener::{Listener, SAME_CARRIER_HZ, Tracked};
use crate::decode::carrier::Counts;
use crate::decode::reference::Reference;
use crate::error::{Result, TetraEarError};
use crate::lower_mac::downlink::Identity;
use crate::mac::broadcast::Sysinfo;
use crate::phy::frequency::Link;
use crate::sdr::SdrSource;

/// Carriers are found in a spectrum averaged over this time.
const LOOK_MS: u64 = 100;
/// The BSCH comes once in a multiframe, 1.02 s, at the latest.
const LISTEN_MS: u64 = 1_100;
/// The time added for a carrier that is not done.
const EXTRA_MS: u64 = 1_000;
/// Samples are taken in pieces of this length.
const PIECE_MS: u64 = 20;
/// The grid that all channels are on.
const CHANNEL_HZ: u64 = 25_000;

/// A part of the spectrum, in Hz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    /// The lower edge.
    pub low_hz: u64,
    /// The upper edge.
    pub high_hz: u64,
}

impl Range {
    fn contains(self, hz: f64) -> bool {
        // A carrier at the edge, seen through a receiver that is not corrected.
        let slack = CHANNEL_HZ as f64;
        hz >= self.low_hz as f64 - slack && hz <= self.high_hz as f64 + slack
    }
}

/// A carrier that proved to be TETRA.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Station {
    /// Where it was received, not corrected.
    pub received_hz: f64,
    /// The cell.
    pub identity: Identity,
    /// What the cell says about itself, if that came in time.
    pub sysinfo: Option<Sysinfo>,
    /// Whether it is the cell's main carrier.
    pub is_main: bool,
    /// Strength over the noise, in dB.
    pub strength_db: f32,
    /// How many blocks were good.
    pub counts: Counts,
}

/// What a scan found.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Survey {
    /// By frequency.
    pub stations: Vec<Station>,
    /// What looked like carriers, but was not identified, by the frequency it was received at.
    pub unidentified: Vec<f64>,
    /// The receiver's error.
    pub reference: Reference,
    /// Samples that were lost.
    pub lost_samples: u64,
    /// How many steps were made.
    pub steps: usize,
    /// Whether all of the range was searched.
    pub is_complete: bool,
}

impl Survey {
    fn tidy(&mut self) {
        let place = |station: &Station| station.received_hz;
        self.stations.sort_by(|a, b| place(a).total_cmp(&place(b)));
        // Seen only half by one step, and identified by the next.
        let Self {
            stations,
            unidentified,
            ..
        } = self;
        unidentified.retain(|hz| {
            stations
                .iter()
                .all(|station| (station.received_hz - hz).abs() >= SAME_CARRIER_HZ)
        });
        unidentified.sort_by(f64::total_cmp);
        unidentified.dedup_by(|a, b| (*a - *b).abs() < SAME_CARRIER_HZ);
    }

    /// The frequency of a station: the announced one if it is a main carrier, and otherwise as
    /// received, corrected as far as the receiver's error is known.
    #[must_use]
    pub fn frequency_hz(&self, station: &Station) -> f64 {
        station
            .sysinfo
            .filter(|_| station.is_main)
            .and_then(|sysinfo| sysinfo.main_carrier?.frequency_hz(Link::Downlink))
            .unwrap_or_else(|| self.reference.correct(station.received_hz))
    }
}

/// Where to tune to see all of `range` through a window `usable_hz` wide. Neighbours overlap by a
/// channel, so that no carrier is cut in two.
///
/// # Errors
///
/// If the range is empty or the window no wider than a channel.
pub fn centres(range: Range, usable_hz: u32) -> Result<Vec<u64>> {
    if range.low_hz >= range.high_hz {
        return Err(TetraEarError::invalid("the band has no width"));
    }
    // Rounded down to channels, the overlap taken off.
    let step = (u64::from(usable_hz) / CHANNEL_HZ).saturating_sub(1) * CHANNEL_HZ;
    if step == 0 {
        return Err(TetraEarError::unsupported("the sample rate is too low"));
    }
    let width = range.high_hz - range.low_hz;
    if width <= step {
        // One is enough. In its middle, on the grid.
        let middle = range.low_hz + width / 2;
        return Ok(vec![(middle + CHANNEL_HZ / 2) / CHANNEL_HZ * CHANNEL_HZ]);
    }
    let count = width.div_ceil(step);
    let first = range.low_hz + step / 2;
    Ok((0..count).map(|index| first + index * step).collect())
}

/// Searches `range` for carriers.
///
/// A recording cannot be tuned. It is searched at the one place it was made, wherever `range` is, and
/// what lies outside is left out.
///
/// # Errors
///
/// Whatever the source says, and a range or a sample rate that cannot be used.
pub fn scan(source: &mut dyn SdrSource, range: Range) -> Result<Survey> {
    let mut feed = SourceFeed::new(source);
    let survey = scan_with(&mut feed, range, Reference::new(), &mut |_, _| {})?;
    source.stop()?;
    Ok(survey)
}

/// How far a scan is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Steps that are done.
    pub done: usize,
    /// All of them.
    pub steps: usize,
}

/// As [`scan`], from any feed. `reference` is what is known of the receiver's error. `tell` is called
/// after every step with what was found so far. An interrupted feed ends the scan early, and
/// [`Survey::is_complete`] says so.
///
/// # Errors
///
/// As [`scan`].
pub fn scan_with(
    feed: &mut dyn Feed,
    range: Range,
    reference: Reference,
    tell: &mut dyn FnMut(Progress, &Survey),
) -> Result<Survey> {
    let usable_hz = feed.usable_hz();
    let centres = if usable_hz == 0 {
        vec![None]
    } else {
        let centres = centres(range, usable_hz)?;
        centres.into_iter().map(Some).collect()
    };
    let steps = centres.len();
    let mut survey = Survey {
        reference,
        ..Survey::default()
    };
    for centre in centres {
        if let Some(centre) = centre {
            feed.tune(centre)?;
        }
        let listener = listen(feed, &mut survey)?;
        if feed.is_interrupted() {
            break;
        }
        survey.reference = listener.reference();
        survey.steps += 1;
        for carrier in listener.carriers() {
            enter(&mut survey, &listener, carrier, range);
        }
        survey.tidy();
        let done = survey.steps;
        tell(Progress { done, steps }, &survey);
    }
    survey.is_complete = survey.steps == steps;
    Ok(survey)
}

/// Finds the carriers around the frequency the feed is tuned to, and decodes them all at once.
fn listen(feed: &mut dyn Feed, survey: &mut Survey) -> Result<Listener> {
    let mut listener = Listener::new(feed.rate_hz(), feed.centre_hz(), survey.reference)?;
    let lost_samples = &mut survey.lost_samples;
    let mut run = |listener: &mut Listener, ms, is_done: &dyn Fn(&Listener) -> bool| {
        let mut left = u64::from(feed.rate_hz()) * ms / 1_000;
        while left > 0 && !is_done(listener) {
            let Some(piece) = feed.next(left)? else {
                break;
            };
            // Lost time is time gone by.
            left = left.saturating_sub(piece.samples.len() as u64 + piece.lost);
            *lost_samples += piece.lost;
            listener.push(piece.samples, piece.lost, &mut |_, _, _| {});
        }
        Ok::<_, TetraEarError>(())
    };
    run(&mut listener, LOOK_MS, &|_| false)?;
    for found in listener.find() {
        listener.add(&found)?;
    }
    if listener.carriers().is_empty() {
        return Ok(listener);
    }
    run(&mut listener, LISTEN_MS, &|_| false)?;
    // A lock takes up to a third of a second, so the first BSCH may have gone by unseen. And the
    // BNCH of a cell may come just before the BSCH, which is needed to read it.
    let is_done = |carrier: &Tracked| match carrier.decoder().identity() {
        Some(_) => carrier.decoder().sysinfo().is_some() && !carrier.is_unjudged(),
        None => !carrier.is_locked(),
    };
    run(&mut listener, EXTRA_MS, &|listener| {
        listener.carriers().iter().all(is_done)
    })?;
    Ok(listener)
}

/// Adds what is known of a carrier to the survey.
fn enter(survey: &mut Survey, listener: &Listener, carrier: &Tracked, range: Range) {
    let received_hz = listener.received_hz(carrier);
    if !range.contains(received_hz) {
        return;
    }
    let decoder = carrier.decoder();
    let Some(&identity) = decoder.identity() else {
        survey.unidentified.push(received_hz);
        return;
    };
    let station = Station {
        received_hz,
        identity,
        sysinfo: decoder.sysinfo().copied(),
        is_main: carrier.is_main(),
        strength_db: carrier.strength_db(),
        counts: decoder.counts(),
    };
    // Where two steps overlap, the better view counts.
    let seen = survey
        .stations
        .iter_mut()
        .find(|other| (other.received_hz - received_hz).abs() < SAME_CARRIER_HZ);
    match seen {
        Some(other) if other.counts.good < station.counts.good => *other = station,
        Some(_) => {}
        None => survey.stations.push(station),
    }
}

/// Samples without a gap inside.
#[derive(Debug)]
pub struct Piece<'a> {
    /// The samples.
    pub samples: &'a [Complex<f32>],
    /// How many are missing before them.
    pub lost: u64,
}

/// Where a scan gets its samples from.
pub trait Feed {
    /// Samples per second.
    fn rate_hz(&self) -> u32;
    /// The width that is received well. 0 if it cannot be tuned.
    fn usable_hz(&self) -> u32;
    /// Where it is tuned.
    fn centre_hz(&self) -> u64;
    /// Tunes. Whatever [`Feed::next`] gives afterwards is from the new frequency.
    ///
    /// # Errors
    ///
    /// If the receiver refuses or fails.
    fn tune(&mut self, centre_hz: u64) -> Result<()>;
    /// The next samples. At most `most` if it can choose. `None` at the end, and when interrupted.
    ///
    /// # Errors
    ///
    /// If the receiver fails.
    fn next(&mut self, most: u64) -> Result<Option<Piece<'_>>>;
    /// Whether somebody wants the scan to end.
    fn is_interrupted(&self) -> bool {
        false
    }
}

/// Reads a source directly.
struct SourceFeed<'a> {
    source: &'a mut dyn SdrSource,
    buffer: Vec<Complex<f32>>,
    counted: u64,
}

impl<'a> SourceFeed<'a> {
    fn new(source: &'a mut dyn SdrSource) -> Self {
        let length = u64::from(source.sample_rate()) * PIECE_MS / 1_000;
        Self {
            buffer: vec![Complex::default(); length as usize],
            counted: source.lost_samples(),
            source,
        }
    }

    fn start(&mut self) -> Result<()> {
        if !self.source.is_streaming() {
            self.source.start_stream()?;
        }
        Ok(())
    }
}

impl Feed for SourceFeed<'_> {
    fn rate_hz(&self) -> u32 {
        self.source.sample_rate()
    }

    fn usable_hz(&self) -> u32 {
        self.source.usable_bandwidth_hz()
    }

    fn centre_hz(&self) -> u64 {
        self.source.center_freq()
    }

    fn tune(&mut self, centre_hz: u64) -> Result<()> {
        self.source.set_center_freq(centre_hz)?;
        self.start()?;
        let stale = self.source.stale_after_retune().as_millis() as u64;
        let mut left = u64::from(self.rate_hz()) * stale / 1_000;
        while left > 0 {
            let Some(piece) = self.next(left)? else {
                break;
            };
            left = left.saturating_sub(piece.samples.len() as u64 + piece.lost);
        }
        Ok(())
    }

    fn next(&mut self, most: u64) -> Result<Option<Piece<'_>>> {
        self.start()?;
        let most = self.buffer.len().min(most as usize);
        let count = self.source.read(&mut self.buffer[..most])?;
        let total = self.source.lost_samples();
        let lost = total.saturating_sub(self.counted);
        self.counted = total;
        Ok((count > 0).then(|| Piece {
            samples: &self.buffer[..count],
            lost,
        }))
    }
}
