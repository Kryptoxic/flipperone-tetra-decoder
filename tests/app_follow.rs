// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/app/trunk/tests.rs, and adapted.
//! Which call to follow, and where to tune.
//!
//! The first part are the tests that came with the rules. They ran on another kind of call record,
//! so their inputs are written anew. What they expect is unchanged but for this:
//!
//! - A call without a talker is not skipped. Whether there is speech, the slot itself tells, and
//!   for a call that was joined late nobody has said who talks.
//! - A carrier alone is received beside the centre and not in it.
//! - What was about waiting after a call, and about the radio's answers, is gone together with the
//!   loop it belonged to. Calls that ended are not offered any more, and every block says where
//!   the radio was tuned.
//! - When the channel of a call is given away, the session ends the call. Its tests are at the end.

mod support;

use std::time::Duration;

use support::follow::protocol;
use support::tx::messages::{Channel, Resource, To, call, udata};
use support::tx::script::{Script, at};
use support::tx::stories::{main_carrier, set_up};
use tetra::app::follow::{
    CENTRE_CLEARANCE_HZ, Follower, GroupFilter, HALF_CHANNEL_HZ, MOST_CARRIERS, Policy, SkipReason,
    TunePlan, TunePlanner, eligibility, group, select,
};
use tetra::decode::call::{Call, CallId, Place, Reception, is_same_carrier};
use tetra::lower_mac::downlink::Identity;
use tetra::mac::cmce::Reach;
use tetra::mac::pdu::{Allocation, Carriage, Direction, Extension, Pdu, dissociate};
use tetra::mac::subscriber::{Party, Subscriber};
use tetra::phy::frequency::FrequencyPlan;
use tetra::store::settings::Chase;

/// Band 3, 12.5 kHz up, 10 MHz duplex.
const CELL: FrequencyPlan = FrequencyPlan::new(3, 3600, 3, 0, false);

fn allocation(carrier: u16, extension: Option<Extension>) -> Allocation {
    Allocation {
        kind: 0,
        slots: 1,
        direction: Direction::Both,
        cell_change: false,
        carrier,
        extension,
    }
}

/// A clear call to group 100 in timeslot 3 of 390.0125 MHz.
fn record(id: u64) -> Call {
    Call {
        id: CallId(id),
        cell: Identity {
            mcc: 901,
            mnc: 9999,
            colour_code: 1,
        },
        number: Some(id as u16),
        reach: Some(Reach::Group),
        to: Some(Subscriber::Clear(100)),
        caller: None,
        talker: None,
        traffic: None,
        priority: None,
        air_encrypted: Some(false),
        end_to_end_encrypted: Some(false),
        place: Some(Place {
            hz: Some(390_012_500.0),
            slots: 0b0100,
            marker: None,
            reception: Reception::Within,
        }),
        since: Duration::ZERO,
        resumes: None,
    }
}

fn at_hz(id: u64, hz: u64) -> Call {
    let mut call = record(id);
    call.place.as_mut().expect("there").hz = Some(hz as f64);
    call
}

fn to_group(id: u64, group: u32) -> Call {
    Call {
        to: Some(Subscriber::Clear(group)),
        ..record(id)
    }
}

// Where a call is.

#[test]
fn frequency_plan_uses_allocation_extended_fields_when_present() {
    let extension = Extension {
        band: 4,
        offset: 3,
        duplex_spacing: 0,
        reverse: false,
    };
    let plan = allocation(800, Some(extension)).plan(Some(&CELL));
    let plan = plan.expect("computable");
    assert_eq!(plan.downlink_hz(), Some(420_012_500.0));
}

#[test]
fn frequency_plan_falls_back_to_cell_baseline_when_allocation_has_no_band() {
    let plan = allocation(3600, None)
        .plan(Some(&CELL))
        .expect("computable");
    assert_eq!(plan.downlink_hz(), Some(390_012_500.0));
}

#[test]
fn frequency_plan_is_none_when_neither_allocation_nor_cell_gives_a_band() {
    assert_eq!(allocation(3600, None).plan(None), None);
}

#[test]
fn slots_are_converted_from_first_bit_first_to_a_mask() {
    for (on_air, mask) in [
        (0b1000, 0b0001),
        (0b0100, 0b0010),
        (0b0010, 0b0100),
        (0b0001, 0b1000),
        (0b1010, 0b0101),
        // To the common control channel. It has no timeslot, and gets none.
        (0b0000, 0b0000),
    ] {
        let channel = Channel {
            timeslots: on_air,
            ..Channel::slot(1, 3600)
        };
        let block = Resource::to(To::Ssi(100)).sent_to(channel).whole(&[]);
        let block = support::tx::messages::block(&[block], 268);
        let mut found = Vec::new();
        for pdu in dissociate(&block, Carriage::HalfSlot) {
            if let Pdu::Resource(resource) = pdu {
                found.extend(resource.allocation.map(|a| a.slots));
            }
        }
        assert_eq!(found, [mask], "{on_air:04b}");
    }
}

#[test]
fn a_call_sent_back_to_the_control_channel_has_no_channel() {
    let mut main = main_carrier();
    let back = Channel {
        timeslots: 0,
        ..Channel::slot(1, 3608)
    };
    let pdu = Resource::to(To::Ssi(4711))
        .sent_to(back)
        .whole(&udata(&call::setup(212, 1_234_567, false)));
    main.say(at(1, 2, 1), &[pdu]);
    let lines = protocol(&[main], at(1, 5, 1));
    let last = lines.last().expect("a call");
    assert!(
        last.starts_with("start #1") && last.ends_with("at nowhere"),
        "{last}"
    );
}

#[test]
fn same_carrier_within_tolerance_and_different_beyond_it() {
    let control = 390_012_500.0;
    assert!(is_same_carrier(control, control));
    assert!(is_same_carrier(control + 500.0, control));
    assert!(is_same_carrier(control - 1_000.0, control));
    assert!(!is_same_carrier(control + 25_000.0, control));
    assert!(!is_same_carrier(f64::NAN, control));
}

// Which one.

#[test]
fn talkgroup_filter_all_allows_everything() {
    assert!(GroupFilter::All.allows(Some(7)));
    assert!(GroupFilter::All.allows(None));
}

#[test]
fn talkgroup_filter_allow_is_an_explicit_only_these() {
    let filter = GroupFilter::Allow(vec![7, 9]);
    assert!(filter.allows(Some(7)));
    assert!(!filter.allows(Some(8)));
    assert!(!filter.allows(None));
}

#[test]
fn talkgroup_filter_block_excludes_listed_but_allows_unknown() {
    let filter = GroupFilter::Block(vec![7]);
    assert!(!filter.allows(Some(7)));
    assert!(filter.allows(Some(8)));
    assert!(filter.allows(None));
}

#[test]
fn select_follow_picks_a_followable_call_and_computes_its_target() {
    let calls = [record(1)];
    let policy = Policy::default();
    let chosen = select(&calls, &policy).expect("one followable call");
    assert_eq!(chosen.id, CallId(1));
    assert_eq!(eligibility(chosen, &policy), Ok(390_012_500.0));
    assert_eq!(group(chosen), Some(100));
}

#[test]
fn select_follow_skips_filtered_and_uncomputable_calls() {
    let policy = Policy {
        groups: GroupFilter::Allow(vec![100]),
        ..Policy::default()
    };
    let nowhere = Call {
        place: None,
        ..record(3)
    };
    assert_eq!(select(&[to_group(2, 999), nowhere], &policy), None);
}

#[test]
fn select_follow_prefers_higher_priority_deterministically() {
    let low = Call {
        priority: Some(1),
        ..record(1)
    };
    let high = Call {
        priority: Some(7),
        ..record(2)
    };
    let policy = Policy::default();
    let first = [low.clone(), high.clone()];
    let second = [high, low];
    assert_eq!(select(&first, &policy).unwrap().id, CallId(2));
    assert_eq!(select(&second, &policy).unwrap().id, CallId(2));
    // The held group comes before any priority.
    let held = Policy {
        hold: Some(4711),
        ..policy
    };
    let calls = [first[1].clone(), to_group(3, 4711)];
    assert_eq!(select(&calls, &held).unwrap().id, CallId(3));
}

#[test]
fn unencrypted_only_requires_cmce_clear_and_no_air_interface_encryption_evidence() {
    // Other than in the existing decoder, this is what happens if nobody chooses anything.
    let policy = Policy::default();
    let with = |air, end_to_end| Call {
        air_encrypted: air,
        end_to_end_encrypted: end_to_end,
        ..record(1)
    };
    let verdict = |call: &Call| eligibility(call, &policy).err();
    assert_eq!(verdict(&with(Some(false), Some(false))), None);
    for (air, end_to_end) in [
        (None, None),
        (Some(false), None),
        (None, Some(false)),
        (Some(false), Some(true)),
        (Some(true), Some(false)),
    ] {
        assert_eq!(verdict(&with(air, end_to_end)), Some(SkipReason::NotClear));
    }
    let all = Policy {
        clear_only: false,
        ..policy
    };
    assert!(eligibility(&with(None, None), &all).is_ok());
}

#[test]
fn every_skipped_call_has_a_reason() {
    let policy = Policy::default();
    let nowhere = Call {
        place: None,
        ..record(1)
    };
    assert_eq!(eligibility(&nowhere, &policy), Err(SkipReason::NoChannel));
    let mut unknown = record(1);
    unknown.place.as_mut().unwrap().hz = None;
    assert_eq!(
        eligibility(&unknown, &policy),
        Err(SkipReason::FrequencyUnknown)
    );
    let restricted = Policy {
        groups: GroupFilter::Block(vec![100]),
        ..policy
    };
    assert_eq!(eligibility(&record(1), &restricted), Err(SkipReason::Group));
}

// Where to tune.

const MAIN: u64 = 390_562_500;
const NEAR: u64 = MAIN + 825_000;
const FAR: u64 = MAIN + 1_650_000;

fn assert_shared(plan: &TunePlan, usable_hz: u64, traffic: &[u64]) {
    assert_eq!(plan.main_hz, MAIN);
    assert_eq!(plan.traffic_hz, traffic);
    let mut carriers = vec![plan.main_hz];
    carriers.extend(traffic);
    for (index, &hz) in carriers.iter().enumerate() {
        let distance = hz.abs_diff(plan.centre_hz);
        assert!(distance >= CENTRE_CLEARANCE_HZ, "{plan:?}");
        assert!(distance + HALF_CHANNEL_HZ <= usable_hz / 2, "{plan:?}");
        for &other in &carriers[index + 1..] {
            assert!((hz + other).abs_diff(2 * plan.centre_hz) >= CENTRE_CLEARANCE_HZ);
        }
    }
}

#[test]
fn the_default_sample_rate_shares_a_capture_with_the_nearer_carrier() {
    let usable_hz = 1_536_000;
    let mut planner = TunePlanner::new(MAIN, usable_hz as u32);
    planner.observe(&[NEAR]);
    assert_eq!(planner.home(), TunePlan::single(MAIN));
    let shared = planner.plan_for(NEAR);
    assert_shared(&shared, usable_hz, &[NEAR]);
    // The far carrier needs a trip of its own, after which the radio returns to the shared capture.
    planner.observe(&[FAR]);
    assert_eq!(planner.plan_for(FAR), TunePlan::single(FAR));
    assert_eq!(planner.home(), shared);
    assert_eq!(planner.plan_for(MAIN), shared);
}

#[test]
fn a_higher_sample_rate_shares_a_capture_with_every_carrier() {
    let mut planner = TunePlanner::new(MAIN, 4_000_000);
    planner.observe(&[NEAR, FAR]);
    let plan = planner.plan_for(FAR);
    // The main carrier starts near the centre, which already covers both.
    assert_eq!(plan.centre_hz, TunePlan::single(MAIN).centre_hz);
    assert_eq!(plan.traffic_hz, [NEAR, FAR]);
    // Just enough bandwidth for all three still finds the one place for it.
    let usable_hz = 1_740_000;
    let mut planner = TunePlanner::new(MAIN, usable_hz as u32);
    planner.observe(&[NEAR, FAR]);
    assert_shared(&planner.plan_for(FAR), usable_hz, &[NEAR, FAR]);
}

#[test]
fn recordings_never_share_a_capture() {
    let mut recording = TunePlanner::new(MAIN, 0);
    assert_eq!(recording.plan_for(NEAR), TunePlan::single(NEAR));
    let mut follower = Follower::new(recording);
    assert_eq!(
        follower.update(&[&at_hz(1, NEAR)], &Policy::default()),
        None
    );
}

#[test]
fn misdecoded_carriers_cannot_crowd_out_the_ones_in_use() {
    let mut planner = TunePlanner::new(MAIN, 1_536_000);
    for index in 1..40 {
        let in_use = MAIN + 2_000_000;
        let latest = MAIN + index * 25_000;
        planner.observe(&[in_use, latest]);
        assert!(planner.known_hz().len() <= MOST_CARRIERS);
        assert!(planner.known_hz().contains(&in_use));
        assert_eq!(planner.known_hz().last(), Some(&latest));
    }
}

// The radio, which is new.

fn follower() -> Follower {
    Follower::new(TunePlanner::new(MAIN, 1_536_000))
}

#[test]
fn the_radio_does_not_move_without_need() {
    let mut follower = follower();
    let policy = Policy::default();
    assert_eq!(follower.update(&[], &policy), None);
    assert_eq!(follower.update(&[&at_hz(1, MAIN)], &policy), None);
    assert_eq!(follower.update(&[&at_hz(1, MAIN + 500_000)], &policy), None);
    let moved = follower.update(&[&at_hz(1, NEAR)], &policy);
    assert!(moved.is_some_and(|centre| centre.abs_diff(MAIN) < 768_000));
    // And stays there, because it may be needed again.
    assert_eq!(follower.update(&[&at_hz(1, NEAR)], &policy), None);
    assert_eq!(follower.update(&[], &policy), None);
    let fixed = Policy {
        share: false,
        ..policy
    };
    let mut follower = self::follower();
    assert_eq!(follower.update(&[&at_hz(1, NEAR)], &fixed), None);
}

#[test]
fn a_new_talker_does_not_count_as_a_new_channel() {
    let mut follower = follower();
    let policy = Policy::default();
    assert!(follower.update(&[&at_hz(1, NEAR)], &policy).is_some());
    let answered = Call {
        talker: Some(Party {
            ssi: 7,
            network: None,
        }),
        ..at_hz(1, NEAR)
    };
    assert_eq!(follower.update(&[&answered], &policy), None);
}

#[test]
fn a_held_call_that_turns_out_encrypted_is_not_worth_leaving_for() {
    let policy = Policy {
        hold: Some(100),
        chase: Chase::Held,
        ..Policy::default()
    };
    let mut follower = follower();
    let home = follower.centre_hz();
    assert!(follower.update(&[&at_hz(1, FAR)], &policy).is_some());
    let encrypted = Call {
        end_to_end_encrypted: Some(true),
        ..at_hz(1, FAR)
    };
    assert_eq!(follower.update(&[&encrypted], &policy), Some(home));
}

#[test]
fn a_call_that_is_received_is_not_given_up_for_another() {
    // One below and one above, too far apart to be received together.
    let (below, above) = (MAIN - 720_000, MAIN + 900_000);
    let mut follower = follower();
    let policy = Policy::default();
    assert_eq!(follower.update(&[&at_hz(1, below)], &policy), None);
    let both = [&at_hz(1, below), &at_hz(2, above)];
    assert_eq!(follower.update(&both, &policy), None);
    // Except for the held group.
    let held = Policy {
        hold: Some(100),
        ..policy
    };
    let other = Call {
        to: Some(Subscriber::Clear(5)),
        ..at_hz(1, below)
    };
    assert!(
        follower
            .update(&[&other, &at_hz(2, above)], &held)
            .is_some()
    );
    assert!(follower.is_home());
}

#[test]
fn the_main_carrier_is_left_for_a_held_call_and_no_longer() {
    let policy = Policy {
        hold: Some(100),
        chase: Chase::Held,
        ..Policy::default()
    };
    let mut follower = follower();
    let home = follower.centre_hz();
    let call = at_hz(1, FAR);
    let away = TunePlan::single(FAR).centre_hz;
    assert_eq!(follower.update(&[&call], &policy), Some(away));
    assert!(!follower.is_home());
    assert_eq!(follower.update(&[&call], &policy), None);
    // It moves on.
    let next = at_hz(1, FAR + 100_000);
    assert_eq!(follower.update(&[&next], &policy), Some(away + 100_000));
    // It ends.
    assert_eq!(follower.update(&[], &policy), Some(home));
    assert!(follower.is_home());
    // Nobody leaves for a call that cannot be heard anyway.
    let encrypted = Call {
        air_encrypted: Some(true),
        ..call.clone()
    };
    assert_eq!(follower.update(&[&encrypted], &policy), None);
    // The user lets go.
    assert_eq!(follower.update(&[&call], &policy), Some(away));
    let free = Policy::default();
    assert_eq!(follower.update(&[&call], &free), Some(home));
}

#[test]
fn any_clear_call_is_chased_if_there_is_nothing_to_hear_here() {
    let policy = Policy {
        chase: Chase::Any,
        ..Policy::default()
    };
    let mut follower = follower();
    let home = follower.centre_hz();
    let away = TunePlan::single(FAR).centre_hz;
    let far = at_hz(1, FAR);
    // Not while a clear call goes on here. An encrypted one does not count, even if its noise is played.
    let here = at_hz(2, MAIN);
    let noise = Call {
        air_encrypted: Some(true),
        ..here.clone()
    };
    let all = Policy {
        clear_only: false,
        ..policy.clone()
    };
    assert_eq!(follower.update(&[&far, &here], &policy), None);
    assert_eq!(follower.update(&[&far, &noise], &all), Some(away));
    assert_eq!(follower.update(&[], &all), Some(home));
    // Nor for noise, for what is not known to be clear, or for a group that is skipped.
    let hidden = Call {
        air_encrypted: Some(true),
        ..far.clone()
    };
    let unknown = Call {
        end_to_end_encrypted: None,
        air_encrypted: None,
        ..far.clone()
    };
    assert_eq!(follower.update(&[&hidden], &all), None);
    assert_eq!(follower.update(&[&unknown], &all), None);
    let skipped = Policy {
        groups: GroupFilter::Block(vec![100]),
        ..policy.clone()
    };
    assert_eq!(follower.update(&[&far], &skipped), None);
    // Who holds a group waits for that one.
    let held = Policy {
        hold: Some(5),
        ..policy.clone()
    };
    assert_eq!(follower.update(&[&far], &held), None);
    assert_eq!(follower.update(&[&far], &policy), Some(away));
    assert_eq!(follower.update(&[&far], &held), Some(home));
}

#[test]
fn a_call_that_was_not_there_is_not_chased_again() {
    let policy = Policy {
        chase: Chase::Any,
        ..Policy::default()
    };
    let mut follower = follower();
    let home = follower.centre_hz();
    let away = TunePlan::single(FAR).centre_hz;
    assert_eq!(follower.update(&[&at_hz(1, FAR)], &policy), Some(away));
    follower.give_up();
    assert_eq!(follower.update(&[&at_hz(1, FAR)], &policy), Some(home));
    assert_eq!(follower.update(&[&at_hz(1, FAR)], &policy), None);
    // Another one is.
    let both = [&at_hz(1, FAR), &at_hz(2, FAR)];
    assert_eq!(follower.update(&both, &policy), Some(away));
}

// The channel of a call is given to another one: `channel_reassigned` in the existing decoder.

fn after_the_first(second: impl FnOnce(&mut Script)) -> Vec<String> {
    let mut main = main_carrier();
    set_up(
        &mut main,
        at(1, 2, 1),
        (90, 4711, 1_234_567),
        Channel::slot(3, 3608),
        9,
    );
    main.marker(at(1, 4, 3), 9);
    second(&mut main);
    let mut lines = protocol(&[main], at(2, 9, 1));
    lines.retain(|line| line.starts_with("end"));
    lines
}

fn allocate(channel: Channel, marker: u64) -> impl FnOnce(&mut Script) {
    move |main| {
        let pdu = Resource::to(To::SsiMarker(4712, marker))
            .sent_to(channel)
            .whole(&udata(&call::setup(91, 1_234_580, false)));
        main.say(at(2, 5, 1), &[pdu]);
    }
}

#[test]
fn a_follow_ends_when_its_channel_is_allocated_to_a_later_call() {
    let given_away = ["end #1 channel given to another call"];
    let same = Channel::slot(3, 3608);
    assert_eq!(after_the_first(allocate(same, 10)), given_away);
    // Markers can be used again at once.
    assert_eq!(after_the_first(allocate(same, 9)), given_away);
    let other_slot = Channel::slot(2, 3608);
    assert!(after_the_first(allocate(other_slot, 10)).is_empty());
    let other_carrier = Channel::slot(3, 3620);
    assert!(after_the_first(allocate(other_carrier, 10)).is_empty());
    let uplink = Channel {
        direction: 2,
        ..same
    };
    assert!(after_the_first(allocate(uplink, 10)).is_empty());
}

#[test]
fn news_of_another_call_is_not_an_allocation() {
    // An older call has moved to the channel's neighbour. That something is said about it later does not
    // take the channel away from the call that is there now.
    let ended = after_the_first(|main| {
        allocate(Channel::slot(2, 3608), 10)(main);
        main.marker(at(2, 6, 2), 10);
        let granted = Resource::to(To::Ssi(4712)).whole(&udata(&call::granted(91, 1_234_581)));
        main.say(at(2, 7, 1), &[granted]);
    });
    assert!(ended.is_empty(), "{ended:?}");
}
