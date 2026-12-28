//! The cell that is listened to: its timeslots, and the call that is heard.

use std::time::Duration;

use super::cell::{encryption_of, mark, short};
use super::groups::{self, GroupPage};
use super::log::{EntryPage, LogPage};
use super::settings::set;
use super::text::Reading;
use super::{Actions, BACK, Body, Key, PageModel, PageView, advice, clock, group_name, mhz, push};
use crate::app::board::{
    Board, Call, CallId, Identity, Protection, Silence, SlotUse, Subscriber, Task, group,
    is_same_carrier,
};
use crate::app::policy::{Verdict, verdict};

/// Said when nothing in the cell can be heard, so that silence is not taken for a fault.
pub const ALL_ENCRYPTED: &str = "Encrypted";

/// One timeslot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SlotRow {
    /// What goes on in it.
    pub text: String,
    /// Why the call in it cannot be heard, in a word.
    pub status: String,
    /// The call in it is heard.
    pub is_heard: bool,
}

/// The call that is heard, or would be.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Heard {
    /// The group.
    pub who: String,
    /// Who talks.
    pub talker: String,
    /// How long it has taken.
    pub time: String,
    /// Why there is no sound, if there is none.
    pub silence: String,
    /// How it is encrypted, if it is. Then there is only noise.
    pub encryption: String,
    /// It keeps its place.
    pub is_held: bool,
}

/// What the page shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveView {
    /// The network and the carrier.
    pub title: String,
    /// Which of several carriers this is.
    pub which: String,
    /// The timeslots.
    pub slots: Vec<SlotRow>,
    /// The call.
    pub heard: Option<Heard>,
    /// What to say if there is none.
    pub note: String,
}

/// The cell that is listened to.
#[derive(Debug, Clone, Copy, Default)]
pub struct LivePage {
    /// The carrier the user chose, in Hz. Otherwise the one of the call that is heard, or the main one.
    chosen: Option<f64>,
}

/// Who a call is for.
fn called(board: &Board, call: &Call) -> String {
    match (group(call), call.to) {
        (Some(group), _) => group_name(board, group),
        (None, Some(Subscriber::Encrypted(_))) => "hidden".to_owned(),
        (None, Some(to)) => to.to_string(),
        (None, None) => "?".to_owned(),
    }
}

impl LivePage {
    /// The carriers of the network to show: number and frequency, the main one first.
    fn carriers(board: &Board) -> Vec<(u32, f64)> {
        let network = board.listened().map(|cell| cell.identity.network());
        let main = match board.task {
            Task::Listen(hz) => hz as f64,
            _ => 0.0,
        };
        let mut carriers: Vec<_> = board
            .carriers
            .iter()
            .filter(|c| {
                c.cell
                    .is_some_and(|cell| network.is_none_or(|network| cell.network() == network))
            })
            .filter(|c| c.is_locked || board.slots.contains_key(&c.carrier))
            .map(|c| (c.carrier, c.hz))
            .collect();
        carriers.sort_by(|a, b| {
            let is_main = |hz: f64| is_same_carrier(hz, main);
            is_main(b.1).cmp(&is_main(a.1)).then(a.1.total_cmp(&b.1))
        });
        carriers
    }

    fn shown(self, board: &Board, carriers: &[(u32, f64)]) -> usize {
        let heard = || board.heard()?.place?.hz;
        let hz = self.chosen.or_else(heard);
        let at = |hz: f64| carriers.iter().position(|c| is_same_carrier(c.1, hz));
        hz.and_then(at).unwrap_or(0)
    }

    /// What a timeslot of the carrier that is shown is used for.
    fn used_at(self, board: &Board, at: usize) -> SlotUse {
        let carriers = Self::carriers(board);
        let shown = carriers.get(self.shown(board, &carriers));
        let slots = shown.and_then(|(carrier, _)| board.slots.get(carrier));
        slots
            .and_then(|slots| slots.get(at).copied())
            .unwrap_or_default()
    }

    /// The call in a timeslot of the carrier that is shown.
    fn call_at(self, board: &Board, at: usize) -> Option<CallId> {
        let carriers = Self::carriers(board);
        let (carrier, _) = carriers.get(self.shown(board, &carriers))?;
        match board.slots.get(carrier)?.get(at)? {
            SlotUse::Traffic { call, .. } => *call,
            _ => None,
        }
    }

    fn slot(board: &Board, used: SlotUse) -> SlotRow {
        let row = |text: &str, status: &str| SlotRow {
            text: text.to_owned(),
            status: status.to_owned(),
            is_heard: false,
        };
        let call = match used {
            SlotUse::Unknown => return row("", ""),
            SlotUse::Idle => return row("-", ""),
            SlotUse::Control => return row("control", ""),
            SlotUse::Traffic { call, .. } => call.and_then(|call| board.calls.get(&call)),
        };
        let Some(call) = call else {
            return row("in use", "?");
        };
        let cell = board.cell(call.cell);
        let status = mark(verdict(call, cell), cell);
        SlotRow {
            is_heard: board.hearing == Some(call.id),
            ..row(&called(board, call), &status)
        }
    }

    /// The group that Hold and Skip are about: of the call that is heard, or of the one under the cursor.
    fn group(self, board: &Board, at: usize) -> Option<u32> {
        let heard = board.heard().and_then(group);
        heard.or_else(|| group(board.calls.get(&self.call_at(board, at)?)?))
    }

    fn heard(board: &Board, call: &Call) -> Heard {
        let is_group = call.is_group() == Some(true);
        let took: Duration = board.now.saturating_sub(call.since);
        let silence = board.silence(call);
        let cell = board.cell(call.cell);
        let encryption = match verdict(call, cell) {
            Verdict::Clear => String::new(),
            Verdict::Unknown => "maybe encrypted".to_owned(),
            verdict => encryption_of(verdict, cell),
        };
        let talker = match call.talker {
            Some(talker) => format!("{} talks", talker.ssi),
            None if !encryption.is_empty() => "Noise only".to_owned(),
            None => "Pause".to_owned(),
        };
        let who = called(board, call);
        Heard {
            who: match call.to {
                Some(Subscriber::Encrypted(_)) => "Encrypted".to_owned(),
                _ if is_group => who,
                _ => format!("to {who}"),
            },
            talker,
            time: clock(took),
            silence: silence.map_or_else(String::new, |why| why.to_string()),
            encryption,
            is_held: board.held().is_some() && board.held() == group(call),
        }
    }

    /// There is nothing but encrypted calls, and they are not played.
    fn can_play(board: &Board) -> bool {
        !board.settings.play_encrypted && board.heard().is_none() && board.is_all_encrypted()
    }

    /// The noise of an encrypted call is played.
    fn can_stop(board: &Board) -> bool {
        board.settings.play_encrypted
            && board
                .heard()
                .is_some_and(|call| !verdict(call, board.cell(call.cell)).is_clear())
    }

    fn note(board: &Board) -> String {
        if let Some(line) = advice::line(board) {
            return line;
        }
        if !matches!(board.task, Task::Listen(_)) {
            return "Choose a carrier first".to_owned();
        }
        if !board.hears_main {
            return "On another carrier".to_owned();
        }
        if board.carriers.iter().all(|carrier| !carrier.is_locked) {
            return "No signal".to_owned();
        }
        if board.is_all_encrypted() {
            if board.settings.play_encrypted {
                return "Waiting for a call".to_owned();
            }
            let is_end_to_end = board
                .calls
                .values()
                .next_back()
                .is_some_and(|call| call.protection() == Protection::EndToEnd);
            let kind = match short(board.listened()).as_str() {
                _ if is_end_to_end => " end-to-end".to_owned(),
                "ENC" => String::new(),
                kind => format!(" {kind}"),
            };
            return format!("{ALL_ENCRYPTED}{kind}");
        }
        // Somebody talks, and there is no sound: say why.
        let why = board
            .calls
            .values()
            .next_back()
            .and_then(|call| board.silence(call));
        match why {
            Some(Silence::Pause) | None => "Waiting for a call".to_owned(),
            Some(why) => why.to_string(),
        }
    }
}

impl PageModel for LivePage {
    fn view(&self, board: &Board) -> PageView {
        let carriers = Self::carriers(board);
        let shown = self.shown(board, &carriers);
        let network = board.listened().map(|cell| {
            let Identity { mcc, mnc, .. } = cell.identity;
            format!("{mcc}/{mnc}  ")
        });
        let hz = match (carriers.get(shown), board.task) {
            (Some((_, hz)), _) => Some(*hz),
            (None, Task::Listen(hz)) => Some(hz as f64),
            _ => None,
        };
        let slots = carriers
            .get(shown)
            .and_then(|(carrier, _)| board.slots.get(carrier));
        let slots = slots.copied().unwrap_or_default();
        let slots = slots.iter().map(|used| Self::slot(board, *used)).collect();
        let view = LiveView {
            title: network.unwrap_or_default() + &hz.map_or_else(String::new, mhz),
            which: if carriers.len() > 1 {
                format!("Carrier {}/{}", shown + 1, carriers.len())
            } else {
                String::new()
            },
            slots,
            heard: board.heard().map(|call| Self::heard(board, call)),
            note: Self::note(board),
        };
        let hold = if Self::can_play(board) {
            "Play"
        } else if Self::can_stop(board) {
            "Stop"
        } else if board.settings.held.is_some() {
            "Let go"
        } else {
            "Hold"
        };
        let mute = if board.settings.mute {
            "Unmute"
        } else {
            "Mute"
        };
        PageView::new(Body::Live(view), [BACK, hold, "Skip", mute, "Log"])
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        match key {
            Key::View if Self::can_play(board) || Self::can_stop(board) => {
                let mut settings = board.settings.clone();
                settings.play_encrypted = !settings.play_encrypted;
                vec![set(settings)]
            }
            Key::View if board.settings.held.is_some() => {
                let mut settings = board.settings.clone();
                settings.held = None;
                vec![set(settings)]
            }
            Key::View => self
                .group(board, at)
                .map_or_else(Actions::new, |group| groups::hold(board, group, true)),
            Key::Power => self
                .group(board, at)
                .map_or_else(Actions::new, |group| groups::skip(board, group, true)),
            Key::Edit => {
                let mut settings = board.settings.clone();
                settings.mute = !settings.mute;
                vec![set(settings)]
            }
            Key::Run => push(LogPage::default()),
            // Left and Right go through the timeslots, which are side by side.
            Key::Up | Key::Down => {
                let carriers = Self::carriers(board);
                if carriers.len() > 1 {
                    let step = if key == Key::Up {
                        carriers.len() - 1
                    } else {
                        1
                    };
                    let next = (self.shown(board, &carriers) + step) % carriers.len();
                    self.chosen = Some(carriers[next].1);
                }
                Actions::new()
            }
            Key::Ok => {
                let call = self.call_at(board, at);
                match call.and_then(|call| board.entry_of(call)) {
                    Some(entry) => push(EntryPage::new(entry)),
                    None if call.is_some() => Actions::new(),
                    None => push(Reading::new(
                        &format!("Timeslot {}", at + 1),
                        match self.used_at(board, at) {
                            SlotUse::Control => {
                                "The network announces calls here. It is no call itself."
                            }
                            SlotUse::Idle => "Free. Nobody uses it now.",
                            SlotUse::Traffic { .. } => "In use, but it is not known by whom.",
                            SlotUse::Unknown => "Nothing is known about it yet.",
                        },
                    )),
                }
            }
            _ => Actions::new(),
        }
    }
}

/// The page of the group of a call.
#[must_use]
pub fn group_page(call: &Call) -> Actions {
    group(call).map_or_else(Actions::new, |group| push(GroupPage::new(group)))
}
