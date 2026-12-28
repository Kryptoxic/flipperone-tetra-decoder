//! Groups: which comes first, which are not followed, and what the user calls them.

use super::settings::set;
use super::text::Reading;
use super::{Action, Actions, BACK, Body, Item, Key, PageModel, PageView, Value, group_name, push};
use crate::app::board::Board;
use crate::app::board::settings::parse_ssi;

/// Said when a number is none.
pub const NOT_A_GROUP: &str = "A group number has digits only, and is at most 16777215.";

/// Holds a group from now on, or lets it go.
#[must_use]
pub fn hold(board: &Board, group: u32, on: bool) -> Actions {
    let mut settings = board.settings.clone();
    if on {
        settings.held = Some(group);
        settings.skipped.remove(&group);
    } else if settings.held == Some(group) {
        settings.held = None;
    }
    vec![set(settings)]
}

/// Skips a group from now on, or not any more.
#[must_use]
pub fn skip(board: &Board, group: u32, on: bool) -> Actions {
    let mut settings = board.settings.clone();
    if on {
        settings.skipped.insert(group);
        settings.held = settings.held.filter(|held| *held != group);
    } else {
        settings.skipped.remove(&group);
    }
    vec![set(settings)]
}

/// All groups that were seen.
#[derive(Debug, Clone, Copy, Default)]
pub struct GroupsPage;

impl PageModel for GroupsPage {
    fn view(&self, board: &Board) -> PageView {
        let settings = &board.settings;
        let item = |group: u32| {
            let status = if settings.held == Some(group) {
                "held"
            } else if settings.skipped.contains(&group) {
                "skipped"
            } else {
                ""
            };
            let label = match settings.name(group) {
                Some(name) => format!("{group}  {name}"),
                None => group.to_string(),
            };
            Item::new(group.into(), label).status(status)
        };
        let items: Vec<Item> = board.groups().into_iter().map(item).collect();
        let title = if items.is_empty() {
            "No groups yet".to_owned()
        } else {
            "Groups".to_owned()
        };
        PageView::new(Body::Menu { title, items }, [BACK, "", "", "", "Add"])
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        match key {
            Key::Run => vec![Action::Type {
                title: "Group number",
                text: String::new(),
            }],
            Key::Ok => board
                .groups()
                .get(at)
                .map_or_else(Actions::new, |group| push(GroupPage::new(*group))),
            _ => Actions::new(),
        }
    }

    fn typed(&mut self, text: &str, _: &Board) -> Actions {
        match parse_ssi(text) {
            Some(group) => push(GroupPage::new(group)),
            None => push(Reading::new("Not a group", NOT_A_GROUP)),
        }
    }
}

/// One group.
#[derive(Debug, Clone, Copy)]
pub struct GroupPage {
    group: u32,
}

impl GroupPage {
    /// The group with this number.
    #[must_use]
    pub const fn new(group: u32) -> Self {
        Self { group }
    }
}

impl PageModel for GroupPage {
    fn view(&self, board: &Board) -> PageView {
        let settings = &board.settings;
        let is_held = settings.held == Some(self.group);
        let is_skipped = settings.skipped.contains(&self.group);
        let name = settings.name(self.group).unwrap_or("none").to_owned();
        let items = vec![
            Item::new(0, "Hold")
                .value(Value::Toggle(is_held))
                .hint("Play this group first"),
            Item::new(1, "Skip")
                .value(Value::Toggle(is_skipped))
                .hint("Never play this group"),
            Item::new(2, "Name")
                .status(name)
                .hint("Shown instead of the number"),
        ];
        let title = format!("Group {}", group_name(board, self.group));
        PageView::new(Body::Menu { title, items }, [BACK, "", "", "", "Edit"])
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        let changes = matches!(key, Key::Ok | Key::Run | Key::Left | Key::Right);
        match at {
            0 if changes => {
                let is_held = board.settings.held == Some(self.group);
                hold(board, self.group, !is_held)
            }
            1 if changes => {
                let is_skipped = board.settings.skipped.contains(&self.group);
                skip(board, self.group, !is_skipped)
            }
            2 if matches!(key, Key::Ok | Key::Run) => vec![Action::Type {
                title: "Name of the group",
                text: board
                    .settings
                    .name(self.group)
                    .unwrap_or_default()
                    .to_owned(),
            }],
            _ => Actions::new(),
        }
    }

    fn typed(&mut self, text: &str, board: &Board) -> Actions {
        let mut settings = board.settings.clone();
        settings.set_name(self.group, text);
        vec![set(settings)]
    }
}
