//! Which page is on top, where its cursor is, and what the keys do that mean the same everywhere.
//!
//! The rules are in `docs/apps.md` of Flipper's repository: Back goes one step back and, on the first page,
//! to the background. The first soft key does what its label says. Only Close ends the program.

use super::model::carriers::CarriersPage;
use super::model::live::LivePage;
use super::model::text::{Question, Reading, SpeechPage};
use super::model::{Action, Actions, Body, CLOSE, Key, PageModel, PageView};
use crate::app::board::{Board, group};
use crate::app::station::Order;

/// What the program has to do after a key.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Tell the station.
    Order(Order),
    /// Ask for text, and hand it to [`Nav::typed`].
    Type {
        /// What is asked for.
        title: &'static str,
        /// What is there already.
        text: String,
    },
    /// Go to the background. The decoder goes on.
    Leave,
    /// End.
    Close,
}

#[derive(Debug)]
struct Open {
    page: Box<dyn PageModel>,
    cursor: usize,
    /// The number of the item under the cursor. A list that changes must not move the cursor to another.
    on: Option<u64>,
}

impl Open {
    fn new(page: Box<dyn PageModel>) -> Self {
        Self {
            page,
            cursor: 0,
            on: None,
        }
    }

    fn view(&mut self, board: &Board) -> PageView {
        let mut view = self.page.view(board);
        match &view.body {
            Body::Menu { items, .. } => {
                let same = |on: u64| items.iter().position(|item| item.id == on);
                // The cursor at the top stays there, so that what is new is seen.
                if self.cursor > 0
                    && let Some(place) = self.on.and_then(same)
                {
                    self.cursor = place;
                }
                self.cursor = self.cursor.min(items.len().saturating_sub(1));
                self.on = items.get(self.cursor).map(|item| item.id);
            }
            Body::Live(live) => self.cursor = self.cursor.min(live.slots.len().saturating_sub(1)),
            // The drawing layer knows how many lines there are.
            Body::Detail(_) | Body::Spectrum(_) => {}
        }
        view.cursor = self.cursor;
        view
    }
}

/// The pages that are open.
#[derive(Debug)]
pub struct Nav {
    pages: Vec<Open>,
    /// The talk key is down.
    is_talking: bool,
    is_watching: bool,
}

impl Default for Nav {
    fn default() -> Self {
        Self {
            pages: vec![Open::new(Box::new(CarriersPage))],
            is_talking: false,
            is_watching: false,
        }
    }
}

impl Nav {
    /// At the first page, or where a cell is already being listened to.
    #[must_use]
    pub fn new(board: &Board) -> Self {
        let mut nav = Self::default();
        if matches!(board.task, crate::app::board::Task::Listen(_)) {
            nav.pages.push(Open::new(Box::new(LivePage::default())));
        }
        nav
    }

    /// How many pages are open.
    #[must_use]
    pub const fn depth(&self) -> usize {
        self.pages.len()
    }

    fn top(&mut self) -> &mut Open {
        if self.pages.is_empty() {
            self.pages.push(Open::new(Box::new(CarriersPage)));
        }
        let last = self.pages.len() - 1;
        &mut self.pages[last]
    }

    /// Opens a page.
    pub fn open(&mut self, page: Box<dyn PageModel>) {
        self.pages.push(Open::new(page));
    }

    /// What to show. Something the user should be told once becomes a page first.
    pub fn view(&mut self, board: &mut Board) -> PageView {
        // Not over a question: its answer must not go somewhere else.
        while let Some(notice) = board.notices.pop_front() {
            self.insert(Box::new(Reading::new("Please note", notice)));
        }
        if std::mem::take(&mut board.offers_speech) {
            self.insert(Box::new(SpeechPage));
        }
        self.top().view(board)
    }

    /// Opens a page on top, or below a question.
    fn insert(&mut self, page: Box<dyn PageModel>) {
        let asking = usize::from(self.is_asking());
        let below = self.pages.len().saturating_sub(asking);
        self.pages.insert(below.max(1), Open::new(page));
    }

    fn is_asking(&mut self) -> bool {
        self.top().page.is_question()
    }

    /// A key went down. `is_repeat` says that it is still down since the last time. `last_line` is how far
    /// a page without a cursor can be scrolled.
    pub fn key(
        &mut self,
        key: Key,
        is_repeat: bool,
        last_line: usize,
        board: &Board,
    ) -> Vec<Effect> {
        if key == Key::Ptt {
            return self.talk(is_repeat, board);
        }
        let is_first = self.pages.len() <= 1;
        let open = self.top();
        let view = open.view(board);
        let lines = match view.body {
            Body::Detail(_) => Some(last_line + 1),
            Body::Spectrum(_) => None,
            _ => Some(view.lines()),
        };
        // The timeslots are side by side, everything else is a list.
        let along = match (&view.body, key) {
            (Body::Live(_), Key::Left) => Some(Key::Up),
            (Body::Live(_), Key::Right) => Some(Key::Down),
            (Body::Live(_), _) => None,
            (_, Key::Up | Key::Down) => Some(key),
            _ => None,
        };
        if let (Some(key), Some(lines)) = (along, lines) {
            let wraps = !matches!(view.body, Body::Detail(_)) && !is_repeat;
            open.cursor = step(open.cursor.min(lines.saturating_sub(1)), lines, key, wraps);
            open.on = match &view.body {
                Body::Menu { items, .. } => items.get(open.cursor).map(|item| item.id),
                _ => None,
            };
            return Vec::new();
        }
        // Holding a key must not open page after page.
        let may_repeat = matches!(key, Key::Left | Key::Right);
        if is_repeat && !may_repeat {
            return Vec::new();
        }
        let actions = match key {
            Key::Back if is_first => return vec![Effect::Leave],
            Key::Escape if view.keys[0] == CLOSE => return vec![Effect::Close],
            Key::Back | Key::Escape => vec![Action::Pop],
            _ => open.page.key(key, view.cursor, board),
        };
        self.act(actions, board)
    }

    /// A key came up.
    pub fn key_up(&mut self, key: Key) -> Vec<Effect> {
        if key != Key::Ptt || !std::mem::take(&mut self.is_talking) {
            return Vec::new();
        }
        vec![Effect::Order(Order::Press(None))]
    }

    /// The text the user typed.
    pub fn typed(&mut self, text: &str, board: &Board) -> Vec<Effect> {
        let actions = self.top().page.typed(text, board);
        self.act(actions, board)
    }

    /// The talk key holds the group that is heard. The key repeats while it is down, and the group must not
    /// change then.
    fn talk(&mut self, is_repeat: bool, board: &Board) -> Vec<Effect> {
        if is_repeat || self.is_talking {
            return Vec::new();
        }
        let Some(group) = board.heard().and_then(group) else {
            return Vec::new();
        };
        self.is_talking = true;
        vec![Effect::Order(Order::Press(Some(group)))]
    }

    fn act(&mut self, actions: Actions, board: &Board) -> Vec<Effect> {
        // Nothing is received before the user has read what the law may say about it.
        let receives =
            |action: &Action| matches!(action, Action::Order(Order::Scan | Order::Listen(_)));
        let accepts = |action: &Action| matches!(action, Action::Order(Order::Set(settings)) if settings.notice_read);
        if !board.settings.notice_read
            && actions.iter().any(receives)
            && !actions.iter().any(accepts)
        {
            self.open(Box::new(Question::legal(board, actions)));
            return Vec::new();
        }
        let mut effects = Vec::new();
        for action in actions {
            match action {
                Action::Push(page) => self.open(page),
                Action::Pop => {
                    if self.pages.len() > 1 {
                        self.pages.pop();
                    }
                }
                Action::Order(order) => effects.push(Effect::Order(order)),
                Action::Type { title, text } => effects.push(Effect::Type { title, text }),
            }
        }
        let watches = self.top().page.is_spectrum();
        if std::mem::replace(&mut self.is_watching, watches) != watches {
            effects.push(Effect::Order(Order::Watch(watches)));
        }
        effects
    }
}

const fn step(cursor: usize, lines: usize, key: Key, wraps: bool) -> usize {
    match key {
        _ if lines == 0 => 0,
        Key::Up if cursor > 0 => cursor - 1,
        Key::Up if wraps => lines - 1,
        Key::Down if cursor + 1 < lines => cursor + 1,
        Key::Down if wraps => 0,
        _ => cursor,
    }
}
