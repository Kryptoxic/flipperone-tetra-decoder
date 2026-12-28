//! Mobility, call control and short data, from vectors put together by hand from the tables of
//! EN 300 392-2.

mod support;

use support::tx::messages::{call, mobility, options, pack, short};
use tetra::mac::cmce::{CallKind, CallMessage, Cmce, Grant, Reach, Service, Traffic};
use tetra::mac::mm::{Accepted, GroupEntry, Mm, Registration};
use tetra::mac::sds::{
    Body, Joiner, Message, Part, Piece, ReportOutcome, ShortData, Status, StatusMeaning, Transport,
};
use tetra::mac::security::{Algorithm, EncryptionInfo, SecurityClass, SecurityInformation};
use tetra::mac::subscriber::Party;
use tetra::mac::text::{self, Text};

fn party(ssi: u32) -> Party {
    Party { ssi, network: None }
}

fn call_of(bits: &[u8]) -> CallMessage {
    match Cmce::parse(bits) {
        Ok(Cmce::Call(message)) => message,
        other => panic!("{other:?}"),
    }
}

/// Everything `None`, to be filled in.
fn plain(kind: CallKind, id: u16) -> CallMessage {
    CallMessage {
        kind,
        call: id,
        grant: None,
        service: None,
        priority: None,
        party: None,
        end_to_end_encrypted: None,
        cause: None,
        new_call: None,
        truncated: false,
    }
}

const SPEECH: (u64, usize) = (0, 3);

#[test]
fn table_14_4_d_alert() {
    let mut bits = pack(&[(0, 5), (300, 14), (2, 3), (0, 1), (0, 1), (1, 1)]);
    // Basic service: 4,8 kbit/s, not encrypted, individual, two slots.
    let service = pack(&[(2, 3), (0, 1), (0, 2), (1, 2)]);
    bits.extend(options(&[Some(service), None], &[]));
    assert_eq!(
        call_of(&bits),
        CallMessage {
            service: Some(Service {
                traffic: Traffic::Data,
                end_to_end_encrypted: false,
                reach: Reach::Individual
            }),
            ..plain(CallKind::Alert, 300)
        }
    );
}

/// Tables 14.5 and 14.20: only the number of the call is read.
#[test]
fn table_14_5_d_call_proceeding_and_14_20_d_tx_wait() {
    let bits = pack(&[(1, 5), (301, 14), (2, 3), (0, 1), (0, 1), (0, 1)]);
    assert_eq!(call_of(&bits), plain(CallKind::Proceeding, 301));
    let bits = pack(&[(12, 5), (302, 14), (0, 1), (0, 1)]);
    assert_eq!(call_of(&bits), plain(CallKind::TxWait, 302));
}

#[test]
fn table_14_6_d_call_restore() {
    let mut bits = pack(&[(14, 5), (303, 14), (3, 2), (0, 1), (1, 1)]);
    let new = pack(&[(44, 14)]);
    bits.extend(options(&[Some(new), None, None, None, None], &[]));
    assert_eq!(
        call_of(&bits),
        CallMessage {
            grant: Some(Grant::ToAnother),
            new_call: Some(44),
            ..plain(CallKind::Restore, 303)
        }
    );
}

#[test]
fn table_14_7_d_connect() {
    let mut bits = pack(&[(2, 5), (304, 14), (4, 4), (0, 1), (0, 1)]);
    bits.extend(pack(&[(0, 2), (0, 1), (1, 1)]));
    let service = pack(&[SPEECH, (1, 1), (1, 2), (0, 2)]);
    let fields = [Some(pack(&[(15, 4)])), Some(service), None, None];
    bits.extend(options(&fields, &[]));
    assert_eq!(
        call_of(&bits),
        CallMessage {
            grant: Some(Grant::Granted),
            priority: Some(15),
            service: Some(Service {
                traffic: Traffic::Speech,
                end_to_end_encrypted: true,
                reach: Reach::Group
            }),
            ..plain(CallKind::Connect, 304)
        }
    );
}

#[test]
fn table_14_8_d_connect_acknowledge() {
    let bits = pack(&[(3, 5), (305, 14), (4, 4), (2, 2), (0, 1), (0, 1)]);
    assert_eq!(
        call_of(&bits),
        CallMessage {
            grant: Some(Grant::Queued),
            ..plain(CallKind::ConnectAck, 305)
        }
    );
}

#[test]
fn tables_14_9_and_14_12_d_disconnect_and_d_release() {
    for (id, kind) in [(4, CallKind::Disconnect), (6, CallKind::Release)] {
        let mut bits = pack(&[(id, 5), (306, 14), (13, 5)]);
        // A notification of 6 bits, then a facility.
        bits.extend(options(&[Some(vec![1; 6])], &[(3, vec![0; 9])]));
        assert_eq!(
            call_of(&bits),
            CallMessage {
                cause: Some(13),
                ..plain(kind, 306)
            }
        );
    }
}

#[test]
fn table_14_11_d_info() {
    let mut bits = pack(&[(5, 5), (307, 14), (0, 1), (0, 1)]);
    let widths = [14, 4, 3, 1, 9, 3, 24, 6, 6, 6];
    let fields: Vec<_> = widths.map(|len| Some(pack(&[(1, len)]))).into();
    bits.extend(options(&fields, &[(15, vec![1; 20])]));
    assert_eq!(
        call_of(&bits),
        CallMessage {
            new_call: Some(1),
            ..plain(CallKind::Info, 307)
        }
    );
}

#[test]
fn table_14_15_d_setup() {
    let mut bits = pack(&[
        (7, 5),
        (308, 14),
        (4, 4), // time limit
        (0, 1), // hook
        (0, 1), // simplex
        SPEECH,
        (0, 1), // the users do not encrypt
        (1, 2), // group
        (0, 2), // TETRA speech
        (3, 2), // granted to another
        (1, 1),
        (12, 4), // priority
    ]);
    let caller = pack(&[(2, 2), (1_234_567, 24), (901, 10), (9999, 14)]);
    bits.extend(options(&[None, None, Some(caller)], &[(2, vec![1; 8])]));
    assert_eq!(
        call_of(&bits),
        CallMessage {
            service: Some(Service {
                traffic: Traffic::Speech,
                end_to_end_encrypted: false,
                reach: Reach::Group
            }),
            grant: Some(Grant::ToAnother),
            priority: Some(12),
            party: Some(Party {
                ssi: 1_234_567,
                network: Some((901, 9999))
            }),
            ..plain(CallKind::Setup, 308)
        }
    );
}

#[test]
fn rule_4_messages_without_options_are_not_too_short() {
    let ceased = &call::ceased(309)[3..];
    assert_eq!(ceased.len(), 21);
    assert_eq!(call_of(ceased), plain(CallKind::TxCeased, 309));
    let release = &call::release(310, 1)[3..];
    assert_eq!(release.len(), 25);
    assert_eq!(
        call_of(release),
        CallMessage {
            cause: Some(1),
            ..plain(CallKind::Release, 310)
        }
    );
}

#[test]
fn tables_14_16_and_14_17_d_tx_ceased_and_d_tx_continue() {
    let mut bits = pack(&[(9, 5), (311, 14), (1, 1)]);
    bits.extend(options(&[Some(vec![0; 6])], &[]));
    assert_eq!(call_of(&bits), plain(CallKind::TxCeased, 311));
    let bits = pack(&[(10, 5), (312, 14), (1, 1), (0, 1), (0, 1)]);
    assert_eq!(call_of(&bits), plain(CallKind::TxContinue, 312));
}

#[test]
fn tables_14_18_and_14_19_d_tx_granted_and_d_tx_interrupt() {
    for (id, kind) in [(11, CallKind::TxGranted), (13, CallKind::TxInterrupt)] {
        let mut bits = pack(&[(id, 5), (313, 14), (3, 2), (0, 1), (1, 1), (0, 1)]);
        let talker = pack(&[(1, 2), (777, 24)]);
        bits.extend(options(&[None, Some(talker)], &[]));
        assert_eq!(
            call_of(&bits),
            CallMessage {
                grant: Some(Grant::ToAnother),
                end_to_end_encrypted: Some(true),
                party: Some(party(777)),
                ..plain(kind, 313)
            }
        );
    }
}

#[test]
fn a_message_that_is_cut_off_keeps_what_was_understood() {
    let bits = call::setup(5, 777, false);
    let cut = call_of(&bits[3..bits.len() - 8]);
    assert!(cut.truncated && cut.party.is_none());
    assert_eq!((cut.call, cut.kind), (5, CallKind::Setup));
    assert!(Cmce::parse(&bits[3..16]).is_err());
}

#[test]
fn other_types_are_named() {
    assert_eq!(Cmce::parse(&pack(&[(16, 5), (0, 9)])), Ok(Cmce::Other(16)));
    assert_eq!(Cmce::parse(&pack(&[(31, 5)])), Ok(Cmce::Other(31)));
}

/// Tables 14.14 and 14.72.
#[test]
fn table_14_14_d_status() {
    let bits = pack(&[(8, 5), (1, 2), (55, 24), (32_770, 16), (0, 1)]);
    assert_eq!(
        Cmce::parse(&bits),
        Ok(Cmce::Status {
            from: Some(party(55)),
            status: Status(32_770)
        })
    );
    assert_eq!(Status(0).meaning(), StatusMeaning::Emergency);
    assert_eq!(Status(1).meaning(), StatusMeaning::Reserved);
    assert_eq!(Status(31_743).meaning(), StatusMeaning::Reserved);
    assert_eq!(Status(32_768).meaning(), StatusMeaning::Agreed);
    // Table 29.13: six bits that say so, the outcome, the reference.
    let report = pack(&[(0b01_1111, 6), (3, 2), (200, 8)]);
    let value = report.iter().fold(0, |v, &bit| v << 1 | u16::from(bit));
    assert_eq!(
        Status(value).meaning(),
        StatusMeaning::Report {
            outcome: ReportOutcome::Consumed,
            reference: 200
        }
    );
}

/// Tables 14.13 and 14.76.
#[test]
fn table_14_13_d_sds_data() {
    for (kind, octets) in [(0, 2), (1, 4), (2, 8)] {
        let mut bits = pack(&[(15, 5), (1, 2), (56, 24), (kind, 2)]);
        let payload: Vec<u8> = (1..=octets).collect();
        for &octet in &payload {
            bits.extend(pack(&[(octet.into(), 8)]));
        }
        bits.push(0);
        assert_eq!(
            Cmce::parse(&bits),
            Ok(Cmce::ShortData {
                from: Some(party(56)),
                data: ShortData::Fixed(payload)
            })
        );
    }
    let bits = call::short_data(57, &short::text(9, "Grüße"));
    let expected = Message {
        protocol: 130,
        transport: Some(Transport::Transfer { reference: 9 }),
        body: Body::Text(Text::Plain("Grüße".to_owned())),
    };
    assert_eq!(
        Cmce::parse(&bits[3..]),
        Ok(Cmce::ShortData {
            from: Some(party(57)),
            data: ShortData::Message(expected)
        })
    );
    // Half a text is no text.
    assert!(Cmce::parse(&bits[3..bits.len() - 9]).is_err());
}

fn body(fields: &[(u64, usize)]) -> Body {
    Message::parse(&pack(fields)).expect("long enough").body
}

fn plain_text(text: &str) -> Body {
    Body::Text(Text::Plain(text.to_owned()))
}

/// Table 29.27.
#[test]
fn table_29_27_simple_text() {
    for protocol in [2, 9] {
        let fields = [(protocol, 8), (0, 1), (1, 7), (0x4F, 8), (0x4B, 8)];
        assert_eq!(body(&fields), plain_text("OK"));
    }
}

/// Tables 29.14 and 29.28, with everything that can be in between.
#[test]
fn table_29_14_sds_transfer_with_a_forward_address() {
    let forwards: [&[(u64, usize)]; 5] = [
        &[(0, 3), (9, 8)],
        &[(1, 3), (9, 24)],
        &[(2, 3), (9, 24), (9, 24)],
        // Three digits and a dummy.
        &[(3, 3), (3, 8), (1, 4), (2, 4), (3, 4), (0, 4)],
        &[(7, 3)],
    ];
    for forward in forwards {
        let mut fields = vec![(130, 8), (0, 4), (1, 2), (0, 1), (1, 1), (77, 8), (4, 5)];
        fields.extend(forward);
        // With a time stamp.
        fields.extend([(1, 1), (1, 7), (0, 24), (0x48, 8), (0x69, 8)]);
        let message = Message::parse(&pack(&fields)).expect("long enough");
        assert_eq!(
            message.transport,
            Some(Transport::Transfer { reference: 77 })
        );
        assert_eq!(message.body, plain_text("Hi"));
    }
}

/// Tables 29.11 and 29.12.
#[test]
fn tables_29_11_and_29_12_reports() {
    let report = pack(&[(130, 8), (1, 4), (0, 1), (0, 2), (0, 1), (2, 8), (77, 8)]);
    let found = Message::parse(&report).expect("long enough");
    assert_eq!(
        (found.transport, found.body),
        (
            Some(Transport::Report {
                reference: 77,
                status: 2
            }),
            Body::Empty
        )
    );
    let ack = pack(&[(130, 8), (2, 4), (0, 4), (2, 8), (78, 8)]);
    let found = Message::parse(&ack).expect("long enough");
    assert_eq!(
        found.transport,
        Some(Transport::Acknowledgement {
            reference: 78,
            status: 2
        })
    );
}

/// Table 29.21.
#[test]
fn table_29_21_other_protocols() {
    assert_eq!(body(&[(8, 8), (5, 16)]), Body::EndToEndEncrypted);
    let transfer = [(136, 8), (0, 4), (0, 4), (1, 8), (5, 16)];
    assert_eq!(body(&transfer), Body::EndToEndEncrypted);
    assert_eq!(body(&[(3, 8), (0, 8), (0x24, 8)]), Body::Raw(vec![0, 0x24]));
    assert_eq!(body(&[(2, 8), (0, 4)]), Body::Malformed);
    assert!(Message::parse(&[0; 7]).is_err());
}

/// Tables 29.45 to 29.48.
#[test]
fn table_29_48_concatenated_text() {
    let part = |id: u64, bits: usize, number: u64, letter: u8| {
        let fields = [
            (138, 8),
            (0, 8),
            (1, 8),
            (1, 8), // coding ISO 8859-1
            (3 + (bits as u64 + 16) / 8 - 1, 8),
            (id, 8),
            ((bits as u64 + 16) / 8, 8),
            (513 % (1 << bits), bits),
            (2, 8),
            (number, 8),
            (letter.into(), 8),
        ];
        Message::parse(&pack(&fields)).expect("long enough")
    };
    for (id, bits, reference) in [(0, 8, 1), (8, 16, 513)] {
        let second = part(id, bits, 2, b'b');
        assert_eq!(
            second.body,
            Body::Part(Part {
                reference,
                total: 2,
                number: 2,
                piece: Piece::Text(Text::Plain("b".to_owned())),
            })
        );
        // Out of order, one of them twice, and one for somebody else.
        let mut joiner = Joiner::default();
        assert_eq!(joiner.add("me", &second), None);
        assert_eq!(joiner.add("me", &second), None);
        assert_eq!(joiner.add("you", &part(id, bits, 1, b'x')), None);
        let whole = joiner.add("me", &part(id, bits, 1, b'a')).expect("whole");
        assert_eq!(whole.body, plain_text("ab"));
    }
    // Part 3 of 2 is not a part.
    assert_eq!(part(0, 8, 3, b'c').body, plain_text("c"));
}

/// Tables 29.60 to 29.63.
#[test]
fn table_29_60_concatenated_messages() {
    let inner = pack(&[(2, 8), (0, 1), (1, 7), (0x59, 8), (0x65, 8), (0x73, 8)]);
    let (first, second) = inner.split_at(21);
    let header = |transport: bool, number: u64| {
        let mut bits = if transport {
            pack(&[(140, 8), (0, 8), (5, 8)])
        } else {
            pack(&[(12, 8)])
        };
        bits.extend(pack(&[
            (0, 3),
            (1, 1),
            (0xAB, 8),
            (0xC, 4),
            (2, 8),
            (number, 8),
        ]));
        bits
    };
    for transport in [false, true] {
        let one = [&header(transport, 1), first].concat();
        let two = [&header(transport, 2), second].concat();
        let (one, two) = (Message::parse(&one).unwrap(), Message::parse(&two).unwrap());
        let Body::Part(part) = &one.body else {
            panic!("{one:?}")
        };
        assert_eq!(part.reference, 0xABC);
        let mut joiner = Joiner::default();
        assert_eq!(joiner.add(1, &one), None);
        let whole = joiner.add(1, &two).expect("whole");
        assert_eq!((whole.protocol, whole.body), (2, plain_text("Yes")));
        assert_eq!(whole.transport.is_some(), transport);
    }
}

#[test]
fn unfinished_messages_do_not_pile_up() {
    let mut joiner = Joiner::default();
    let part = |reference: u64, number: u64| {
        let fields = [
            (12, 8),
            (0, 4),
            (reference % 16, 4),
            (3, 8),
            (number, 8),
            (2, 8),
        ];
        Message::parse(&pack(&fields)).unwrap()
    };
    for sender in 0..10_000_u32 {
        assert_eq!(joiner.add(sender, &part(sender.into(), 1)), None);
    }
    assert!(
        format!("{joiner:?}").len() < 32_768,
        "only the last few are kept"
    );
}

/// Tables 29.29 and 29.31 to 29.39.
#[test]
fn table_29_29_alphabets() {
    let read = |coding: u8, octets: &[u8]| {
        let bits: Vec<u8> = octets
            .iter()
            .flat_map(|&octet| pack(&[(octet.into(), 8)]))
            .collect();
        text::read(coding, &bits)
    };
    let plain = |text: &str| Text::Plain(text.to_owned());
    // "hello" as every description of the GSM alphabet has it.
    assert_eq!(read(0, &[0xE8, 0x32, 0x9B, 0xFD, 0x06]), plain("hello"));
    // Table 29.33: seven characters, and zeros that are no "@".
    let seven = [0x31, 0xD9, 0x8C, 0x56, 0xB3, 0xDD, 0x00];
    assert_eq!(read(0, &seven), plain("1234567"));
    // The euro sign is an escape and an "e".
    assert_eq!(read(0, &[0x9B, 0x32]), plain("€"));
    assert_eq!(read(1, &[0x47, 0xFC]), plain("Gü"));
    assert_eq!(read(2, &[0xA1, 0x61]), plain("Ąa"));
    assert_eq!(read(5, &[0xBF, 0xE0, 0xD8]), plain("При"));
    assert_eq!(read(7, &[0xC1, 0xE1]), plain("Αα"));
    assert_eq!(read(13, &[0xA4]), plain("€"));
    assert_eq!(
        read(26, &[0x04, 0x1F, 0xD8, 0x3D, 0xDE, 0x00]),
        plain("П😀")
    );
    assert_eq!(read(26, &[0xDE, 0x00]), plain("\u{FFFD}"));
    // A PC code page is shown as it came.
    let unknown = Text::Unknown {
        coding: 14,
        octets: vec![0x80],
    };
    assert_eq!(read(14, &[0x80]), unknown);
}

#[test]
fn text_cannot_control_the_terminal() {
    let bits: Vec<u8> = b"a\x1b[2Jb\r\nc\x07\r\0"
        .iter()
        .flat_map(|&octet| pack(&[(octet.into(), 8)]))
        .collect();
    let expected = "a\u{FFFD}[2Jb\nc\u{FFFD}";
    assert_eq!(text::read(1, &bits), Text::Plain(expected.to_owned()));
    // Marks that turn the direction of writing around.
    assert_eq!(
        text::read(26, &pack(&[(0x202E, 16), (0x41, 16)])),
        Text::Plain("\u{FFFD}A".to_owned())
    );
}

fn entry(ssi: u32, attached: bool) -> GroupEntry {
    GroupEntry {
        group: party(ssi),
        attached,
    }
}

/// Tables 16.11, 16.54 and 16.55, and the example in table E.11.
#[test]
fn table_16_11_d_location_update_accept() {
    // Element "group identity location accept" with one group that is detached.
    let list = pack(&[(1, 6), (1, 1), (0, 2), (0, 2), (4711, 24)]);
    let mut nested = pack(&[(0, 1), (0, 1), (1, 1), (1, 1), (7, 4), (35, 11)]);
    assert_eq!(list.len(), 35);
    nested.extend(list);
    nested.push(0);
    assert_eq!(nested.len(), 55, "as in table E.11");
    let area = pack(&[(2, 6), (0, 3), (100, 14), (0, 1), (0, 3), (101, 14), (0, 1)]);
    assert_eq!(area.len(), 42, "as in table E.11");
    let mut bits = pack(&[(5, 4), (3, 3)]);
    let fields = [Some(pack(&[(1234, 24)])), None, None, None, None];
    bits.extend(options(&fields, &[(2, area), (5, nested)]));
    assert_eq!(
        Mm::parse(&bits),
        Ok(Mm::Accepted(Accepted {
            kind: Registration::SwitchedOn,
            ssi: Some(1234),
            groups: vec![entry(4711, false)],
            encryption: None,
            truncated: false,
        }))
    );
}

/// Tables 16.1, 16.2 and 16.54.
#[test]
fn table_16_1_d_attach_detach_group_identity() {
    let groups = [mobility::group(10, true), mobility::group(11, false)];
    let bits = mobility::change(true, &groups);
    let Ok(Mm::Groups(change)) = Mm::parse(&bits[3..]) else {
        panic!()
    };
    assert!(change.replaces_all && !change.truncated);
    assert_eq!(change.groups, [entry(10, true), entry(11, false)]);

    // Addresses of other networks, and one with a second number in this one.
    let list = pack(&[
        (2, 6),
        (0, 1),
        (0, 5),
        (1, 2),
        (12, 24),
        (901, 10),
        (1, 14),
        (0, 1),
        (0, 5),
        (3, 2),
        (13, 24),
        (902, 10),
        (2, 14),
        (99, 24),
    ]);
    let mut bits = pack(&[(11, 4), (0, 1), (0, 1)]);
    bits.extend(options(&[], &[(7, list)]));
    let Ok(Mm::GroupsConfirmed(change)) = Mm::parse(&bits) else {
        panic!()
    };
    assert_eq!(change.groups[0].group.to_string(), "901/1/12");
    assert_eq!(change.groups[1].group, party(99));
    // A count that promises more than there is.
    let mut bits = pack(&[(10, 4), (0, 3)]);
    bits.extend(options(&[], &[(7, pack(&[(63, 6), (0, 20)]))]));
    let Ok(Mm::Groups(change)) = Mm::parse(&bits) else {
        panic!()
    };
    assert!(change.truncated && change.groups.is_empty());
}

fn tea(number: u8, class: Option<SecurityClass>) -> Option<EncryptionInfo> {
    Some(EncryptionInfo {
        algorithm: Algorithm::Tea(number),
        class,
    })
}

/// Tables 16.12, 16.13 and 16.14; EN 300 392-7 table A.46.
#[test]
fn tables_16_12_to_16_14_other_answers() {
    let command = mobility::command(1);
    let found = Mm::parse(&command[3..]).expect("long enough");
    assert_eq!(found, Mm::Commanded(tea(2, Some(SecurityClass::Three))));

    let reject = [
        (7, 4),
        (0, 3),
        (18, 5),
        (1, 1),
        (0, 4),
        (0, 1),
        (4, 5),
        (0, 1),
    ];
    let Ok(Mm::Rejected(found)) = Mm::parse(&pack(&reject)) else {
        panic!()
    };
    assert_eq!(found.reason(), "encryption required");
    assert_eq!(found.encryption, tea(1, Some(SecurityClass::Two)));
    let clear = pack(&[(7, 4), (0, 3), (1, 5), (0, 1), (0, 1)]);
    assert!(matches!(Mm::parse(&clear), Ok(Mm::Rejected(r)) if r.encryption.is_none()));

    let proceeding = pack(&[(9, 4), (5, 24), (901, 10), (77, 14), (0, 1)]);
    let Ok(Mm::Proceeding(who)) = Mm::parse(&proceeding) else {
        panic!()
    };
    assert_eq!(who.to_string(), "901/77/5");
}

/// Table 16.75: authentication and keys are recognised, and nothing of them is kept.
#[test]
fn table_16_75_security_messages_are_not_read() {
    for kind in 0..=4 {
        let bits = [pack(&[(kind, 4)]), vec![1; 80]].concat();
        assert_eq!(Mm::parse(&bits), Ok(Mm::Security(kind as u8)));
    }
    assert_eq!(Mm::parse(&pack(&[(12, 4)])), Ok(Mm::Other(12)));
}

#[test]
fn rule_8_the_algorithm_comes_from_registrations_only() {
    // TS 100 392-7 table A.35a: five flags, additional security, a key is given, its KSG number.
    let accept = |additional: u64, given: u64| {
        let element = pack(&[(0b10010, 5), (additional, 1), (given, 1), (6, 4), (0, 1)]);
        let mut bits = pack(&[(5, 4), (1, 3)]);
        bits.extend(options(&[None, None, None, None, None], &[(3, element)]));
        Mm::parse(&bits).expect("long enough").encryption()
    };
    assert_eq!(accept(1, 1), tea(7, None));
    assert_eq!(accept(1, 0), None);
    // Older networks send 0 there, and what follows is something else.
    assert_eq!(accept(0, 1), None);
    // No other message has it.
    let change = mobility::change(false, &[]);
    let found = Mm::parse(&change[3..]).expect("long enough");
    assert_eq!(found.encryption(), None);

    let names = [
        (0, "TEA1"),
        (6, "TEA7"),
        (7, "reserved (7)"),
        (8, "proprietary (8)"),
    ];
    for (ksg, name) in names {
        assert_eq!(Algorithm::from_ksg_number(ksg).to_string(), name);
    }
}

/// TS 100 392-7 table A.104.
#[test]
fn table_a_104_security_information() {
    let found = SecurityInformation::from_bits(0b1010_0000);
    assert!(found.authentication_required && !found.clear_allowed);
    assert_eq!(found.class, SecurityClass::Three);
    let found = SecurityInformation::from_bits(0b0101_0011);
    assert!(!found.authentication_required && found.clear_allowed);
    assert_eq!(found.class, SecurityClass::Two);
}
