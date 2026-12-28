//! The window: shows a [`PageView`], and passes keys to [`Nav`].
//!
//! The framework's `App` and its driver are not used. They redraw at every tick and own the cursors, while
//! our lists change under the cursor and nothing may be drawn when nothing has changed. What the framework
//! has for keys, the status bar and the soft keys is used as it is.
//!
//! Derived from flipctl (MIT, Copyright (c) 2026 Flipper FZCO), crates/flipctl-app/src/lib.rs at
//! 82f988e. See NOTICE.md.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use flipctl_app::Key as FlipperKey;
use slint::{ComponentHandle as _, SharedString, VecModel};

use generated::{AppKeys, AppWindow, DetailRow, ListItem, PanelStatus};

use super::draw::{self, Placed};
use super::model::text::Reading;
use super::model::{Body, Item, Key, PageView, Value, text};
use super::nav::{Effect, Nav};
use crate::app::station::{Config, Order, Shelf, Station};

#[allow(missing_docs, missing_debug_implementations, clippy::all)]
mod generated {
    slint::include_modules!();
}

/// Lines of a list the cursor may be on. The framework draws a fifth, but under the line above the list only
/// half of it is left, so that one only shows that there is more.
const LIST_LINES: usize = 4;
/// How often the answer of the system's keyboard is looked for.
const TYPING_EVERY: Duration = Duration::from_millis(50);

/// The window with its lists, which are bound once and refilled in place.
struct Screen {
    window: AppWindow,
    rows: Rc<VecModel<DetailRow>>,
    items: Rc<VecModel<ListItem>>,
    buttons: Rc<VecModel<SharedString>>,
    /// The first line of the list that is shown.
    scroll: Cell<usize>,
    /// How far the page can be scrolled.
    last_line: Cell<usize>,
    /// The texts of the last page.
    placed: RefCell<Vec<Placed>>,
}

fn list_item(item: &Item) -> ListItem {
    let bar = item
        .level
        .map(|level| flipctl_app::dropdown::bar(&item.status, level));
    let (chevrons, value, ends) = match &item.value {
        None => (0, "", (false, false)),
        Some(Value::Toggle(on)) => (1, if *on { "ON" } else { "OFF" }, (false, false)),
        Some(Value::Range { text, first, last }) => (2, text.as_str(), (*first, *last)),
    };
    ListItem {
        label: item.label.as_str().into(),
        tag: item.tag.as_str().into(),
        status: bar
            .as_ref()
            .map_or(&item.status, |bar| &bar.text)
            .as_str()
            .into(),
        icon: 0,
        picture: slint::Image::default(),
        frames: 1,
        chevrons,
        dim: false,
        value: value.into(),
        at_start: ends.0,
        at_end: ends.1,
        bar: bar.is_some(),
        bar_fill: bar.as_ref().map_or(0.0, |bar| bar.fill_w as f32),
        bar_text_x: bar.as_ref().map_or(0.0, |bar| bar.text_x as f32),
    }
}

impl Screen {
    fn open() -> Result<Self, slint::PlatformError> {
        let window = AppWindow::new()?;
        let screen = Self {
            window,
            rows: Rc::default(),
            items: Rc::default(),
            buttons: Rc::default(),
            scroll: Cell::default(),
            last_line: Cell::default(),
            placed: RefCell::default(),
        };
        let window = &screen.window;
        window.set_rows(screen.rows.clone().into());
        window.set_items(screen.items.clone().into());
        window.set_buttons(screen.buttons.clone().into());
        Ok(screen)
    }

    fn show(&self, view: &PageView) {
        let mut placed = Vec::new();
        self.buttons
            .set_vec(view.keys.map(SharedString::from).to_vec());
        let window = &self.window;
        // A list with nothing in it is a line to read. The framework would draw the cursor on nothing.
        let title = match &view.body {
            Body::Menu { title, items } if items.is_empty() => Some(vec![text(title.clone())]),
            _ => None,
        };
        match (&view.body, &title) {
            (_, Some(rows)) | (Body::Detail(rows), None) => {
                let lines = draw::lines(rows, &mut placed);
                let visible = window.get_visible_rows().max(1) as usize;
                let last_line = lines.len().saturating_sub(visible);
                self.last_line.set(last_line);
                let rows = lines.into_iter().map(|line| DetailRow {
                    kind: line.kind,
                    label: line.label.into(),
                    value: line.value.into(),
                    percent: 0,
                    dim: false,
                });
                self.rows.set_vec(rows.collect::<Vec<_>>());
                window.set_offset(view.cursor.min(last_line) as i32);
                window.set_mode(0);
            }
            (Body::Menu { title, items }, None) => {
                let hint = items.get(view.cursor).map(|item| item.hint.as_str());
                let above = hint.filter(|hint| !hint.is_empty()).unwrap_or(title);
                window.set_above(draw::above(above, &mut placed).into());
                let items = items
                    .iter()
                    .map(|item| list_item(&draw::item(item, &mut placed)));
                let items: Vec<_> = items.collect();
                let last = items.len().saturating_sub(LIST_LINES);
                let lowest = (view.cursor + 1).saturating_sub(LIST_LINES);
                let scroll = self.scroll.get().clamp(lowest, view.cursor).min(last);
                self.scroll.set(scroll);
                self.items.set_vec(items);
                window.set_selected(view.cursor as i32);
                window.set_scroll(scroll as i32);
                window.set_mode(1);
            }
            (Body::Live(live), None) => {
                let surface = draw::live(live, view.cursor, &mut placed);
                window.set_picture(flipctl_app::picture(&surface));
                window.set_mode(2);
            }
            (Body::Spectrum(spectrum), None) => {
                let surface = draw::spectrum(spectrum, &mut placed);
                window.set_picture(flipctl_app::picture(&surface));
                window.set_mode(2);
            }
        }
        self.placed.replace(placed);
    }
}

const fn key(key: FlipperKey) -> Key {
    match key {
        FlipperKey::Up => Key::Up,
        FlipperKey::Down => Key::Down,
        FlipperKey::Left => Key::Left,
        FlipperKey::Right => Key::Right,
        FlipperKey::Ok => Key::Ok,
        FlipperKey::Back => Key::Back,
        FlipperKey::Escape => Key::Escape,
        FlipperKey::View => Key::View,
        FlipperKey::Power => Key::Power,
        FlipperKey::Edit => Key::Edit,
        FlipperKey::Run => Key::Run,
        FlipperKey::Ptt => Key::Ptt,
    }
}

/// Whether Flipper's system software runs this app. Without it there is no keyboard and no background.
fn is_hosted() -> bool {
    std::env::var_os("FLIPCTL_SOCKET").is_some()
}

struct Program {
    screen: Screen,
    station: Station,
    nav: RefCell<Nav>,
    /// The keys that are down. One that comes again without coming up repeats.
    down: RefCell<HashSet<Key>>,
    typing: RefCell<Option<flipctl_app::Typing>>,
    typing_timer: slint::Timer,
    is_in_front: Cell<bool>,
}

impl Program {
    fn draw(&self) {
        let view = self.nav.borrow_mut().view(&mut self.station.board());
        self.screen.show(&view);
    }

    fn key(self: &Rc<Self>, key: Key) {
        // The system's keyboard has the keys now.
        if self.typing.borrow().is_some() {
            return;
        }
        let is_repeat = !self.down.borrow_mut().insert(key);
        let last_line = self.screen.last_line.get();
        let effects = {
            let board = self.station.board();
            let mut nav = self.nav.borrow_mut();
            nav.key(key, is_repeat, last_line, &board)
        };
        self.act(effects);
    }

    fn key_up(self: &Rc<Self>, key: Key) {
        self.down.borrow_mut().remove(&key);
        let effects = self.nav.borrow_mut().key_up(key);
        if !effects.is_empty() {
            self.act(effects);
        }
    }

    fn act(self: &Rc<Self>, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Order(order) => self.station.send(order),
                Effect::Type { title, text } => self.ask(title, &text),
                Effect::Leave => flipctl_app::leave(),
                Effect::Close => {
                    // It only fails when the loop is not running, and then the program is ending.
                    let _ = slint::quit_event_loop();
                }
            }
        }
        self.draw();
    }

    fn ask(self: &Rc<Self>, title: &str, text: &str) {
        if !is_hosted() {
            let why = "Text is typed with the keyboard of the Flipper One's system software. This \
                       program runs without it.";
            let page = Reading::new("No keyboard", why);
            self.nav.borrow_mut().open(Box::new(page));
            return;
        }
        self.typing
            .replace(Some(flipctl_app::type_text(title, text)));
        let program = Rc::downgrade(self);
        self.typing_timer
            .start(slint::TimerMode::Repeated, TYPING_EVERY, move || {
                if let Some(program) = program.upgrade() {
                    program.look_for_answer();
                }
            });
    }

    fn look_for_answer(self: &Rc<Self>) {
        let answer = self
            .typing
            .borrow()
            .as_ref()
            .and_then(|typing| typing.take());
        let Some(answer) = answer else { return };
        self.typing_timer.stop();
        self.typing.replace(None);
        // The keys that went up meanwhile went up elsewhere.
        self.down.borrow_mut().clear();
        let effects = match answer {
            Ok(Some(text)) => {
                let board = self.station.board();
                self.nav.borrow_mut().typed(&text, &board)
            }
            Ok(None) => Vec::new(),
            Err(why) => {
                let page = Reading::new("The keyboard does not work", why);
                self.nav.borrow_mut().open(Box::new(page));
                Vec::new()
            }
        };
        self.act(effects);
    }

    /// The window has the keys, or has lost them: another app or the system's menu is in front.
    fn front(self: &Rc<Self>, is_in_front: bool) {
        // On a desktop a window without the keys can still be seen.
        if !is_hosted() || self.is_in_front.replace(is_in_front) == is_in_front {
            return;
        }
        self.station.send(Order::Visible(is_in_front));
        if is_in_front {
            self.draw();
        } else {
            // Its release goes elsewhere.
            self.key_up(Key::Ptt);
            self.down.borrow_mut().clear();
        }
    }
}

/// Opens the window and runs until it is closed.
///
/// # Errors
///
/// Fails when there is no Wayland compositor to open a window on, or no thread.
pub fn run(shelf: Box<dyn Shelf>, config: Config) -> Result<(), Box<dyn std::error::Error>> {
    // Before any thread. Until the loop runs this fails, and then the signal is lost: it runs at once.
    crate::app::ending::on_request(|| {
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    })?;
    let screen = Screen::open()?;
    let window = screen.window.as_weak();
    let wake = {
        let window = window.clone();
        move || {
            // It fails before the window is open and after it is closed. Then there is nothing to draw on.
            let _ = window.upgrade_in_event_loop(|window| window.invoke_refresh());
        }
    };
    let station = Station::start(shelf, config, wake)?;
    let nav = Nav::new(&station.board());
    let program = Rc::new(Program {
        screen,
        station,
        nav: RefCell::new(nav),
        down: RefCell::default(),
        typing: RefCell::default(),
        typing_timer: slint::Timer::default(),
        is_in_front: Cell::new(true),
    });
    let window = &program.screen.window;
    let weak = Rc::downgrade(&program);
    window.on_refresh(move || {
        if let Some(program) = weak.upgrade().filter(|program| program.is_in_front.get()) {
            program.draw();
        }
    });
    let weak = Rc::downgrade(&program);
    window.on_front(move |is_in_front| {
        if let Some(program) = weak.upgrade() {
            program.front(is_in_front);
        }
    });
    let (pressed, released) = (Rc::downgrade(&program), Rc::downgrade(&program));
    let attached = flipctl_app::attach!(
        window,
        PanelStatus,
        AppKeys,
        move |code| {
            if let Some(program) = pressed.upgrade() {
                program.key(key(code));
            }
            // Never left to the framework, which would end the program on the first soft key.
            true
        },
        move |code| {
            if let Some(program) = released.upgrade() {
                program.key_up(key(code));
            }
        }
    );
    program.draw();
    window.run()?;
    drop(attached);
    Ok(())
}

/// What the panel would show.
#[cfg(feature = "render")]
#[derive(Debug)]
pub struct Picture {
    /// One byte of grey per pixel, row by row.
    pub pixels: Vec<u8>,
    /// Where the texts of the page are.
    pub texts: Vec<Placed>,
}

/// Draws the page on top as the panel would get it, with `status` on the status bar. `down` is how often
/// the down key is pressed first.
///
/// # Panics
///
/// If the page cannot be drawn. This exists for tests.
#[cfg(feature = "render")]
#[must_use]
pub fn render(
    nav: &mut Nav,
    board: &mut crate::app::board::Board,
    down: usize,
    status: flipctl_app::Status,
) -> Picture {
    let panel = flipctl_app::render::panel();
    let screen = Screen::open().expect("open the window");
    flipctl_app::apply_status!(&screen.window, PanelStatus, status);
    screen.show(&nav.view(board));
    for _ in 0..down {
        nav.key(Key::Down, false, screen.last_line.get(), board);
        screen.show(&nav.view(board));
    }
    screen.window.show().expect("show the page");
    Picture {
        pixels: flipctl_app::render::frame(&panel),
        texts: screen.placed.take(),
    }
}
