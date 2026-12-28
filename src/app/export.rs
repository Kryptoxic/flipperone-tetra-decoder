//! Events in words and as JSON.
//!
//! Both leave out what a message says unless [`Level::Content`] is asked for. That there was a message, from
//! whom and to whom, is activity.

use std::fmt::Write;
use std::time::Duration;

use serde_json::{Value, json};

use crate::decode::call::{Call, EndReason, Protection, Reception};
use crate::decode::session::{Cell, Content, Event, Membership};
use crate::lower_mac::downlink::Identity;
use crate::mac::cmce::Traffic;
use crate::mac::location::{Age, Location};
use crate::mac::sds::{Body, Message, Piece, Status, StatusMeaning};
use crate::mac::text::Text;
use crate::phy::frequency::Link;
use crate::store::log::Level;

/// The cell an event is about. `None` for those that name a carrier only.
#[must_use]
pub const fn cell_of(event: &Event) -> Option<Identity> {
    match event {
        Event::Cell(cell) => Some(cell.identity),
        Event::CarrierFound { cell, .. }
        | Event::Message { cell, .. }
        | Event::Registration { cell, .. } => Some(*cell),
        Event::CallStarted(call)
        | Event::CallChanged(call)
        | Event::Talker { call, .. }
        | Event::CallEnded { call, .. } => Some(call.cell),
        Event::CarrierLost { .. } | Event::Slot { .. } => None,
    }
}

/// What kind of thing was sent.
pub(super) const fn kind(content: &Content) -> &'static str {
    match content {
        Content::Status(_) => "status",
        Content::Data(_) => "data",
        Content::Message(message) => match &message.body {
            Body::Text(_) => "text",
            Body::Part(_) => "part of a message",
            Body::Location(_) => "location",
            Body::EndToEndEncrypted => "encrypted message",
            Body::Raw(_) => "data",
            Body::Empty => "report",
            Body::Malformed => "unreadable message",
        },
    }
}

fn hex(octets: &[u8]) -> String {
    octets.iter().fold(String::new(), |mut text, octet| {
        let _ = write!(text, "{octet:02x}");
        text
    })
}

fn main_hz(cell: &Cell) -> Option<f64> {
    cell.sysinfo?.main_carrier?.frequency_hz(Link::Downlink)
}

fn seconds(time: Duration) -> f64 {
    time.as_millis() as f64 / 1_000.0
}

// JSON.

fn json_cell(cell: &Identity) -> Value {
    json!({ "mcc": cell.mcc, "mnc": cell.mnc, "colour": cell.colour_code })
}

fn json_call(call: &Call) -> Value {
    json!({
        "call": call.id.0,
        "cell": json_cell(&call.cell),
        "id": call.number,
        "group": call.is_group(),
        "to": call.to.map(|to| to.to_string()),
        "from": call.caller.map(|party| party.to_string()),
        "talker": call.talker.map(|party| party.to_string()),
        "traffic": call.traffic.map(traffic),
        "priority": call.priority,
        "protection": match call.protection() {
            Protection::Clear => "clear",
            Protection::Air => "air",
            Protection::EndToEnd => "end-to-end",
            Protection::Both => "both",
            Protection::Unknown => "unknown",
        },
        "hz": call.place.and_then(|place| place.hz).map(f64::round),
        "slots": call.place.map(|place| {
            (1..=4).filter(|&slot| place.has_slot(slot)).collect::<Vec<u8>>()
        }),
        "marker": call.place.and_then(|place| place.marker),
        "received": call.place.map(|place| place.reception == Reception::Within),
        "resumes": call.resumes.map(|before| before.0),
    })
}

fn json_text(text: &Text) -> Value {
    match text {
        Text::Plain(text) => json!({ "text": text }),
        Text::Unknown { coding, octets } => json!({ "coding": coding, "octets": hex(octets) }),
    }
}

fn json_message(message: &Message) -> Value {
    match &message.body {
        Body::Text(text) => json_text(text),
        Body::Part(part) => json!({
            "part": part.number,
            "of": part.total,
            "piece": match &part.piece {
                Piece::Text(text) => json_text(text),
                Piece::Bits(_) => Value::Null,
            },
        }),
        Body::Location(Location::Report(report)) => json!({
            "latitude": report.latitude,
            "longitude": report.longitude,
            "accuracy_m": report.accuracy_m,
            "altitude_m": report.altitude_m,
            "speed_kmh": report.speed_kmh,
            "heading_deg": report.heading_deg,
        }),
        Body::Raw(octets) => json!({ "protocol": message.protocol, "octets": hex(octets) }),
        _ => json!({ "protocol": message.protocol }),
    }
}

/// An event as an object. `None` for the use of timeslots, which changes all the time.
#[must_use]
pub fn record(at: Duration, event: &Event, level: Level) -> Option<Value> {
    let (name, mut object) = match event {
        Event::Slot { .. } => return None,
        Event::Cell(cell) => (
            "cell",
            json!({
                "cell": json_cell(&cell.identity),
                "location_area": cell.sysinfo.map(|sysinfo| sysinfo.location_area),
                "main_hz": main_hz(cell),
                "encryption": cell.encryption.map(|e| e.algorithm.to_string()),
            }),
        ),
        Event::CarrierFound { hz, cell, .. } => (
            "carrier_found",
            json!({ "hz": hz.round(), "cell": json_cell(cell) }),
        ),
        Event::CarrierLost { hz, .. } => ("carrier_lost", json!({ "hz": hz.round() })),
        Event::CallStarted(call) => ("call_started", json_call(call)),
        Event::CallChanged(call) => ("call_changed", json_call(call)),
        Event::Talker { call, .. } => ("talker", json_call(call)),
        Event::CallEnded { call, reason } => {
            let mut object = json_call(call);
            object["reason"] = json!(reason.to_string());
            object["cause"] = match reason {
                EndReason::Released(cause) | EndReason::Disconnected(cause) => json!(cause),
                _ => Value::Null,
            };
            object["certain"] = json!(reason.is_certain());
            object["seconds"] = json!(seconds(at.saturating_sub(call.since)));
            ("call_ended", object)
        }
        Event::Message {
            cell,
            from,
            to,
            content,
        } => {
            let mut object = json!({
                "cell": json_cell(cell),
                "from": from.map(|from| from.to_string()),
                "to": to.map(|to| to.to_string()),
                "kind": kind(content),
            });
            if level >= Level::Content {
                object["content"] = match content {
                    Content::Status(status) => json!({ "status": status.0 }),
                    Content::Data(octets) => json!({ "octets": hex(octets) }),
                    Content::Message(message) => json_message(message),
                };
            }
            ("message", object)
        }
        Event::Registration { cell, radio, what } => {
            let mut object = json!({
                "cell": json_cell(cell),
                "radio": radio.map(|radio| radio.to_string()),
            });
            let groups = match what {
                Membership::Accepted(why, groups) => {
                    object["accepted"] = json!(format!("{why:?}"));
                    groups
                }
                Membership::Rejected(why) => {
                    object["rejected"] = json!(why);
                    &Vec::new()
                }
                Membership::Groups {
                    replaces_all,
                    groups,
                } => {
                    object["replaces_all"] = json!(replaces_all);
                    groups
                }
            };
            let group = |attached: bool| {
                let some = groups.iter().filter(move |g| g.attached == attached);
                some.map(|g| g.group.to_string()).collect::<Vec<_>>()
            };
            object["attached"] = json!(group(true));
            object["detached"] = json!(group(false));
            ("registration", object)
        }
    };
    object["at"] = json!(seconds(at));
    object["event"] = json!(name);
    Some(object)
}

// Words.

const fn traffic(traffic: Traffic) -> &'static str {
    match traffic {
        Traffic::Speech => "speech",
        Traffic::OtherSpeech => "other speech",
        Traffic::Data => "data",
    }
}

fn or_unknown(value: Option<impl ToString>) -> String {
    value.map_or_else(|| "?".to_owned(), |value| value.to_string())
}

/// Where a call is: `390.2125 s3`.
fn place(call: &Call) -> String {
    let Some(place) = call.place else {
        return "   -     - ".to_owned();
    };
    let hz = place
        .hz
        .map_or_else(|| "   ?    ".to_owned(), |hz| format!("{:.4}", hz / 1e6));
    format!("{hz} s{}", place.first_slot())
}

fn who(call: &Call) -> String {
    let to = or_unknown(call.to);
    match call.is_group() {
        Some(true) => format!("group {to}"),
        Some(false) => format!("radio {to}"),
        None => format!("to {to}"),
    }
}

fn status(status: Status) -> String {
    match status.meaning() {
        StatusMeaning::Emergency => "emergency".to_owned(),
        StatusMeaning::Report { outcome, .. } => format!("report: {outcome:?}"),
        StatusMeaning::Agreed | StatusMeaning::Reserved => status.0.to_string(),
    }
}

pub(super) fn words(content: &Content) -> String {
    let text = |text: &Text| match text {
        Text::Plain(text) => format!("{text:?}"),
        Text::Unknown { octets, .. } => hex(octets),
    };
    match content {
        Content::Status(one) => status(*one),
        Content::Data(octets) => hex(octets),
        Content::Message(message) => match &message.body {
            Body::Text(one) => text(one),
            Body::Part(part) => {
                let piece = match &part.piece {
                    Piece::Text(one) => text(one),
                    Piece::Bits(_) => String::new(),
                };
                format!("{}/{} {piece}", part.number, part.total)
            }
            Body::Location(Location::Report(report)) => {
                let mut line = format!("{:.5} {:.5}", report.latitude, report.longitude);
                if let Some(speed) = report.speed_kmh {
                    let _ = write!(line, " {speed:.0} km/h");
                }
                if let Age::At { hour, minute, .. } = report.age {
                    let _ = write!(line, " at {hour:02}:{minute:02} UTC");
                }
                line
            }
            Body::Raw(octets) => hex(octets),
            _ => String::new(),
        },
    }
}

/// An event in one line, without the time it happened. `None` for what is only of interest to a
/// machine.
#[must_use]
pub fn sentence(at: Duration, event: &Event, level: Level) -> Option<String> {
    let line =
        |place: &str, kind: &str, rest: &str| Some(format!("{place:<11}  {kind:<5}  {rest}"));
    let of_call = |kind: &str, call: &Call| {
        let mut rest = format!("{}  from {}", who(call), or_unknown(call.caller));
        let _ = write!(
            rest,
            "  {} {}",
            call.traffic.map_or("traffic", traffic),
            call.protection()
        );
        if let Some(number) = call.number {
            let _ = write!(rest, "  id {number}");
        }
        if call.priority.is_some_and(|priority| priority == 15) {
            rest += "  EMERGENCY";
        }
        match call.place.map(|place| place.reception) {
            Some(Reception::Outside) => rest += "  (outside of what is received)",
            Some(Reception::Unknown) => rest += "  (frequency not known yet)",
            Some(Reception::Within) | None => {}
        }
        if call.resumes.is_some() {
            rest += "  (goes on)";
        }
        line(&place(call), kind, &rest)
    };
    match event {
        Event::Slot { .. } => None,
        // That it is there, its carrier has said.
        Event::Cell(cell) if cell.sysinfo.is_none() => None,
        Event::Cell(cell) => {
            let mut rest = cell.identity.to_string();
            if let Some(sysinfo) = cell.sysinfo {
                let _ = write!(rest, "  LA {}", sysinfo.location_area);
            }
            if let Some(encryption) = cell.encryption {
                let _ = write!(rest, "  uses {}", encryption.algorithm);
            }
            let place = main_hz(cell).map_or_else(String::new, |hz| format!("{:.4}", hz / 1e6));
            line(&place, "CELL", &rest)
        }
        Event::CarrierFound { hz, cell, .. } => {
            line(&format!("{:.4}", hz / 1e6), "FOUND", &cell.to_string())
        }
        Event::CarrierLost { hz, .. } => line(&format!("{:.4}", hz / 1e6), "LOST", ""),
        Event::CallStarted(call) => of_call("CALL", call),
        Event::CallChanged(call) => of_call("MORE", call),
        Event::Talker { call, who: talker } => {
            let rest = match talker {
                Some(talker) => format!("{}  from {talker}", who(call)),
                None => format!("{}  nobody", who(call)),
            };
            line(&place(call), "TALK", &rest)
        }
        Event::CallEnded { call, reason } => {
            let length = at.saturating_sub(call.since).as_secs_f64().round();
            let rest = format!("{}  {length} s  ({reason})", who(call));
            line(&place(call), "END", &rest)
        }
        Event::Message {
            from, to, content, ..
        } => {
            let mut rest = format!(
                "to {}  from {}  {}",
                or_unknown(*to),
                or_unknown(*from),
                kind(content)
            );
            if level >= Level::Content {
                let _ = write!(rest, "  {}", words(content));
            }
            line("", "MSG", rest.trim_end())
        }
        Event::Registration { radio, what, .. } => {
            let (why, groups) = match what {
                Membership::Accepted(why, groups) => (format!("accepted ({why:?})"), groups),
                Membership::Rejected(why) => (format!("rejected ({why})"), &Vec::new()),
                Membership::Groups { groups, .. } => ("changes groups".to_owned(), groups),
            };
            let mut rest = format!("radio {}  {why}", or_unknown(*radio));
            for group in groups {
                let sign = if group.attached { '+' } else { '-' };
                let _ = write!(rest, "  {sign}{}", group.group);
            }
            line("", "RADIO", &rest)
        }
    }
}
