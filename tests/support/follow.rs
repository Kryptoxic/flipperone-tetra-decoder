//! Runs scripts through the decoder without a signal, and writes down what comes out.

use std::time::Duration;

use tetra::decode::call::{Call, Place, Reception};
use tetra::decode::carrier::CarrierDecoder;
use tetra::decode::session::{Content, Event, Input, Membership, Session};
use tetra::mac::sds::{Body, StatusMeaning};
use tetra::mac::text::Text;

use super::air::{burst, time_of};
use super::rng;
use super::tx::script::Script;

/// The time of a slot since the beginning.
pub fn moment(slot: usize) -> Duration {
    // 85/6 ms, clause 7.3.
    Duration::from_micros(slot as u64 * 85_000 / 6)
}

/// Follows `slots` slots of all carriers. `see` gets every event and the slot it came in.
pub fn follow(
    session: &mut Session,
    carriers: &[Script],
    slots: usize,
    see: &mut dyn FnMut(usize, &Event),
) {
    let mut random = rng(7);
    let mut receivers: Vec<_> = carriers
        .iter()
        .map(|script| (script.downlink(slots, &mut random), CarrierDecoder::new()))
        .collect();
    for (key, script) in carriers.iter().enumerate() {
        let input = Input::Carrier {
            carrier: key as u32,
            hz: script.hz as f64,
        };
        let events = session.apply(Duration::ZERO, input);
        assert!(events.is_empty(), "{events:?}");
    }
    for slot in 0..slots {
        for (key, (downlink, decoder)) in receivers.iter_mut().enumerate() {
            if !carriers[key].is_on(slot) {
                continue;
            }
            let burst = burst(downlink.slot(slot), time_of(slot + 1_000));
            let mut blocks = Vec::new();
            decoder.decode(&burst, &mut |heard| blocks.push(heard));
            for heard in blocks {
                let input = Input::Block {
                    carrier: key as u32,
                    identity: decoder.identity().copied(),
                    heard: &heard,
                };
                for event in session.apply(moment(slot), input) {
                    see(slot, &event);
                }
            }
        }
        for event in session.apply(moment(slot), Input::Tick) {
            see(slot, &event);
        }
    }
}

/// All events but the use of slots, one line each.
pub fn protocol(carriers: &[Script], slots: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut session = Session::new();
    follow(&mut session, carriers, slots, &mut |_, event| {
        if !matches!(event, Event::Slot { .. }) {
            lines.push(line(event));
        }
    });
    lines
}

fn place(place: &Place) -> String {
    let hz = place
        .hz
        .map_or("?".to_owned(), |hz| format!("{:.4}", hz / 1e6));
    let marker = place.marker.map_or("-".to_owned(), |m| m.to_string());
    let note = match place.reception {
        Reception::Within => "",
        Reception::Outside => " outside",
        Reception::Unknown => " unknown",
    };
    format!("{hz} s{} m{marker}{note}", place.first_slot())
}

/// Everything about a call in one line.
pub fn call(call: &Call) -> String {
    fn or(value: Option<impl ToString>) -> String {
        value.map_or("?".to_owned(), |value| value.to_string())
    }
    let kind = match call.is_group() {
        Some(true) => "group",
        Some(false) => "radio",
        None => "to",
    };
    let mut line = format!(
        "#{} cc{} id {} {kind} {} from {} talks {} {} at {}",
        call.id.0,
        call.cell.colour_code,
        or(call.number),
        or(call.to),
        or(call.caller),
        or(call.talker),
        call.protection(),
        call.place.as_ref().map_or("nowhere".to_owned(), place),
    );
    if let Some(before) = call.resumes {
        line += &format!(" resumes #{}", before.0);
    }
    line
}

/// An event in one line.
pub fn line(event: &Event) -> String {
    match event {
        Event::Cell(cell) => {
            let area = cell.sysinfo.map(|s| s.location_area);
            let encryption = cell.encryption.map(|e| e.algorithm.to_string());
            format!("cell {} la {area:?} {encryption:?}", cell.identity)
        }
        Event::CarrierFound { hz, cell, .. } => {
            format!("carrier {:.4} cc{}", hz / 1e6, cell.colour_code)
        }
        Event::CarrierLost { hz, .. } => format!("lost {:.4}", hz / 1e6),
        Event::Slot { timeslot, used, .. } => format!("s{timeslot} {used:?}"),
        Event::CallStarted(about) => format!("start {}", call(about)),
        Event::CallChanged(about) => format!("change {}", call(about)),
        Event::Talker { call, who } => match who {
            Some(who) => format!("talk #{} {who}", call.id.0),
            None => format!("pause #{}", call.id.0),
        },
        Event::CallEnded { call, reason } => format!("end #{} {reason}", call.id.0),
        Event::Message {
            from, to, content, ..
        } => {
            let from = from.map_or("?".to_owned(), |from| from.to_string());
            let to = to.map_or("?".to_owned(), |to| to.to_string());
            let content = match content {
                Content::Status(status) => match status.meaning() {
                    StatusMeaning::Agreed => format!("status {}", status.0),
                    other => format!("{other:?}"),
                },
                Content::Data(octets) => format!("data {octets:?}"),
                Content::Message(message) => match &message.body {
                    Body::Text(Text::Plain(text)) => format!("text {text}"),
                    other => format!("{other:?}"),
                },
            };
            format!("message {from} to {to}: {content}")
        }
        Event::Registration { radio, what, .. } => {
            let radio = radio.map_or("?".to_owned(), |radio| radio.to_string());
            let what = match what {
                Membership::Accepted(kind, groups) => {
                    let groups: Vec<_> = groups.iter().map(|g| g.group.to_string()).collect();
                    format!("{kind:?} {}", groups.join(","))
                }
                other => format!("{other:?}"),
            };
            format!("registration {radio}: {what}")
        }
    }
}
