use super::*;

const RATE: u32 = 1_000_000;

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

#[test]
fn a_read_stops_at_a_gap_and_the_next_one_reports_it() {
    let mut gaps = Gaps::default();
    gaps.prepare();
    gaps.mark(10, 5);
    assert_eq!(gaps.take(100, 30), 10);
    assert_eq!(gaps.passed(), 0, "nothing is missing before these ten");
    assert_eq!(gaps.take(100, 20), 20);
    assert_eq!(gaps.passed(), 5);
}

#[test]
fn a_gap_waits_for_the_sample_behind_it() {
    let mut gaps = Gaps::default();
    gaps.mark(0, 7);
    assert_eq!(gaps.take(100, 0), 0);
    assert_eq!(gaps.passed(), 0);
    assert_eq!(gaps.take(100, 1), 1);
    assert_eq!(gaps.passed(), 7);
}

#[test]
fn too_many_gaps_lose_their_place_but_not_their_size() {
    let mut gaps = Gaps::default();
    for index in 0..1_000 {
        gaps.mark(index + 1, 1);
    }
    let mut left = 1_001;
    while left > 0 {
        left -= gaps.take(left, left);
    }
    assert_eq!(gaps.passed(), 1_000);
}

#[test]
fn thrown_away_samples_count_as_lost() {
    let mut gaps = Gaps::default();
    gaps.mark(4, 3);
    gaps.discard(10);
    assert_eq!(gaps.passed(), 13);
    assert_eq!(gaps.take(8, 8), 8, "no old gap is left");
}

#[test]
fn a_pause_between_direct_reads_is_a_loss() {
    let mut reads = DirectReads::default();
    assert_eq!(reads.arrived(ms(500), 10_000, RATE), 0);
    assert_eq!(reads.arrived(ms(510), 10_000, RATE), 0);
    assert_eq!(reads.arrived(ms(550), 10_000, RATE), 30_000);
    assert_eq!(reads.arrived(ms(560), 10_000, RATE), 0);
}

#[test]
fn late_packets_from_a_server_are_not_a_loss_but_missing_ones_are() {
    let mut reads = BufferedReads::new();
    let mut lost = 0;
    // 10 ms at a time for 3 s, with a stall of 400 ms that is made up for completely.
    for tick in 0..300 {
        let time = if (100..140).contains(&tick) {
            140
        } else {
            tick
        };
        lost += reads.arrived(ms(time * 10), 10_000, RATE);
    }
    assert_eq!(lost, 0);
    // Then 300 ms never come.
    for tick in 330..630 {
        lost += reads.arrived(ms(tick * 10), 10_000, RATE);
    }
    assert!((299_000..=301_000).contains(&lost), "{lost}");
}

#[test]
fn a_slow_crystal_is_not_a_loss() {
    let mut reads = BufferedReads::new();
    for tick in 0..360_000u64 {
        let time = Duration::from_nanos(tick * 10_001_000);
        assert_eq!(reads.arrived(time, 10_000, RATE), 0);
    }
}

#[test]
fn an_overflow_is_measured_by_the_hardware_time_if_there_is_one() {
    let mut overflows = Overflows::default();
    assert_eq!(overflows.arrived(ms(0), Some(0), 1_000, RATE), 0);
    overflows.overflowed();
    assert_eq!(
        overflows.arrived(ms(90), Some(21_000_000), 1_000, RATE),
        20_000
    );
    assert_eq!(overflows.arrived(ms(91), Some(22_000_000), 1_000, RATE), 0);
}

#[test]
fn an_overflow_without_hardware_time_is_measured_by_the_clock() {
    let mut overflows = Overflows::default();
    assert_eq!(overflows.arrived(ms(0), None, 1_000, RATE), 0);
    overflows.overflowed();
    assert_eq!(overflows.arrived(ms(50), None, 1_000, RATE), 49_000);
    overflows.overflowed();
    assert_eq!(overflows.arrived(ms(50), None, 1_000, RATE), 1);
}
