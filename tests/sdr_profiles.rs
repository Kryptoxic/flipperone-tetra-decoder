//! Which rate to choose and where to tune, for every kind of receiver.

use proptest::prelude::*;
use tetra::sdr::profiles::{plan_centre, profile};
use tetra::sdr::usb::Family;
use tetra::sdr::{Capabilities, FreqRange, GainSupport, SampleFormat, SampleRateSupport};

const FAMILIES: [Family; 5] = [
    Family::RtlSdr,
    Family::Airspy,
    Family::HackRf,
    Family::SdrPlay,
    Family::Unknown,
];

/// The rates the real devices report.
fn rates(family: Family) -> Vec<SampleRateSupport> {
    let range = |min_hz, max_hz| SampleRateSupport::Range {
        min_hz,
        max_hz,
        step_hz: 1,
    };
    match family {
        Family::RtlSdr => vec![SampleRateSupport::Discrete(
            tetra::sdr::rtlsdr::SAMPLE_RATES.to_vec(),
        )],
        Family::Airspy => vec![
            SampleRateSupport::Discrete(tetra::sdr::airspy::R2_SAMPLE_RATES.to_vec()),
            SampleRateSupport::Discrete(tetra::sdr::airspy::MINI_SAMPLE_RATES.to_vec()),
        ],
        Family::HackRf => vec![range(1_000_000, 20_000_000)],
        Family::SdrPlay => vec![range(2_000_000, 10_660_000)],
        Family::Unknown => vec![
            range(250_000, 61_440_000),
            SampleRateSupport::Discrete(vec![192_000, 912_345, 1_536_000]),
            SampleRateSupport::Fixed(5_000_000),
        ],
    }
}

#[test]
fn the_preferred_rate_is_one_the_device_has() {
    let chosen: Vec<u32> = FAMILIES
        .iter()
        .flat_map(|&f| {
            rates(f)
                .into_iter()
                .map(move |r| profile(f).choose_rate(&r, 0).expect("a rate"))
        })
        .collect();
    assert_eq!(
        chosen,
        [
            2_400_000, 2_500_000, 3_000_000, 4_000_000, 2_000_000, 1_000_000, 1_536_000, 5_000_000
        ]
    );
}

#[test]
fn a_wider_span_gets_a_higher_rate_or_an_honest_no() {
    let airspy = profile(Family::Airspy);
    let [r2, mini] = &rates(Family::Airspy)[..] else {
        panic!("two")
    };
    assert_eq!(airspy.choose_rate(r2, 2_100_000).expect("rate"), 10_000_000);
    assert_eq!(
        airspy.choose_rate(mini, 2_500_000).expect("rate"),
        6_000_000
    );
    assert!(airspy.choose_rate(mini, 5_000_000).is_err());
    let rsp = profile(Family::SdrPlay);
    // The filter of the RSP is 1.536 MHz wide at 2 Msps, so 1.55 MHz do not fit.
    assert_eq!(
        rsp.choose_rate(&rates(Family::SdrPlay)[0], 1_550_000)
            .expect("rate"),
        6_000_000
    );
    let rtl = profile(Family::RtlSdr);
    // None of its preferred rates is wide enough, but the dongle has others.
    assert_eq!(
        rtl.choose_rate(&rates(Family::RtlSdr)[0], 2_000_000)
            .expect("rate"),
        2_560_000
    );
}

#[test]
fn a_receiver_that_cannot_hear_tetra_is_told_apart() {
    let device = |min, max| {
        Capabilities::new(
            FreqRange::new(min, max),
            SampleRateSupport::Fixed(2_000_000),
            GainSupport::None,
            SampleFormat::Cf32,
        )
    };
    let unknown = profile(Family::Unknown);
    // The Flipper One's own radio, and a short-wave receiver.
    for (low, high) in [(2_400_000_000, 5_900_000_000), (9_000, 30_000_000)] {
        let reason = unknown.unsuitable(&device(low, high)).expect("unsuitable");
        assert!(reason.contains("no TETRA"), "{reason}");
    }
    assert_eq!(unknown.unsuitable(&device(24_000_000, 1_700_000_000)), None);
    assert_eq!(unknown.unsuitable(&device(400_000_000, 401_000_000)), None);
}

/// The clean width of every rate of every profile, and whether to avoid the centre.
fn widths() -> Vec<(u32, bool)> {
    FAMILIES
        .iter()
        .flat_map(|&f| {
            let p = profile(f);
            rates(f).into_iter().map(move |r| {
                (
                    p.choose_rate(&r, 0).expect("rate") / 100 * p.usable_percent,
                    p.avoid_centre,
                )
            })
        })
        .collect()
}

fn holds(wanted: &[u64], centre: u64, usable: u32, avoid: bool) -> bool {
    wanted.iter().all(|hz| {
        let distance = centre.abs_diff(*hz);
        distance + 12_500 <= u64::from(usable) / 2 && (!avoid || distance >= 30_000)
    })
}

#[test]
fn every_profile_reaches_carriers_at_the_edges_of_the_bands() {
    for (usable, avoid) in widths() {
        for (low, high) in [
            (380_012_500, 384_987_500),
            (390_012_500, 399_987_500),
            (420_012_500, 429_987_500),
        ] {
            for wanted in [
                vec![low],
                vec![high],
                vec![low, low + 25_000],
                vec![high - 700_000, high - 350_000, high],
            ] {
                let centre = plan_centre(&wanted, usable, avoid).expect("a centre");
                assert!(
                    holds(&wanted, centre, usable, avoid),
                    "{wanted:?} at {centre}, {usable} wide"
                );
            }
        }
    }
}

#[test]
fn what_does_not_fit_has_no_centre() {
    assert_eq!(plan_centre(&[], 2_000_000, false), None);
    assert_eq!(
        plan_centre(&[390_000_000, 392_000_000], 2_000_000, false),
        None,
        "no room for the edges"
    );
    assert_eq!(
        plan_centre(&[390_000_000, 391_975_000], 2_000_000, false),
        Some(390_987_500)
    );
    // The only possible centre is where the third carrier is.
    let three = [390_000_000, 390_987_500, 391_975_000];
    assert_eq!(plan_centre(&three, 2_000_000, true), None);
    assert_eq!(
        plan_centre(&[390_000_000], 20_000, false),
        None,
        "narrower than a carrier"
    );
    assert_eq!(
        plan_centre(&[u64::MAX, u64::MAX - 1], 2_000_000, false),
        None
    );
}

#[test]
fn a_carrier_is_not_put_on_the_mirror_image_of_another() {
    let wanted = [390_000_000, 390_500_000];
    let centre = plan_centre(&wanted, 2_000_000, false).expect("a centre");
    assert_ne!(centre, 390_250_000);
    assert!((wanted[0] + wanted[1]).abs_diff(2 * centre) >= 25_000);
}

proptest! {
    #[test]
    fn a_centre_keeps_its_promise(
        low in 380_000_000u64..470_000_000,
        offsets in prop::collection::vec(0u64..400, 1..12),
        usable in 100_000u32..8_000_000,
        avoid: bool,
    ) {
        let wanted: Vec<u64> = offsets.iter().map(|n| low + n * 25_000).collect();
        if let Some(centre) = plan_centre(&wanted, usable, avoid) {
            prop_assert!(holds(&wanted, centre, usable, avoid));
        } else if !avoid {
            let width = wanted.iter().max().unwrap() - wanted.iter().min().unwrap();
            prop_assert!(width + 25_000 > u64::from(usable) - 1);
        }
    }
}
