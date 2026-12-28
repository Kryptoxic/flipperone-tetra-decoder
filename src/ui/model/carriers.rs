//! The first page: what was found.

use std::cmp::Ordering;

use super::advice::{self, State, advice, is_scanning};
use super::cell::{CellPage, listen, short};
use super::log::LogPage;
use super::settings::{BandsPage, MorePage};
use super::{Action, Actions, Body, CLOSE, Item, Key, PageModel, PageView, mhz, push};
use crate::app::board::{Board, Identity, Station, Task};
use crate::app::station::Order;

/// The first page.
#[derive(Debug, Clone, Copy, Default)]
pub struct CarriersPage;

/// The network, without the cell.
const fn network(identity: Identity) -> (u16, u16) {
    (identity.mcc, identity.mnc)
}

/// The carriers in the order they are shown: the best cell of each network first, the best network first
/// of all. Then the rest, the strongest first.
#[must_use]
pub fn ordered(stations: &[Station]) -> Vec<&Station> {
    let mut all: Vec<&Station> = stations.iter().collect();
    // A main carrier before the others: only there everything of a cell can be heard.
    all.sort_by(|a, b| {
        b.is_main
            .cmp(&a.is_main)
            .then(b.strength_db.total_cmp(&a.strength_db))
            .then(a.hz.partial_cmp(&b.hz).unwrap_or(Ordering::Equal))
    });
    let mut seen = Vec::new();
    let (first, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|station| {
        let network = network(station.identity);
        let is_new = !seen.contains(&network);
        if is_new {
            seen.push(network);
        }
        is_new
    });
    first.into_iter().chain(rest).collect()
}

/// The bar for a strength over the noise, 0 to 1. 40 dB is as good as it gets.
fn level(strength_db: f32) -> f32 {
    (strength_db / 40.0).clamp(0.0, 1.0)
}

fn title(board: &Board) -> String {
    if let Some(line) = advice::line(board) {
        return line;
    }
    match board.task {
        Task::Scan { range, done } => {
            let edge = |hz: u64| hz as f64 / 1e6;
            let percent = (done * 100.0).round();
            format!(
                "Scanning {}-{} MHz, {percent} %",
                edge(range.low_hz),
                edge(range.high_hz)
            )
        }
        Task::Listen(hz) => format!("Listening at {} MHz", mhz(hz as f64)),
        Task::None => {
            let mut networks: Vec<_> = board.stations.iter().map(|s| network(s.identity)).collect();
            networks.sort_unstable();
            networks.dedup();
            let s = |count: usize| if count == 1 { "" } else { "s" };
            let (carriers, networks) = (board.stations.len(), networks.len());
            format!(
                "{carriers} carrier{}, {networks} network{}",
                s(carriers),
                s(networks)
            )
        }
    }
}

fn item(board: &Board, station: &Station) -> Item {
    let Identity { mcc, mnc, .. } = station.identity;
    let cell = board.cell(station.identity);
    let is_encrypted = cell.is_some_and(|cell| cell.encrypts || cell.encryption.is_some())
        || station
            .sysinfo
            .is_some_and(|sysinfo| sysinfo.services.encryption());
    Item {
        id: station.hz.round() as u64 / 6_250,
        label: format!("{}  {mcc}/{mnc}", mhz(station.hz)),
        tag: if is_encrypted {
            short(cell)
        } else {
            String::new()
        },
        status: format!("{:.0} dB", station.strength_db),
        level: Some(level(station.strength_db)),
        ..Item::default()
    }
}

/// What stands in place of the list, if there is no list.
fn instead(board: &Board) -> Option<&'static advice::Advice> {
    if let Some(advice) = advice::of_radio(board) {
        return Some(advice);
    }
    let is_getting_ready = advice::line(board).is_some();
    if is_getting_ready
        || !board.stations.is_empty()
        || is_scanning(board)
        || matches!(board.task, Task::Listen(_))
    {
        return None;
    }
    Some(advice(if board.was_scanned {
        State::NothingFound
    } else {
        State::NothingYet
    }))
}

impl PageModel for CarriersPage {
    fn view(&self, board: &Board) -> PageView {
        let scan = if is_scanning(board) { "Stop" } else { "Scan" };
        let Some(advice) = instead(board) else {
            let items = ordered(&board.stations)
                .into_iter()
                .map(|station| item(board, station))
                .collect();
            let title = title(board);
            let third = if board.stations.is_empty() {
                "Bands"
            } else {
                "Info"
            };
            return PageView::new(
                Body::Menu { title, items },
                [CLOSE, scan, third, "Log", "More"],
            );
        };
        let mut rows = advice.rows();
        if advice.state == State::NothingFound && board.unidentified > 0 {
            rows.push(super::text(format!(
                "{} signals were too weak.",
                board.unidentified
            )));
        }
        let (first, second) = (advice.label(0), advice.label(1));
        let keys = match advice.state {
            State::NothingFound => [CLOSE, scan, first, second, "More"],
            State::NothingYet => [CLOSE, scan, first, "Log", "More"],
            _ => [CLOSE, first, second, "Log", "More"],
        };
        PageView::new(Body::Detail(rows), keys)
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        let advice = instead(board);
        let scans = advice
            .is_none_or(|advice| matches!(advice.state, State::NothingFound | State::NothingYet));
        match (key, advice) {
            (Key::View, _) if scans && is_scanning(board) => vec![Action::Order(Order::Rest)],
            (Key::View, _) if scans => vec![Action::Order(Order::Scan)],
            (Key::View, Some(advice)) => advice.act(0, board),
            (Key::Power, Some(advice)) => advice.act(usize::from(!scans), board),
            (Key::Power, None) => match ordered(&board.stations).get(at) {
                Some(station) => push(CellPage::new(station)),
                None => push(BandsPage),
            },
            (Key::Edit, Some(advice)) if advice.state == State::NothingFound => {
                advice.act(1, board)
            }
            (Key::Edit, _) => push(LogPage::default()),
            (Key::Run, _) => push(MorePage),
            (Key::Ok, None) => ordered(&board.stations)
                .get(at)
                .map_or_else(Actions::new, |station| listen(board, station.main_hz())),
            _ => Actions::new(),
        }
    }
}
