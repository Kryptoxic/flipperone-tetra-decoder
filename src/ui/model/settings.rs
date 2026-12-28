//! What can be set, with an explanation for each.

use super::cell::listen;
use super::groups::GroupsPage;
use super::text::{Question, Reading, SpeechPage};
use super::{Action, Actions, BACK, Body, Item, Key, PageModel, PageView, Value, mhz, push};
use crate::app::board::settings::{BANDS, Band, Chase, Radio, Settings, parse_mhz};
use crate::app::board::{
    Board, CONTENT_NOTICE, Device, Gain, GainSupport, RECORD_NOTICE, Radio as RadioState,
};
use crate::app::station::Order;

/// Said when somebody switches on power for an amplifier at the antenna.
pub const BIAS_TEE_NOTICE: &str =
    "Puts a voltage on the antenna socket. It can destroy what is not made for it.";
/// Steps to choose from, in minutes. 0 is never.
const REST_AFTER: [u32; 6] = [0, 5, 10, 30, 60, 240];
/// How far one press changes the volume.
const VOLUME_STEP: u8 = 5;

/// Uses these settings from now on.
#[must_use]
pub fn set(settings: Settings) -> Action {
    Action::Order(Order::Set(Box::new(settings)))
}

/// Changes a copy of the settings.
fn change(board: &Board, how: impl FnOnce(&mut Settings)) -> Actions {
    let mut settings = board.settings.clone();
    how(&mut settings);
    vec![set(settings)]
}

/// Asks before switching something on.
fn ask(heading: &'static str, words: &str, then: Actions) -> Actions {
    push(Question::new(heading, words, "Turn on", then))
}

/// Settings, the receiver, and pages to read.
#[derive(Debug, Clone, Copy, Default)]
pub struct MorePage;

impl PageModel for MorePage {
    fn view(&self, board: &Board) -> PageView {
        let mut items = vec![
            Item::new(0, "Settings").hint("Sound, recording, groups"),
            Item::new(1, "Receiver").hint("Bandwidth and gain"),
            Item::new(2, "Spectrum").hint("See what is on the air"),
            Item::new(3, "Tune").hint("Go to a frequency"),
            Item::new(4, "Help"),
            Item::new(5, "About"),
        ];
        if board.lacks_decoder && cfg!(feature = "voice") {
            items.push(Item::new(6, "Speech decoder").hint("Install it to hear calls"));
        }
        let title = "More".to_owned();
        PageView::new(Body::Menu { title, items }, [BACK, "", "", "", ""])
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        match (key, at) {
            (Key::Ok, 0) => push(SettingsPage::default()),
            (Key::Ok, 1) => push(ReceiverPage::default()),
            (Key::Ok, 2) => super::spectrum::open(board),
            (Key::Ok, 3) => push(TunePage),
            (Key::Ok, 4) => push(Reading::help()),
            (Key::Ok, 5) => push(Reading::about()),
            (Key::Ok, 6) => push(SpeechPage),
            _ => Actions::new(),
        }
    }
}

/// A setting on the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Setting {
    Volume,
    Mute,
    CleanUp,
    Encrypted,
    Record,
    Content,
    Resume,
    Chase,
    Groups,
    Bands,
    Network,
    Rest,
}

const SETTINGS: [Setting; 12] = [
    Setting::Volume,
    Setting::Mute,
    Setting::CleanUp,
    Setting::Encrypted,
    Setting::Record,
    Setting::Content,
    Setting::Bands,
    Setting::Groups,
    Setting::Chase,
    Setting::Resume,
    Setting::Network,
    Setting::Rest,
];

/// The settings.
#[derive(Debug, Clone, Copy, Default)]
pub struct SettingsPage {
    /// The one that text was asked for.
    asked: Option<Setting>,
}

impl Setting {
    fn item(self, id: u64, settings: &Settings) -> Item {
        let (label, hint) = match self {
            Self::Volume => ("Volume", "Loudness of calls"),
            Self::Mute => ("Mute", "No sound"),
            Self::CleanUp => ("Speech clean-up", "Makes voices easier to hear"),
            Self::Encrypted => ("Play encrypted", "Only noise, nothing is decrypted"),
            Self::Record => ("Record calls", "Save the calls you hear"),
            Self::Content => ("Keep messages", "Show and save message text"),
            Self::Resume => ("Resume at start", "Go on with the last network"),
            Self::Chase => (
                "Chase calls",
                match settings.chase {
                    Chase::Off => "Stay on the control channel",
                    Chase::Held => "Leave it for the held group",
                    Chase::Any => "Leave it for any clear call",
                },
            ),
            Self::Groups => ("Groups", "Hold, skip or name groups"),
            Self::Bands => ("Bands", "Where to scan"),
            Self::Network => ("Network SDR", "Use an rtl_tcp server, not USB"),
            Self::Rest => ("Sleep after", "Turn the SDR off when not in use"),
        };
        let item = Item::new(id, label).hint(hint);
        let toggle = |on: bool| Value::Toggle(on);
        match self {
            Self::Volume => item.value(Value::Range {
                text: format!("{} %", settings.volume),
                first: settings.volume == 0,
                last: settings.volume >= 100,
            }),
            Self::Mute => item.value(toggle(settings.mute)),
            Self::CleanUp => item.value(toggle(settings.clean_up)),
            Self::Encrypted => item.value(toggle(settings.play_encrypted)),
            Self::Record => item.value(toggle(settings.record)),
            Self::Content => item.value(toggle(settings.content)),
            Self::Resume => item.value(toggle(settings.resume)),
            Self::Chase => item.value(Value::Range {
                text: match settings.chase {
                    Chase::Off => "off",
                    Chase::Held => "held",
                    Chase::Any => "any",
                }
                .to_owned(),
                first: settings.chase == Chase::Off,
                last: settings.chase == Chase::Any,
            }),
            Self::Groups => item.status(format!("{} skipped", settings.skipped.len())),
            Self::Bands => {
                let on = settings.bands.iter().filter(|band| band.on).count();
                item.status(format!("{on} on"))
            }
            Self::Network => {
                let address = settings.network.as_deref().unwrap_or("none");
                item.status(address.trim_start_matches("rtl_tcp://"))
            }
            Self::Rest => {
                let minutes = settings.rest_after_minutes;
                item.value(Value::Range {
                    text: if minutes == 0 {
                        "never".to_owned()
                    } else {
                        format!("{minutes} min")
                    },
                    first: minutes == REST_AFTER[0],
                    last: minutes >= REST_AFTER[REST_AFTER.len() - 1],
                })
            }
        }
    }

    /// Left and right.
    fn step(self, board: &Board, up: bool) -> Actions {
        match self {
            Self::Volume => change(board, |s| {
                s.volume = if up {
                    s.volume.saturating_add(VOLUME_STEP).min(100)
                } else {
                    s.volume.saturating_sub(VOLUME_STEP)
                };
            }),
            Self::Rest => change(board, |s| {
                let now = s.rest_after_minutes;
                let next = if up {
                    REST_AFTER.iter().find(|minutes| **minutes > now)
                } else {
                    REST_AFTER.iter().rfind(|minutes| **minutes < now)
                };
                s.rest_after_minutes = next.copied().unwrap_or(now);
            }),
            Self::Chase => change(board, |s| {
                s.chase = match (s.chase, up) {
                    (Chase::Off, true) | (Chase::Any, false) => Chase::Held,
                    (Chase::Held | Chase::Any, true) => Chase::Any,
                    (Chase::Off | Chase::Held, false) => Chase::Off,
                };
            }),
            Self::Groups | Self::Bands | Self::Network => Actions::new(),
            _ => self.edit(board),
        }
    }

    /// Ok and Edit.
    fn edit(self, board: &Board) -> Actions {
        let settings = &board.settings;
        match self {
            Self::Mute => change(board, |s| s.mute = !s.mute),
            Self::CleanUp => change(board, |s| s.clean_up = !s.clean_up),
            Self::Encrypted => change(board, |s| s.play_encrypted = !s.play_encrypted),
            Self::Resume => change(board, |s| s.resume = !s.resume),
            // Goes round.
            Self::Chase => change(board, |s| {
                s.chase = match s.chase {
                    Chase::Off => Chase::Held,
                    Chase::Held => Chase::Any,
                    Chase::Any => Chase::Off,
                };
            }),
            Self::Record if settings.record => change(board, |s| s.record = false),
            Self::Record => ask(
                "Record calls?",
                RECORD_NOTICE,
                change(board, |s| s.record = true),
            ),
            Self::Content if settings.content => change(board, |s| s.content = false),
            Self::Content => ask(
                "Keep messages?",
                CONTENT_NOTICE,
                change(board, |s| s.content = true),
            ),
            Self::Network => vec![Action::Type {
                title: "rtl_tcp address",
                text: settings
                    .network
                    .as_deref()
                    .unwrap_or_default()
                    .trim_start_matches("rtl_tcp://")
                    .to_owned(),
            }],
            Self::Groups => push(GroupsPage),
            Self::Bands => push(BandsPage),
            Self::Volume | Self::Rest => Actions::new(),
        }
    }
}

impl PageModel for SettingsPage {
    fn view(&self, board: &Board) -> PageView {
        let items = SETTINGS.iter().enumerate();
        let items = items.map(|(at, setting)| setting.item(at as u64, &board.settings));
        let body = Body::Menu {
            title: "Settings".to_owned(),
            items: items.collect(),
        };
        PageView::new(body, [BACK, "", "", "", "Edit"])
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        let Some(setting) = SETTINGS.get(at) else {
            return Actions::new();
        };
        match key {
            Key::Left => setting.step(board, false),
            Key::Right => setting.step(board, true),
            Key::Ok | Key::Run => {
                self.asked = Some(*setting);
                setting.edit(board)
            }
            _ => Actions::new(),
        }
    }

    fn typed(&mut self, text: &str, board: &Board) -> Actions {
        match self.asked.take() {
            Some(Setting::Network) => {
                let address = text.trim();
                if address.contains(char::is_whitespace) || address.contains("://") {
                    return push(Reading::new("Not an address", "Example: 192.168.1.5:1234"));
                }
                change(board, |s| {
                    s.network = (!address.is_empty()).then(|| format!("rtl_tcp://{address}"));
                })
            }
            _ => Actions::new(),
        }
    }
}

/// The bands to search.
#[derive(Debug, Clone, Copy, Default)]
pub struct BandsPage;

fn band_name(band: &Band) -> String {
    let edge = |hz: u64| hz as f64 / 1e6;
    format!("{}-{} MHz", edge(band.low_hz), edge(band.high_hz))
}

fn is_own(band: &Band) -> bool {
    !BANDS
        .iter()
        .any(|known| (known.low_hz, known.high_hz) == (band.low_hz, band.high_hz))
}

impl PageModel for BandsPage {
    fn view(&self, board: &Board) -> PageView {
        let item = |band: &Band| {
            Item::new(band.low_hz ^ band.high_hz << 1, band_name(band))
                .value(Value::Toggle(band.on))
        };
        let items = board.settings.bands.iter().map(item).collect();
        let title = "Where to scan".to_owned();
        PageView::new(
            Body::Menu { title, items },
            [BACK, "Scan", "", "Delete", "Add"],
        )
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        let band = board.settings.bands.get(at);
        match (key, band) {
            (Key::View, _) => vec![Action::Pop, Action::Order(Order::Scan)],
            (Key::Run, _) => vec![Action::Type {
                title: "Band in MHz, as 380-400",
                text: String::new(),
            }],
            (Key::Edit, Some(band)) if is_own(band) => change(board, |s| {
                s.bands.remove(at);
            }),
            (Key::Edit, Some(_)) => push(Reading::new("This band stays", "Switch it off instead.")),
            (Key::Ok | Key::Left | Key::Right, Some(_)) => change(board, |s| {
                s.bands[at].on = !s.bands[at].on;
            }),
            _ => Actions::new(),
        }
    }

    fn typed(&mut self, text: &str, board: &Board) -> Actions {
        let Some(band) = Band::parse(text) else {
            return push(Reading::new("Not a band", "Example: 380-400"));
        };
        change(board, |s| {
            s.bands
                .retain(|b| (b.low_hz, b.high_hz) != (band.low_hz, band.high_hz));
            s.bands.push(band);
        })
    }
}

/// Frequencies to listen to at once.
#[derive(Debug, Clone, Copy, Default)]
pub struct TunePage;

impl PageModel for TunePage {
    fn view(&self, board: &Board) -> PageView {
        let mut items = vec![Item::new(0, "Type a frequency").hint("In MHz")];
        let recent = board.settings.recent.iter();
        items.extend(
            recent.map(|hz| Item::new(*hz, format!("{} MHz", mhz(*hz as f64))).hint("Used lately")),
        );
        let title = "Listen at a frequency".to_owned();
        PageView::new(Body::Menu { title, items }, [BACK, "", "", "", "Type"])
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        let ask = || {
            vec![Action::Type {
                title: "Frequency in MHz",
                text: String::new(),
            }]
        };
        match (key, at) {
            (Key::Run, _) | (Key::Ok, 0) => ask(),
            (Key::Ok, _) => {
                let hz = board.settings.recent.get(at - 1);
                hz.map_or_else(Actions::new, |hz| tuned(board, *hz))
            }
            _ => Actions::new(),
        }
    }

    fn typed(&mut self, text: &str, board: &Board) -> Actions {
        match parse_mhz(text) {
            Some(hz) => tuned(board, hz),
            None => push(Reading::new("Not a frequency", "Example: 390.2125")),
        }
    }
}

/// Listens, with the page that asked closed.
fn tuned(board: &Board, hz: u64) -> Actions {
    let mut actions = vec![Action::Pop];
    actions.extend(listen(board, hz as f64));
    actions
}

/// The receivers, and what is set for the one in use.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReceiverPage {
    asks_ppm: bool,
}

/// A line of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    First,
    Offer(usize),
    Rate,
    Automatic,
    Gain,
    Ppm,
    BiasTee,
}

/// What is set for the receiver in use.
fn radio(board: &Board) -> Option<(&Device, Radio)> {
    let device = board.device.as_ref()?;
    let radio = board.settings.radios.get(&device.key);
    Some((device, radio.copied().unwrap_or_default()))
}

fn set_radio(board: &Board, how: impl FnOnce(&mut Radio)) -> Actions {
    let Some((device, mut radio)) = radio(board) else {
        return Actions::new();
    };
    how(&mut radio);
    change(board, |s| {
        s.radios.insert(device.key.clone(), radio);
    })
}

/// The next gain up or down. `None` at the end, or if there is nothing to set.
fn next_gain(gains: &GainSupport, now: f32, up: bool) -> Option<f32> {
    match gains {
        GainSupport::None => None,
        GainSupport::Steps(steps) => {
            let mut steps = steps.clone();
            steps.sort_by(f32::total_cmp);
            if up {
                steps.into_iter().find(|step| *step > now + 0.05)
            } else {
                steps.into_iter().rfind(|step| *step < now - 0.05)
            }
        }
        GainSupport::Range {
            min_db,
            max_db,
            step_db,
        } => {
            // A finger is not patient enough for less.
            let step = step_db.max(1.0);
            let next = if up { now + step } else { now - step };
            let next = gains.nearest_db(next.clamp(*min_db, *max_db))?;
            ((next - now).abs() > 0.05).then_some(next)
        }
    }
}

/// The settings with the gain a step up or down. An automatic gain is taken over by hand in the middle.
#[must_use]
pub fn step_gain(board: &Board, up: bool) -> Option<Settings> {
    let (device, mut radio) = radio(board)?;
    let by_hand = radio.gain_db.filter(|_| !radio.automatic_gain);
    let next = match by_hand.or(device.gain.as_db()) {
        Some(now) => next_gain(&device.gains, now, up)?,
        None => match &device.gains {
            GainSupport::None => return None,
            GainSupport::Steps(steps) => *steps.get(steps.len() / 2)?,
            GainSupport::Range { min_db, max_db, .. } => {
                device.gains.nearest_db(f32::midpoint(*min_db, *max_db))?
            }
        },
    };
    radio.gain_db = Some(next);
    radio.automatic_gain = false;
    let mut settings = board.settings.clone();
    settings.radios.insert(device.key.clone(), radio);
    Some(settings)
}

impl ReceiverPage {
    fn lines(board: &Board) -> Vec<Line> {
        let mut lines = Vec::new();
        if let Some((device, _)) = radio(board) {
            if device.rates.len() > 1 {
                lines.push(Line::Rate);
            }
            if device.gains != GainSupport::None {
                lines.extend([Line::Automatic, Line::Gain]);
            }
            if device.has_ppm {
                lines.push(Line::Ppm);
            }
            if device.has_bias_tee {
                lines.push(Line::BiasTee);
            }
        }
        lines.push(Line::First);
        lines.extend((0..board.offers.len()).map(Line::Offer));
        lines
    }

    fn item(board: &Board, line: &Line) -> Option<Item> {
        let id = match line {
            Line::Rate => 0,
            Line::Automatic => 1,
            Line::Gain => 2,
            Line::Ppm => 3,
            Line::BiasTee => 4,
            Line::First => 5,
            Line::Offer(at) => 6 + *at as u64,
        };
        let settings = &board.settings;
        Some(match line {
            Line::First => Item::new(id, "Any SDR")
                .status(if settings.receiver.is_none() {
                    "chosen"
                } else {
                    ""
                })
                .hint("Use the first one found"),
            Line::Offer(at) => {
                let offer = board.offers.get(*at)?;
                let is_used = board.radio == RadioState::Ready
                    && board.device.as_ref().is_some_and(|d| d.key == offer.key);
                let status = if settings.receiver.as_ref() == Some(&offer.key) {
                    "chosen"
                } else if is_used {
                    "in use"
                } else {
                    ""
                };
                let hint = match (&offer.missing, offer.is_known) {
                    (Some(_), _) => "Driver missing".to_owned(),
                    (None, true) => format!("USB port {}", offer.port),
                    (None, false) => format!("USB port {}, unknown device", offer.port),
                };
                Item::new(id, offer.name.clone()).status(status).hint(hint)
            }
            _ => {
                let (device, radio) = radio(board)?;
                match line {
                    Line::Rate => Item::new(id, "Bandwidth")
                        .status(rate_name(device.sample_rate))
                        .hint("How much is received at once"),
                    Line::Automatic => Item::new(id, "Auto gain")
                        .value(Value::Toggle(device.gain == Gain::Auto))
                        .hint("By hand is often better"),
                    Line::Gain => Item::new(id, "Gain")
                        .value(Value::Range {
                            text: match device.gain {
                                Gain::Auto => "auto".to_owned(),
                                Gain::Db(db) => format!("{db:.0} dB"),
                            },
                            first: false,
                            last: false,
                        })
                        .hint("Higher hears more, too high distorts"),
                    Line::Ppm => Item::new(id, "Frequency error")
                        .status(format!("{} ppm", radio.ppm))
                        .hint("0 is fine, it adjusts itself"),
                    _ => Item::new(id, "Antenna power")
                        .value(Value::Toggle(radio.bias_tee))
                        .hint("Bias tee, for an antenna amplifier"),
                }
            }
        })
    }
}

impl PageModel for ReceiverPage {
    fn view(&self, board: &Board) -> PageView {
        let lines = Self::lines(board);
        let items: Vec<Item> = lines
            .iter()
            .filter_map(|line| Self::item(board, line))
            .collect();
        let body = Body::Menu {
            title: "Receiver".to_owned(),
            items,
        };
        PageView::new(body, [BACK, "Refresh", "Details", "", "Edit"])
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        match key {
            Key::View => return vec![Action::Order(Order::Retry)],
            Key::Power => {
                let words = board.device.as_ref().map(|device| {
                    let ppm = board
                        .ppm
                        .map_or_else(String::new, |ppm| format!(" {ppm:+.1} ppm off."));
                    format!("{}. {} samples lost.{ppm}", device.name, board.lost_samples)
                });
                return push(match words {
                    Some(words) => Reading::new("Receiver", words),
                    None => Reading::trouble(board),
                });
            }
            _ => {}
        }
        let Some(line) = Self::lines(board).get(at).cloned() else {
            return Actions::new();
        };
        let up = match key {
            Key::Left => Some(false),
            Key::Right => Some(true),
            Key::Ok | Key::Run => None,
            _ => return Actions::new(),
        };
        match (line, up) {
            (Line::First, None) => change(board, |s| s.receiver = None),
            (Line::Offer(at), None) => match board.offers.get(at) {
                Some(offer) => change(board, |s| {
                    s.receiver = Some(offer.key.clone());
                    // Chosen by hand means this one, and not one on the network.
                    s.network = None;
                }),
                None => Actions::new(),
            },
            (Line::Rate, _) => push(BandwidthPage),
            (Line::Automatic, _) => {
                let is_automatic = board.device.as_ref().is_some_and(|d| d.gain == Gain::Auto);
                if is_automatic {
                    step_gain(board, true).map(set).into_iter().collect()
                } else {
                    set_radio(board, |radio| radio.automatic_gain = true)
                }
            }
            (Line::Gain, Some(up)) => step_gain(board, up).map(set).into_iter().collect(),
            (Line::Ppm, None) => {
                self.asks_ppm = true;
                vec![Action::Type {
                    title: "Frequency error in ppm",
                    text: radio(board).map_or(0, |(_, radio)| radio.ppm).to_string(),
                }]
            }
            (Line::BiasTee, _) => {
                if radio(board).is_some_and(|(_, radio)| radio.bias_tee) {
                    set_radio(board, |radio| radio.bias_tee = false)
                } else {
                    let on = set_radio(board, |radio| radio.bias_tee = true);
                    ask("Antenna power on?", BIAS_TEE_NOTICE, on)
                }
            }
            _ => Actions::new(),
        }
    }

    fn typed(&mut self, text: &str, board: &Board) -> Actions {
        if !std::mem::take(&mut self.asks_ppm) {
            return Actions::new();
        }
        match text.trim().parse::<i32>() {
            Ok(ppm) if ppm.abs() <= 200 => set_radio(board, |radio| radio.ppm = ppm),
            _ => push(Reading::new(
                "Not usable",
                "Whole numbers from -200 to 200.",
            )),
        }
    }
}

/// How much is received at once. A list, because every change opens the receiver anew: going through the
/// values one by one would do that at each step.
#[derive(Debug, Clone, Copy, Default)]
pub struct BandwidthPage;

fn rate_name(rate: u32) -> String {
    format!("{} MSPS", f64::from(rate) / 1e6)
}

impl PageModel for BandwidthPage {
    fn view(&self, board: &Board) -> PageView {
        let mut items = Vec::new();
        if let Some((device, radio)) = radio(board) {
            let mark = |is_chosen: bool| if is_chosen { "chosen" } else { "" };
            items.push(
                Item::new(0, "Automatic")
                    .status(mark(radio.sample_rate.is_none()))
                    .hint("What suits the receiver best"),
            );
            for rate in &device.rates {
                // The edges are lost to the receiver's filter. About a fifth, with most of them.
                let width = (f64::from(*rate) * 0.8 / 1e5).round() / 10.0;
                let power = if *rate > device.rates[0] {
                    ", more power"
                } else {
                    ""
                };
                let hint = format!("About {width} MHz at once{power}");
                items.push(
                    Item::new((*rate).into(), rate_name(*rate))
                        .status(mark(radio.sample_rate == Some(*rate)))
                        .hint(hint),
                );
            }
        }
        let title = if items.is_empty() {
            "No SDR"
        } else {
            "Bandwidth"
        };
        let title = title.to_owned();
        PageView::new(Body::Menu { title, items }, [BACK, "", "", "", ""])
    }

    fn key(&mut self, key: Key, at: usize, board: &Board) -> Actions {
        let (Key::Ok, Some((device, radio))) = (key, radio(board)) else {
            return Actions::new();
        };
        let wanted = match at.checked_sub(1) {
            None => None,
            Some(at) => match device.rates.get(at) {
                Some(rate) => Some(*rate),
                None => return Actions::new(),
            },
        };
        let mut actions = vec![Action::Pop];
        if radio.sample_rate != wanted {
            actions.extend(set_radio(board, |radio| radio.sample_rate = wanted));
        }
        actions
    }
}
