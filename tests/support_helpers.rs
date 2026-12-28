//! The test helpers themselves: a helper that cannot fail would make every test using it worthless.

mod support;

use rand_chacha::rand_core::RngCore;
use support::{assert_close, rng};

#[test]
fn the_generator_is_the_same_everywhere() {
    // Written down once. A change here changes the input of every random test.
    assert_eq!(rng(1).next_u64(), SEED_1_FIRST);
    assert_ne!(rng(1).next_u64(), rng(2).next_u64());
}

const SEED_1_FIRST: u64 = 7_424_550_030_962_593_201;

#[test]
fn close_values_pass() {
    assert_close(1.0, 1.05, 0.1);
    assert_close(-1.0, -1.0, 0.0);
}

#[test]
#[should_panic(expected = "is not within")]
fn distant_values_fail() {
    assert_close(1.0, 1.2, 0.1);
}

#[test]
#[should_panic(expected = "is not within")]
fn not_a_number_fails() {
    assert_close(f64::NAN, 1.0, 1.0);
}
