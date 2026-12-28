//! What to say when there is nothing to show, and what the user can do about it.
//!
//! The first thing a new user sees is a receiver that does not work more often than not.

use super::text::Reading;
use super::{Action, Actions, Row, push, settings, spectrum, text};
use crate::app::board::{Board, Radio, Task, Trouble};
use crate::app::station::Order;

/// A state in which there is nothing to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    /// Something is wrong with the receiver.
    Trouble(Trouble),
    /// A scan is over and found nothing.
    NothingFound,
    /// Nobody has scanned yet.
    NothingYet,
    /// The receiver is switched off.
    Resting,
}

/// Something the user can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deed {
    /// Look again.
    Retry,
    /// Choose a receiver by hand.
    Choose,
    /// Read what the driver said.
    Details,
    /// Read the help.
    Help,
    /// Choose bands.
    Bands,
    /// Search.
    Scan,
    /// Look at the spectrum.
    Spectrum,
}

/// A state with what to say and do.
#[derive(Debug, Clone, Copy)]
pub struct Advice {
    /// The state.
    pub state: State,
    /// What it is.
    pub message: &'static str,
    /// What that means, or what to do.
    pub more: &'static str,
    /// The keys for it: a label and what it does.
    pub deeds: &'static [(&'static str, Deed)],
}

/// All of them.
pub const ADVICE: [Advice; 10] = [
    Advice {
        state: State::Trouble(Trouble::NoReceiver),
        message: "Plug in an SDR",
        more: "RTL-SDR, Airspy, HackRF or SDRplay, in the USB port.",
        deeds: &[("Refresh", Deed::Retry), ("Choose", Deed::Choose)],
    },
    Advice {
        state: State::Trouble(Trouble::InUse),
        message: "SDR in use",
        more: "Close the other app first.",
        deeds: &[("Retry", Deed::Retry), ("Details", Deed::Details)],
    },
    Advice {
        state: State::Trouble(Trouble::Unsuitable),
        message: "SDR not suitable",
        more: "It cannot tune to TETRA.",
        deeds: &[("Details", Deed::Details), ("Choose", Deed::Choose)],
    },
    Advice {
        state: State::Trouble(Trouble::NeedsSdrPlay),
        message: "SDRplay driver missing",
        more: "You have to install it yourself.",
        deeds: &[("Help", Deed::Help), ("Refresh", Deed::Retry)],
    },
    Advice {
        state: State::Trouble(Trouble::DriverMissing),
        message: "Driver missing",
        more: "A fault of this app. Please report it.",
        deeds: &[("Details", Deed::Details), ("Retry", Deed::Retry)],
    },
    Advice {
        state: State::Trouble(Trouble::Unplugged),
        message: "SDR unplugged",
        more: "Plug it in to go on.",
        deeds: &[],
    },
    Advice {
        state: State::Trouble(Trouble::Failed),
        message: "SDR not working",
        more: "Try plugging it in again.",
        deeds: &[("Details", Deed::Details), ("Retry", Deed::Retry)],
    },
    Advice {
        state: State::NothingFound,
        message: "No TETRA found",
        more: "Try other bands, or move the antenna to a window.",
        deeds: &[("Bands", Deed::Bands), ("Spectrum", Deed::Spectrum)],
    },
    Advice {
        state: State::NothingYet,
        message: "Ready",
        more: "Press Scan to find networks.",
        deeds: &[("Bands", Deed::Bands)],
    },
    Advice {
        state: State::Resting,
        message: "SDR switched off",
        more: "To save power.",
        deeds: &[("Wake", Deed::Retry)],
    },
];

/// The advice for a state.
#[must_use]
pub fn advice(state: State) -> &'static Advice {
    let found = ADVICE.iter().find(|advice| advice.state == state);
    // The test walks through every state.
    found.unwrap_or(&ADVICE[6])
}

/// The state the receiver is in, if it is one that keeps everything else from working.
#[must_use]
pub fn of_radio(board: &Board) -> Option<&'static Advice> {
    match board.radio {
        Radio::Trouble(trouble, _) => Some(advice(State::Trouble(trouble))),
        Radio::Resting(_) => Some(advice(State::Resting)),
        Radio::Unknown | Radio::Opening(_) | Radio::Ready => None,
    }
}

/// What the receiver is doing, in one line. `None` if it simply works.
#[must_use]
pub fn line(board: &Board) -> Option<String> {
    match &board.radio {
        Radio::Unknown => Some("Looking for an SDR".to_owned()),
        Radio::Opening(name) => Some(format!("Opening {name}")),
        _ => of_radio(board).map(|advice| advice.message.to_owned()),
    }
}

impl Advice {
    /// As a page.
    #[must_use]
    pub fn rows(&self) -> Vec<Row> {
        vec![Row::Heading(self.message.to_owned()), text(self.more)]
    }

    /// The label of a key.
    #[must_use]
    pub fn label(&self, index: usize) -> &'static str {
        self.deeds.get(index).map_or("", |(label, _)| label)
    }

    /// Does what a key says.
    #[must_use]
    pub fn act(&self, index: usize, board: &Board) -> Actions {
        self.deeds
            .get(index)
            .map_or_else(Actions::new, |(_, deed)| deed.act(board))
    }
}

impl Deed {
    /// What it leads to.
    #[must_use]
    pub fn act(self, board: &Board) -> Actions {
        match self {
            Self::Retry => vec![Action::Order(Order::Retry)],
            Self::Choose => push(settings::ReceiverPage::default()),
            Self::Details => push(Reading::trouble(board)),
            Self::Help => push(Reading::help()),
            Self::Bands => push(settings::BandsPage),
            Self::Scan => vec![Action::Order(Order::Scan)],
            Self::Spectrum => spectrum::open(board),
        }
    }
}

/// Whether a scan is going on.
#[must_use]
pub const fn is_scanning(board: &Board) -> bool {
    matches!(board.task, Task::Scan { .. })
}
