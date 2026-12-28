//! Makes a [`PageView`] fit for the panel: letters its fonts have, lines that are not too long, and the
//! two pages that are painted.

use flipctl_app::font::{self, BitmapFont};
use flipctl_app::paint::Surface;
use flipctl_app::pixel::Gray8;
use flipctl_app::theme::color;

use super::model::live::LiveView;
use super::model::spectrum::SpectrumView;
use super::model::{Item, Row, Value};

/// The left edge of text in lists and between margins.
const LEFT: i32 = 8;
/// Where text in a list ends on the right, beside the scrollbar.
const LIST_RIGHT: i32 = 242;
/// Where text of a page to read ends.
const PAGE_RIGHT: i32 = 248;
/// Between two texts in a line.
const GAP: i32 = 6;
/// The bar at the right of a list, from the framework's design.
const BAR: i32 = 72;
/// Between a value and the arrows beside it: of a toggle, and of anything else.
const ARROWS: (i32, i32) = (15, 6);

/// A text on the panel, for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    /// What it says.
    pub text: String,
    /// Its left edge.
    pub left: i32,
    /// Its right edge.
    pub right: i32,
    /// Where it has to end.
    pub limit: i32,
}

/// The width of a text in one or more fonts: the widest counts, because a line changes its font when the
/// cursor comes.
fn width(fonts: &[&BitmapFont], text: &str) -> i32 {
    let widths = fonts.iter().map(|font| i32::from(font.text_width(text)));
    widths.max().unwrap_or(0)
}

/// In letters the fonts have, on one line.
fn plain(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    font::ascii(&spaced)
}

/// Cuts a text to a width, and shows that it did.
fn cut(fonts: &[&BitmapFont], text: &str, budget: i32) -> String {
    if width(fonts, text) <= budget {
        return text.to_owned();
    }
    let mut short = text.to_owned();
    while short.pop().is_some() {
        let candidate = format!("{}..", short.trim_end());
        if width(fonts, &candidate) <= budget {
            return candidate;
        }
    }
    String::new()
}

/// Breaks a text into lines. A word that is too long is broken too: paths and numbers must stay readable.
fn wrap(font: &BitmapFont, text: &str, budget: i32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let longer = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if width(&[font], &longer) <= budget {
            line = longer;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        for c in word.chars() {
            line.push(c);
            if width(&[font], &line) > budget && line.chars().count() > 1 {
                line.pop();
                lines.push(std::mem::replace(&mut line, c.to_string()));
            }
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// A line of a page to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Line {
    /// The framework's number for the shape.
    pub kind: i32,
    pub label: String,
    pub value: String,
}

/// The lines of a page to read.
pub(super) fn lines(rows: &[Row], placed: &mut Vec<Placed>) -> Vec<Line> {
    let row_font = &font::ROW;
    let budget = PAGE_RIGHT - LEFT;
    let mut lines = Vec::new();
    let mut put = |kind: i32, label: String, value: String| {
        let face = if kind == 5 {
            &font::ROW_ACTIVE
        } else {
            row_font
        };
        for (text, is_label) in [(&label, true), (&value, false)] {
            if text.is_empty() {
                continue;
            }
            let wide = width(&[face], text);
            let left = if is_label { LEFT } else { PAGE_RIGHT - wide };
            // A value must not touch its label.
            let limit = if is_label && !value.is_empty() {
                PAGE_RIGHT - width(&[row_font], &value) - GAP
            } else {
                PAGE_RIGHT
            };
            placed.push(Placed {
                text: text.clone(),
                left,
                right: left + wide,
                limit,
            });
        }
        lines.push(Line { kind, label, value });
    };
    for row in rows {
        match row {
            Row::Rule => put(1, String::new(), String::new()),
            Row::Heading(text) => {
                for line in wrap(&font::ROW_ACTIVE, &plain(text), budget) {
                    put(5, line, String::new());
                }
            }
            Row::Text(text) => {
                for line in wrap(row_font, &plain(text), budget) {
                    put(3, line, String::new());
                }
            }
            Row::Pair(name, value) => {
                let (name, value) = (plain(name), plain(value));
                if width(&[row_font], &name) + GAP + width(&[row_font], &value) <= budget {
                    put(0, name, value);
                    continue;
                }
                for line in wrap(row_font, &format!("{name}: {value}"), budget) {
                    put(3, line, String::new());
                }
            }
        }
    }
    lines
}

/// The line above a list.
pub(super) fn above(text: &str, placed: &mut Vec<Placed>) -> String {
    // The framework's place for it.
    let (left, limit) = (4, 252);
    let text = cut(&[&font::TITLE], &plain(text), limit - left);
    let right = left + width(&[&font::TITLE], &text);
    placed.push(Placed {
        text: text.clone(),
        left,
        right,
        limit,
    });
    text
}

/// A line of a list, with texts that fit.
pub(super) fn item(item: &Item, placed: &mut Vec<Placed>) -> Item {
    let both = [&font::ROW, &font::ROW_ACTIVE];
    let row = [&font::ROW];
    let (value, status_width) = match &item.value {
        // The longer one, whichever is shown.
        Some(Value::Toggle(on)) => {
            let arrows = width(&row, "<") + width(&row, ">") + 2 * ARROWS.0;
            (Some(Value::Toggle(*on)), width(&row, "OFF") + arrows)
        }
        Some(Value::Range { text, first, last }) => {
            let arrows = width(&row, "<") + width(&row, ">") + 2 * ARROWS.1;
            let text = cut(&row, &plain(text), 100);
            let wide = width(&row, &text) + arrows;
            let (first, last) = (*first, *last);
            (Some(Value::Range { text, first, last }), wide)
        }
        None if item.level.is_some() => (None, BAR),
        None => (None, width(&row, &cut(&row, &plain(&item.status), 130))),
    };
    let status = cut(&row, &plain(&item.status), 130);
    let mut room = LIST_RIGHT - LEFT;
    if status_width > 0 {
        room -= status_width + GAP;
    }
    let tag = plain(&item.tag);
    if !tag.is_empty() {
        room -= width(&row, &tag) + GAP;
    }
    let label = cut(&both, &plain(&item.label), room);
    placed.push(Placed {
        text: label.clone(),
        left: LEFT,
        right: LEFT + width(&both, &label),
        limit: LEFT + room,
    });
    Item {
        id: item.id,
        label,
        tag,
        status,
        value,
        level: item.level,
        hint: String::new(),
    }
}

/// Paints, and remembers where text went.
struct Painter<'a> {
    surface: Surface,
    placed: &'a mut Vec<Placed>,
}

impl Painter<'_> {
    /// Text from `left`, cut at `limit`. Returns where it ends.
    fn text(
        &mut self,
        font: &BitmapFont,
        text: &str,
        (left, y): (i32, i32),
        limit: i32,
        ink: Gray8,
    ) -> i32 {
        let text = cut(&[font], &plain(text), limit - left);
        self.surface.text(font, &text, left, y, ink);
        self.note(text, left, limit, font, 1)
    }

    /// Text that ends at `right`. Returns where it begins.
    fn text_right(
        &mut self,
        font: &BitmapFont,
        text: &str,
        (right, y): (i32, i32),
        ink: Gray8,
    ) -> i32 {
        let text = plain(text);
        let left = right - width(&[font], &text);
        self.surface.text(font, &text, left, y, ink);
        self.note(text, left, right, font, 1);
        left
    }

    /// Text with every dot four times as big.
    fn double(&mut self, font: &BitmapFont, text: &str, (left, y): (i32, i32), limit: i32) {
        let text = cut(&[font], &plain(text), (limit - left) / 2);
        let surface = &mut self.surface;
        font.for_each_pixel(&text, 0, 0, |x, row| {
            surface.rect(left + 2 * x, y + 2 * row, 2, 2, color::BLACK);
        });
        self.note(text, left, limit, font, 2);
    }

    fn note(&mut self, text: String, left: i32, limit: i32, font: &BitmapFont, scale: i32) -> i32 {
        let right = left + scale * width(&[font], &text);
        if text.is_empty() {
            return right;
        }
        self.placed.push(Placed {
            text,
            left,
            right,
            limit,
        });
        right
    }
}

/// Paints the call that is heard, and below it the timeslots side by side. `cursor` is the timeslot the
/// keys are about.
pub(super) fn live(view: &LiveView, cursor: usize, placed: &mut Vec<Placed>) -> Surface {
    /// The boxes of the timeslots.
    const TOP: i32 = 96;
    const HEIGHT: i32 = 31;
    const STEP: i32 = 63;
    const WIDE: i32 = 61;
    let mut paint = Painter {
        surface: Surface::panel(),
        placed,
    };
    let mut limit = PAGE_RIGHT;
    if !view.which.is_empty() {
        limit = paint.text_right(&font::TITLE, &view.which, (252, 15), color::SCAN_TEXT) - GAP;
    }
    paint.text(&font::TITLE, &view.title, (4, 15), limit, color::SCAN_TEXT);

    if let Some(heard) = &view.heard {
        let time = paint.text_right(&font::ROW, &heard.time, (PAGE_RIGHT, 38), color::BLACK);
        paint.double(&font::ROW_ACTIVE, &heard.who, (LEFT, 37), time - GAP);
        let mut right = PAGE_RIGHT;
        for (text, ink) in [
            (heard.silence.as_str(), color::BLACK),
            (heard.encryption.as_str(), color::SCAN_TEXT),
            (if heard.is_held { "held" } else { "" }, color::SCAN_TEXT),
        ] {
            if !text.is_empty() {
                right = paint.text_right(&font::ROW, text, (right, 70), ink) - GAP;
            }
        }
        paint.text(&font::ROW, &heard.talker, (LEFT, 70), right, color::BLACK);
    } else {
        let lines = wrap(&font::ROW_ACTIVE, &plain(&view.note), PAGE_RIGHT - LEFT);
        let top = 60 - 7 * lines.len().min(2) as i32;
        for (at, line) in lines.iter().take(2).enumerate() {
            let left = (256 - width(&[&font::ROW_ACTIVE], line)) / 2;
            let place = (left, top + 14 * at as i32);
            paint.text(&font::ROW_ACTIVE, line, place, PAGE_RIGHT, color::BLACK);
        }
    }

    for (at, slot) in view.slots.iter().enumerate() {
        let left = 3 + STEP * at as i32;
        let (ink, dim) = if slot.is_heard {
            paint
                .surface
                .round_rect(left, TOP, WIDE, HEIGHT, 3, color::BLACK);
            (color::WHITE, color::WHITE)
        } else {
            (color::BLACK, color::SCAN_TEXT)
        };
        // The one the keys are about has a frame, and inside a filled box a white one.
        if at == cursor {
            let (inset, frame) = if slot.is_heard {
                (2, color::WHITE)
            } else {
                (0, color::BLACK)
            };
            let (wide, high) = (WIDE - 2 * inset, HEIGHT - 2 * inset);
            paint
                .surface
                .round_frame(left + inset, TOP + inset, wide, high, 3, frame);
        }
        let right = left + WIDE - 5;
        let number = (at + 1).to_string();
        paint.text(&font::TITLE, &number, (left + 5, TOP + 2), right, dim);
        paint.text_right(&font::TITLE, &slot.status, (right, TOP + 2), dim);
        paint.text(&font::ROW, &slot.text, (left + 5, TOP + 13), right, ink);
    }
    paint.surface
}

/// Paints the spectrum.
pub(super) fn spectrum(view: &SpectrumView, placed: &mut Vec<Placed>) -> Surface {
    /// The rows the trace can use.
    const TOP: i32 = 34;
    const BOTTOM: i32 = 128;
    let mut paint = Painter {
        surface: Surface::panel(),
        placed,
    };
    if view.trace.is_empty() {
        for (at, line) in wrap(&font::ROW, &plain(&view.note), PAGE_RIGHT - LEFT)
            .iter()
            .enumerate()
        {
            let left = (256 - width(&[&font::ROW], line)) / 2;
            let place = (left, 62 + 14 * at as i32);
            paint.text(&font::ROW, line, place, PAGE_RIGHT, color::BLACK);
        }
        return paint.surface;
    }
    let scale = if view.note.is_empty() {
        &view.scale
    } else {
        &view.note
    };
    let limit = paint.text_right(&font::TITLE, scale, (252, 14), color::SCAN_TEXT) - GAP;
    paint.text(&font::TITLE, &view.readout, (4, 14), limit, color::BLACK);

    let height = (BOTTOM - TOP) as f32;
    let y = |level: f32| BOTTOM - (level.clamp(0.0, 1.0) * height).round() as i32;
    for quarter in 1..4 {
        let row = TOP + (BOTTOM - TOP) * quarter / 4;
        for x in (0..256).step_by(4) {
            paint.surface.pixel(x, row, color::SDR_SCALE);
        }
    }
    let mut before = view.trace.first().copied().map_or(BOTTOM, y);
    for (x, level) in view.trace.iter().enumerate() {
        let (x, now) = (x as i32, y(*level));
        paint.surface.vline(x, now, BOTTOM - now, color::SDR_FILL);
        let (top, end) = (now.min(before), now.max(before));
        paint.surface.vline(x, top, end - top + 1, color::BLACK);
        before = now;
    }
    // Known carriers: an arrow above each.
    for mark in &view.marks {
        let x = *mark as i32;
        for row in 0..3 {
            paint
                .surface
                .hline(x - 2 + row, TOP - 5 + row, 5 - 2 * row, color::BLACK);
        }
    }
    paint
        .surface
        .dotted_vline(view.cursor as i32, TOP - 2, BOTTOM - TOP + 2, color::BLACK);
    paint.surface
}
