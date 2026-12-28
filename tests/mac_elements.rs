//! Reading fields and optional elements: annex E.1.1 of EN 300 392-2.

mod support;

use support::rng;
use support::tx::messages::pack;
use support::tx::random_bits;
use tetra::mac::bits::{BitReader, Short, number, octets};
use tetra::mac::elements::{Element, Field, Optional};

#[test]
fn the_highest_bit_comes_first() {
    let mut r = BitReader::new(&[1, 0, 0, 1, 1, 0, 1]);
    assert_eq!(r.take(4), Ok(0b1001));
    assert_eq!(r.flag(), Ok(true));
    assert_eq!(r.rest(), [0, 1]);
    assert_eq!(number(&[1, 1, 0]), 6);
    assert_eq!(octets(&pack(&[(0xA5, 8), (3, 2)])), [0xA5]);
}

#[test]
fn a_field_that_is_cut_off_stays_unread() {
    let mut r = BitReader::new(&[1, 0, 1]);
    assert_eq!(r.take(4), Err(Short));
    assert_eq!(r.take(3), Ok(5));
    assert_eq!(r.flag(), Err(Short));
    assert_eq!(r.take(0), Ok(0));
}

const FIELDS: [Field; 3] = [Field::Bits(6), Field::Party, Field::Bits(4)];

#[test]
fn every_combination_of_presence_bits_is_read() {
    let values = [
        pack(&[(0b10_1101, 6)]),
        pack(&[(1, 2), (0xABCDEF, 24)]),
        pack(&[(9, 4)]),
    ];
    // No optional elements at all: only the O-bit.
    let mut r = BitReader::new(&[0, 1, 1]);
    let found = Optional::read(&mut r, &FIELDS);
    assert_eq!(found.fields, [None; 3]);
    assert!(!found.truncated);
    assert_eq!(r.left(), 2, "the O-bit was the end");

    for present in 0..8_u8 {
        for others in 0..3 {
            let mut bits = vec![1];
            for (index, value) in values.iter().enumerate() {
                let there = present >> index & 1;
                bits.push(there);
                if there == 1 {
                    bits.extend(value);
                }
            }
            for id in 0..others {
                bits.extend(pack(&[(1, 1), (id + 4, 4), (5, 11), (id + 17, 5)]));
            }
            bits.push(0);
            bits.extend([1, 0, 1]);
            let mut r = BitReader::new(&bits);
            let found = Optional::read(&mut r, &FIELDS);
            assert!(!found.truncated);
            assert_eq!(r.left(), 3, "{present:03b} with {others}");
            for (index, value) in values.iter().enumerate() {
                let expected = (present >> index & 1 == 1).then_some(value.as_slice());
                assert_eq!(found.fields[index], expected);
            }
            let ids: Vec<u8> = found.elements.iter().map(|e| e.id).collect();
            assert_eq!(ids, (4..4 + others as u8).collect::<Vec<_>>());
            for (n, element) in found.elements.iter().enumerate() {
                assert_eq!(number(element.bits), n as u32 + 17);
            }
        }
    }
}

#[test]
fn an_unknown_element_is_kept_and_stepped_over() {
    let bits = pack(&[
        (1, 1),
        (1, 1),
        (14, 4),
        (9, 11),
        (0x155, 9),
        (1, 1),
        (3, 4),
        (2, 11),
        (2, 2),
        (0, 1),
    ]);
    let found = Optional::read(&mut BitReader::new(&bits), &[]);
    assert_eq!(
        found.elements[0],
        Element {
            id: 14,
            bits: &pack(&[(0x155, 9)])
        }
    );
    assert_eq!(found.element(3).map(|e| number(e.rest())), Some(2));
    assert!(!found.truncated);
}

#[test]
fn an_address_with_its_network_is_longer() {
    let bits = pack(&[
        (1, 1),
        (0, 1),
        (1, 1),
        (2, 2),
        (77, 24),
        (5, 24),
        (1, 1),
        (6, 4),
        (0, 1),
    ]);
    let found = Optional::read(&mut BitReader::new(&bits), &FIELDS);
    assert_eq!(found.fields[1].map(<[u8]>::len), Some(50));
    assert_eq!(found.value(2), Some(6));
    // Type 0 is not allowed here, and what follows cannot be found.
    let bits = pack(&[(1, 1), (0, 1), (1, 1), (0, 2), (77, 24)]);
    let found = Optional::read(&mut BitReader::new(&bits), &FIELDS);
    assert!(found.truncated && found.fields[1].is_none());
}

#[test]
fn what_came_before_the_end_is_kept() {
    let bits = pack(&[
        (1, 1),
        (1, 1),
        (33, 6),
        (0, 1),
        (1, 1),
        (9, 4),
        (1, 1),
        (7, 4),
        (4, 11),
        (15, 4),
        (0, 1),
    ]);
    for len in 0..bits.len() {
        let found = Optional::read(&mut BitReader::new(&bits[..len]), &FIELDS);
        assert!(found.truncated, "{len}");
        assert_eq!(found.value(0), (len >= 8).then_some(33), "{len}");
        assert_eq!(found.value(2), (len >= 14).then_some(9), "{len}");
        assert_eq!(found.elements.len(), usize::from(len >= 34), "{len}");
    }
    let found = Optional::read(&mut BitReader::new(&bits), &FIELDS);
    assert!(!found.truncated);
}

#[test]
fn a_length_of_zero_or_beyond_the_end_stops_the_reading() {
    for length in [0, 200] {
        let bits = pack(&[(1, 1), (1, 1), (7, 4), (length, 11), (0, 40)]);
        let found = Optional::read(&mut BitReader::new(&bits), &[]);
        assert!(found.truncated && found.elements.is_empty());
    }
}

#[test]
fn messages_without_an_m_bit_end_after_their_fields() {
    let bits = pack(&[(1, 1), (1, 1), (3, 6), (0, 1), (0, 1), (1, 1)]);
    let mut r = BitReader::new(&bits);
    let found = Optional::without_m_bit(&mut r, &FIELDS);
    assert_eq!(found.value(0), Some(3));
    assert_eq!(r.left(), 1);
}

#[test]
fn random_bits_never_give_more_than_they_hold() {
    let mut random = rng(5);
    for len in 0..300 {
        let bits = random_bits(&mut random, len);
        let found = Optional::read(&mut BitReader::new(&bits), &FIELDS);
        let used: usize = found.elements.iter().map(|e| e.bits.len() + 16).sum();
        assert!(used <= len);
    }
}
