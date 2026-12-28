//! Which logical channels a burst carries, case by case, after EN 300 392-2 V3.8.1.

mod support;

use support::air::{burst, time_of};
use support::rng;
use support::tx::coding::{Cell, null_pdu, scramble, sync_block, sync_pdu};
use support::tx::{NormalSequence, normal_burst, random_bits, sync_burst};
use tetra::lower_mac::channels::Usage;
use tetra::lower_mac::downlink::{Channel, Decoded, Downlink, Identity};

const CELL: Cell = Cell {
    mcc: 901,
    mnc: 9999,
    colour: 12,
};
/// Header 3 of the ACCESS-ASSIGN PDU: both fields are usage markers.
const MARKERS: u8 = 3;
/// Slots since the network's count began: timeslot 2 of frame 5, and of frame 18.
const FRAME_5: usize = 17;
const FRAME_18: usize = 69;

fn half(seed: u64) -> Vec<u8> {
    null_pdu(&random_bits(&mut rng(seed), 108))
}

fn full(seed: u64) -> Vec<u8> {
    null_pdu(&random_bits(&mut rng(seed), 252))
}

fn speech(seed: u64) -> Vec<u8> {
    random_bits(&mut rng(seed), 432)
}

fn on_air(bits: &[u8]) -> Vec<u8> {
    scramble(bits, &CELL.extended_colour_code())
}

fn whole(coded: &[u8], access: &[u8]) -> Vec<u8> {
    normal_burst(&coded[..216], access, NormalSequence::One, &coded[216..])
}

fn split(first: &[u8], second: &[u8], access: &[u8]) -> Vec<u8> {
    normal_burst(first, access, NormalSequence::Two, second)
}

fn synchronisation(cell: Cell, slot: usize) -> Vec<u8> {
    let pdu = sync_pdu(cell, slot % 4 + 1, slot / 4 % 18 + 1, slot / 72 % 60 + 1);
    sync_burst(
        &sync_block(&pdu),
        &cell.access_assign(0, 0, 0),
        &cell.half_slot(&half(1)),
    )
}

fn decode(downlink: &mut Downlink, bits: &[u8], slot: usize) -> Vec<Decoded> {
    let time = time_of(slot);
    downlink.decode(&burst(bits, time), time, true)
}

/// A decoder that has read a BSCH.
fn tuned() -> Downlink {
    let mut downlink = Downlink::new();
    decode(&mut downlink, &synchronisation(CELL, 71), 71);
    assert!(downlink.identity().is_some());
    downlink
}

/// The channels with the verdict of their checks.
fn channels(blocks: &[Decoded]) -> Vec<(Channel, Option<bool>)> {
    blocks.iter().map(|b| (b.channel, b.check())).collect()
}

fn bits(block: &Decoded) -> &[u8] {
    block.block.type1_bits.as_deref().expect("decoded")
}

const GOOD_AACH: (Channel, Option<bool>) = (Channel::Aach, Some(true));

#[test]
fn nothing_is_read_before_the_cell_is_known() {
    let mut downlink = Downlink::new();
    let slot = whole(&CELL.full_slot(&full(1)), &CELL.access_assign(0, 0, 0));
    assert_eq!(decode(&mut downlink, &slot, 0), []);
}

#[test]
fn a_synchronisation_burst_is_bsch_aach_and_a_half_slot() {
    // In frame 18 where it belongs, and somewhere else, where it counts as much.
    for slot in [71, 20, 33] {
        let mut downlink = Downlink::new();
        let blocks = decode(&mut downlink, &synchronisation(CELL, slot), slot);
        assert_eq!(
            channels(&blocks),
            [
                (Channel::Bsch, Some(true)),
                GOOD_AACH,
                (Channel::SchHd, Some(true))
            ]
        );
        assert_eq!(bits(&blocks[2]), half(1));
        let expected = Identity {
            mcc: 901,
            mnc: 9999,
            colour_code: 12,
        };
        assert_eq!(downlink.identity(), Some(&expected));
    }
}

#[test]
fn sequence_n_without_traffic_is_a_full_slot_of_signalling() {
    for (header, marker, usage) in [
        (0, 40, Usage::CommonControl),
        (3, 0, Usage::Unallocated),
        (1, 1, Usage::AssignedControl),
        (2, 3, Usage::CommonAndAssignedControl),
    ] {
        let access = CELL.access_assign(header, marker, 0);
        let slot = whole(&CELL.full_slot(&full(2)), &access);
        let blocks = decode(&mut tuned(), &slot, FRAME_5);
        assert_eq!(channels(&blocks), [GOOD_AACH, (Channel::SchF, Some(true))]);
        assert_eq!(blocks[0].usage, Some(usage));
        assert_eq!(bits(&blocks[1]), full(2));
    }
}

#[test]
fn sequence_n_with_traffic_is_speech() {
    let slot = whole(&on_air(&speech(3)), &CELL.access_assign(MARKERS, 9, 9));
    let blocks = decode(&mut tuned(), &slot, FRAME_5);
    assert_eq!(channels(&blocks), [GOOD_AACH, (Channel::Traffic, None)]);
    assert_eq!(blocks[1].usage, Some(Usage::Traffic(9)));
    assert_eq!(blocks[1].block.type4_bits.to_hard(), speech(3));
    assert!(blocks[1].block.type4_bits.is_soft());
}

#[test]
fn frame_18_never_carries_traffic_whatever_the_aach_seems_to_say() {
    let access = CELL.access_assign(MARKERS, 9, 0);
    let mut downlink = tuned();
    let slot = whole(&on_air(&speech(3)), &access);
    decode(&mut downlink, &slot, FRAME_18 - 4);
    let slot = whole(&CELL.full_slot(&full(4)), &access);
    let blocks = decode(&mut downlink, &slot, FRAME_18);
    assert_eq!(channels(&blocks), [GOOD_AACH, (Channel::SchF, Some(true))]);
    // The marker there tells whose the timeslot is, not what is in it.
    assert_eq!(blocks[0].usage, None);

    let slot = split(
        &CELL.half_slot(&half(5)),
        &CELL.half_slot(&half(6)),
        &access,
    );
    let blocks = decode(&mut downlink, &slot, FRAME_18);
    assert_eq!(
        channels(&blocks),
        [
            GOOD_AACH,
            (Channel::SchHd, Some(true)),
            (Channel::SchHd, Some(true))
        ]
    );
    // And afterwards the call goes on, even if its marker cannot be read at once.
    let slot = whole(&on_air(&speech(7)), &random_bits(&mut rng(8), 30));
    let blocks = decode(&mut downlink, &slot, FRAME_18 + 4);
    assert_eq!(blocks[1].channel, Channel::Traffic);
}

#[test]
fn sequence_p_without_traffic_is_two_half_slots() {
    let access = CELL.access_assign(MARKERS, 0, 0);
    let slot = split(
        &CELL.half_slot(&half(5)),
        &CELL.half_slot(&half(6)),
        &access,
    );
    let blocks = decode(&mut tuned(), &slot, FRAME_5);
    assert_eq!(
        channels(&blocks),
        [
            GOOD_AACH,
            (Channel::SchHd, Some(true)),
            (Channel::SchHd, Some(true))
        ]
    );
    assert_eq!(
        (bits(&blocks[1]), bits(&blocks[2])),
        (&half(5)[..], &half(6)[..])
    );
}

#[test]
fn sequence_p_with_traffic_is_stolen_signalling() {
    let access = CELL.access_assign(MARKERS, 9, 9);
    // Both halves.
    let slot = split(
        &CELL.half_slot(&half(5)),
        &CELL.half_slot(&half(6)),
        &access,
    );
    let blocks = decode(&mut tuned(), &slot, FRAME_5);
    assert_eq!(
        channels(&blocks),
        [
            GOOD_AACH,
            (Channel::Stch, Some(true)),
            (Channel::Stch, Some(true))
        ]
    );
    // Only the first, and speech goes on in the second.
    let rest = &speech(7)[..216];
    let slot = split(&CELL.half_slot(&half(5)), &on_air(rest), &access);
    let blocks = decode(&mut tuned(), &slot, FRAME_5);
    assert_eq!(
        channels(&blocks),
        [
            GOOD_AACH,
            (Channel::Stch, Some(true)),
            (Channel::HalfTraffic, None)
        ]
    );
    assert_eq!(blocks[2].block.type4_bits.to_hard(), rest);
    assert_eq!(blocks[2].usage, Some(Usage::Traffic(9)));
}

#[test]
fn a_failed_block_is_handed_on_and_marked() {
    let mut coded = CELL.full_slot(&full(4));
    for bit in coded.iter_mut().step_by(3) {
        *bit ^= 1;
    }
    let slot = whole(&coded, &CELL.access_assign(0, 0, 0));
    let blocks = decode(&mut tuned(), &slot, FRAME_5);
    assert_eq!(channels(&blocks), [GOOD_AACH, (Channel::SchF, Some(false))]);
}

#[test]
fn the_last_known_use_stands_for_a_limited_time() {
    // Thirty random bits that are far from any codeword.
    let unreadable: Vec<u8> = {
        let mut noise = rng(11);
        loop {
            let tried = random_bits(&mut noise, 30);
            let slot = whole(&on_air(&speech(3)), &tried);
            let blocks = decode(&mut tuned(), &slot, FRAME_5);
            if blocks[0].check() == Some(false) {
                break tried;
            }
        }
    };
    let mut downlink = tuned();
    let known = whole(&on_air(&speech(3)), &CELL.access_assign(MARKERS, 9, 9));
    let first = 72 + 1;
    decode(&mut downlink, &known, first);
    let damaged = whole(&on_air(&speech(4)), &unreadable);
    for frames in 1..=6 {
        let blocks = decode(&mut downlink, &damaged, first + 4 * frames);
        assert_eq!(blocks[1].channel, Channel::Traffic, "{frames} frames");
    }
    // Another timeslot has nothing to do with it.
    let blocks = decode(&mut downlink, &damaged, first + 5);
    assert_eq!(channels(&blocks)[1], (Channel::SchF, Some(false)));
    let blocks = decode(&mut downlink, &damaged, first + 4 * 7);
    assert_eq!(channels(&blocks)[1], (Channel::SchF, Some(false)));

    // While it stands, signalling that passes its check is believed all the same.
    decode(&mut downlink, &known, first);
    let released = whole(&CELL.full_slot(&full(9)), &unreadable);
    let blocks = decode(&mut downlink, &released, first + 4);
    assert_eq!(channels(&blocks)[1], (Channel::SchF, Some(true)));
}

#[test]
fn a_slot_without_a_training_sequence_is_a_lost_frame_of_the_call() {
    let nothing = vec![0; 510];
    let mut downlink = tuned();
    let blocks = decode(&mut downlink, &nothing, FRAME_5);
    assert_eq!(channels(&blocks), [(Channel::Unknown, None)]);

    let known = whole(&on_air(&speech(3)), &CELL.access_assign(MARKERS, 9, 9));
    decode(&mut downlink, &known, FRAME_5);
    let blocks = decode(&mut downlink, &nothing, FRAME_5 + 4);
    assert_eq!(channels(&blocks), [(Channel::Traffic, None)]);
    assert_eq!(blocks[0].usage, Some(Usage::Traffic(9)));
}

#[test]
fn while_the_frame_is_unknown_only_what_passes_its_check_is_believed() {
    let mut downlink = tuned();
    let time = time_of(FRAME_5);
    let access = CELL.access_assign(MARKERS, 9, 9);
    // This might as well be frame 18.
    let slot = burst(&whole(&on_air(&speech(3)), &access), time);
    let blocks = downlink.decode(&slot, time, false);
    assert_eq!(channels(&blocks)[1], (Channel::Unknown, None));
    let slot = burst(&whole(&CELL.full_slot(&full(4)), &access), time);
    let blocks = downlink.decode(&slot, time, false);
    assert_eq!(channels(&blocks)[1], (Channel::SchF, Some(true)));
}

#[test]
fn another_cell_heard_once_changes_nothing() {
    let other = Cell { colour: 13, ..CELL };
    let mut downlink = tuned();
    let blocks = decode(&mut downlink, &synchronisation(other, 143), 143);
    assert_eq!(blocks[0].check(), Some(true));
    assert_eq!(blocks[2].check(), Some(false), "it is not ours");
    assert_eq!(
        (downlink.foreign(), downlink.identity().unwrap().colour_code),
        (1, 12)
    );
    let slot = whole(&CELL.full_slot(&full(2)), &CELL.access_assign(0, 0, 0));
    assert_eq!(decode(&mut downlink, &slot, 144)[1].check(), Some(true));

    // Ours in between clears the doubt. Twice in a row replaces it.
    decode(&mut downlink, &synchronisation(CELL, 214), 214);
    decode(&mut downlink, &synchronisation(other, 285), 285);
    assert_eq!(downlink.identity().unwrap().colour_code, 12);
    let blocks = decode(&mut downlink, &synchronisation(other, 360), 360);
    assert_eq!(downlink.identity().unwrap().colour_code, 13);
    assert_eq!(blocks[2].check(), Some(true));
}

#[test]
fn a_slot_whose_training_sequence_is_damaged_is_not_given_up() {
    let mut slot = whole(&CELL.full_slot(&full(4)), &CELL.access_assign(0, 0, 0));
    for place in [246, 251, 257, 262] {
        slot[place] ^= 1;
    }
    let time = time_of(FRAME_5);
    let mut damaged = burst(&slot, time);
    assert_eq!(damaged.burst_type, tetra::phy::burst::BurstType::Unknown);
    for place in [246, 251, 257, 262] {
        damaged.soft[place] /= 3;
    }
    let blocks = tuned().decode(&damaged, time, true);
    assert_eq!(channels(&blocks), [GOOD_AACH, (Channel::SchF, Some(true))]);
}
