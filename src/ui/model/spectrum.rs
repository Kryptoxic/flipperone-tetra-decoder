//! Power over frequency, for finding carriers by eye and setting the gain.

use super::cell::listen;
use super::settings::{BandwidthPage, set, step_gain};
use super::{Action, Actions, BACK, Body, Key, PageModel, PageView, advice, mhz, push};
use crate::app::board::{Board, GainSupport, Task, is_same_carrier};
use crate::app::station::{Order, search_order};

/// Columns of the picture.
pub const COLUMNS: usize = 256;
/// The width of a value the receiver gives, in Hz.
const BIN_HZ: f64 = 500.0;
/// The grid that carriers are on. Networks use offsets of a quarter of a channel: EN 300 392-2 table 18.38a is
/// cited in `phy::frequency`.
const GRID_HZ: f64 = 6_250.0;
/// How much of the picture one press moves the cursor, in columns.
const STEP: f64 = 4.0;
/// Parts of the received band that can be shown.
const SPANS: [f64; 5] = [1.0, 2.0, 4.0, 8.0, 16.0];
/// From the bottom to the top of the picture, in dB.
const RANGE_DB: f32 = 60.0;

/// What the page shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SpectrumView {
    /// The height of the trace in each column, 0 to 1. Empty if nothing is received.
    pub trace: Vec<f32>,
    /// Columns where known carriers are.
    pub marks: Vec<usize>,
    /// The column of the cursor.
    pub cursor: usize,
    /// What is at the cursor.
    pub readout: String,
    /// The width of the picture and the gain.
    pub scale: String,
    /// What to say if there is no trace.
    pub note: String,
}

/// The spectrum.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpectrumPage {
    span: usize,
    /// In Hz. The centre as long as nobody has moved it.
    cursor: Option<f64>,
}

/// Opens it, and receives something if nothing is received.
#[must_use]
pub fn open(board: &Board) -> Actions {
    let mut actions = Actions::new();
    if board.task == Task::None {
        let first = search_order(&board.settings.bands).first().copied();
        let hz = first.map_or(392_500_000, |range| {
            u64::midpoint(range.low_hz, range.high_hz)
        });
        actions.push(Action::Order(Order::Listen(hz)));
    }
    actions.push(Action::Push(Box::new(SpectrumPage::default())));
    actions
}

/// The part of the band in the picture.
struct Window {
    low_hz: f64,
    /// Hz per column.
    per_column: f64,
}

impl Window {
    fn column(&self, hz: f64) -> Option<usize> {
        let column = ((hz - self.low_hz) / self.per_column).floor();
        (0.0..COLUMNS as f64)
            .contains(&column)
            .then_some(column as usize)
    }
}

fn db(power: f32) -> f32 {
    10.0 * power.max(1e-20).log10()
}

impl SpectrumPage {
    /// With the cursor at a frequency.
    #[must_use]
    pub const fn at(hz: f64) -> Self {
        Self {
            span: 0,
            cursor: Some(hz),
        }
    }

    /// The frequency under the cursor, and the part shown. `None` if nothing is received.
    fn place(self, board: &Board) -> Option<(f64, Window)> {
        let spectrum = board.spectrum.as_ref()?;
        let whole = spectrum.power.len() as f64 * BIN_HZ;
        if whole <= 0.0 {
            return None;
        }
        let centre = spectrum.centre_hz as f64;
        let edge = whole / 2.0 - BIN_HZ;
        let cursor = self.cursor.unwrap_or(centre);
        let cursor = cursor.clamp(centre - edge, centre + edge);
        let width = whole / SPANS[self.span];
        // Around the cursor, but not beyond what is received.
        let slack = (whole - width) / 2.0;
        let middle = cursor.clamp(centre - slack, centre + slack);
        let window = Window {
            low_hz: middle - width / 2.0,
            per_column: width / COLUMNS as f64,
        };
        Some((cursor, window))
    }

    /// The frequencies of known carriers, without the receiver's error, lowest first.
    fn known(board: &Board) -> Vec<f64> {
        let mut known: Vec<f64> = board
            .carriers
            .iter()
            .filter(|carrier| carrier.is_locked)
            .map(|carrier| carrier.hz)
            .chain(board.stations.iter().map(|station| station.hz))
            .collect();
        known.sort_by(f64::total_cmp);
        known.dedup_by(|a, b| is_same_carrier(*a, *b));
        known
    }
}

/// The strongest value in every column, in dB.
fn columns(board: &Board, window: &Window) -> Vec<f32> {
    let Some(spectrum) = &board.spectrum else {
        return Vec::new();
    };
    let low = spectrum.centre_hz as f64 - spectrum.power.len() as f64 * BIN_HZ / 2.0;
    let bin = |hz: f64| ((hz - low) / BIN_HZ).max(0.0) as usize;
    let last = spectrum.power.len() - 1;
    (0..COLUMNS)
        .map(|column| {
            let from = window.low_hz + column as f64 * window.per_column;
            let first = bin(from).min(last);
            let end = bin(from + window.per_column).clamp(first + 1, last + 1);
            let strongest = spectrum.power[first..end]
                .iter()
                .copied()
                .fold(0.0, f32::max);
            db(strongest)
        })
        .collect()
}

/// The bottom of the picture in dB: a little below the noise, in steps so that it does not jump about.
fn bottom(board: &Board) -> f32 {
    let Some(spectrum) = &board.spectrum else {
        return 0.0;
    };
    let mut power = spectrum.power.clone();
    let at = power.len() / 4;
    let (_, noise, _) = power.select_nth_unstable_by(at, f32::total_cmp);
    ((db(*noise) - 5.0) / 5.0).floor() * 5.0
}

impl PageModel for SpectrumPage {
    fn view(&self, board: &Board) -> PageView {
        let mut keys = [BACK, "Gain -", "Gain +", "Zoom", "Width"];
        let device = board.device.as_ref();
        if device.is_none_or(|device| device.rates.len() < 2) {
            keys[4] = "";
        }
        if device.is_none_or(|device| device.gains == GainSupport::None) {
            (keys[1], keys[2]) = ("", "");
        }
        let Some((cursor, window)) = self.place(board) else {
            let note = advice::line(board).unwrap_or_else(|| "Tuning".to_owned());
            let view = SpectrumView {
                note,
                ..SpectrumView::default()
            };
            return PageView::new(Body::Spectrum(view), keys);
        };
        let levels = columns(board, &window);
        let bottom = bottom(board);
        let at = window.column(cursor).unwrap_or(COLUMNS / 2);
        let known = Self::known(board);
        let near = board
            .stations
            .iter()
            .find(|s| is_same_carrier(s.hz, cursor));
        let over = levels.get(at).copied().unwrap_or(bottom) - bottom;
        let mut readout = format!("{}  {over:.0} dB", mhz(cursor));
        if let Some(station) = near {
            readout = format!(
                "{readout}  {}/{}",
                station.identity.mcc, station.identity.mnc
            );
        }
        let width = window.per_column * COLUMNS as f64 / 1e6;
        let gain = device.map_or_else(String::new, |device| match device.gain.as_db() {
            Some(gain) => format!("  {gain:.0} dB"),
            None => "  auto".to_owned(),
        });
        let view = SpectrumView {
            trace: levels
                .iter()
                .map(|level| ((level - bottom) / RANGE_DB).clamp(0.0, 1.0))
                .collect(),
            marks: known.iter().filter_map(|hz| window.column(*hz)).collect(),
            cursor: at,
            readout,
            scale: format!("{} MHz{gain}", (width * 100.0).round() / 100.0),
            note: advice::line(board).unwrap_or_default(),
        };
        PageView::new(Body::Spectrum(view), keys)
    }

    fn key(&mut self, key: Key, _: usize, board: &Board) -> Actions {
        let has_rates = |board: &Board| board.device.as_ref().is_some_and(|d| d.rates.len() > 1);
        if key == Key::Run && has_rates(board) {
            return push(BandwidthPage);
        }
        let Some((cursor, window)) = self.place(board) else {
            return Actions::new();
        };
        match key {
            Key::Left => self.cursor = Some(cursor - STEP * window.per_column),
            Key::Right => self.cursor = Some(cursor + STEP * window.per_column),
            // From one carrier to the next.
            Key::Up | Key::Down => {
                let known = Self::known(board);
                let beyond = |hz: &&f64| (**hz - cursor).abs() > BIN_HZ;
                let next = if key == Key::Up {
                    known.iter().filter(beyond).find(|hz| **hz > cursor)
                } else {
                    known.iter().filter(beyond).rfind(|hz| **hz < cursor)
                };
                self.cursor = next.copied().or(Some(cursor));
            }
            Key::Edit => {
                self.cursor = Some(cursor);
                self.span = (self.span + 1) % SPANS.len();
            }
            Key::View | Key::Power => {
                let changed = step_gain(board, key == Key::Power);
                return changed.map(set).into_iter().collect();
            }
            Key::Ok => {
                let known = Self::known(board);
                let near = known.iter().find(|hz| is_same_carrier(**hz, cursor));
                let hz = near.map_or((cursor / GRID_HZ).round() * GRID_HZ, |hz| *hz);
                return listen(board, hz);
            }
            _ => {}
        }
        Actions::new()
    }

    fn is_spectrum(&self) -> bool {
        true
    }
}
