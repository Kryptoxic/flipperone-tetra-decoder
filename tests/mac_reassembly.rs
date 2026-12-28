//! Messages in pieces: EN 300 392-2 clause 23.4.3.1.

use tetra::mac::pdu::{Address, Carriage, EncryptionMode, Length, Resource};
use tetra::mac::reassembly::{Discarded, LONGEST, PATIENCE, Reassembly, Tally};

const SLOT: Carriage = Carriage::FullSlot;

fn first(sdu: &[u8]) -> Resource<'_> {
    Resource {
        encryption: EncryptionMode(0),
        random_access: false,
        length: Length::Fragmented,
        address: Address::default(),
        allocates: false,
        allocation: None,
        sdu,
        overruns: false,
    }
}

fn discarded(tally: Tally) -> Discarded {
    tally.discarded
}

#[test]
fn pieces_in_one_timeslot_make_a_message() {
    let mut pieces = Reassembly::default();
    pieces.begin(2, SLOT, &first(&[1, 0]), "a");
    pieces.slot_over(2);
    // Another timeslot does not disturb it.
    pieces.begin(3, SLOT, &first(&[0]), "b");
    pieces.slot_over(3);
    pieces.extend(2, SLOT, &[1, 1]);
    pieces.slot_over(2);
    let whole = pieces.finish(2, SLOT, &[0]).expect("whole");
    assert_eq!((whole.head, whole.bits), ("a", vec![1, 0, 1, 1, 0]));
    assert!(pieces.finish(2, SLOT, &[0]).is_none());
    let tally = pieces.tally();
    assert_eq!((tally.complete, tally.orphans), (1, 1));
    assert_eq!(discarded(tally), Discarded::default());
}

#[test]
fn a_new_message_replaces_the_one_before() {
    let mut pieces = Reassembly::default();
    pieces.begin(1, SLOT, &first(&[1]), "a");
    pieces.begin(1, SLOT, &first(&[0]), "b");
    assert_eq!(pieces.finish(1, SLOT, &[]).map(|p| p.head), Some("b"));
    assert_eq!(pieces.tally().discarded.replaced, 1);
}

#[test]
fn a_damaged_block_ends_a_message() {
    let mut pieces = Reassembly::default();
    pieces.begin(1, SLOT, &first(&[1]), ());
    pieces.damaged(1, SLOT);
    pieces.damaged(1, SLOT);
    assert!(pieces.finish(1, SLOT, &[]).is_none());
    assert_eq!(pieces.tally().discarded.damaged, 1);
}

#[test]
fn a_message_without_pieces_for_too_long_is_given_up() {
    let mut pieces = Reassembly::default();
    for quiet in [PATIENCE - 1, PATIENCE] {
        pieces.begin(1, SLOT, &first(&[1]), ());
        pieces.slot_over(1);
        for _ in 0..quiet {
            pieces.slot_over(1);
        }
        assert_eq!(pieces.finish(1, SLOT, &[]).is_some(), quiet < PATIENCE);
        pieces.slot_over(1);
    }
    assert_eq!(pieces.tally().discarded.late, 1);
}

#[test]
fn a_message_must_not_grow_too_long() {
    let mut pieces = Reassembly::default();
    let half = vec![1; LONGEST / 2];
    pieces.begin(1, SLOT, &first(&half), ());
    assert_eq!(
        pieces.finish(1, SLOT, &half).map(|p| p.bits.len()),
        Some(LONGEST)
    );
    pieces.begin(1, SLOT, &first(&half), ());
    pieces.extend(1, SLOT, &half);
    assert!(pieces.finish(1, SLOT, &[1]).is_none());
    assert_eq!(pieces.tally().discarded.too_long, 1);
}

#[test]
fn a_stolen_message_ends_in_the_other_half_of_its_slot() {
    let mut pieces = Reassembly::default();
    pieces.begin(1, Carriage::Stolen, &first(&[1]), ());
    // The normal channel of the same timeslot is another one.
    assert!(pieces.finish(1, SLOT, &[]).is_none());
    assert!(pieces.finish(1, Carriage::Stolen, &[1]).is_some());
    pieces.slot_over(1);
    pieces.begin(1, Carriage::Stolen, &first(&[1]), ());
    pieces.slot_over(1);
    assert!(pieces.finish(1, Carriage::Stolen, &[1]).is_none());
    assert_eq!(pieces.tally().discarded.late, 1);
}

#[test]
fn nothing_survives_the_loss_of_the_carrier() {
    let mut pieces = Reassembly::default();
    pieces.begin(1, SLOT, &first(&[1]), ());
    pieces.begin(4, SLOT, &first(&[1]), ());
    pieces.forget();
    assert_eq!(pieces.encryption(1, SLOT), None);
    assert_eq!(pieces.tally().discarded.late, 2);
}
