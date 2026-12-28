//! Networks where something happens, and exactly what is made of it.
//!
//! The network is a script. It is coded into bursts, and everything from there on is the program.

mod support;

use std::time::Duration;

use support::follow::{follow, line, protocol};
use support::tx::messages::{Channel, Resource, To, call, mobility, short, udata};
use support::tx::script::{Script, at};
use support::tx::stories::{self, Story, main_carrier, second_carrier, set_up, tell};
use tetra::decode::call::{EndReason, Protection, Reception};
use tetra::decode::session::{Event, Input, Session, SlotUse};
use tetra::mac::security::Algorithm;

/// The channel of timeslot 3 of the main carrier.
fn here() -> Channel {
    Channel::slot(3, 3608)
}

/// What is said about the calls and messages of a story, without what is said about the cells.
fn told(carriers: &[Script], slots: usize) -> Vec<String> {
    let mut lines = protocol(carriers, slots);
    lines.retain(|line| !line.starts_with("cell") && !line.starts_with("carrier"));
    lines
}

fn check(story: &Story, expected: &[&str]) {
    assert_eq!(
        told(&story.carriers, story.slots),
        expected,
        "{}",
        story.name
    );
}

#[test]
fn a_cell_introduces_itself() {
    let lines = protocol(&[main_carrier()], at(2, 1, 1));
    let expected = [
        "carrier 390.2125 cc1",
        "cell MCC 901 MNC 9999 CC 1 la None None",
        "cell MCC 901 MNC 9999 CC 1 la Some(100) None",
    ];
    assert_eq!(lines, expected);
}

#[test]
fn a_group_call_with_three_talkers() {
    check(
        &stories::talkers(),
        &[
            "start #1 cc1 id 212 group 4711 from 1234567 talks 1234567 clear at 390.2125 s3 m10",
            "pause #1",
            "talk #1 1234570",
            "pause #1",
            "talk #1 1234571",
            "end #1 released",
        ],
    );
}

#[test]
fn a_call_that_moves_to_another_carrier() {
    // Its traffic is heard on the old channel for two frames more, and that is no new call.
    check(
        &stories::moved(),
        &[
            "start #1 cc1 id 212 group 4711 from 1234567 talks 1234567 clear at 390.2125 s3 m10",
            "change #1 cc1 id 212 group 4711 from 1234567 talks 1234570 clear at 390.5125 s2 m20",
            "talk #1 1234570",
            "end #1 released",
        ],
    );
}

#[test]
fn a_call_that_was_already_going_on_gains_its_group_later() {
    check(
        &stories::late(),
        &[
            "start #1 cc1 id ? to ? from ? talks ? protection unknown at 390.2125 s3 m15",
            // D-TX GRANTED does not say whether it speaks to a group.
            "change #1 cc1 id 212 to 4711 from ? talks 1234570 clear at 390.2125 s3 m15",
            "talk #1 1234570",
            "change #1 cc1 id 212 group 4711 from 1234567 talks 1234570 clear at 390.2125 s3 m15",
            "end #1 released",
        ],
    );
}

#[test]
fn messages_in_pieces_come_once() {
    let text = format!("message 1234570 to 4711: text {}", stories::TEXT);
    let lines = told(&stories::messages().carriers, stories::messages().slots);
    assert_eq!(lines[0], "registration 1234567: SwitchedOn 4711");
    assert_eq!(lines[1], text);
    assert_eq!(lines[2], "message 1234567 to 4711: status 32770");
    assert!(
        lines[3].starts_with("message 1234567 to 1234570: Location(Report(Report { latitude: 52.5")
    );
    assert_eq!(lines.len(), 4);
}

#[test]
fn the_same_number_in_two_cells_is_two_calls() {
    check(
        &stories::twins(),
        &[
            "start #1 cc1 id 212 group 4711 from 1234567 talks 1234567 clear at 390.2125 s3 m10",
            "start #2 cc2 id 212 group 4712 from 1234580 talks 1234580 clear at 390.7625 s3 m10",
            "end #1 released",
            "end #2 released",
        ],
    );
}

#[test]
fn an_encrypted_call_shows_a_label_and_no_number() {
    check(
        &stories::encrypted(),
        &[
            "start #1 cc1 id ? to ? from ? talks ? protection unknown at 390.2125 s3 m12",
            "change #1 cc1 id ? to hidden:123456 from ? talks ? encrypted at 390.2125 s3 m12",
            "end #1 slot freed",
        ],
    );
}

const FIRST: &str =
    "start #1 cc1 id 212 group 4711 from 1234567 talks 1234567 clear at 390.2125 s3 m10";

#[test]
fn a_lost_release_ends_when_the_slot_is_free() {
    check(&stories::unreleased(), &[FIRST, "end #1 slot freed"]);
}

#[test]
fn rule_7_a_channel_given_to_another_call_ends_the_old_one() {
    check(
        &stories::reused(),
        &[
            FIRST,
            "end #1 channel given to another call",
            "start #2 cc1 id 213 group 4712 from 1234580 talks 1234580 clear at 390.2125 s3 m11",
            "end #2 released",
        ],
    );
}

/// The first call of most stories, on the air from the fourth frame.
fn with_a_call() -> Script {
    let mut main = main_carrier();
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), here(), 10);
    main.marker(at(1, 4, 3), 10);
    main
}

#[test]
fn rule_6_speech_belongs_to_a_call_by_its_marker() {
    // Neither the release nor the next allocation arrives. Only the marker changes.
    let mut main = with_a_call();
    main.marker(at(3, 3, 3), 11).marker(at(5, 3, 3), 0);
    let expected = [
        FIRST,
        "end #1 other traffic in its slot",
        "start #2 cc1 id ? to ? from ? talks ? protection unknown at 390.2125 s3 m11",
        "end #2 slot freed",
    ];
    assert_eq!(told(&[main], at(7, 1, 1)), expected);
}

#[test]
fn a_lost_release_ends_when_the_carrier_is_lost() {
    let mut main = with_a_call();
    main.switch_off(at(3, 1, 1));
    let expected = [FIRST, "end #1 carrier lost", "lost 390.2125"];
    assert_eq!(told(&[main], at(9, 1, 1)), expected);
}

#[test]
fn a_call_that_is_disconnected() {
    let mut main = with_a_call();
    tell(&mut main, at(3, 1, 3), 4711, &call::disconnect(212, 1));
    main.marker(at(3, 3, 3), 0);
    assert_eq!(told(&[main], at(5, 1, 1)), [FIRST, "end #1 disconnected"]);
}

#[test]
fn a_call_outside_the_window_is_reported_and_forgotten_after_a_minute() {
    let mut main = main_carrier();
    let there = Channel::slot(2, 3620);
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), there, 20);
    let mut session = Session::new();
    let window = Input::Window {
        low_hz: 390.0e6,
        high_hz: 390.4e6,
    };
    assert!(session.apply(Duration::ZERO, window).is_empty());
    let mut lines = Vec::new();
    follow(&mut session, &[main], at(62, 1, 1), &mut |slot, event| {
        if let Event::CallStarted(call) = event {
            let place = call.place.expect("allocated");
            assert_eq!(place.reception, Reception::Outside);
        }
        if let Event::CallEnded { call, reason } = event {
            assert_eq!(*reason, EndReason::NoNews);
            assert_eq!((slot - at(1, 3, 1)) / 72, 58, "a minute later");
            assert_eq!(call.number, Some(212));
        }
        if !matches!(
            event,
            Event::Cell(_) | Event::CarrierFound { .. } | Event::Slot { .. }
        ) {
            lines.push(line(event));
        }
    });
    assert_eq!(lines.len(), 2, "{lines:?}");
}

#[test]
fn a_call_without_a_known_band_has_no_frequency() {
    // The allocation comes before the first SYSINFO, and nothing is guessed.
    let mut main = main_carrier();
    let pdu = Resource::to(To::SsiMarker(1_234_567, 10))
        .sent_to(here())
        .whole(&udata(&call::connect(212)));
    // The one slot between the first BSCH and the first BNCH. It holds 124 bits.
    main.say(at(0, 18, 3), &[pdu]);
    let expected = [
        "start #1 cc1 id 212 to ? from 1234567 talks 1234567 protection unknown at ? s3 m10 unknown",
    ];
    assert_eq!(told(&[main], at(1, 5, 1)), expected);
}

#[test]
fn a_concluded_end_can_be_wrong() {
    // The slot is quiet for more than a second, and then the same marker is back.
    let mut main = with_a_call();
    main.marker(at(2, 1, 3), 0).marker(at(4, 1, 3), 10);
    let expected = [
        FIRST,
        "end #1 slot freed",
        "start #2 cc1 id 212 group 4711 from 1234567 talks ? clear at 390.2125 s3 m10 resumes #1",
    ];
    assert_eq!(told(&[main], at(5, 1, 1)), expected);

    // But a call that was released does not come back.
    let mut main = with_a_call();
    tell(&mut main, at(2, 1, 3), 4711, &call::release(212, 13));
    main.marker(at(2, 2, 3), 0).marker(at(4, 1, 3), 10);
    let expected = [
        FIRST,
        "end #1 released",
        "start #2 cc1 id ? to ? from ? talks ? protection unknown at 390.2125 s3 m10",
    ];
    assert_eq!(told(&[main], at(5, 1, 1)), expected);
}

#[test]
fn rule_1_a_release_and_a_new_call_in_one_block() {
    let mut main = with_a_call();
    let release = Resource::to(To::Ssi(4711)).whole(&udata(&call::release(212, 13)));
    let setup = Resource::to(To::SsiMarker(4712, 11))
        .sent_to(here())
        .whole(&udata(&call::setup(212, 1_234_580, true)));
    main.say(at(3, 1, 1), &[release, setup]);
    main.marker(at(3, 2, 3), 11);
    let expected = [
        FIRST,
        "end #1 released",
        // The number is used again at once. This one the radios encrypt.
        "start #2 cc1 id 212 group 4712 from 1234580 talks 1234580 end-to-end encrypted \
         at 390.2125 s3 m11",
    ];
    assert_eq!(told(&[main], at(4, 1, 1)), expected);
}

#[test]
fn rule_3_only_call_control_and_traffic_make_calls() {
    let mut main = main_carrier();
    // Addresses, allocations, messages, and call control that does not begin a call.
    let bare = Resource::to(To::SsiMarker(4711, 10)).sent_to(here());
    main.say(at(1, 2, 1), &[bare.whole(&[])]);
    tell(&mut main, at(1, 3, 1), 4711, &call::ceased(212));
    tell(&mut main, at(1, 4, 1), 4711, &call::release(212, 13));
    tell(&mut main, at(1, 5, 1), 4711, &call::renumber(212, 213));
    assert!(told(std::slice::from_ref(&main), at(3, 1, 1)).is_empty());
    // Traffic with the marker that was given away then tells whose it is.
    main.marker(at(1, 8, 3), 10);
    let expected =
        ["start #1 cc1 id ? to 4711 from ? talks ? protection unknown at 390.2125 s3 m10"];
    assert_eq!(told(&[main], at(3, 1, 1)), expected);
}

#[test]
fn rule_8_the_algorithm_is_named_by_a_clear_registration_only() {
    let mut main = stories::encrypted().carriers.remove(0);
    let algorithm = |main: &Script| {
        let mut session = Session::new();
        follow(
            &mut session,
            std::slice::from_ref(main),
            at(5, 1, 1),
            &mut |_, _| {},
        );
        let cell = session.cells().next().expect("a cell");
        cell.encryption.map(|encryption| encryption.algorithm)
    };
    assert_eq!(algorithm(&main), None, "encrypted traffic does not name it");
    tell(&mut main, at(2, 2, 1), 1_234_567, &mobility::command(1));
    assert_eq!(algorithm(&main), Some(Algorithm::Tea(2)));
}

#[test]
fn a_call_between_two_radios() {
    let mut main = main_carrier();
    // The one that is called, and the one that calls. Each has a number of its own.
    let called = Resource::to(To::SsiMarker(1_234_570, 10))
        .sent_to(here())
        .whole(&udata(&call::setup_for(300, 1_234_567, false, false)));
    let calls = Resource::to(To::SsiMarker(1_234_567, 10))
        .sent_to(here())
        .whole(&udata(&call::connect(301)));
    main.say(at(1, 2, 1), &[called]);
    main.say(at(1, 3, 1), &[calls]);
    main.marker(at(1, 4, 3), 10);
    tell(&mut main, at(3, 1, 3), 1_234_567, &call::release(301, 1));
    tell(&mut main, at(3, 2, 3), 1_234_570, &call::release(300, 1));
    main.marker(at(3, 3, 3), 0);
    let expected = [
        "start #1 cc1 id 300 radio 1234570 from 1234567 talks 1234567 clear at 390.2125 s3 m10",
        "end #1 released",
    ];
    assert_eq!(told(&[main], at(5, 1, 1)), expected);
}

#[test]
fn a_call_can_get_another_number() {
    let mut main = with_a_call();
    tell(&mut main, at(2, 1, 3), 4711, &call::renumber(212, 400));
    tell(&mut main, at(2, 2, 3), 4711, &call::ceased(400));
    tell(&mut main, at(3, 1, 3), 4711, &call::release(400, 13));
    main.marker(at(3, 2, 3), 0);
    let expected = [
        FIRST,
        "change #1 cc1 id 400 group 4711 from 1234567 talks 1234567 clear at 390.2125 s3 m10",
        "pause #1",
        "end #1 released",
    ];
    assert_eq!(told(&[main], at(4, 1, 1)), expected);
}

#[test]
fn a_radio_that_leaves_does_not_end_the_call_of_its_group() {
    let mut main = with_a_call();
    tell(&mut main, at(2, 1, 1), 1_234_599, &call::release(212, 13));
    // And the one that talks is addressed by its own number.
    tell(&mut main, at(2, 3, 3), 1_234_567, &call::ceased(212));
    assert_eq!(told(&[main], at(3, 1, 1)), [FIRST, "pause #1"]);
}

#[test]
fn slots_show_what_they_are_used_for() {
    let mut session = Session::new();
    let mut uses = Vec::new();
    follow(
        &mut session,
        &[with_a_call()],
        at(2, 1, 1),
        &mut |_, event| {
            if let Event::Slot { timeslot, used, .. } = event {
                uses.push((*timeslot, *used));
            }
        },
    );
    let id = session.calls().next().expect("a call").id;
    let traffic = SlotUse::Traffic {
        marker: 10,
        call: Some(id),
    };
    let expected = [
        (1, SlotUse::Control),
        (2, SlotUse::Idle),
        (3, SlotUse::Idle),
        (4, SlotUse::Idle),
        (3, traffic),
    ];
    uses.sort_by_key(|(_, used)| *used == traffic);
    assert_eq!(uses, expected);
    assert_eq!(session.slot(0, 3), traffic);
    assert_eq!(session.slot(0, 5), SlotUse::Unknown);
    assert_eq!(
        session.calls().next().map(|c| c.protection()),
        Some(Protection::Clear)
    );
}

#[test]
fn a_label_stands_for_the_address_it_was_given_with() {
    let mut main = main_carrier();
    let status = |value| udata(&call::status(1_234_567, value));
    main.say(
        at(1, 2, 1),
        &[
            Resource::to(To::Label(77)).whole(&status(40_000)),
            Resource::to(To::SsiLabel(4711, 77)).whole(&status(40_001)),
        ],
    );
    main.say(
        at(1, 3, 1),
        &[Resource::to(To::Label(77)).whole(&status(40_002))],
    );
    let expected = [
        "message 1234567 to ?: status 40000",
        "message 1234567 to 4711: status 40001",
        "message 1234567 to 4711: status 40002",
    ];
    assert_eq!(told(&[main], at(2, 1, 1)), expected);
}

#[test]
fn a_repeated_message_is_the_same_only_for_a_multiframe() {
    let mut main = main_carrier();
    let text = call::short_data(1_234_567, &short::text(5, "Hello"));
    for slot in [at(1, 2, 1), at(1, 6, 1), at(1, 10, 1), at(3, 2, 1)] {
        tell(&mut main, slot, 4711, &text);
    }
    tell(&mut main, at(1, 14, 1), 4712, &text);
    let expected = [
        "message 1234567 to 4711: text Hello",
        "message 1234567 to 4712: text Hello",
        "message 1234567 to 4711: text Hello",
    ];
    assert_eq!(told(&[main], at(4, 1, 1)), expected);
}

#[test]
fn a_carrier_outside_the_window_is_forgotten() {
    let mut session = Session::new();
    let carriers = [main_carrier(), second_carrier()];
    follow(&mut session, &carriers, at(1, 5, 1), &mut |_, _| {});
    assert_ne!(session.slot(1, 1), SlotUse::Unknown);
    let window = Input::Window {
        low_hz: 390.0e6,
        high_hz: 390.4e6,
    };
    assert!(session.apply(Duration::from_secs(2), window).is_empty());
    assert_eq!(session.slot(1, 1), SlotUse::Unknown);
    assert_ne!(session.slot(0, 1), SlotUse::Unknown);
}
