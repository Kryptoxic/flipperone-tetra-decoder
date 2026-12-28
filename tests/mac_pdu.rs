//! Taking blocks apart: EN 300 392-2 clauses 21.4, 23.4.3 and EN 300 392-7 for what is encrypted.

mod support;

use support::tx::messages::{
    Channel, Resource as Sent, To, block, call, fill, mac_end, pack, udata,
};
use tetra::lower_mac::channels::Usage;
use tetra::mac::pdu::{
    AccessDefine, Address, Allocation, Carriage, Direction, EncryptionMode, Extension, Length, Pdu,
    Resource, Target, dissociate,
};
use tetra::mac::subscriber::Subscriber;
use tetra::phy::frequency::{FrequencyPlan, Link};

const HALF: usize = 124;
const FULL: usize = 268;

fn resource<'a>(pdu: &Pdu<'a>) -> Resource<'a> {
    match pdu {
        Pdu::Resource(resource) => *resource,
        other => panic!("not a resource: {other:?}"),
    }
}

/// Table 21.55, every field by hand.
#[test]
fn table_21_55_mac_resource() {
    let bits = pack(&[
        (0, 2), // MAC PDU type
        (1, 1), // Fill bits present
        (0, 1), // Position of grant
        (0, 2), // Not encrypted
        (1, 1), // Answers a random access
        (9, 6), // 9 octets
        (6, 3), // SSI and usage marker
        (4711, 24),
        (42, 6),
        (1, 1), // Power control
        (3, 4),
        (1, 1), // Slot granting
        (0x12, 8),
        (0, 1),          // No channel allocation
        (0b101_1101, 7), // TM-SDU
        (0b1000, 4),     // Fill
    ]);
    let pdus = dissociate(&bits, Carriage::HalfSlot);
    assert_eq!(
        pdus,
        [Pdu::Resource(Resource {
            encryption: EncryptionMode(0),
            random_access: true,
            length: Length::Octets(9),
            address: Address {
                target: Some(Target::Subscriber(Subscriber::Clear(4711))),
                event_label: None,
                usage_marker: Some(42),
            },
            allocates: false,
            allocation: None,
            sdu: &[1, 0, 1, 1, 1, 0, 1],
            overruns: false,
        })]
    );
}

/// Table 21.55, the address types.
#[test]
fn table_21_55_address_types() {
    let clear = |ssi| Some(Target::Subscriber(Subscriber::Clear(ssi)));
    let cases = [
        (1, vec![(7, 24)], clear(7), None, None),
        (2, vec![(1023, 10)], None, Some(1023), None),
        (3, vec![(8, 24)], Some(Target::Unexchanged(8)), None, None),
        (4, vec![(9, 24)], Some(Target::Management(9)), None, None),
        (5, vec![(7, 24), (512, 10)], clear(7), Some(512), None),
        (6, vec![(7, 24), (63, 6)], clear(7), None, Some(63)),
        (
            7,
            vec![(9, 24), (1, 10)],
            Some(Target::Management(9)),
            Some(1),
            None,
        ),
    ];
    for (kind, fields, target, event_label, usage_marker) in cases {
        let mut bits = pack(&[(0, 7), (12, 6), (kind, 3)]);
        bits.extend(pack(&fields));
        bits.extend([0, 0, 0]);
        fill(&mut bits, 96);
        let pdus = dissociate(&bits, Carriage::HalfSlot);
        assert_eq!(
            resource(&pdus[0]).address,
            Address {
                target,
                event_label,
                usage_marker
            },
            "type {kind}"
        );
    }
}

/// Table 21.57.
#[test]
fn table_21_57_mac_frag() {
    let bits = pack(&[(1, 2), (0, 1), (1, 1), (0b1011, 4), (0b1000_0000, 8)]);
    let pdus = dissociate(&bits, Carriage::HalfSlot);
    assert_eq!(pdus, [Pdu::Fragment(&[1, 0, 1, 1])]);
}

/// Table 21.59.
#[test]
fn table_21_59_mac_end() {
    let channel = Channel::slot(3, 3608);
    let bits = mac_end(&[1, 1, 0, 1, 0], Some(channel));
    let pdus = dissociate(&bits, Carriage::FullSlot);
    let [Pdu::End(end)] = pdus[..] else {
        panic!("{pdus:?}")
    };
    let (allocation, sdu) = end.open(EncryptionMode(0)).expect("readable");
    assert_eq!(sdu, [1, 1, 0, 1, 0]);
    let allocation = allocation.expect("there");
    assert_eq!((allocation.carrier, allocation.slots), (3608, 0b0100));
    // Of an encrypted message the allocation cannot be read, and it is not guessed.
    let (allocation, body) = end.open(EncryptionMode(2)).expect("readable");
    assert!(allocation.is_none() && end.allocates);
    assert_eq!(body.len(), channel.bits().len() + 5);
}

/// Table 21.61.
#[test]
fn table_21_61_mac_d_blck() {
    let mut bits = pack(&[
        (3, 2),
        (0, 1),
        (1, 1),
        (0, 2),
        (900, 10),
        (0, 1),
        (1, 1),
        (0xFF, 8),
        (0b0110, 4),
    ]);
    fill(&mut bits, FULL);
    assert_eq!(
        dissociate(&bits, Carriage::FullSlot),
        [Pdu::ShortBlock {
            encryption: EncryptionMode(0),
            event_label: 900,
            sdu: &[0, 1, 1, 0],
        }]
    );
    // The type exists only in full slots.
    assert_eq!(dissociate(&bits, Carriage::HalfSlot), [Pdu::Unreadable]);
}

/// Table 21.80.
#[test]
fn table_21_80_mac_u_signal() {
    let mut bits = pack(&[(3, 2), (1, 1)]);
    bits.resize(HALF, 1);
    assert_eq!(
        dissociate(&bits, Carriage::Stolen),
        [Pdu::UserSignal {
            second_half_stolen: true
        }]
    );
}

/// Table 21.79.
#[test]
fn table_21_79_access_define() {
    let mut bits = pack(&[
        (2, 2),
        (1, 2),
        (1, 1), // assigned channel
        (2, 2), // access code C
        (3, 4),
        (4, 4),
        (5, 4),
        (0, 1),
        (0, 4),
        (0, 3),
        (2, 2), // for a group
        (1234, 24),
        (4, 3),
    ]);
    assert_eq!(bits.len(), 56, "whole octets, as the note says");
    bits.extend(Sent::to(To::Ssi(5)).whole(&[1; 9]));
    let pdus = dissociate(&bits, Carriage::HalfSlot);
    assert_eq!(
        pdus[0],
        Pdu::AccessDefine(AccessDefine {
            assigned_channel: true,
            access_code: 2,
            group: Some(1234)
        })
    );
    assert_eq!(resource(&pdus[1]).sdu, [1; 9]);
}

/// Table 21.87, with everything it can have.
#[test]
fn table_21_87_channel_allocation() {
    let channel = Channel {
        direction: 3,
        kind: 1,
        timeslots: 0b0110,
        carrier: 3608,
        extension: Some((3, 3, 1, 1)),
    };
    let bits = Sent::to(To::Ssi(5)).sent_to(channel).whole(&[1, 1]);
    let pdus = dissociate(&bits, Carriage::HalfSlot);
    let found = resource(&pdus[0]);
    let expected = Allocation {
        kind: 1,
        slots: 0b0110,
        direction: Direction::Both,
        cell_change: false,
        carrier: 3608,
        extension: Some(Extension {
            band: 3,
            offset: 3,
            duplex_spacing: 1,
            reverse: true,
        }),
    };
    assert_eq!((found.allocation, found.sdu), (Some(expected), &[1, 1][..]));
    let hz = expected
        .plan(None)
        .and_then(|p| p.frequency_hz(Link::Downlink));
    assert_eq!(hz, Some(390_212_500.0));

    // Without an extension the band is that of the cell, and unknown without the cell.
    let bare = Allocation {
        extension: None,
        ..expected
    };
    assert_eq!(bare.plan(None), None);
    let main = FrequencyPlan::new(4, 1, 1, 0, false);
    assert_eq!(
        bare.plan(Some(&main)),
        Some(FrequencyPlan::new(4, 3608, 1, 0, false))
    );
}

/// Table 21.87 for other modulations. It has to be read to its end to find the message.
#[test]
fn an_augmented_allocation_is_read_or_ignored_with_its_message() {
    let allocation = |real: u64, more: u64| {
        pack(&[
            (0, 2),
            (0b1000, 4),
            (0, 2), // augmented
            (0, 1),
            (0, 1),
            (77, 12),
            (0, 1),
            (0, 2), // no monitoring pattern
            (3, 2), // the one for frame 18
            (real, 2),
            (0, 3),
            (0, 3),
            (0, 3),
            (0, 3),
            (0, 4),
            (0, 5),
            (1, 2), // napping
            (0, 11),
            (0, 4),
            (1, 1), // conditional element A
            (0, 16),
            (0, 1),
            (more, 1),
        ])
    };
    for (real, more, read) in [(1, 0, true), (0, 0, false), (1, 1, false)] {
        let mut bits = pack(&[(0, 7), (17, 6), (1, 3), (5, 24), (0, 2), (1, 1)]);
        bits.extend(allocation(real, more));
        bits.extend([1, 0, 1]);
        assert_eq!(bits.len(), 132);
        bits.extend([0; 4]);
        let pdus = dissociate(&bits, Carriage::FullSlot);
        let found = resource(&pdus[0]);
        assert_eq!(found.allocation.map(|a| a.carrier), read.then_some(77));
        assert_eq!(
            found.sdu,
            if read {
                &[1, 0, 1, 0, 0, 0, 0][..]
            } else {
                &[]
            }
        );
    }
}

#[test]
fn rule_1_every_pdu_of_a_block_is_read() {
    let block = block(
        &[
            Sent::to(To::Ssi(1)).whole(&udata(&call::ceased(5))),
            Sent::to(To::Ssi(2)).whole(&udata(&call::ceased(6))),
            Sent::to(To::Label(3)).whole(&[1]),
        ],
        FULL,
    );
    let pdus = dissociate(&block, Carriage::FullSlot);
    assert_eq!(pdus.len(), 4);
    assert_eq!(resource(&pdus[1]).sdu, udata(&call::ceased(6)));
    assert_eq!(resource(&pdus[2]).address.event_label, Some(3));
    assert_eq!(
        pdus[3],
        Pdu::Null {
            second_half_stolen: false
        }
    );
}

#[test]
fn rule_2_the_length_counts_the_header_too() {
    // 43 bits of header and 5 of message are 6 octets.
    let bits = Sent::to(To::Ssi(1)).whole(&[1, 0, 1, 0, 1]);
    assert_eq!((bits.len(), &bits[7..13]), (48, &[0, 0, 0, 1, 1, 0][..]));
    let next = Sent::to(To::Ssi(2)).whole(&[1, 1]);
    let bits = [bits, next].concat();
    let pdus = dissociate(&bits, Carriage::HalfSlot);
    assert_eq!(resource(&pdus[0]).sdu, [1, 0, 1, 0, 1]);
    assert_eq!(resource(&pdus[1]).sdu, [1, 1]);
}

#[test]
fn rule_5_the_first_bit_of_the_map_is_timeslot_1() {
    for timeslot in 1..=4_usize {
        let bits = Sent::to(To::Ssi(1))
            .sent_to(Channel::slot(timeslot, 9))
            .whole(&[]);
        let pdus = dissociate(&bits, Carriage::HalfSlot);
        let slots = resource(&pdus[0]).allocation.map(|a| a.slots);
        assert_eq!(slots, Some(1 << (timeslot - 1)));
    }
    let nowhere = Channel {
        timeslots: 0,
        ..Channel::slot(1, 9)
    };
    let bits = Sent::to(To::Ssi(1)).sent_to(nowhere).whole(&[]);
    let pdus = dissociate(&bits, Carriage::HalfSlot);
    assert_eq!(resource(&pdus[0]).allocation.map(|a| a.slots), Some(0));
}

#[test]
fn a_length_beyond_the_block_is_cut_and_said() {
    let mut bits = Sent::to(To::Ssi(1)).whole(&[1; 5]);
    // 58 octets in a block of 124 bits.
    bits[7..13].copy_from_slice(&[1, 1, 1, 0, 1, 0]);
    bits.resize(HALF, 1);
    let pdus = dissociate(&bits, Carriage::HalfSlot);
    assert_eq!(pdus.len(), 1);
    let found = resource(&pdus[0]);
    assert!(found.overruns);
    assert_eq!(found.sdu.len(), HALF - 43);
}

#[test]
fn a_length_shorter_than_the_header_costs_only_that_pdu() {
    let mut bits = pack(&[(0, 7), (3, 6), (1, 3), (0, 8)]);
    assert_eq!(bits.len(), 24);
    bits.extend(Sent::to(To::Ssi(2)).whole(&[1, 1]));
    let pdus = dissociate(&bits, Carriage::HalfSlot);
    assert_eq!(pdus[0], Pdu::Unreadable);
    assert_eq!(resource(&pdus[1]).sdu, [1, 1]);
}

#[test]
fn reserved_lengths_end_the_block() {
    for length in [0, 59, 60, 61] {
        let mut bits = pack(&[(0, 7), (length, 6), (1, 3), (5, 24), (0, 3)]);
        bits.resize(HALF, 0);
        assert_eq!(dissociate(&bits, Carriage::HalfSlot), [Pdu::Unreadable]);
    }
}

#[test]
fn fill_bits_are_a_one_and_zeros() {
    for zeros in 0..20 {
        let mut bits = pack(&[(1, 2), (0, 1), (1, 1), (0b10110, 5), (1, 1)]);
        bits.resize(bits.len() + zeros + 6, 0);
        let pdus = dissociate(&bits, Carriage::HalfSlot);
        assert_eq!(pdus[0], Pdu::Fragment(&[1, 0, 1, 1, 0]));
    }
    // Announced, but there is no 1: nothing is left.
    let mut bits = pack(&[(1, 2), (0, 1), (1, 1)]);
    bits.resize(40, 0);
    assert_eq!(dissociate(&bits, Carriage::HalfSlot), [Pdu::Fragment(&[])]);
}

#[test]
fn an_encrypted_header_keeps_its_clear_parts_and_hides_the_rest() {
    let sent = Sent::to(To::SsiMarker(0x12_3456, 9))
        .encrypted()
        .sent_to(Channel::slot(2, 100));
    let bits = sent.whole(&[1; 12]);
    let pdus = dissociate(&bits, Carriage::HalfSlot);
    let found = resource(&pdus[0]);
    assert!(found.encryption.is_encrypted());
    // The marker is never encrypted: EN 300 392-7 clause 4.2.6.
    assert_eq!(found.address.usage_marker, Some(9));
    assert!(found.allocates && found.allocation.is_none());
    let Some(Target::Subscriber(who)) = found.address.target else {
        panic!("{found:?}")
    };
    assert_eq!(who.ssi(), None);
    assert_eq!(who.to_string(), "hidden:123456");
    // The reserved value 1 is not taken for clear.
    assert!(EncryptionMode(1).is_encrypted());
}

#[test]
fn small_markers_do_not_mark_traffic() {
    for marker in 0..8 {
        let bits = Sent::to(To::SsiMarker(1, marker)).whole(&[]);
        let pdus = dissociate(&bits, Carriage::HalfSlot);
        let found = resource(&pdus[0]).address.usage_marker;
        assert_eq!(
            found.is_some(),
            matches!(Usage::from_marker(marker as u8), Usage::Traffic(_))
        );
    }
}

#[test]
fn less_than_sixteen_bits_hold_nothing() {
    assert!(dissociate(&[0; 15], Carriage::HalfSlot).is_empty());
    assert!(dissociate(&[], Carriage::FullSlot).is_empty());
}
