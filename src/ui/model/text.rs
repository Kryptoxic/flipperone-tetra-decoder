//! Pages to read: notices, questions, help, and what this program is.

use std::time::Duration;

use super::{Action, Actions, BACK, Body, Key, Keys, PageModel, PageView, Row, clock, pair, text};
use crate::app::board::{Board, Install, Radio};
use crate::app::station::Order;

/// From `docs/PLAN.md` section 1. The user reads it before anything is received.
pub const LEGAL: &str = "Receiving radio that is not meant for you is forbidden in many countries, even if it \
                         is not encrypted. Use this app only on networks you may monitor.";

/// Something to read.
#[derive(Debug, Clone)]
pub struct Reading {
    rows: Vec<Row>,
}

impl Reading {
    /// A heading and a paragraph.
    #[must_use]
    pub fn new(heading: &str, words: impl Into<String>) -> Self {
        Self {
            rows: vec![Row::Heading(heading.to_owned()), text(words)],
        }
    }

    /// What the receiver's driver said.
    #[must_use]
    pub fn trouble(board: &Board) -> Self {
        let Radio::Trouble(_, why) = &board.radio else {
            return Self::new("The receiver works", "");
        };
        Self::new("What went wrong", why.clone())
    }

    /// How to use it.
    #[must_use]
    pub fn help() -> Self {
        let head = |line: &str| Row::Heading(line.to_owned());
        Self {
            rows: vec![
                head("Listen"),
                text("Scan, pick a carrier, press OK."),
                head("No sound?"),
                text("Most networks are encrypted. You see calls, but cannot hear them."),
                text("Speech needs a decoder. The app offers to install it."),
                head("Talk key"),
                text("Hold it down to stay with a group. It never transmits."),
                head("SDRplay"),
                text("Run tools/sdrplay/install.sh from the source code on this device."),
                head("Files"),
                text("Calls: Recordings/TETRA. Logs: .local/share/tetra-app/exports."),
            ],
        }
    }

    /// What this program is.
    #[must_use]
    pub fn about() -> Self {
        Self {
            rows: vec![
                Row::Heading("TETRA Decoder".to_owned()),
                pair("Version", env!("CARGO_PKG_VERSION")),
                pair("Licence", "AGPL-3.0-or-later"),
                text("Receives only. Decrypts nothing."),
                Row::Rule,
                text(LEGAL),
                Row::Rule,
                text("github.com/Kryptoxic/"),
                text("flipperone-tetra-decoder"),
            ],
        }
    }
}

impl PageModel for Reading {
    fn view(&self, _: &Board) -> PageView {
        PageView::new(Body::Detail(self.rows.clone()), [BACK, "", "", "", ""])
    }

    fn key(&mut self, key: Key, _: usize, _: &Board) -> Actions {
        match key {
            Key::Ok => vec![Action::Pop],
            _ => Actions::new(),
        }
    }
}

/// Offers to install the speech decoder, and says how that is going.
#[derive(Debug, Clone, Copy)]
pub struct SpeechPage;

impl PageModel for SpeechPage {
    fn view(&self, board: &Board) -> PageView {
        let one = |heading: &str, words: &str| vec![Row::Heading(heading.to_owned()), text(words)];
        let (rows, key) = match &board.install {
            Install::Idle => {
                let words = "Calls stay silent without it. Install downloads its source from ETSI and builds it \
                             here. It is for your own use only.";
                (one("No speech decoder", words), "Install")
            }
            Install::Running { seconds, output } => {
                let time = clock(Duration::from_secs(*seconds));
                let mut rows = vec![Row::Heading(format!("Installing... {time}"))];
                rows.extend(output.iter().map(text));
                (rows, "")
            }
            Install::Done => {
                let words = "You can hear clear calls now.";
                (one("Speech decoder installed", words), "")
            }
            Install::Failed(why) => (one("Not installed", &format!("Reason: {why}")), "Retry"),
        };
        PageView::new(Body::Detail(rows), [BACK, "", "", "", key])
    }

    // It uses the network, so only the key that says so starts it.
    fn key(&mut self, key: Key, _: usize, board: &Board) -> Actions {
        match (key, &board.install) {
            (Key::Run, Install::Idle | Install::Failed(_)) => {
                vec![Action::Order(Order::InstallSpeech)]
            }
            (Key::Ok, Install::Done) => vec![Action::Pop],
            _ => Actions::new(),
        }
    }
}

/// A question that has to be answered before something is done.
#[derive(Debug)]
pub struct Question {
    heading: &'static str,
    words: String,
    yes: &'static str,
    /// What is done after a yes.
    then: Actions,
}

impl Question {
    /// `yes` is the label of the key that agrees.
    #[must_use]
    pub fn new(
        heading: &'static str,
        words: impl Into<String>,
        yes: &'static str,
        then: Actions,
    ) -> Self {
        Self {
            heading,
            words: words.into(),
            yes,
            then,
        }
    }

    /// The legal notice, before `then`.
    #[must_use]
    pub fn legal(board: &Board, then: Actions) -> Self {
        let mut settings = board.settings.clone();
        settings.notice_read = true;
        let mut actions = vec![super::settings::set(settings)];
        actions.extend(then);
        Self::new("Before you start", LEGAL, "Accept", actions)
    }

    const fn keys(&self) -> Keys {
        [BACK, "", "", "", self.yes]
    }
}

impl PageModel for Question {
    fn view(&self, _: &Board) -> PageView {
        let rows = vec![
            Row::Heading(self.heading.to_owned()),
            text(self.words.clone()),
        ];
        PageView::new(Body::Detail(rows), self.keys())
    }

    fn is_question(&self) -> bool {
        true
    }

    // Only the key that says yes. Ok is pressed too easily.
    fn key(&mut self, key: Key, _: usize, _: &Board) -> Actions {
        if key != Key::Run {
            return Actions::new();
        }
        let mut actions = vec![Action::Pop];
        actions.append(&mut self.then);
        actions
    }
}
