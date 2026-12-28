//! Everything a cell says about itself.

use super::live::LivePage;
use super::{
    Action, Actions, BACK, Body, Key, PageModel, PageView, Row, mhz, pair, push, spectrum,
};
use crate::app::board::{
    Algorithm, Board, Cell, EncryptionInfo, Identity, Load, Protection, SecurityInformation,
    Station, Sysinfo, Task, country, is_same_carrier,
};
use crate::app::policy::Verdict;
use crate::app::station::Order;

/// A cell.
#[derive(Debug, Clone)]
pub struct CellPage {
    /// As it was found.
    station: Station,
    /// Everything is shown, not only what most people want to know.
    is_full: bool,
}

/// Listens to the cell at this frequency and shows it. Without disturbing anything if it is already heard.
#[must_use]
pub fn listen(board: &Board, hz: f64) -> Actions {
    let mut actions = Actions::new();
    if !matches!(board.task, Task::Listen(now) if is_same_carrier(now as f64, hz)) {
        actions.push(Action::Order(Order::Listen(hz.round() as u64)));
    }
    actions.extend(push(LivePage::default()));
    actions
}

const fn load(load: Load) -> &'static str {
    match load {
        Load::Unknown => "not told",
        Load::Low => "low",
        Load::Medium => "medium",
        Load::High => "high",
    }
}

/// What a cell broadcasts about its keys, if it encrypts at all.
fn security(sysinfo: Option<Sysinfo>) -> Option<SecurityInformation> {
    sysinfo
        .filter(|sysinfo| sysinfo.services.encryption())?
        .security
}

/// The kind of encryption on the air: `TEA2, class 3`, or as much of it as was told. The algorithm is
/// named only when a radio registers in the clear, the class in the broadcast of most cells.
fn air(cell: Option<&Cell>, sysinfo: Option<Sysinfo>) -> Option<String> {
    let told = cell.and_then(|cell| cell.encryption);
    let algorithm = told.map(|told| told.algorithm.to_string());
    let class = told
        .and_then(|told| told.class)
        .or_else(|| security(sysinfo).map(|security| security.class))
        .map(|class| class.to_string());
    let known: Vec<String> = algorithm.into_iter().chain(class).collect();
    (!known.is_empty()).then(|| known.join(", "))
}

/// How a call is encrypted, for the user.
#[must_use]
pub fn encryption_of(verdict: Verdict, cell: Option<&Cell>) -> String {
    let air = || {
        let kind = air(cell, cell.and_then(|cell| cell.sysinfo));
        kind.unwrap_or_else(|| "type not sent".to_owned())
    };
    match verdict {
        Verdict::Encrypted(Protection::EndToEnd) => "end-to-end".to_owned(),
        Verdict::Encrypted(Protection::Both) => format!("{} + end-to-end", air()),
        Verdict::Encrypted(_) => air(),
        Verdict::Unknown => "not known".to_owned(),
        Verdict::Clear | Verdict::OtherCodec | Verdict::Data => "none".to_owned(),
    }
}

/// The same in four letters. Empty for a call that anybody can hear.
#[must_use]
pub fn mark(verdict: Verdict, cell: Option<&Cell>) -> String {
    match verdict {
        Verdict::Clear => String::new(),
        Verdict::Encrypted(Protection::EndToEnd) => "E2E".to_owned(),
        Verdict::Encrypted(_) => short(cell),
        Verdict::OtherCodec | Verdict::Unknown => "?".to_owned(),
        Verdict::Data => "data".to_owned(),
    }
}

/// `TEA2`, or `ENC` if the algorithm was not told.
#[must_use]
pub fn short(cell: Option<&Cell>) -> String {
    match cell.and_then(|cell| cell.encryption) {
        Some(EncryptionInfo {
            algorithm: algorithm @ Algorithm::Tea(_),
            ..
        }) => algorithm.to_string(),
        _ => "ENC".to_owned(),
    }
}

fn encryption(station: &Station, cell: Option<&Cell>) -> String {
    let sysinfo = cell.and_then(|cell| cell.sysinfo).or(station.sysinfo);
    let kind = air(cell, sysinfo);
    if cell.is_some_and(|cell| cell.encrypts || cell.encryption.is_some()) {
        return kind.unwrap_or_else(|| "yes, type not sent".to_owned());
    }
    match sysinfo.map(|sysinfo| sysinfo.services.encryption()) {
        Some(true) => {
            kind.map_or_else(|| "possible".to_owned(), |kind| format!("possible, {kind}"))
        }
        Some(false) => "none".to_owned(),
        None => "not known".to_owned(),
    }
}

/// A strength over the noise in words and numbers. From about 10 dB on, nearly every block arrives.
fn signal(strength_db: f32) -> String {
    let word = match strength_db {
        db if db >= 25.0 => "strong",
        db if db >= 12.0 => "good",
        _ => "weak",
    };
    format!("{word}, {strength_db:.0} dB")
}

/// The network's clock in its own local time, if it has said what that is.
fn network_time(board: &Board, cell: &Cell) -> Option<String> {
    let (time, heard) = cell.time.as_ref()?;
    let age = board.now.saturating_sub(*heard).as_secs();
    let offset = time.local_offset_minutes;
    let seconds = time.unix_seconds() + age;
    let seconds = seconds.checked_add_signed(i64::from(offset.unwrap_or(0)) * 60)?;
    let (hour, minute) = (seconds / 3_600 % 24, seconds / 60 % 60);
    let zone = if offset.is_some() { "" } else { " UTC" };
    Some(format!("{hour:02}:{minute:02}{zone}"))
}

impl CellPage {
    /// The cell of this carrier.
    #[must_use]
    pub fn new(station: &Station) -> Self {
        Self {
            station: station.clone(),
            is_full: false,
        }
    }

    fn rows(&self, board: &Board) -> Vec<Row> {
        // As it is now, if it was found again.
        let same = |s: &&Station| is_same_carrier(s.hz, self.station.hz);
        let station = board.stations.iter().find(same).unwrap_or(&self.station);
        let Identity {
            mcc,
            mnc,
            colour_code,
        } = station.identity;
        let cell = board.cell(station.identity);
        let sysinfo = cell.and_then(|cell| cell.sysinfo).or(station.sysinfo);
        let mut rows = vec![pair("Network", format!("{mcc}/{mnc}"))];
        rows.extend(country(mcc).map(|country| pair("Country", country)));
        if !self.is_full {
            rows.push(pair("Frequency", format!("{} MHz", mhz(station.hz))));
            rows.push(pair("Signal", signal(station.strength_db)));
            rows.push(pair("Encryption", encryption(station, cell)));
            return rows;
        }
        rows.push(pair("Colour code", colour_code.to_string()));
        if let Some(sysinfo) = sysinfo {
            rows.push(pair("Location area", sysinfo.location_area.to_string()));
        }
        rows.push(pair(
            "Main carrier",
            format!("{} MHz", mhz(station.main_hz())),
        ));
        if !station.is_main {
            rows.push(pair("Heard at", format!("{} MHz", mhz(station.hz))));
        }
        rows.push(pair("Encryption", encryption(station, cell)));
        if let Some(security) = security(sysinfo) {
            let clear = if security.clear_allowed {
                "allowed"
            } else {
                "refused"
            };
            rows.push(pair("Clear radios", clear));
        }
        if let Some(cell) = cell {
            rows.extend(cell.load.map(|now| pair("Load", load(now))));
            rows.extend(network_time(board, cell).map(|time| pair("Network time", time)));
        }
        let error = board
            .ppm
            .map_or_else(|| "not known".to_owned(), |ppm| format!("{ppm:+.1} ppm"));
        rows.push(pair("Frequency error", error));
        let now = board
            .carriers
            .iter()
            .find(|c| is_same_carrier(c.hz, station.hz));
        let good = now.map_or(station.good, |carrier| carrier.counts.share());
        if let Some(good) = good {
            rows.push(pair("Blocks good", format!("{:.0} %", good * 100.0)));
        }
        rows.push(pair("Signal", signal(station.strength_db)));
        if board.lost_samples > 0 {
            rows.push(pair("Samples lost", board.lost_samples.to_string()));
        }
        let neighbours = cell.map_or(&[][..], |cell| cell.neighbours.as_slice());
        if !neighbours.is_empty() {
            rows.push(Row::Rule);
            rows.push(Row::Heading("Neighbours".to_owned()));
        }
        for neighbour in neighbours {
            let area = neighbour.location_area.map(|area| format!(", area {area}"));
            rows.push(pair(
                format!("{}: carrier {}", neighbour.id, neighbour.main_carrier),
                format!("{}{}", load(neighbour.load), area.unwrap_or_default()),
            ));
        }
        rows
    }
}

impl PageModel for CellPage {
    fn view(&self, board: &Board) -> PageView {
        let more = if self.is_full { "Less" } else { "Details" };
        let keys = [BACK, "Listen", "Spectrum", "", more];
        PageView::new(Body::Detail(self.rows(board)), keys)
    }

    fn key(&mut self, key: Key, _: usize, board: &Board) -> Actions {
        match key {
            Key::View | Key::Ok => listen(board, self.station.main_hz()),
            Key::Power => {
                let mut actions = listen(board, self.station.main_hz());
                actions.pop();
                actions.extend(push(spectrum::SpectrumPage::at(self.station.hz)));
                actions
            }
            Key::Run => {
                self.is_full = !self.is_full;
                Actions::new()
            }
            _ => Actions::new(),
        }
    }
}
