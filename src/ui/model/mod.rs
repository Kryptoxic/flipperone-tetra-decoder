//! What every page shows and what its keys do, in plain data.
//!
//! A page is a [`PageModel`]. It looks at the [`Board`] and gives a [`PageView`]: strings, numbers and
//! choices, but no pixels. Nothing here knows the toolkit, so all of it is tested without drawing. Which
//! page is on top, cursors and scrolling are the business of [`nav`](super::nav).
//!
//! Text from the network is passed on as it came. The drawing layer makes it fit for the panel's font.

pub mod advice;
pub mod carriers;
pub mod cell;
pub mod groups;
pub mod live;
pub mod log;
pub mod settings;
pub mod spectrum;
pub mod text;

use std::fmt::Debug;
use std::time::Duration;

use crate::app::board::Board;
use crate::app::station::Order;

/// The buttons of the panel, by the names printed on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// Up.
    Up,
    /// Down.
    Down,
    /// Left.
    Left,
    /// Right.
    Right,
    /// The middle.
    Ok,
    /// One step back.
    Back,
    /// The first soft key.
    Escape,
    /// The second soft key.
    View,
    /// The third soft key.
    Power,
    /// The fourth soft key.
    Edit,
    /// The fifth soft key.
    Run,
    /// Push to talk. Holds a group here: this program never talks.
    Ptt,
}

/// The label of the first soft key that ends the program.
pub const CLOSE: &str = "Close";
/// The label of the first soft key everywhere else.
pub const BACK: &str = "Back";

/// What a key leads to.
#[derive(Debug)]
pub enum Action {
    /// Open a page on top.
    Push(Box<dyn PageModel>),
    /// Close this page.
    Pop,
    /// Tell the station something.
    Order(Order),
    /// Ask for text with the system's keyboard. The answer goes to [`PageModel::typed`].
    Type {
        /// What is asked for.
        title: &'static str,
        /// What is there already.
        text: String,
    },
}

/// What comes of a key.
pub type Actions = Vec<Action>;

/// How the value of an item can be changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// Between two.
    Toggle(bool),
    /// Step by step.
    Range {
        /// The value.
        text: String,
        /// There is nothing before it.
        first: bool,
        /// There is nothing after it.
        last: bool,
    },
}

/// A line of a list with a cursor.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Item {
    /// Tells it from the others when the list changes.
    pub id: u64,
    /// What it says.
    pub label: String,
    /// A short remark behind it.
    pub tag: String,
    /// What it says at the right edge.
    pub status: String,
    /// A value to change with left and right, in place of the status.
    pub value: Option<Value>,
    /// Draws the status in a bar filled so far, 0 to 1.
    pub level: Option<f32>,
    /// Explains it while the cursor is on it.
    pub hint: String,
}

impl Item {
    /// With a number that tells it from the others.
    #[must_use]
    pub fn new(id: u64, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            ..Self::default()
        }
    }

    /// With text at the right edge.
    #[must_use]
    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = status.into();
        self
    }

    /// With an explanation.
    #[must_use]
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    /// With a value.
    #[must_use]
    pub fn value(mut self, value: Value) -> Self {
        self.value = Some(value);
        self
    }
}

/// A line of a page without a cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// Heads what follows.
    Heading(String),
    /// A name and a value.
    Pair(String, String),
    /// A paragraph. The drawing layer breaks it into lines.
    Text(String),
    /// A line across.
    Rule,
}

/// A name and a value.
pub fn pair(name: impl Into<String>, value: impl Into<String>) -> Row {
    Row::Pair(name.into(), value.into())
}

/// A paragraph.
pub fn text(text: impl Into<String>) -> Row {
    Row::Text(text.into())
}

/// The contents of a page, without the soft keys.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// A list with a cursor.
    Menu {
        /// Stands above it, if the item under the cursor explains nothing.
        title: String,
        /// The lines.
        items: Vec<Item>,
    },
    /// Lines to read.
    Detail(Vec<Row>),
    /// The four timeslots and the call that is heard.
    Live(live::LiveView),
    /// The spectrum.
    Spectrum(spectrum::SpectrumView),
}

/// The labels of the soft keys. An empty one is an unused key.
pub type Keys = [&'static str; 5];

/// Everything on the panel except the status bar.
#[derive(Debug, Clone, PartialEq)]
pub struct PageView {
    /// The contents.
    pub body: Body,
    /// The labels of the soft keys.
    pub keys: Keys,
    /// The line the cursor is on. In [`Body::Detail`], the first line shown.
    pub cursor: usize,
}

impl PageView {
    /// With the cursor at the top.
    #[must_use]
    pub const fn new(body: Body, keys: Keys) -> Self {
        Self {
            body,
            keys,
            cursor: 0,
        }
    }

    /// How many lines the cursor can be on.
    #[must_use]
    pub const fn lines(&self) -> usize {
        match &self.body {
            Body::Menu { items, .. } => items.len(),
            Body::Live(view) => view.slots.len(),
            Body::Detail(_) | Body::Spectrum(_) => 0,
        }
    }
}

/// A page.
pub trait PageModel: Debug + Send {
    /// What it shows.
    fn view(&self, board: &Board) -> PageView;

    /// Does what a key means here, with the cursor on line `at`. Up and Down never get here where there
    /// is a cursor, and neither do Back and the first soft key.
    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions;

    /// Takes the text that [`Action::Type`] asked for.
    fn typed(&mut self, text: &str, board: &Board) -> Actions {
        let _ = (text, board);
        Actions::new()
    }

    /// Whether it waits for an answer.
    fn is_question(&self) -> bool {
        false
    }

    /// Whether it needs the spectrum.
    fn is_spectrum(&self) -> bool {
        false
    }
}

/// Opens a page.
pub fn push(page: impl PageModel + 'static) -> Actions {
    vec![Action::Push(Box::new(page))]
}

/// Minutes and seconds, and hours if there are any.
#[must_use]
pub fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    if minutes < 60 {
        format!("{minutes}:{seconds:02}")
    } else {
        format!("{}:{:02}:{seconds:02}", minutes / 60, minutes % 60)
    }
}

/// A frequency in MHz, with the four digits the channels need.
#[must_use]
pub fn mhz(hz: f64) -> String {
    format!("{:.4}", hz / 1e6)
}

/// What to call a group: its name, or its number.
#[must_use]
pub fn group_name(board: &Board, group: u32) -> String {
    let name = board.settings.name(group);
    name.map_or_else(|| group.to_string(), ToOwned::to_owned)
}
