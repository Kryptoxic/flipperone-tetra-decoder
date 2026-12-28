//! What may be heard, case by case, and which call is chosen.

mod support;

use std::time::Duration;

use support::follow::follow;
use support::rng;
use support::tx::messages::{Channel, Resource, To, call, pack, udata};
use support::tx::network::Payload;
use support::tx::random_bits;
use support::tx::script::{Script, at};
use support::tx::stories::{MAIN_HZ, main_carrier, set_up, tell};
use tetra::app::follow::{GroupFilter, Policy};
use tetra::app::policy::{Verdict, verdict};
use tetra::app::select::{Candidate, select};
use tetra::decode::call::{Call, CallId, Place, Protection, Reception};
use tetra::decode::session::Session;
use tetra::lower_mac::downlink::Identity;
use tetra::mac::cmce::{Reach, Traffic};
use tetra::mac::subscriber::Subscriber;

const MAIN: u64 = 3608;

/// The verdict on the only call after so many slots.
fn after(script: &Script, slots: usize) -> Verdict {
    let mut session = Session::new();
    follow(
        &mut session,
        std::slice::from_ref(script),
        slots,
        &mut |_, _| {},
    );
    let calls: Vec<_> = session.calls().collect();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let cell = session.cells().find(|cell| cell.identity == calls[0].cell);
    verdict(calls[0], cell)
}

/// A cell that says that it can encrypt.
fn encrypting() -> Script {
    let mut main = main_carrier();
    main.site.encrypts = true;
    main
}

/// MAC-U-SIGNAL: table 21.80.
fn user_signal() -> Payload {
    let mut bits = pack(&[(3, 2), (0, 1)]);
    bits.extend(random_bits(&mut rng(5), 121));
    Payload::Halves(bits, None)
}

const AIR: Verdict = Verdict::Encrypted(Protection::Air);
const END_TO_END: Verdict = Verdict::Encrypted(Protection::EndToEnd);

#[test]
fn an_encrypted_allocation_means_encrypted_over_the_air() {
    for mut main in [main_carrier(), encrypting()] {
        let hidden = Resource::to(To::SsiMarker(4711, 12))
            .encrypted()
            .sent_to(Channel::slot(3, MAIN));
        main.say(at(1, 2, 1), &[hidden.whole(&[1; 40])]);
        main.marker(at(1, 4, 3), 12);
        // Even if the cell says that it has no encryption: the header is nearer to the call.
        main.say(at(1, 6, 3), &[hidden.whole(&[1; 40])]);
        assert_eq!(after(&main, at(5, 1, 1)), AIR);
    }
}

#[test]
fn an_encrypted_message_in_the_slot_means_encrypted_over_the_air() {
    let mut main = main_carrier();
    main.marker(at(0, 1, 3), 12);
    assert_eq!(
        after(&main, at(5, 1, 1)),
        Verdict::Clear,
        "nothing speaks against it"
    );
    main.say(
        at(4, 5, 3),
        &[Resource::to(To::Ssi(4711)).encrypted().whole(&[1; 40])],
    );
    assert_eq!(after(&main, at(5, 1, 1)), AIR);
}

#[test]
fn an_encrypted_assignment_of_a_clear_call_is_believed() {
    let mut main = main_carrier();
    let here = Channel::slot(3, MAIN);
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), here, 10);
    main.marker(at(1, 4, 3), 10);
    assert_eq!(after(&main, at(3, 1, 1)), Verdict::Clear);
    // Another message that is encrypted does not say anything about the speech: EN 300 392-7
    // clause 6.7.1.3.
    let other = Resource::to(To::Ssi(99)).encrypted();
    main.say(at(2, 5, 3), &[other.whole(&[1; 40])]);
    assert_eq!(after(&main, at(3, 1, 1)), Verdict::Clear);
    // One that goes with its usage marker does.
    let same = Resource::to(To::SsiMarker(4711, 10)).encrypted();
    main.say(at(2, 7, 3), &[same.whole(&[1; 40])]);
    assert_eq!(after(&main, at(3, 1, 1)), AIR);
}

#[test]
fn the_flag_in_the_service_means_encrypted_end_to_end() {
    let mut main = main_carrier();
    let setup = Resource::to(To::SsiMarker(4711, 10)).sent_to(Channel::slot(3, MAIN));
    let setup = setup.whole(&udata(&call::setup(212, 1_234_567, true)));
    main.say(at(1, 2, 1), &[setup]);
    main.marker(at(1, 4, 3), 10);
    assert_eq!(after(&main, at(3, 1, 1)), END_TO_END);
}

#[test]
fn a_user_signal_means_end_to_end_unless_signalling_said_clear() {
    let mut main = main_carrier();
    main.marker(at(0, 1, 3), 12);
    main.put(at(4, 5, 3), user_signal());
    assert_eq!(after(&main, at(5, 1, 1)), END_TO_END);

    let mut main = main_carrier();
    let here = Channel::slot(3, MAIN);
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), here, 10);
    main.marker(at(1, 4, 3), 10);
    main.put(at(2, 5, 3), user_signal());
    assert_eq!(after(&main, at(3, 1, 1)), Verdict::Clear);
}

#[test]
fn clear_signalling_and_a_known_service_mean_clear() {
    // Even in a cell that can encrypt.
    let mut main = encrypting();
    let here = Channel::slot(3, MAIN);
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), here, 10);
    main.marker(at(1, 4, 3), 10);
    assert_eq!(after(&main, at(5, 1, 1)), Verdict::Clear);
}

#[test]
fn a_cell_without_encryption_has_clear_calls() {
    let mut main = main_carrier();
    main.marker(at(0, 1, 3), 12);
    assert_eq!(after(&main, at(5, 1, 1)), Verdict::Clear);
}

#[test]
fn without_evidence_it_is_unknown() {
    let mut main = encrypting();
    main.marker(at(0, 1, 3), 12);
    assert_eq!(after(&main, at(5, 1, 1)), Verdict::Unknown);
    // Clear signalling that does not name the service leaves encryption between radios open.
    tell(&mut main, at(4, 5, 3), 4711, &call::ceased(212));
    assert_eq!(after(&main, at(5, 1, 1)), Verdict::Unknown);
}

fn one(id: u64, group: u32) -> Call {
    Call {
        id: CallId(id),
        cell: Identity {
            mcc: 901,
            mnc: 9999,
            colour_code: 1,
        },
        number: Some(id as u16),
        reach: Some(Reach::Group),
        to: Some(Subscriber::Clear(group)),
        caller: None,
        talker: None,
        traffic: Some(Traffic::Speech),
        priority: None,
        air_encrypted: Some(false),
        end_to_end_encrypted: Some(false),
        place: Some(Place {
            hz: Some(MAIN_HZ as f64),
            slots: 4,
            marker: Some(10),
            reception: Reception::Within,
        }),
        since: Duration::from_secs(id),
        resumes: None,
    }
}

#[test]
fn noise_is_heard_on_request_only_and_after_words() {
    let encrypted = [
        Verdict::Encrypted(Protection::Air),
        Verdict::Encrypted(Protection::EndToEnd),
        Verdict::Encrypted(Protection::Both),
        Verdict::Unknown,
    ];
    for verdict in encrypted {
        assert!(!verdict.may_be_heard(true) && verdict.may_be_heard(false));
        assert!(!verdict.is_clear(), "it would be recorded");
    }
    for other in [Verdict::Data, Verdict::OtherCodec] {
        assert!(!other.may_be_heard(true) && !other.may_be_heard(false));
    }
    assert!(Verdict::Clear.may_be_heard(true) && Verdict::Clear.may_be_heard(false));

    let (words, noise) = (one(1, 4711), one(2, 4712));
    let now = Duration::from_secs(3);
    let candidate = |call, verdict| Candidate {
        call,
        verdict,
        last_speech: now,
    };
    let both = [candidate(&words, Verdict::Clear), candidate(&noise, AIR)];
    let policy = |clear_only| Policy {
        clear_only,
        ..Policy::default()
    };
    // The noise is newer, and was heard before.
    let current = Some(CallId(2));
    assert_eq!(select(now, &both, current, &policy(false)), Some(CallId(1)));
    let alone = &both[1..];
    assert_eq!(select(now, alone, current, &policy(false)), current);
    assert_eq!(select(now, alone, current, &policy(true)), None);
}

#[test]
fn every_protection_and_kind_of_traffic_has_its_verdict() {
    let with = |air, end_to_end, traffic| {
        let call = Call {
            air_encrypted: air,
            end_to_end_encrypted: end_to_end,
            traffic,
            ..one(1, 4711)
        };
        verdict(&call, None)
    };
    let (yes, no, speech) = (Some(true), Some(false), Some(Traffic::Speech));
    for (air, end_to_end, traffic, expected) in [
        (no, no, speech, Verdict::Clear),
        (yes, no, speech, AIR),
        (yes, None, speech, AIR),
        (no, yes, speech, END_TO_END),
        (None, yes, None, END_TO_END),
        (yes, yes, speech, Verdict::Encrypted(Protection::Both)),
        (None, no, speech, Verdict::Unknown),
        (no, None, speech, Verdict::Unknown),
        (None, None, None, Verdict::Unknown),
        // Table 14.79: other speech services are for codecs of their own.
        (no, no, Some(Traffic::OtherSpeech), Verdict::OtherCodec),
        (no, no, Some(Traffic::Data), Verdict::Data),
        (yes, no, Some(Traffic::Data), AIR),
    ] {
        assert_eq!(
            with(air, end_to_end, traffic),
            expected,
            "{air:?} {end_to_end:?} {traffic:?}"
        );
        assert_eq!(expected.is_clear(), expected == Verdict::Clear);
    }
}

/// Calls 1 to 4 for the groups 11 to 14, in the order they began. Each row says what is known at second
/// 20: when each last had speech, which one is heard, the rules, and what follows.
#[test]
fn the_rules_for_choosing() {
    struct Row {
        about: &'static str,
        /// Second of the last speech of the calls 1, 2, ...
        speech: &'static [u64],
        current: Option<u64>,
        hold: Option<u32>,
        skip: &'static [u32],
        encrypted: &'static [u64],
        outside: &'static [u64],
        chosen: Option<u64>,
    }
    const PLAIN: Row = Row {
        about: "",
        speech: &[20, 20, 20],
        current: None,
        hold: None,
        skip: &[],
        encrypted: &[],
        outside: &[],
        chosen: Some(3),
    };
    let rows = [
        Row {
            about: "nothing to choose from",
            speech: &[],
            chosen: None,
            ..PLAIN
        },
        Row {
            about: "the newest",
            ..PLAIN
        },
        Row {
            about: "the one that is heard stays",
            current: Some(1),
            chosen: Some(1),
            ..PLAIN
        },
        Row {
            about: "for less than three silent seconds",
            speech: &[18, 20],
            current: Some(1),
            chosen: Some(1),
            ..PLAIN
        },
        Row {
            about: "but not longer",
            speech: &[17, 20],
            current: Some(1),
            chosen: Some(2),
            ..PLAIN
        },
        Row {
            about: "unless nobody talks anywhere",
            speech: &[12, 11, 10],
            current: Some(1),
            chosen: Some(1),
            ..PLAIN
        },
        Row {
            about: "and then one that talks, not a newer silent one",
            speech: &[12, 20, 10],
            current: Some(1),
            chosen: Some(2),
            ..PLAIN
        },
        Row {
            about: "the held group comes first",
            hold: Some(11),
            current: Some(3),
            chosen: Some(1),
            ..PLAIN
        },
        Row {
            about: "even if it is silent",
            speech: &[10, 20],
            hold: Some(11),
            current: Some(1),
            chosen: Some(1),
            ..PLAIN
        },
        Row {
            about: "a held group that has no call",
            hold: Some(99),
            current: Some(2),
            chosen: Some(2),
            ..PLAIN
        },
        Row {
            about: "skipped groups are left out",
            skip: &[13],
            chosen: Some(2),
            ..PLAIN
        },
        Row {
            about: "also when heard before",
            skip: &[13],
            current: Some(3),
            chosen: Some(2),
            ..PLAIN
        },
        Row {
            about: "encrypted ones are left out",
            encrypted: &[3, 2],
            chosen: Some(1),
            ..PLAIN
        },
        Row {
            about: "even if held",
            encrypted: &[3],
            hold: Some(13),
            chosen: Some(2),
            ..PLAIN
        },
        Row {
            about: "or heard before",
            encrypted: &[1],
            current: Some(1),
            chosen: Some(3),
            ..PLAIN
        },
        Row {
            about: "what is not received is left out",
            outside: &[3],
            chosen: Some(2),
            ..PLAIN
        },
        Row {
            about: "all encrypted",
            encrypted: &[1, 2, 3],
            chosen: None,
            ..PLAIN
        },
    ];
    for row in rows {
        let calls: Vec<Call> = (1..=row.speech.len() as u64)
            .map(|id| {
                let mut call = one(id, 10 + id as u32);
                if row.outside.contains(&id) {
                    call.place.as_mut().unwrap().reception = Reception::Outside;
                }
                call
            })
            .collect();
        let mut candidates: Vec<_> = calls
            .iter()
            .zip(row.speech)
            .map(|(call, speech)| Candidate {
                call,
                verdict: if row.encrypted.contains(&call.id.0) {
                    AIR
                } else {
                    Verdict::Clear
                },
                last_speech: Duration::from_secs(*speech),
            })
            .collect();
        let policy = Policy {
            hold: row.hold,
            groups: GroupFilter::Block(row.skip.to_vec()),
            ..Policy::default()
        };
        let current = row.current.map(CallId);
        for _ in 0..2 {
            let chosen = select(Duration::from_secs(20), &candidates, current, &policy);
            assert_eq!(chosen, row.chosen.map(CallId), "{}", row.about);
            candidates.reverse();
        }
    }
    let calls = [one(1, 11)];
    for verdict in [Verdict::Unknown, Verdict::OtherCodec, Verdict::Data] {
        let candidate = Candidate {
            call: &calls[0],
            verdict,
            last_speech: Duration::ZERO,
        };
        let policy = Policy {
            hold: Some(11),
            ..Policy::default()
        };
        assert_eq!(
            select(Duration::ZERO, &[candidate], Some(CallId(1)), &policy),
            None
        );
    }
}
