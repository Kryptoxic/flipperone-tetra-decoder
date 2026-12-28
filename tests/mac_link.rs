//! The link layer and the MLE: EN 300 392-2 clauses 21.2, 18 and annex C.

mod support;

use support::rng;
use support::tx::messages::{check_sequence, checked_data, data, options, pack, udata};
use support::tx::random_bits;
use tetra::mac::bits::{Short, number};
use tetra::mac::llc::{self, Llc};
use tetra::mac::mle::{Load, Mle, NetworkTime, network_of};
use tetra::mac::pdu::Extension;

/// Tables 21.4 to 21.11.
#[test]
fn the_basic_link_in_its_four_forms() {
    let sdu: &[u8] = &[1, 1, 0];
    let cases = [
        (vec![(0, 4), (1, 1), (0, 1)], Some(true), Some(false)),
        (vec![(1, 4), (1, 1)], None, Some(true)),
        (vec![(2, 4)], None, None),
        (vec![(3, 4), (0, 1)], Some(false), None),
    ];
    for (header, acknowledges, number) in cases {
        let expected = Ok(Llc::Basic {
            acknowledges,
            number,
            sdu,
        });
        let mut bits = pack(&header);
        bits.extend(sdu);
        assert_eq!(Llc::parse(&bits), expected);
        // The same with a check sequence: the type is 4 more.
        bits[1] = 1;
        bits.extend(check_sequence(sdu));
        assert_eq!(Llc::parse(&bits), expected);
        for index in 4..bits.len() {
            let mut damaged = bits.clone();
            damaged[index] ^= 1;
            let found = Llc::parse(&damaged);
            // Only N(R) and N(S) are not protected.
            let unprotected = index < bits.len() - 32 - sdu.len();
            assert_eq!(found == Ok(Llc::Damaged), !unprotected, "bit {index}");
        }
    }
}

#[test]
fn the_other_links_are_named_and_not_read() {
    for kind in 8..16 {
        let bits = pack(&[(kind, 4), (0, 20)]);
        let expected = if kind <= 12 {
            Llc::Advanced
        } else {
            Llc::Control
        };
        assert_eq!(Llc::parse(&bits), Ok(expected));
    }
    assert_eq!(Llc::parse(&[0, 0, 0]), Err(Short));
    // Too short for its check sequence.
    assert_eq!(Llc::parse(&pack(&[(6, 4), (0, 31)])), Err(Short));
}

/// Annex C, against a second implementation that follows its text word for word.
#[test]
fn the_check_sequence_is_that_of_annex_c() {
    // From 32 bits on it is the CRC-32 of BZIP2. Its value for "123456789" is well known.
    let digits: Vec<u8> = b"123456789"
        .iter()
        .flat_map(|&c| pack(&[(c.into(), 8)]))
        .collect();
    assert_eq!(llc::check_sequence(&digits), 0xFC89_1918);
    let mut random = rng(3);
    for len in 0..200 {
        let message = random_bits(&mut random, len);
        assert_eq!(
            llc::check_sequence(&message),
            number(&check_sequence(&message)),
            "{len} bits"
        );
        assert!(matches!(
            Llc::parse(&checked_data(1, &message)),
            Ok(Llc::Basic { sdu, .. }) if sdu == message
        ));
    }
    assert_eq!(udata(&[1]), [0, 0, 1, 0, 1]);
    assert_eq!(data(1, &[]), [0, 0, 0, 1, 1]);
}

/// Table 18.87.
#[test]
fn table_18_87_protocols() {
    let with = |value: u64| pack(&[(value, 3), (0b101, 3)]);
    assert_eq!(Mle::parse(&with(1)), Ok(Mle::Mobility(&[1, 0, 1])));
    assert_eq!(Mle::parse(&with(2)), Ok(Mle::CallControl(&[1, 0, 1])));
    assert_eq!(Mle::parse(&with(4)), Ok(Mle::PacketData));
    assert_eq!(Mle::parse(&with(5)), Ok(Mle::Other(5)));
    assert_eq!(Mle::parse(&with(6)), Ok(Mle::Management));
    for reserved in [0, 3, 7] {
        assert_eq!(
            Mle::parse(&with(reserved)),
            Ok(Mle::Reserved(reserved as u8))
        );
    }
}

/// Tables E.19 and E.20.
#[test]
fn table_18_1_a_new_cell_can_carry_a_mobility_message() {
    let alone = pack(&[(5, 3), (0, 3), (1, 2), (0, 1)]);
    assert_eq!(Mle::parse(&alone), Ok(Mle::Other(0)));
    let carrying = [alone, pack(&[(5, 4), (0, 3), (0, 1)])].concat();
    assert_eq!(
        Mle::parse(&carrying),
        Ok(Mle::Mobility(&[0, 1, 0, 1, 0, 0, 0, 0]))
    );
}

/// The 48 bits of table 18.100.
fn clock(steps: u64, west: u64, quarters: u64, year: u64) -> Vec<u8> {
    pack(&[
        (steps, 24),
        (west, 1),
        (quarters, 6),
        (year, 6),
        (0x7FF, 11),
    ])
}

fn broadcast(clock: Option<Vec<u8>>, neighbours: Option<&[Vec<u8>]>) -> Vec<u8> {
    let mut bits = pack(&[(5, 3), (2, 3), (0, 16), (2, 2)]);
    let count = neighbours.map(|n| pack(&[(n.len() as u64, 3)]));
    let mut optional = options(&[clock, count], &[]);
    if optional.len() > 1 {
        // Messages of the MLE have no M-bit: annex E.
        optional.pop();
    }
    bits.extend(optional);
    bits.extend(neighbours.unwrap_or_default().concat());
    bits
}

/// Tables 18.2 and 18.64.
#[test]
fn table_18_2_neighbours() {
    let short = pack(&[(3, 5), (1, 2), (1, 1), (3, 2), (3700, 12), (0, 1)]);
    let mut long = pack(&[(4, 5), (0, 2), (0, 1), (0, 2), (20, 12), (1, 1)]);
    // Carrier extension, no MCC, MNC, LA, and none of the other six.
    long.extend(pack(&[(1, 1), (4, 4), (1, 2), (2, 3), (0, 1), (0, 1)]));
    long.extend(pack(&[(1, 1), (77, 14), (1, 1), (4242, 14), (0, 6)]));
    let bits = broadcast(None, Some(&[short, long]));
    let Ok(Mle::Broadcast(found)) = Mle::parse(&bits) else {
        panic!()
    };
    assert_eq!(
        (found.load, found.time, found.truncated),
        (Load::Medium, None, false)
    );
    let neighbours = found.neighbours.expect("told");
    let [near, far] = neighbours[..] else {
        panic!("{neighbours:?}")
    };
    assert_eq!(
        (near.id, near.synchronised, near.load),
        (3, true, Load::High)
    );
    assert_eq!((near.main_carrier, near.extension), (3700, None));
    // What is not told is the same as here.
    assert_eq!(network_of(&near, (901, 9999)), (901, 9999));
    assert_eq!(network_of(&far, (901, 9999)), (901, 77));
    assert_eq!(far.location_area, Some(4242));
    assert_eq!(
        far.extension,
        Some(Extension {
            band: 4,
            offset: 1,
            duplex_spacing: 2,
            reverse: false
        })
    );
    // One that is cut off is left out, and the message says so.
    let Ok(Mle::Broadcast(found)) = Mle::parse(&bits[..bits.len() - 3]) else {
        panic!()
    };
    assert!(found.truncated);
    assert_eq!(found.neighbours.map(|n| n.len()), Some(1));
}

fn time_of(steps: u64, west: u64, quarters: u64, year: u64) -> Option<NetworkTime> {
    let bits = broadcast(Some(clock(steps, west, quarters, year)), None);
    match Mle::parse(&bits) {
        Ok(Mle::Broadcast(found)) => found.time,
        other => panic!("{other:?}"),
    }
}

/// Table 18.100.
#[test]
fn table_18_100_network_time() {
    // 2026-12-27 10:20:30 UTC is day 360 of the year, counted from 0.
    let second = 360 * 86_400 + 10 * 3_600 + 20 * 60 + 30;
    let time = time_of(second / 2, 0, 4, 26).expect("valid");
    assert_eq!(time.year, 2026);
    assert_eq!(u64::from(time.second_of_year), second);
    assert_eq!(time.local_offset_minutes, Some(60));
    assert_eq!(time.unix_seconds(), 1_798_366_830);
    assert_eq!(
        time_of(0, 1, 14, 24).and_then(|t| t.local_offset_minutes),
        Some(-210)
    );
}

#[test]
fn an_invalid_time_is_no_time() {
    assert_eq!(time_of(0xFF_FFFF, 0, 0, 26), None);
    assert_eq!(time_of(0xF1_42FF, 0, 0, 24), None);
    assert_eq!(time_of(0, 0, 0, 0x3F), None);
    // The last second of a leap year does not exist in other years.
    let last = 366 * 86_400 / 2 - 1;
    assert!(time_of(last, 0, 0, 24).is_some());
    assert_eq!(time_of(last, 0, 0, 25), None);
    // An invalid offset says nothing against the rest.
    assert_eq!(
        time_of(0, 0, 0x3F, 26).map(|t| t.local_offset_minutes),
        Some(None)
    );
}
