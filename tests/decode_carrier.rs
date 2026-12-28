//! The chain from bursts to blocks with a time: clock, broadcasts, and the receiver's error.

mod support;

use support::air::{burst, time_of};
use support::tx::coding::{Cell, MainCarrier, put, sync_block, sync_pdu, sysinfo_pdu};
use support::tx::{Site, sync_burst};
use support::{assert_close, rng};
use tetra::decode::carrier::{CarrierDecoder, Heard, Info, Shift};
use tetra::decode::reference::Reference;
use tetra::lower_mac::settled::Settled;
use tetra::mac::broadcast::{Bsch, Sysinfo};
use tetra::phy::burst::TdmaTime;
use tetra::phy::frequency::Link;

const CELL: Cell = Cell {
    mcc: 901,
    mnc: 9999,
    colour: 12,
};

fn site(first: usize) -> Site {
    Site {
        cell: CELL,
        main: MainCarrier::at(390_212_500),
        location_area: 1042,
        first,
        traffic: [0, 9, 0, 0],
        encrypts: false,
        security: None,
    }
}

/// Feeds slots `from..to` of the site. The synchroniser's count starts at 0 with slot `zero`.
fn feed(
    decoder: &mut CarrierDecoder,
    site: &Site,
    zero: usize,
    range: std::ops::Range<usize>,
) -> Vec<Heard> {
    let mut random = rng(range.start as u64);
    let mut all = Vec::new();
    for slot in range {
        let (bits, _, _) = site.slot(slot, &mut random);
        decoder.decode(&burst(&bits, time_of(slot - zero)), &mut |heard| {
            all.push(heard)
        });
    }
    all
}

#[test]
fn the_clock_starts_with_the_first_bsch_and_the_hyperframe_with_sysinfo() {
    let site = site(0);
    // Hyperframe 7, a little before a frame 18.
    let start = 7 * 4320 + 3 * 72 + 50;
    let mut decoder = CarrierDecoder::new();
    let heard = feed(&mut decoder, &site, start, start..start + 150);
    let first = &heard[0];
    assert_eq!(first.channel_name(), "BSCH");
    assert!(first.time_known);
    let last = heard.last().unwrap();
    assert_eq!(last.time, time_of(start + 149));
    assert_eq!(last.time.hyperframe_number, 7);
    let names = |name| heard.iter().filter(|h| h.channel_name() == name).count();
    assert!(names("BNCH") >= 1 && names("TCH") > 20 && names("SCH/F") > 60);
    // Everything passed its check.
    assert!(heard.iter().all(|h| h.decoded.check() != Some(false)));
    let counts = decoder.counts();
    assert_eq!(counts.share(), Some(1.0));

    // The correction is handed over once.
    let shift = Shift {
        generation: 1,
        slots: start as i64,
    };
    assert_eq!(decoder.take_shift(), Some(shift));
    assert_eq!(decoder.take_shift(), None);
}

#[test]
fn a_wrong_time_is_ignored_once_and_believed_twice() {
    let site = site(0);
    let mut decoder = CarrierDecoder::new();
    feed(&mut decoder, &site, 0, 0..72);
    assert_eq!(decoder.take_shift().map(|s| s.slots), Some(0));
    let mut tell = |told: usize, at: usize| {
        let pdu = sync_pdu(CELL, told % 4 + 1, told / 4 % 18 + 1, told / 72 % 60 + 1);
        let bits = sync_burst(
            &sync_block(&pdu),
            &CELL.access_assign(0, 0, 0),
            &CELL.half_slot(&[0; 124]),
        );
        decoder.decode(&burst(&bits, time_of(at)), &mut |_| {});
        let shift = decoder.take_shift().map(|s| s.slots);
        (shift, decoder.disagreements().0)
    };
    // One wrong, then a right one, then two wrong ones that do not agree with each other.
    assert_eq!(tell(500, 100), (None, 1));
    assert_eq!(tell(150, 150), (None, 1));
    assert_eq!(tell(500, 200), (None, 2));
    assert_eq!(tell(700, 300), (None, 3));
    // Two that say the same: the count was 7 slots behind.
    assert_eq!(tell(407, 400), (None, 4));
    assert_eq!(tell(457, 450), (Some(7), 5));
}

#[test]
fn the_clock_goes_the_shorter_way_and_around_the_end() {
    let site = site(0);
    let mut decoder = CarrierDecoder::new();
    // The last multiframe of the last hyperframe, and on into hyperframe 0.
    let start = 65_536 * 4320 - 72;
    feed(&mut decoder, &site, start, start..start + 4);
    let mut random = rng(5);
    let mut last = None;
    for slot in 0..200 {
        let (bits, _, _) = site.slot(start + slot, &mut random);
        decoder.decode(&burst(&bits, time_of(slot)), &mut |heard| {
            last = Some(heard.time)
        });
    }
    assert_eq!(last, Some(time_of(127)));
    assert_eq!(TdmaTime::start().shifted(-1).hyperframe_number, 65_535);
    assert_eq!(
        time_of(5).shifted(i64::MIN).shifted(i64::MAX).shifted(1),
        time_of(5)
    );
}

#[test]
fn sync_and_sysinfo_say_what_was_put_in() {
    let Some(Bsch::Sync(sync)) = Bsch::parse(&sync_pdu(CELL, 3, 18, 44)) else {
        panic!("not parsed");
    };
    assert_eq!(
        (
            sync.identity.mcc,
            sync.identity.mnc,
            sync.identity.colour_code
        ),
        (901, 9999, 12)
    );
    let time = (
        sync.time.slot_number,
        sync.time.frame_number,
        sync.time.multiframe_number,
    );
    assert_eq!(
        (time, sync.system_code, sync.late_entry),
        ((3, 18, 44), 3, false)
    );

    let bits = sysinfo_pdu(MainCarrier::at(390_212_500), 1042, 513);
    let sysinfo = Sysinfo::parse(&bits).expect("SYSINFO");
    let plan = sysinfo.main_carrier.expect("a main carrier");
    assert_eq!(
        (plan.frequency_band, plan.carrier, plan.offset),
        (3, 3608, 3)
    );
    assert_eq!(plan.frequency_hz(Link::Downlink), Some(390_212_500.0));
    assert_eq!(plan.frequency_hz(Link::Uplink), Some(380_212_500.0));
    assert_eq!(
        (sysinfo.location_area, sysinfo.hyperframe),
        (1042, Some(513))
    );
    let services = sysinfo.services;
    assert!(services.registration() && services.system_wide() && services.voice());
    assert!(!services.circuit_data() && !services.packet_data() && !services.encryption());

    // The same with a key's number in place of the hyperframe, and with no main carrier.
    let mut other = bits.clone();
    other[43] = 1;
    assert_eq!(Sysinfo::parse(&other).unwrap().hyperframe, None);
    let mut other = bits;
    other[4..20].fill(0);
    assert_eq!(Sysinfo::parse(&other).unwrap().main_carrier, None);
}

#[test]
fn what_is_no_broadcast_is_refused() {
    let sync = sync_pdu(CELL, 1, 1, 1);
    let bits = sysinfo_pdu(MainCarrier::at(390_212_500), 1, 1);
    assert_eq!(Bsch::parse(&sync[..59]), None);
    assert_eq!(Sysinfo::parse(&bits[..123]), None);
    // ACCESS-DEFINE.
    let mut other = bits;
    other[3] = 1;
    assert_eq!(Sysinfo::parse(&other), None);
    // Frame 0 and frame 19 do not exist.
    for frame in [0, 19] {
        assert_eq!(Bsch::parse(&sync_pdu(CELL, 1, frame, 1)), None);
    }
}

#[test]
fn direct_mode_is_noticed_and_not_followed() {
    let mut pdu = Vec::new();
    put(&mut pdu, 0b1100, 4);
    pdu.extend(&sync_pdu(CELL, 1, 1, 1)[4..]);
    let bits = sync_burst(&sync_block(&pdu), &[0; 30], &[0; 216]);
    let mut decoder = CarrierDecoder::new();
    let mut heard = Vec::new();
    decoder.decode(&burst(&bits, time_of(0)), &mut |h| heard.push(h));
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].info, Some(Info::Bsch(Bsch::DirectMode)));
    assert!(decoder.direct_mode() && decoder.identity().is_none() && !heard[0].time_known);
}

#[test]
fn a_settled_value_needs_two_to_be_overruled() {
    let mut value = Settled::default();
    assert!(value.observe(1));
    assert!(!value.observe(2));
    assert!(!value.observe(1), "clears the doubt");
    assert!(!value.observe(2));
    assert!(!value.observe(3));
    assert!(value.observe(3));
    assert_eq!((value.get(), value.disagreements()), (Some(&3), 4));
}

/// What a receiver whose crystal is `ppm` too fast makes of 390.2125 MHz.
fn seen(ppm: f64) -> f64 {
    390_212_500.0 * (1.0 - ppm * 1e-6)
}

#[test]
fn the_receivers_error_is_learnt_from_two_that_agree() {
    let mut reference = Reference::new();
    assert!(reference.observe(seen(30.0), 390_212_500.0, -28.0));
    assert_eq!(reference.ppm(), None);
    assert!(reference.observe(seen(30.1), 390_212_500.0, -33.0));
    assert_close(reference.ppm().unwrap(), -30.1, 0.001);
    assert_close(reference.correct(seen(30.1)), 390_212_500.0, 1.0);
    // Two that are plausible but do not agree.
    let mut reference = Reference::new();
    reference.observe(seen(30.0), 390_212_500.0, -28.0);
    reference.observe(seen(35.0), 390_212_500.0, -28.0);
    assert_eq!(reference.ppm(), None);
}

#[test]
fn another_carrier_is_not_taken_for_the_main_one() {
    let mut reference = Reference::new();
    for _ in 0..5 {
        // 1 MHz up: out of the question.
        assert!(!reference.observe(391_212_500.0, 390_212_500.0, 0.0));
        // The next channel is only 64 ppm away. The symbol clock says that the crystal is good.
        assert!(!reference.observe(390_237_500.0, 390_212_500.0, 1.0));
        assert!(!reference.observe(f64::NAN, 390_212_500.0, 0.0));
    }
    assert_eq!(reference.ppm(), None);
    assert_close(reference.correct(390e6), 390e6, 0.0);
}
