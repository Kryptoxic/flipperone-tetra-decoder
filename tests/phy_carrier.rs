//! The receiver of one carrier, from the capture to bursts, on synthetic signals.

mod support;

use num_complex::Complex;
use support::receive::{bit_error_rate, count_of, first_slot, receive, received_label};
use support::tx::theory::dqpsk_bit_error_rate;
use support::tx::{Carrier, Downlink, Fading, Modulator, Scene, SlotContent, Stream};
use support::{assert_close, rng};
use tetra::phy::band::Band;
use tetra::phy::burst::{Burst, BurstType, SYMBOLS_PER_SLOT, TdmaTime};
use tetra::phy::sync::SyncState;

/// The lowest rate the channeliser takes. The receiver behind it cannot tell the difference, and a
/// second of signal takes a few milliseconds.
const RATE: u32 = 72_000;

fn seconds(slots: usize) -> f64 {
    (slots * SYMBOLS_PER_SLOT) as f64 / 18_000.0
}

fn downlink(slots: usize, seed: u64) -> Downlink {
    Downlink::new(slots, &mut rng(seed))
}

/// A carrier that starts within the first slot, between two samples.
fn carrier(sent: &Downlink) -> Carrier {
    Carrier::new(Modulator::new(&sent.bits))
        .start(30.3)
        .phase(1.0)
}

fn scene() -> Scene {
    Scene::new(f64::from(RATE))
}

#[test]
fn every_frequency_and_clock_error_costs_less_than_a_decibel() {
    let sent = downlink(100, 1);
    let run = |hz: f64, ppm: f64| {
        let scene = scene()
            .carrier(carrier(&sent).offset(hz))
            .clock(ppm)
            .noise(8.0);
        let got = receive(scene.stream(), RATE, 0.0, seconds(99));
        let rate = bit_error_rate(&sent, &got.bursts);
        println!(
            "{hz} Hz, {ppm} ppm: {rate:.2e}, locked after {:?} ms",
            got.locked_ms
        );
        assert!(
            rate < dqpsk_bit_error_rate(7.0),
            "{hz} Hz, {ppm} ppm: {rate:e}"
        );
        assert_close(got.status.frequency_offset_hz, hz, 100.0);
        assert!(got.bursts.len() >= 90, "only {} bursts", got.bursts.len());
    };
    for hz in [
        -2_000.0, -1_250.0, -700.0, -250.0, 0.0, 300.0, 900.0, 1_500.0, 2_000.0,
    ] {
        run(hz, 0.0);
    }
    for ppm in [-100.0, -30.0, 30.0, 100.0] {
        run(0.0, ppm);
    }
    run(2_000.0, 100.0);
    run(-2_000.0, -100.0);
}

#[test]
fn a_carrier_that_drifts_is_followed() {
    let sent = downlink(700, 2);
    // 150 Hz per second is far more than a crystal does as it warms up.
    let scene = scene()
        .carrier(carrier(&sent).offset(-600.0).drift(150.0))
        .noise(10.0);
    let got = receive(scene.stream(), RATE, 0.0, seconds(699));
    assert_close(
        got.status.frequency_offset_hz,
        -600.0 + 150.0 * seconds(699),
        60.0,
    );
    assert!(bit_error_rate(&sent, &got.bursts) < dqpsk_bit_error_rate(9.0));
}

#[test]
fn it_works_at_every_rate_and_far_from_the_centre() {
    let sent = downlink(30, 3);
    for rate in [
        2_048_000, 2_400_000, 2_500_000, 3_000_000, 4_000_000, 10_000_000,
    ] {
        let place = 412_800.0;
        let scene = Scene::new(f64::from(rate))
            .carrier(carrier(&sent).offset(place))
            .noise(12.0);
        let got = receive(scene.stream(), rate, place, seconds(29));
        let wrong = bit_error_rate(&sent, &got.bursts);
        println!("{rate}: {wrong:.1e} over {} slots", got.bursts.len());
        // Theory says 1e-5, which these few bits cannot show.
        assert!(wrong < dqpsk_bit_error_rate(10.0), "{rate}: {wrong:e}");
        assert!(got.bursts.len() >= 23);
    }
}

#[test]
fn a_lock_takes_less_than_two_synchronisation_bursts() {
    // Two synchronisation bursts are at most two multiframes apart: 2.04 s. A lock needs none at
    // all, since normal bursts have training sequences too.
    let sent = downlink(60, 4);
    let mut times = Vec::new();
    for seed in 0..40 {
        let start = -255.0 * seed as f64 / 40.0;
        let hz = 100.0 * (seed as f64 - 20.0);
        let scene = scene()
            .carrier(carrier(&sent).start(start).offset(hz))
            .noise(8.0)
            .seed(seed);
        let got = receive(scene.stream(), RATE, 0.0, seconds(50));
        times.push(got.locked_ms.expect("no lock"));
    }
    times.sort_unstable();
    println!(
        "locked after {} ms, half of them in {} ms",
        times[39], times[20]
    );
    assert!(times[39] < 300, "{times:?}");
}

#[test]
fn every_slot_comes_out_once_and_in_order_even_when_it_was_missed() {
    let sent = downlink(1_500, 5);
    let scene = scene()
        .carrier(carrier(&sent).fading(Fading::TU50))
        .noise(14.0)
        .clock(100.0);
    let got = receive(scene.stream(), RATE, 0.0, seconds(1_499));
    let first = first_slot(&sent, &got.bursts);
    let offset = first - count_of(&got.bursts[0]);
    let mut unknown = 0;
    for (i, burst) in got.bursts.iter().enumerate() {
        assert_eq!(
            count_of(burst) + offset,
            first + i,
            "the count is off at burst {i}"
        );
        unknown += usize::from(burst.burst_type == BurstType::Unknown);
    }
    println!("{unknown} of {} were not recognised", got.bursts.len());
    assert!(unknown > 5, "the fading was meant to hide some");
    assert!(got.bursts.len() >= 1_490);
    // The slots are the ones that the count says.
    let last = got.bursts.len() - 1;
    let right = |i: usize| received_label(&got.bursts[i]) == Some(first + i);
    let agree = (0..=last).filter(|i| right(*i)).count();
    assert!(agree * 10 > last * 7, "{agree}");
    assert!((last - 20..=last).any(right), "out of step at the end");
}

/// Feeds a band until `seconds`, losing `lost` samples after `keep` ones, again and again.
fn with_gaps(mut stream: Stream, keep: usize, lost: &[u64], blocks: usize) -> Vec<Burst> {
    let mut band = Band::new(RATE).unwrap();
    band.add(0).unwrap().unwrap();
    let mut samples = vec![Complex::new(0.0, 0.0); keep];
    let mut bursts = Vec::new();
    for i in 0..blocks {
        stream.fill(&mut samples);
        band.push(&samples, &mut |_, burst| bursts.push(burst));
        let lost = lost[i % lost.len()];
        stream.skip(lost);
        band.gap(lost, &mut |_, burst| bursts.push(burst));
    }
    bursts
}

#[test]
fn a_loss_of_known_length_leaves_the_slot_count_right() {
    let sent = downlink(2_000, 6);
    // From a few samples to several seconds, in samples at 72 ksps. A slot has 1020.
    let losses = [5, 71, 72, 500, 1_020, 1_021, 3_333, 20_000, 80_001, 300_017];
    for ppm in [0.0, 60.0] {
        let scene = scene().carrier(carrier(&sent)).noise(14.0).clock(ppm);
        let keep = 40 * 1_020 + 317;
        let bursts = with_gaps(scene.stream(), keep, &losses, 17);
        // A slot that a loss cut into may keep its training sequence and lose its label. Where the
        // losses were is known here: from the first to the last sample of each, with a margin for
        // the reach of the filter and the clock.
        let mut cuts = Vec::new();
        let mut now = 0;
        for lost in losses.iter().cycle().take(17) {
            now += keep as u64;
            cuts.push((now - 300, now + lost + 300));
            now += lost;
        }
        let touched = |slot: usize| {
            // Symbol 0 comes after 30.3 symbols, and the filter delays by 36 samples.
            let start = slot as u64 * 1_020 + 157;
            cuts.iter()
                .any(|(from, to)| start < *to && start + 1_020 > *from)
        };
        let first = first_slot(&sent, &bursts);
        let offset = first - count_of(&bursts[0]);
        let mut recognised = 0;
        for burst in &bursts {
            if let Some(label) = received_label(burst) {
                let slot = count_of(burst) + offset;
                // One bit error in the label at 14 dB is as good as impossible.
                if touched(slot) {
                    continue;
                }
                assert_eq!(label, slot, "{ppm} ppm");
                recognised += 1;
            }
        }
        println!("{ppm} ppm: {recognised} of {} recognised", bursts.len());
        // Only the slots that a loss touched are missing, not the ones after it.
        assert!(recognised >= 17 * 39 - 10, "{recognised}");
        let generation = bursts[0].sync_generation;
        assert!(
            bursts.iter().all(|b| b.sync_generation == generation),
            "the lock was lost"
        );
    }
}

#[test]
fn slots_inside_a_loss_are_handed_out_as_unknown() {
    let sent = downlink(200, 7);
    let scene = scene().carrier(carrier(&sent));
    let bursts = with_gaps(scene.stream(), 30 * 1_020, &[10 * 1_020], 3);
    // Every slot from the lock on, without a hole.
    for two in bursts.windows(2) {
        assert_eq!(count_of(&two[1]), count_of(&two[0]) + 1);
    }
    let lost: Vec<&Burst> = bursts
        .iter()
        .filter(|b| b.soft.iter().all(|s| *s == 0))
        .collect();
    assert_eq!(
        lost.len(),
        3 * 9,
        "nine whole slots fit into each of the three losses"
    );
    for burst in lost {
        assert_eq!(
            (burst.burst_type, burst.error_vector),
            (BurstType::Unknown, None)
        );
    }
}

#[test]
fn a_wrong_loss_count_is_noticed() {
    let sent = downlink(400, 8);
    let mut stream = scene().carrier(carrier(&sent)).noise(14.0).stream();
    let mut band = Band::new(RATE).unwrap();
    let id = band.add(0).unwrap().unwrap();
    let mut samples = vec![Complex::new(0.0, 0.0); 60 * 1_020];
    let mut bursts = Vec::new();
    stream.fill(&mut samples);
    band.push(&samples, &mut |_, burst| bursts.push(burst));
    // Told of half a slot, lost a third of one more.
    stream.skip(850);
    band.gap(510, &mut |_, burst| bursts.push(burst));
    let before = bursts.len();
    stream.fill(&mut samples);
    band.push(&samples, &mut |_, burst| bursts.push(burst));
    assert_eq!(
        band.carrier(id).unwrap().status().sync.state,
        SyncState::Locked
    );
    let (first, last) = (&bursts[0], bursts.last().unwrap());
    assert!(last.sync_generation > first.sync_generation, "a new lock");
    let sound = bursts[before..]
        .iter()
        .filter(|b| received_label(b).is_some())
        .count();
    assert!(sound > 45, "{sound}");
}

#[test]
fn a_lock_on_the_wrong_multiple_of_4500_hz_is_recovered_from() {
    let sent = downlink(300, 9);
    for hz in [2_600.0, -2_600.0, 3_000.0, -3_300.0, 4_500.0, -5_000.0] {
        let scene = scene().carrier(carrier(&sent).offset(hz)).noise(15.0);
        let got = receive(scene.stream(), RATE, 0.0, seconds(299));
        println!("{hz} Hz: locked after {:?} ms", got.locked_ms);
        assert!(got.locked_ms.is_some(), "{hz} Hz: no lock");
        assert_close(got.status.frequency_offset_hz, hz, 60.0);
        let tail = &got.bursts[got.bursts.len() - 50..];
        let sound = tail.iter().filter(|b| received_label(b).is_some()).count();
        assert!(sound >= 48, "{sound}");
    }
}

#[test]
fn pieces_of_any_size_give_the_same_bursts() {
    let sent = downlink(60, 10);
    let rate = 240_000;
    let samples = Scene::new(f64::from(rate))
        .carrier(carrier(&sent).offset(31_700.0))
        .noise(7.0)
        .clock(-40.0)
        .take(seconds(55));
    let (before, after) = samples.split_at(samples.len() / 2 + 77);
    let run = |sizes: &mut dyn FnMut() -> usize| {
        let mut band = Band::new(rate).unwrap();
        // 1.7 kHz off, so that the carrier also moves while it runs.
        band.add(60).unwrap().unwrap();
        let mut bursts = Vec::new();
        for (part, lost) in [(before, 1_000), (after, 0)] {
            let mut rest = part;
            while !rest.is_empty() {
                let (now, later) = rest.split_at(sizes().min(rest.len()));
                band.push(now, &mut |_, burst| bursts.push(burst));
                rest = later;
            }
            band.gap(lost, &mut |_, burst| bursts.push(burst));
        }
        bursts
    };
    let whole = run(&mut || usize::MAX);
    assert!(whole.len() > 45);
    let mut random = rng(11);
    let mut any = || 1 + (support::tx::uniform(&mut random) * 3_000.0) as usize;
    for (name, bursts) in [
        ("1", run(&mut || 1)),
        ("72", run(&mut || 72)),
        ("1000", run(&mut || 1_000)),
        ("random", run(&mut any)),
    ] {
        // Every field, the soft values and the error vector included.
        assert!(bursts == whole, "pieces of {name} differ");
    }
}

#[test]
fn a_carrier_takes_the_time_from_another_of_the_same_cell() {
    let mut random = rng(12);
    let main = Downlink::new(100, &mut random);
    let traffic = Downlink::new(100, &mut random);
    let elsewhere = Downlink::new(100, &mut random);
    let samples = Scene::new(240_000.0)
        .noise(15.0)
        .carrier(carrier(&main))
        .carrier(carrier(&traffic).offset(50_000.0).start(30.5))
        .carrier(carrier(&elsewhere).offset(-50_000.0).start(130.0))
        .take(seconds(99));
    let mut band = Band::new(240_000).unwrap();
    let ids = [0, 100, -100].map(|bin| band.add(bin).unwrap().unwrap());
    let (now, later) = samples.split_at(samples.len() / 2 + 1_234);
    band.push(now, &mut |_, _| {});
    // Nobody knows the time yet.
    assert!(!band.share_time(ids[0], ids[1]));
    let time = TdmaTime {
        slot_number: 3,
        frame_number: 7,
        multiframe_number: 21,
        hyperframe_number: 5,
    };
    band.carrier_mut(ids[0])
        .unwrap()
        .sync_mut()
        .set_time(time)
        .unwrap();
    assert!(band.share_time(ids[0], ids[1]));
    assert!(
        !band.share_time(ids[0], ids[2]),
        "its slots are not in step"
    );
    let mut bursts: [Vec<Burst>; 3] = Default::default();
    band.push(later, &mut |id, burst| {
        bursts[ids.iter().position(|i| *i == id).unwrap()].push(burst);
    });
    // Slots with the same label were sent at the same time.
    for burst in &bursts[1] {
        let label = received_label(burst);
        let twin = bursts[0]
            .iter()
            .find(|other| received_label(other) == label);
        if let Some(twin) = twin {
            assert_eq!(burst.time, twin.time);
        }
    }
    assert_eq!(bursts[0][0].time, time);
    assert!(bursts[1].len() > 45);
}

#[test]
fn what_a_slot_was_sent_as_is_recognised() {
    let sent = downlink(300, 13);
    let got = receive(
        scene().carrier(carrier(&sent)).stream(),
        RATE,
        0.0,
        seconds(299),
    );
    let first = first_slot(&sent, &got.bursts);
    for (i, burst) in got.bursts.iter().enumerate() {
        assert_eq!(
            burst.bits,
            sent.slot(first + i),
            "without noise nothing is wrong"
        );
        let sync = sent.slots[first + i] == SlotContent::Sync;
        let expected = if sync {
            BurstType::Synchronization
        } else {
            BurstType::NormalDownlink
        };
        assert_eq!(burst.burst_type, expected);
        for (bit, soft) in burst.bits.iter().zip(&burst.soft) {
            assert_eq!(*bit == 0, *soft > 0, "positive means 0");
        }
        // The loops still settle during the first few.
        let limit = if i < 10 { 0.15 } else { 0.03 };
        assert!(
            burst.error_vector.unwrap() < limit,
            "{i}: {:?}",
            burst.error_vector
        );
    }
}

#[test]
fn the_error_vector_follows_the_noise() {
    let sent = downlink(100, 14);
    let mut before = 0.0;
    for ebn0 in [25.0, 15.0, 10.0, 6.0] {
        let scene = scene().carrier(carrier(&sent)).noise(ebn0);
        let got = receive(scene.stream(), RATE, 0.0, seconds(99));
        let sum: f32 = got.bursts.iter().map(|b| b.error_vector.unwrap()).sum();
        let mean = sum / got.bursts.len() as f32;
        // The noise in one symbol relative to its size, which is 1.
        let expected = (0.5 / 10.0_f32.powf(ebn0 as f32 / 10.0)).sqrt();
        println!("{ebn0} dB: {mean:.3}, expected about {expected:.3}");
        assert!(mean > before && mean > 0.6 * expected && mean < 1.3 * expected);
        before = mean;
    }
}

/// Feeds noise for `minutes` and returns how often a lock was reported.
fn false_locks(minutes: f64, seed: u64) -> u64 {
    let mut stream = scene().noise(0.0).seed(seed).stream();
    let mut band = Band::new(RATE).unwrap();
    let id = band.add(0).unwrap().unwrap();
    let mut samples = vec![Complex::new(0.0, 0.0); RATE as usize / 100];
    let (mut locks, mut locked) = (0, false);
    for _ in 0..(minutes * 6_000.0) as usize {
        stream.fill(&mut samples);
        band.push(&samples, &mut |_, _| {});
        let now = band.carrier(id).unwrap().status().sync.state == SyncState::Locked;
        locks += u64::from(now && !locked);
        locked = now;
    }
    let drift = band.carrier(id).unwrap().status().frequency_offset_hz;
    println!("{minutes} minutes of noise: {locks} locks, frequency pulled by {drift:.0} Hz");
    locks
}

#[test]
fn noise_is_not_a_carrier() {
    assert_eq!(false_locks(2.0, 1), 0);
}

#[test]
#[ignore = "long: run by tools/check/run.sh --full"]
fn an_hour_of_noise_gives_at_most_one_false_lock() {
    let locks: u64 = std::thread::scope(|scope| {
        let parts: Vec<_> = (0..4)
            .map(|i| scope.spawn(move || false_locks(15.0, 100 + i)))
            .collect();
        parts.into_iter().map(|part| part.join().unwrap()).sum()
    });
    assert!(locks <= 1, "{locks}");
}

/// The app compares it with the frequency, to within 20 ppm.
#[test]
fn a_second_and_a_half_measure_the_symbol_clock() {
    let sent = downlink(200, 30);
    let mut worst: f64 = 0.0;
    for ppm in [-100.0, -20.0, 0.0, 20.0, 100.0] {
        for seed in 0..6 {
            let scene = scene()
                .seed(seed)
                .carrier(carrier(&sent))
                .noise(8.0)
                .clock(ppm);
            let got = receive(scene.stream(), RATE, 0.0, 1.5);
            let error = got.status.mean_clock_error_ppm.expect("locked") + ppm;
            worst = worst.max(error.abs());
        }
    }
    println!("the symbol clock is measured to {worst:.1} ppm");
    assert!(worst < 12.0, "{worst}");
}

#[test]
#[ignore = "long: run by tools/check/run.sh --full"]
fn ten_minutes_with_a_wrong_clock_lose_and_repeat_no_slot() {
    std::thread::scope(|scope| {
        for (seed, ppm) in [(20, -100.0), (21, 100.0)] {
            scope.spawn(move || {
                // 10 minutes are 42353 slots.
                let sent = downlink(42_400, seed);
                let scene = scene()
                    .carrier(carrier(&sent).offset(400.0))
                    .noise(9.0)
                    .clock(ppm);
                let got = receive(scene.stream(), RATE, 0.0, 600.0);
                let first = first_slot(&sent, &got.bursts);
                println!(
                    "{ppm} ppm: {} slots, clock measured at {:.1} ppm, on average {:.2} ppm",
                    got.bursts.len(),
                    got.status.clock_error_ppm,
                    got.status.mean_clock_error_ppm.unwrap()
                );
                assert!(got.bursts.len() > 42_340);
                assert_close(got.status.mean_clock_error_ppm.unwrap(), -ppm, 0.5);
                let offset = first - count_of(&got.bursts[0]);
                for (i, burst) in got.bursts.iter().enumerate() {
                    assert_eq!(count_of(burst) + offset, first + i);
                    // Bit errors are expected, but no other slot would agree this well.
                    let wrong = support::receive::wrong_bits(&burst.bits, sent.slot(first + i));
                    assert!(wrong < 60, "slot {i}: {wrong} wrong bits");
                }
            });
        }
    });
}
