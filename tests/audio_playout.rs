//! The queue between the decoder and the sound card, with a made-up clock.

mod support;

use support::rng;
use support::tx::uniform;
use tetra::audio::play::{Playout, PlayoutStats};

const MS: usize = 16;

/// Speech that comes slot by slot and is played by a card whose clock is off by `ppm`. Every five seconds there is a
/// pause of half a second in what is said, as faint as noise in a room.
fn play(seconds: usize, ppm: f64, first_slot: usize, late_ms: f64) -> (PlayoutStats, usize, usize) {
    let mut random = rng(71);
    let mut playout = Playout::new(16_000);
    let (mut slot, mut sent_ms) = (0_usize, 0);
    let (mut least, mut most) = (usize::MAX, 0);
    let mut out = [0; 10 * MS];
    let mut due = 0.0;
    for round in 0..seconds * 100 {
        let now = round as f64 * 10.0 * (1.0 + ppm * 1e-6);
        while due <= now {
            if (slot + first_slot) % 18 != 17 {
                let is_pause = sent_ms % 5_000 >= 4_500;
                let height = if is_pause { 40 } else { 8_000 };
                let part: Vec<i16> = (0..60 * MS)
                    .map(|i| if i % 32 < 16 { height } else { -height })
                    .collect();
                playout.push(&part);
                sent_ms += 60;
            }
            slot += 1;
            // Decoding takes its time, and not always the same.
            due = slot as f64 * 170.0 / 3.0 + uniform(&mut random) * late_ms;
        }
        playout.pull(&mut out);
        if round > 100 {
            least = least.min(playout.queued() / MS);
            most = most.max(playout.queued() / MS);
        }
    }
    (playout.stats(), least, most)
}

#[test]
fn ten_minutes_with_drift_never_run_dry() {
    for ppm in [-100.0, 0.0, 100.0] {
        for first_slot in [0, 1, 9, 16, 17] {
            let (stats, least, most) = play(600, ppm, first_slot, 20.0);
            println!(
                "{ppm:>5} ppm from frame {first_slot:>2}: {stats:?}, {least} to {most} ms in hand"
            );
            assert_eq!(stats.underruns, 0);
            assert!(most < 330, "{most}");
            // 100 ppm are 60 ms in ten minutes: two frames. A few more settle the beginning.
            assert!(stats.dropped + stats.repeated <= 6, "{stats:?}");
        }
    }
}

#[test]
fn a_large_drift_is_caught_as_well() {
    // Far more than any crystal: it shows that the correction works in both directions.
    let (slow, ..) = play(600, 1_000.0, 0, 0.0);
    assert!(
        slow.dropped >= 15 && slow.repeated == 0 && slow.underruns == 0,
        "{slow:?}"
    );
    let (fast, ..) = play(600, -1_000.0, 0, 0.0);
    assert!(
        fast.repeated >= 15 && fast.dropped == 0 && fast.underruns == 0,
        "{fast:?}"
    );
}

fn pull(playout: &mut Playout, ms: usize) -> Vec<i16> {
    let mut out = vec![0; ms * MS];
    playout.pull(&mut out);
    out
}

#[test]
fn it_waits_for_a_reserve_of_180_ms() {
    let mut playout = Playout::new(16_000);
    for round in 0..3 {
        assert_eq!(pull(&mut playout, 10), vec![0; 10 * MS], "{round}");
        playout.push(&vec![1_000; 60 * MS]);
    }
    let sound = pull(&mut playout, 10);
    // It begins with a fade of 5 ms.
    assert!(sound[0] < 50 && sound[..5 * MS].is_sorted());
    assert!(sound[5 * MS..].iter().all(|s| *s == 1_000));
}

#[test]
fn a_call_ends_with_a_fade_and_not_with_a_click() {
    let mut playout = Playout::new(16_000);
    playout.push(&vec![8_000; 60 * MS]);
    playout.end();
    // Too little for the reserve, but nothing more will come.
    let sound = pull(&mut playout, 100);
    assert_eq!(sound[30 * MS], 8_000);
    assert!(
        sound.windows(2).all(|w| (w[0] - w[1]).abs() <= 101),
        "a step"
    );
    assert_eq!(sound[60 * MS - 1], 0);
    assert_eq!(playout.stats(), PlayoutStats::default());
}

#[test]
fn when_it_runs_dry_it_fades_and_gathers_a_new_reserve() {
    let mut playout = Playout::new(16_000);
    playout.push(&vec![8_000; 180 * MS]);
    let sound = pull(&mut playout, 200);
    assert!(
        sound.windows(2).all(|w| (w[0] - w[1]).abs() <= 101),
        "a step"
    );
    assert_eq!(playout.stats().underruns, 1);
    playout.push(&vec![8_000; 60 * MS]);
    assert_eq!(pull(&mut playout, 10), vec![0; 10 * MS]);
    // What is left over is not kept for the next one who talks.
    assert_eq!(pull(&mut playout, 300)[..10], [0; 10]);
    assert_eq!(pull(&mut playout, 60)[30 * MS], 8_000);
}

#[test]
fn two_calls_are_not_glued_together() {
    let mut playout = Playout::new(16_000);
    playout.push(&vec![8_000; 180 * MS]);
    playout.end();
    playout.push(&vec![-8_000; 60 * MS]);
    let sound = pull(&mut playout, 240);
    assert!(
        sound.iter().all(|s| *s >= 0),
        "the second gathers a reserve first"
    );
    playout.push(&vec![-8_000; 120 * MS]);
    assert_eq!(pull(&mut playout, 20)[10 * MS], -8_000);
    assert_eq!(playout.stats().underruns, 0);
}

#[test]
fn what_is_cut_off_is_not_heard() {
    let mut playout = Playout::new(16_000);
    playout.push(&vec![8_000; 300 * MS]);
    pull(&mut playout, 50);
    playout.cut();
    let sound = pull(&mut playout, 50);
    assert!(sound[5 * MS..].iter().all(|s| *s == 0));
}

#[test]
fn it_never_holds_more_than_a_second() {
    let mut playout = Playout::new(8_000);
    for _ in 0..1_000 {
        playout.push(&[1_000; 480]);
    }
    assert!(playout.queued() <= 8_000);
}
