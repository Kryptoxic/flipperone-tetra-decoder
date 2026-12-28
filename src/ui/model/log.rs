//! What has happened.

use super::cell::{encryption_of, mark};
use super::live::group_page;
use super::text::Question;
use super::{
    Action, Actions, BACK, Body, Item, Key, PageModel, PageView, Row, clock, group_name, mhz, pair,
    push, text,
};
use crate::app::board::{Board, Call, Entry, Filter, Party, Subscriber, What, group};
use crate::app::policy::verdict;
use crate::app::station::Order;

/// The log.
#[derive(Debug, Clone, Copy, Default)]
pub struct LogPage {
    filter: Filter,
}

const fn filter_name(filter: Filter) -> &'static str {
    match filter {
        Filter::All => "All",
        Filter::Calls => "Calls",
        Filter::Messages => "Messages",
        Filter::Radios => "Radios",
    }
}

fn subscriber(board: &Board, call: &Call) -> String {
    match (group(call), call.to) {
        (Some(group), _) => group_name(board, group),
        (None, Some(Subscriber::Encrypted(_))) => "hidden".to_owned(),
        (None, Some(to)) => format!("to {to}"),
        (None, None) => "?".to_owned(),
    }
}

fn someone(who: Option<Subscriber>) -> String {
    match who {
        Some(Subscriber::Encrypted(_)) => "hidden".to_owned(),
        Some(who) => who.to_string(),
        None => "?".to_owned(),
    }
}

fn party(who: Option<Party>) -> String {
    who.map_or_else(|| "?".to_owned(), |who| who.ssi.to_string())
}

fn item(board: &Board, entry: &Entry) -> Item {
    let (hour, minute, _) = entry.time;
    let (label, status) = match &entry.what {
        What::Call { call, ended, .. } => {
            let cell = board.cell(call.cell);
            let mark = mark(verdict(call, cell), cell);
            let took = ended.map_or_else(|| "now".to_owned(), |(took, _)| clock(took));
            (
                subscriber(board, call),
                format!("{mark} {took}").trim_start().to_owned(),
            )
        }
        What::Message {
            to, kind, words, ..
        } => {
            let what = words.as_deref().unwrap_or(kind);
            (format!("{} < {what}", someone(*to)), String::new())
        }
        What::Radio { radio, what, .. } => (format!("{} {what}", someone(*radio)), String::new()),
    };
    Item::new(entry.number, format!("{hour:02}:{minute:02}  {label}")).status(status)
}

impl PageModel for LogPage {
    fn view(&self, board: &Board) -> PageView {
        let items: Vec<Item> = board
            .log(self.filter)
            .map(|entry| item(board, entry))
            .collect();
        let filter = filter_name(self.filter);
        let keys = [BACK, "Filter", "", "Clear", "Export"];
        if items.is_empty() {
            let words = "Fills up while you listen.";
            let heading = Row::Heading(format!("{filter}: nothing yet"));
            return PageView::new(Body::Detail(vec![heading, text(words)]), keys);
        }
        let title = format!("{filter}: {}", items.len());
        PageView::new(Body::Menu { title, items }, keys)
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        match key {
            Key::View => {
                self.filter = match self.filter {
                    Filter::All => Filter::Calls,
                    Filter::Calls => Filter::Messages,
                    Filter::Messages => Filter::Radios,
                    Filter::Radios => Filter::All,
                };
                Actions::new()
            }
            Key::Edit if board.log(Filter::All).next().is_some() => push(Question::new(
                "Empty the log?",
                "Export it first to keep it.",
                "Clear",
                vec![Action::Order(Order::ClearLog)],
            )),
            Key::Run => vec![Action::Order(Order::Export)],
            Key::Ok => board
                .log(self.filter)
                .nth(at)
                .map_or_else(Actions::new, |entry| push(EntryPage::new(entry.number))),
            _ => Actions::new(),
        }
    }
}

/// All about one entry.
#[derive(Debug, Clone, Copy)]
pub struct EntryPage {
    number: u64,
}

impl EntryPage {
    /// The entry with this number.
    #[must_use]
    pub const fn new(number: u64) -> Self {
        Self { number }
    }

    fn call(self, board: &Board) -> Option<&Call> {
        match &board.entry(self.number)?.what {
            What::Call { call, .. } => Some(call),
            _ => None,
        }
    }
}

fn call_rows(board: &Board, entry: &Entry) -> Vec<Row> {
    let What::Call {
        call,
        talkers,
        ended,
    } = &entry.what
    else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    match (group(call), call.to) {
        (Some(group), _) => {
            if let Some(name) = board.settings.name(group) {
                rows.push(pair("Name", name));
            }
            rows.push(pair("Group", group.to_string()));
        }
        (None, to) => rows.push(pair("Called", someone(to))),
    }
    if talkers.is_empty() {
        rows.push(pair("Caller", party(call.caller)));
    } else {
        let talkers: Vec<_> = talkers.iter().map(|who| who.ssi.to_string()).collect();
        rows.push(text(format!("Talkers: {}", talkers.join(", "))));
    }
    let took = ended.map_or_else(|| board.now.saturating_sub(call.since), |(took, _)| took);
    rows.push(pair("Length", clock(took)));
    if let Some(place) = call.place {
        let hz = place.hz.map_or_else(|| "?".to_owned(), mhz);
        rows.push(pair("Channel", format!("{hz} slot {}", place.first_slot())));
    }
    let cell = board.cell(call.cell);
    rows.push(pair("Encryption", encryption_of(verdict(call, cell), cell)));
    if call.priority == Some(15) {
        rows.push(pair("Priority", "emergency"));
    }
    match ended {
        Some((_, why)) => rows.push(pair("Ended", why.to_string())),
        None => {
            let why = board.silence(call);
            rows.push(pair(
                "Now",
                why.map_or_else(|| "playing".to_owned(), |why| why.to_string()),
            ));
        }
    }
    rows
}

impl PageModel for EntryPage {
    fn view(&self, board: &Board) -> PageView {
        let Some(entry) = board.entry(self.number) else {
            let rows = vec![Row::Heading("This entry is gone".to_owned())];
            return PageView::new(Body::Detail(rows), [BACK, "", "", "", ""]);
        };
        let (hour, minute, second) = entry.time;
        let time = format!("{hour:02}:{minute:02}:{second:02}");
        let (kind, mut rest) = match &entry.what {
            What::Call { .. } => ("Call", call_rows(board, entry)),
            What::Message {
                from,
                to,
                kind,
                words,
            } => {
                let what = words.clone().unwrap_or_else(|| {
                    if board.settings.content {
                        "Text not readable.".to_owned()
                    } else {
                        "Text not kept. See Settings.".to_owned()
                    }
                });
                let rows = vec![
                    pair("From", party(*from)),
                    pair("To", someone(*to)),
                    pair("Kind", *kind),
                    Row::Rule,
                    text(what),
                ];
                ("Message", rows)
            }
            What::Radio {
                radio,
                what,
                groups,
            } => {
                let mut rows = vec![pair("Radio", someone(*radio)), pair("It", *what)];
                rows.extend(groups.iter().map(|(group, is_in)| {
                    let what = if *is_in { "joins" } else { "leaves" };
                    pair(format!("Group {}", group_name(board, *group)), what)
                }));
                ("Radio", rows)
            }
        };
        let mut rows = vec![Row::Heading(format!("{kind} at {time}"))];
        rows.append(&mut rest);
        let has_group = self.call(board).is_some_and(|call| group(call).is_some());
        let last = if has_group { "Group" } else { "" };
        PageView::new(Body::Detail(rows), [BACK, "", "", "", last])
    }

    fn key(&mut self, key: Key, _: usize, board: &Board) -> Actions {
        match key {
            Key::Run | Key::Ok => self.call(board).map_or_else(Actions::new, group_page),
            _ => Actions::new(),
        }
    }
}
