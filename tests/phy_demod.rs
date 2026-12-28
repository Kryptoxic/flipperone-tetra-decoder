//! The differential detector against table 5.1 and against a slower way to the same decision.

mod support;

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

use num_complex::Complex;
use support::tx::uniform;
use support::{assert_close, rng};
use tetra::phy::demod::decide;
use tetra::phy::{PHASE_TRANSITIONS_RAD, Symbol};

fn polar(length: f64, angle: f64) -> Complex<f32> {
    let z = Complex::from_polar(length, angle);
    Complex::new(z.re as f32, z.im as f32)
}

#[test]
fn the_four_phase_changes_give_the_bits_of_table_5_1() {
    let table = [
        (FRAC_PI_4, (0, 0)),
        (3.0 * FRAC_PI_4, (0, 1)),
        (-3.0 * FRAC_PI_4, (1, 1)),
        (-FRAC_PI_4, (1, 0)),
    ];
    for (change, bits) in table {
        // Whatever the carrier's own phase is.
        for step in 0..16 {
            let phase = f64::from(step) * PI / 8.0 + 0.1;
            let decision = decide(polar(1.0, phase), polar(1.0, phase + change));
            assert_eq!(decision.bits(), bits, "{change} from {phase}");
            assert_close(decision.symbol.phase_transition_rad(), change, 1e-12);
            for value in decision.soft {
                assert_close(f64::from(value.abs()), 0.5_f64.sqrt(), 1e-6);
            }
        }
    }
}

#[test]
fn it_picks_the_nearest_phase_change() {
    let mut random = rng(1);
    for _ in 0..20_000 {
        let mut angle = || uniform(&mut random) * 2.0 * PI - PI;
        let (from, change) = (angle(), angle());
        let nearest = (0..4)
            .min_by(|a, b| {
                let far = |i: &u8| {
                    let x = change - PHASE_TRANSITIONS_RAD[usize::from(*i)];
                    x.sin().atan2(x.cos()).abs()
                };
                far(a).total_cmp(&far(b))
            })
            .unwrap();
        // On the border between two it may go either way.
        if (change.rem_euclid(FRAC_PI_2)).min(FRAC_PI_2 - change.rem_euclid(FRAC_PI_2)) > 1e-4 {
            let decision = decide(polar(0.7, from), polar(1.9, from + change));
            assert_eq!(
                decision.symbol,
                Symbol::from_value(nearest).unwrap(),
                "{change}"
            );
        }
    }
}

#[test]
fn a_bit_near_its_border_has_a_small_value_and_the_other_a_large_one() {
    // Just above 0: the first bit is all but undecided, the second as sure as can be.
    let decision = decide(polar(1.0, 0.3), polar(1.0, 0.32));
    assert_eq!(decision.bits(), (0, 0));
    assert!(decision.soft[0] < 0.03 && decision.soft[1] > 0.99);
}

#[test]
fn nonsense_does_not_panic() {
    for bad in [f32::NAN, f32::INFINITY, 0.0] {
        let bad = Complex::new(bad, bad);
        let _ = decide(bad, polar(1.0, 1.0));
        let _ = decide(polar(1.0, 1.0), bad);
    }
}
