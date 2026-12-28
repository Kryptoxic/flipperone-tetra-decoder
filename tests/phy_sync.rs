//! `phy::sync` and the classification in `phy::burst`, through the public interface only and with a
//! generator of its own: locking, counting, missed bursts, and staying unlocked on noise.

use tetra::phy::burst::{
    BurstType, CONTROL_UPLINK_SUBSLOT1_LAYOUT, NORMAL_CONTINUOUS_DOWNLINK_LAYOUT,
    NORMAL_TRAINING_SEQUENCE_3, NORMAL_UPLINK_LAYOUT, SYNC_CONTINUOUS_DOWNLINK_LAYOUT, TdmaTime,
    TrainingSequence, classify_burst,
};
use tetra::phy::sync::{BurstSynchronizer, SyncConfig, SyncState};
use tetra::phy::{BITS_PER_SYMBOL, Symbol, SymbolDecision};

/// Deterministic xorshift64* PRNG, independent of every other test file's
/// (and `sync.rs`'s own inline) copy.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_bit(&mut self) -> u8 {
        u8::try_from(self.next_u64() & 1).expect("one bit fits in u8")
    }
}

/// Builds one 510-bit **continuous downlink** slot: random payload, with
/// `q11..q22` planted at bits 0..12 (so `classify_burst`'s continuity probe
/// sees a continuous burst, per EN 300 392-2 tables 9.7/9.9) and `sequence`
/// planted at `offset`.
fn downlink_slot_bits(sequence: TrainingSequence, offset: usize, rng: &mut Rng) -> Vec<u8> {
    let mut bits: Vec<u8> = (0..510).map(|_| rng.next_bit()).collect();
    bits[0..12].copy_from_slice(&NORMAL_TRAINING_SEQUENCE_3[10..22]);
    bits[offset..offset + sequence.len()].copy_from_slice(sequence.bits());
    bits
}

fn bits_to_decisions(bits: &[u8]) -> Vec<SymbolDecision> {
    bits.as_chunks::<BITS_PER_SYMBOL>()
        .0
        .iter()
        .map(|pair| {
            let value = (pair[0] << 1) | pair[1];
            SymbolDecision::new(Symbol::from_value(value).expect("2 bits < 4"), 1.0)
        })
        .collect()
}

/// `count` back-to-back normal continuous downlink slots (training sequence
/// 1, the standard's most common case).
fn downlink_stream(count: usize, rng: &mut Rng) -> Vec<SymbolDecision> {
    let offset = NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.training.start;
    (0..count)
        .flat_map(|_| {
            bits_to_decisions(&downlink_slot_bits(TrainingSequence::Normal1, offset, rng))
        })
        .collect()
}

/// A slot of uniformly random symbols — no training sequence
/// at all.
fn random_slot(rng: &mut Rng) -> Vec<SymbolDecision> {
    (0..255)
        .map(|_| {
            let value = u8::try_from(rng.next_u64() & 3).expect("2 bits < 4");
            SymbolDecision::new(Symbol::from_value(value).expect("< 4"), 1.0)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Locking, block-split equivalence, TDMA rollover, sync rate
// ---------------------------------------------------------------------------

#[test]
fn locks_within_the_configured_confirmations_and_emits_one_burst_per_slot() {
    let mut rng = Rng::new(0xA5A5_0001);
    let config = SyncConfig::default();
    let confirmations = config.confirmations_to_lock;
    let stream = downlink_stream(40, &mut rng);

    let mut sync = BurstSynchronizer::new(config);
    let mut bursts = Vec::new();
    let mut locked_at_slot = None;
    for (slot_index, chunk) in stream.chunks(255).enumerate() {
        let emitted = sync.push(chunk).expect("push");
        bursts.extend(emitted);
        if locked_at_slot.is_none() && sync.status().state == SyncState::Locked {
            locked_at_slot = Some(slot_index);
        }
    }

    // Locking must happen (a black-box bound: well within the 40 slots
    // pushed, and no later than roughly hunt-window + confirmations).
    let locked_at_slot = locked_at_slot.expect("synchronizer never locked");
    assert!(
        locked_at_slot <= 2 + confirmations as usize + 2,
        "locked suspiciously late, at slot {locked_at_slot}"
    );
    assert_eq!(sync.status().state, SyncState::Locked);
    assert!(!bursts.is_empty());

    // One burst per slot thereafter, all correctly classified.
    for burst in &bursts {
        assert_eq!(burst.burst_type, BurstType::NormalDownlink);
        assert_eq!(burst.bits.len(), 510);
        assert_eq!(burst.training_sequence, Some(TrainingSequence::Normal1));
        assert_eq!(
            burst.training_offset,
            Some(NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.training.start)
        );
        assert!((burst.correlation - 1.0).abs() < 1e-6);
    }

    // `status().sync_rate` is close to 1.0 on this all-clean stream.
    assert!(
        sync.status().sync_rate > 0.95,
        "sync_rate {}",
        sync.status().sync_rate
    );
}

#[test]
fn block_split_pushes_reproduce_the_single_shot_result() {
    let mut rng = Rng::new(0xA5A5_0002);
    let stream = downlink_stream(30, &mut rng);

    let mut whole = BurstSynchronizer::default();
    let reference = whole.push(&stream).expect("push");
    assert!(!reference.is_empty());

    for block_size in [1usize, 7, 97, 255, 511] {
        let mut sync = BurstSynchronizer::default();
        let mut got = Vec::new();
        for chunk in stream.chunks(block_size) {
            got.extend(sync.push(chunk).expect("push"));
        }
        assert_eq!(got.len(), reference.len(), "block size {block_size}");
        assert_eq!(got, reference, "block size {block_size}");
        assert_eq!(
            sync.status().state,
            whole.status().state,
            "block size {block_size}"
        );
    }
}

#[test]
fn tdma_time_advances_slot_frame_multiframe_across_a_rollover() {
    let mut rng = Rng::new(0xA5A5_0003);
    let mut sync = BurstSynchronizer::default();
    for _ in 0..12 {
        sync.push(&downlink_stream(1, &mut rng)).expect("push");
    }
    assert_eq!(sync.status().state, SyncState::Locked);

    // Set up right at a slot/frame/multiframe/hyperframe rollover point:
    // last slot of the last frame of the last multiframe.
    let just_before_rollover = TdmaTime {
        slot_number: 4,
        frame_number: 18,
        multiframe_number: 60,
        hyperframe_number: 999,
    };
    sync.set_time(just_before_rollover).expect("valid time");

    let mut times = Vec::new();
    for _ in 0..3 {
        let bursts = sync.push(&downlink_stream(1, &mut rng)).expect("push");
        assert_eq!(bursts.len(), 1);
        times.push(bursts[0].time);
    }

    // Burst 0 is delivered *at* the time that was in force when it was
    // received, i.e. exactly the value `set_time` installed.
    assert_eq!(times[0], just_before_rollover);
    // Slot rolls 4 -> 1, carrying frame 18 -> 1, carrying multiframe
    // 60 -> 1, carrying hyperframe 999 -> 1000 — all four counters roll at
    // once, per EN 300 392-2 section 9.4.3.
    assert_eq!(
        times[1],
        TdmaTime {
            slot_number: 1,
            frame_number: 1,
            multiframe_number: 1,
            hyperframe_number: 1000,
        }
    );
    assert_eq!(times[2].slot_number, 2);
    assert_eq!(times[2].frame_number, 1);
    assert_eq!(times[2].multiframe_number, 1);
    assert_eq!(times[2].hyperframe_number, 1000);
    for t in &times {
        assert!(t.is_valid());
    }
}

// ---------------------------------------------------------------------------
// Miss tolerance, unlock, and "never locks on noise"
// ---------------------------------------------------------------------------

#[test]
fn a_single_corrupted_burst_mid_stream_stays_locked_with_a_lower_sync_rate() {
    let mut rng = Rng::new(0xA5A5_0004);
    let mut sync = BurstSynchronizer::default();
    for _ in 0..12 {
        sync.push(&downlink_stream(1, &mut rng)).expect("push");
    }
    assert_eq!(sync.status().state, SyncState::Locked);
    assert!((sync.status().sync_rate - 1.0).abs() < 1e-6);

    // One slot of pure random symbols: `misses_to_unlock` (default 5) means a
    // single miss must not drop the lock.
    let miss = random_slot(&mut rng);
    sync.push(&miss).expect("push");
    assert_eq!(
        sync.status().state,
        SyncState::Locked,
        "a single missed burst must not unlock the synchronizer"
    );

    // More good slots afterwards, then the sync rate reflects the one miss.
    for _ in 0..20 {
        sync.push(&downlink_stream(1, &mut rng)).expect("push");
    }
    assert_eq!(sync.status().state, SyncState::Locked);
    assert!(
        sync.status().sync_rate < 1.0,
        "sync_rate should reflect the earlier miss: {}",
        sync.status().sync_rate
    );
    assert!(
        sync.status().sync_rate > 0.8,
        "one miss among ~33 slots should barely dent sync_rate: {}",
        sync.status().sync_rate
    );
}

#[test]
fn consecutive_misses_past_the_configured_limit_unlock_the_synchronizer() {
    let mut rng = Rng::new(0xA5A5_0005);
    let config = SyncConfig::default();
    let misses_to_unlock = config.misses_to_unlock;

    let mut sync = BurstSynchronizer::new(config);
    for _ in 0..12 {
        sync.push(&downlink_stream(1, &mut rng)).expect("push");
    }
    assert_eq!(sync.status().state, SyncState::Locked);

    // Feed more than `misses_to_unlock` consecutive slots of random symbols.
    let mut unlocked = false;
    for _ in 0..(misses_to_unlock as usize + 3) {
        sync.push(&random_slot(&mut rng)).expect("push");
        if sync.status().state == SyncState::Hunting {
            unlocked = true;
            break;
        }
    }
    assert!(
        unlocked,
        "synchronizer failed to unlock after {misses_to_unlock}+ consecutive misses"
    );
}

#[test]
fn a_random_only_stream_never_locks() {
    let mut rng = Rng::new(0xA5A5_0006);
    let mut sync = BurstSynchronizer::default();
    let mut any_bursts = false;
    for _ in 0..400 {
        let bursts = sync.push(&random_slot(&mut rng)).expect("push");
        any_bursts |= !bursts.is_empty();
        assert_ne!(sync.status().state, SyncState::Locked);
    }
    assert!(!any_bursts, "random symbols must never produce a burst");
    assert_eq!(sync.status().bursts_confirmed, 0);
}

// ---------------------------------------------------------------------------
// A single `push()` call carrying multiple slots must always *return*.
//
// Regression coverage for a livelock in `BurstSynchronizer::push`: its inner
// loop toggles `Hunting -> Verifying -> (miss) -> Hunting` without ever
// consuming new input when a hunting peak inside the *already-buffered*
// decisions fails verification against later data still in that same
// buffer — `unlock()` rewinds `hunt_from` back to the start of the buffer,
// `hunt()` deterministically re-finds the identical peak, and the same
// verification slot fails the identical way, forever, inside one `push()`
// call. Every random-symbol test elsewhere in this file pushes one slot
// (255 symbols) at a time and therefore never exercises this path — these
// three do, each in a single call carrying several slots at once. All three
// hang the whole process on the buggy code, so they are developed and
// re-verified under a wall-clock `timeout` around `cargo test`, not an
// in-test timeout (this crate's proptest dev-dependency deliberately
// excludes the `timeout`/`fork` features — see `Cargo.toml`).
// ---------------------------------------------------------------------------

/// `count` uniformly random symbols — the same shape as
/// [`random_slot`] but for an arbitrary (not necessarily slot-sized) length.
fn random_symbols(count: usize, rng: &mut Rng) -> Vec<SymbolDecision> {
    (0..count)
        .map(|_| {
            let value = u8::try_from(rng.next_u64() & 3).expect("2 bits < 4");
            SymbolDecision::new(Symbol::from_value(value).expect("< 4"), 1.0)
        })
        .collect()
}

#[test]
fn a_single_push_of_many_random_slots_returns_and_stays_hunting() {
    let mut rng = Rng::new(0xA5A5_0009);
    let mut sync = BurstSynchronizer::default();

    // >= 4 slots (>= 1020 symbols) of noise in *one* `push()` call. A hunting
    // peak is expected roughly every 33 slots on noise (see the module docs'
    // false-lock table), so a run this long has a real chance of hitting one
    // and failing verification inside the same call — exactly the shape that
    // must not livelock.
    let chunk = random_symbols(4 * 255, &mut rng);
    assert!(chunk.len() >= 1020);

    let bursts = sync.push(&chunk).expect("push must return");
    assert!(
        bursts.is_empty(),
        "random symbols must never produce a burst"
    );
    assert_ne!(sync.status().state, SyncState::Locked);
}

#[test]
fn a_single_push_of_one_valid_burst_then_noise_returns() {
    let mut rng = Rng::new(0xA5A5_000A);
    let mut sync = BurstSynchronizer::default();

    // One clean, classifiable downlink slot (guarantees a hunting peak),
    // followed by two slots of noise in the *same* `push()` call. A single
    // clean slot can never reach `confirmations_to_lock` (default 3) on its
    // own, so the noise that follows is guaranteed to fail verification —
    // this is the most direct, deterministic reproduction of the livelock
    // (versus (a)'s probabilistic one).
    let mut chunk = downlink_stream(1, &mut rng);
    chunk.extend(random_symbols(255, &mut rng));
    chunk.extend(random_symbols(255, &mut rng));
    assert!(chunk.len() >= 3 * 255);

    let bursts = sync.push(&chunk).expect("push must return");
    assert!(
        bursts.is_empty(),
        "a single clean slot cannot reach confirmations_to_lock"
    );
    // Whatever state the fix leaves it in (back to Hunting once verification
    // fails, or still Verifying pending more data), it must not be Locked:
    // no run of on-grid confirmations was possible here.
    assert_ne!(sync.status().state, SyncState::Locked);
}

#[test]
fn a_long_random_stream_in_large_chunks_never_locks() {
    let mut rng = Rng::new(0xA5A5_000B);
    let mut sync = BurstSynchronizer::default();
    // ~20 calls of 2000 symbols each (~8 slots per call, ~157 slots total):
    // large enough per call to risk a same-call hunt-then-fail-verify cycle
    // repeatedly, and enough calls that a livelock on any one of them would
    // hang the test rather than just costing one iteration.
    for call in 0..20 {
        let chunk = random_symbols(2_000, &mut rng);
        let bursts = sync
            .push(&chunk)
            .unwrap_or_else(|e| panic!("push must return (call {call}): {e}"));
        assert!(
            bursts.is_empty(),
            "random symbols must never produce a burst (call {call})"
        );
        assert_ne!(sync.status().state, SyncState::Locked, "call {call}");
    }
}

// ---------------------------------------------------------------------------
// `set_time` override
// ---------------------------------------------------------------------------

#[test]
fn set_time_override_takes_effect_on_the_next_burst() {
    let mut rng = Rng::new(0xA5A5_0007);
    let mut sync = BurstSynchronizer::default();
    for _ in 0..12 {
        sync.push(&downlink_stream(1, &mut rng)).expect("push");
    }
    assert_eq!(sync.status().state, SyncState::Locked);

    let bsch_time = TdmaTime {
        slot_number: 2,
        frame_number: 9,
        multiframe_number: 30,
        hyperframe_number: 41,
    };
    sync.set_time(bsch_time).expect("valid time");
    assert_eq!(sync.status().time, Some(bsch_time));

    let bursts = sync.push(&downlink_stream(1, &mut rng)).expect("push");
    assert_eq!(bursts.len(), 1);
    assert_eq!(bursts[0].time, bsch_time);
    assert_eq!(sync.status().time, Some(bsch_time.next_slot()));
}

// ---------------------------------------------------------------------------
// `classify_burst` on a synthetic burst of each representative layout
// ---------------------------------------------------------------------------

#[test]
fn classify_burst_identifies_every_representative_layout() {
    let mut rng = Rng::new(0xA5A5_0008);

    // Normal continuous downlink, both admissible training sequences.
    for sequence in [TrainingSequence::Normal1, TrainingSequence::Normal2] {
        let bits = downlink_slot_bits(
            sequence,
            NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.training.start,
            &mut rng,
        );
        let (burst_type, peak) = classify_burst(&bits).expect("classifies");
        assert_eq!(burst_type, BurstType::NormalDownlink);
        assert_eq!(peak.training_sequence, sequence);
        assert!((peak.score - 1.0).abs() < 1e-6);
    }

    // Synchronization continuous downlink.
    let bits = downlink_slot_bits(
        TrainingSequence::Synchronization,
        SYNC_CONTINUOUS_DOWNLINK_LAYOUT.training.start,
        &mut rng,
    );
    let (burst_type, peak) = classify_burst(&bits).expect("classifies");
    assert_eq!(burst_type, BurstType::Synchronization);
    assert_eq!(peak.training_sequence, TrainingSequence::Synchronization);
    assert!((peak.score - 1.0).abs() < 1e-6);

    // Normal uplink burst: no continuity probe applies (uplink has no q3
    // fragments), so a plain random slot with the sequence planted suffices.
    let mut bits: Vec<u8> = (0..510).map(|_| rng.next_bit()).collect();
    let offset = NORMAL_UPLINK_LAYOUT.training.start;
    bits[offset..offset + TrainingSequence::Normal1.len()]
        .copy_from_slice(TrainingSequence::Normal1.bits());
    let (burst_type, peak) = classify_burst(&bits).expect("classifies");
    assert_eq!(burst_type, BurstType::NormalUplink);
    assert_eq!(peak.training_sequence, TrainingSequence::Normal1);

    // Control uplink burst (subslot 1): extended training sequence.
    let mut bits: Vec<u8> = (0..510).map(|_| rng.next_bit()).collect();
    let offset = CONTROL_UPLINK_SUBSLOT1_LAYOUT.training.start;
    bits[offset..offset + TrainingSequence::Extended.len()]
        .copy_from_slice(TrainingSequence::Extended.bits());
    let (burst_type, peak) = classify_burst(&bits).expect("classifies");
    assert_eq!(burst_type, BurstType::ControlUplink);
    assert_eq!(peak.training_sequence, TrainingSequence::Extended);
}
