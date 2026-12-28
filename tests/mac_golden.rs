//! What the old parsers made of their test inputs, compared with what these make of them.
//!
//! The old results are not a reference: those parsers guessed. Every kind of difference is
//! explained here, and counted, so that a new one is noticed.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::Value;
use tetra::mac::cmce::{CallKind, Cmce};
use tetra::mac::llc::Llc;
use tetra::mac::location::Location;
use tetra::mac::mle::Mle;
use tetra::mac::operators::country;
use tetra::mac::pdu::{Address, Carriage, Pdu, Target, dissociate};
use tetra::mac::sds::{Body, Message, ShortData};
use tetra::mac::subscriber::Subscriber;
use tetra::mac::text::{self, Text};

fn vectors(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/m4");
    let text = fs::read_to_string(path.join(name)).expect("fixture");
    let mut all: Value = serde_json::from_str(&text).expect("JSON");
    all["vectors"].take()
}

fn list<'a>(all: &'a Value, name: &str) -> &'a [Value] {
    all[name].as_array().expect("list")
}

fn numbers(value: &Value) -> Vec<u8> {
    let numbers = value.as_array().expect("numbers").iter();
    numbers
        .map(|n| u8::try_from(n.as_u64().expect("number")).expect("small"))
        .collect()
}

fn to_bits(octets: &[u8]) -> Vec<u8> {
    let bits = |octet: &u8| {
        (0..8)
            .rev()
            .map(move |i| octet >> i & 1)
            .collect::<Vec<_>>()
    };
    octets.iter().flat_map(bits).collect()
}

type Counts = BTreeMap<&'static str, usize>;

fn count(counts: &mut Counts, name: &'static str) {
    *counts.entry(name).or_default() += 1;
}

/// The seven-bit alphabet: random octets, each with and without a number of characters.
#[test]
fn seven_bit_text() {
    let all = vectors("mac_vectors.json");
    let mut counts = Counts::new();
    for vector in list(&all, "unpack_gsm7bit") {
        let Text::Plain(new) = text::read(0, &to_bits(&numbers(&vector["data"]))) else {
            panic!("an alphabet that is known")
        };
        // A lone carriage return is a line end here.
        let old = vector["result"].as_str().expect("text").replace('\r', "\n");
        // The number of characters is not sent, so there is no way to ask for fewer.
        let asked = vector["septet_count"].as_u64().unwrap_or(u64::MAX);
        if new.chars().take(asked as usize).eq(old.chars()) {
            count(&mut counts, "same");
            continue;
        }
        // After an escape that means nothing the old parser dropped the character. The alphabet
        // says to show it: 3GPP TS 23.038 clause 6.2.1.1.
        let mut rest = new.chars();
        assert!(old.chars().all(|c| rest.any(|n| n == c)), "{old} {new}");
        count(&mut counts, "character after an unknown escape");
    }
    assert_eq!(
        counts,
        Counts::from([("same", 46), ("character after an unknown escape", 2)])
    );
}

/// The country of a network.
#[test]
fn countries() {
    let all = vectors("mac_vectors.json");
    let mut counts = Counts::new();
    for vector in list(&all, "get_country_from_mcc")
        .iter()
        .chain(list(&all, "get_location_info"))
    {
        let old = vector["result"].as_str().unwrap_or_default();
        let Ok(mcc) = vector["mcc"].as_str().unwrap_or_default().parse::<u16>() else {
            // A country code is a number of ten bits. Text cannot come here.
            count(&mut counts, "not a number");
            continue;
        };
        match country(mcc) {
            Some(name) => {
                // Without the flag in front and the network behind.
                assert!(old.contains(&format!(" {name}")), "{old} is not {name}");
                count(&mut counts, "same");
            }
            None => {
                assert!(old.contains(&format!("MCC {mcc:03}")), "{old}");
                count(&mut counts, "unknown to both");
            }
        }
    }
    let expected = [("not a number", 16), ("same", 40), ("unknown to both", 32)];
    assert_eq!(counts, Counts::from(expected));
}

/// Random octets that the old parsers took for location reports. They knew two layouts, neither
/// of which is that of TS 100 392-18-1, so no position agrees.
#[test]
fn locations() {
    let all = vectors("mac_vectors.json");
    let mut counts = Counts::new();
    let mut check = |data: &Value, old: &Value| {
        let Some(old) = old.as_str() else { return };
        match Location::parse(&to_bits(&numbers(data))) {
            Ok(Location::Report(new)) => {
                let new = format!("Lat: {:.5}, Lon: {:.5}", new.latitude, new.longitude);
                let same = old.contains(&new);
                count(&mut counts, if same { "same" } else { "another place" });
            }
            Ok(_) => count(&mut counts, "not a report"),
            Err(_) => count(&mut counts, "too short"),
        }
    };
    for name in ["parse_lip", "parse_lip_message"] {
        for vector in list(&all, name) {
            check(&vector["data"], &vector["result"]);
        }
    }
    for vector in list(&all, "lip_structured") {
        check(&vector["data"], &vector["parse_lip"]);
        check(&vector["data"], &vector["parse_lip_message"]);
        check(&vector["data_bitpacked"], &vector["parse_lip_bitpacked"]);
    }
    let expected = [("another place", 26), ("not a report", 10)];
    assert_eq!(counts, Counts::from(expected));
}

/// Random octets, and texts without the header that tells the alphabet. The old parser took
/// whatever looked like text for text. Here the protocol identifier decides, and only that.
#[test]
fn short_messages() {
    let all = vectors("mac_vectors.json");
    let mut counts = Counts::new();
    for vector in list(&all, "parse_sds_data") {
        let data = numbers(&vector["data"]);
        let Ok(message) = Message::parse(&to_bits(&data)) else {
            // An identifier above 127 announces a header that is not there.
            assert!(data[0] > 127 && data.len() < 4, "{data:?}");
            count(&mut counts, "too short");
            continue;
        };
        assert_eq!(message.protocol, data[0]);
        let name = match message.body {
            // Two hand-made texts that say they are in the seven-bit alphabet and are not.
            Body::Text(Text::Plain(_)) => "text in the alphabet it names",
            Body::Text(Text::Unknown { .. }) => "text in an unknown alphabet",
            Body::Raw(_) => "another protocol",
            // Identifier 130 and a random type of message, which is not a transfer.
            Body::Empty => "report",
            other => panic!("{data:?} {other:?}"),
        };
        count(&mut counts, name);
    }
    let expected = [
        ("another protocol", 46),
        ("report", 23),
        ("text in an unknown alphabet", 1),
        ("text in the alphabet it names", 2),
        ("too short", 1),
    ];
    assert_eq!(counts, Counts::from(expected));
}

/// Random bits with the type of a PDU in front.
#[test]
fn random_blocks() {
    let all = vectors("mac_vectors.json");
    let mut counts = Counts::new();
    for vector in list(&all, "parse_mac_pdu") {
        let bits = numbers(&vector["bits"]);
        let old = &vector["result"];
        let carriage = if bits.len() == 268 {
            Carriage::FullSlot
        } else {
            Carriage::HalfSlot
        };
        let new = dissociate(&bits, carriage);
        let kind = old["pdu_type"].as_str().unwrap_or("nothing");
        let name = match (kind, new.first()) {
            ("nothing", None) => "nothing",
            ("MAC_FRAG", Some(Pdu::Fragment(_) | Pdu::End(_))) => "piece",
            ("MAC_BROADCAST", Some(Pdu::Sysinfo | Pdu::AccessDefine(_) | Pdu::OtherBroadcast)) => {
                "broadcast"
            }
            // Type 3 is a D-BLCK in full slots, and a U-SIGNAL in stolen ones.
            ("MAC_SUPPL", Some(Pdu::ShortBlock { .. })) => "short block",
            ("MAC_SUPPL", Some(Pdu::Unreadable)) => "reserved here",
            ("MAC_RESOURCE", Some(Pdu::Resource(resource))) => {
                // All of them claim to be encrypted, so the address is a label.
                let old = old["address"].as_u64().expect("address");
                match resource.address {
                    Address {
                        target: Some(Target::Subscriber(Subscriber::Encrypted(label))),
                        ..
                    } => assert_eq!(label.digits(), format!("{old:06X}")),
                    // Address type 2 is an event label. It was shown as if it were a radio.
                    Address { event_label, .. } => {
                        assert_eq!(event_label.map(u64::from), Some(old));
                    }
                }
                "resource"
            }
            // Address type 0 is the null PDU.
            ("MAC_RESOURCE", Some(Pdu::Null { .. })) => "null",
            // Cut off in the header, or with the length 0, which is reserved.
            ("MAC_RESOURCE" | "MAC_FRAG", Some(Pdu::Unreadable)) => "cut off",
            other => panic!("{other:?}"),
        };
        count(&mut counts, name);
    }
    let expected = [
        ("broadcast", 17),
        ("cut off", 4),
        ("nothing", 8),
        ("null", 1),
        ("piece", 8),
        ("reserved here", 11),
        ("resource", 3),
        ("short block", 4),
    ];
    assert_eq!(counts, Counts::from(expected));
}

/// PDUs assembled by hand.
///
/// Their length indication counts the message without its header, which is not what table 21.55
/// says. Taken from the air they would be cut short, so the message is taken from the vector and
/// only the header from the PDU.
#[test]
fn hand_made_pdus() {
    let all = vectors("cmce_vectors.json");
    let mut seen = Vec::new();
    for vector in all.as_array().expect("list") {
        let name = vector["name"].as_str().expect("name");
        seen.push(name);
        let bits = numbers(&vector["bits"]);
        let pdus = dissociate(&bits, Carriage::HalfSlot);
        let old = &vector["call_metadata"];
        let sdu = &vector["pdu"]["tm_sdu_bits"];
        match name {
            "mac_broadcast_sysinfo" => {
                assert_eq!(pdus, [Pdu::Sysinfo]);
                continue;
            }
            // The old parser gave it to nobody either.
            "frag_then_end_part1" => {
                assert!(matches!(pdus[..], [Pdu::Fragment(_)]));
                continue;
            }
            _ => {}
        }
        let sdu = numbers(sdu);
        if let Some(Pdu::Resource(resource)) = pdus.first() {
            assert!(sdu.starts_with(resource.sdu), "{name}: cut, not changed");
            if let Some(Target::Subscriber(who)) = resource.address.target {
                let group = [&old["talkgroup_id"], &old["dest_ssi"]];
                let ssi = who.ssi().map(u64::from);
                assert!(group.iter().any(|old| old.as_u64() == ssi), "{name}");
            }
        } else {
            // Shorter than their own headers.
            assert_eq!(pdus.first(), Some(&Pdu::Unreadable), "{name}");
        }
        let sdu = match Llc::parse(&sdu).expect("long enough") {
            Llc::Basic { sdu, .. } => sdu,
            other => {
                // Its first four bits are 15, layer 2 signalling, and not a message at all.
                assert_eq!(name, "resource_assignment_with_chan_alloc");
                assert_eq!(other, Llc::Control);
                continue;
            }
        };
        let Ok(Mle::CallControl(bits)) = Mle::parse(sdu) else {
            panic!("{name}")
        };
        let party = old["source_ssi"].as_u64();
        let kind = match Cmce::parse(bits) {
            Ok(Cmce::Call(call)) => {
                assert_eq!(Some(u64::from(call.call)), old["call_identifier"].as_u64());
                // The old parser found a talker in D-TX CEASED, which has none: table 14.16.
                if call.kind != CallKind::TxCeased {
                    assert_eq!(call.party.map(|p| u64::from(p.ssi)), party, "{name}");
                }
                call.kind
            }
            Ok(Cmce::ShortData { from, data }) => {
                assert_eq!(from.map(|p| u64::from(p.ssi)), party);
                assert_eq!(data, ShortData::Fixed(vec![11, 32]));
                continue;
            }
            // Three are shorter than the fields that must be there: tables 14.7, 14.11 and 14.14.
            Err(_) => {
                assert!(matches!(
                    name,
                    "d_status" | "d_connect" | "frag_then_end_part2"
                ));
                continue;
            }
            other => panic!("{other:?}"),
        };
        let expected = match name {
            "d_setup_group" | "d_setup_individual" => CallKind::Setup,
            "d_tx_granted" => CallKind::TxGranted,
            "d_tx_ceased" => CallKind::TxCeased,
            "d_info" => CallKind::Info,
            "d_release" => CallKind::Release,
            other => panic!("{other}"),
        };
        assert_eq!(kind, expected);
    }
    assert_eq!(seen.len(), 13);
}
