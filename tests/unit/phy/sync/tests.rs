use super::*;
use crate::phy::Symbol;

impl BurstSynchronizer {
    /// Installs a configuration without the public constructor's normalization.
    fn force_config_unchecked(&mut self, config: SyncConfig) {
        self.config = config;
    }
}
use crate::phy::burst::{
    BITS_PER_SLOT, BurstType, NORMAL_CONTINUOUS_DOWNLINK_LAYOUT, NORMAL_TRAINING_SEQUENCE_3,
    SYNC_CONTINUOUS_DOWNLINK_LAYOUT,
};

/// xorshift64* — a deterministic PRNG so every measurement below is
/// reproducible without pulling in a dependency.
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

    fn next_symbol(&mut self) -> Symbol {
        let value = u8::try_from(self.next_u64() & 3).expect("two bits fit in u8");
        Symbol::from_value(value).expect("value < 4")
    }
}

/// A **continuous downlink** slot of random payload with `sequence` planted
/// at its standardized position, as bits.
///
/// `q11..q22` are planted at slot bits 0..12 too (EN 300 392-2 tables 9.7
/// and 9.9), so the continuity probe in
/// [`crate::phy::burst::classify_burst`] sees a continuous burst rather
/// than deciding on noise.
fn slot_bits(sequence: TrainingSequence, offset: usize, rng: &mut Rng) -> Vec<u8> {
    let mut bits: Vec<u8> = (0..BITS_PER_SLOT).map(|_| rng.next_bit()).collect();
    bits[0..12].copy_from_slice(&NORMAL_TRAINING_SEQUENCE_3[10..22]);
    bits[offset..offset + sequence.len()].copy_from_slice(sequence.bits());
    bits
}

fn bits_to_decisions(bits: &[u8]) -> Vec<SymbolDecision> {
    bits.as_chunks::<BITS_PER_SYMBOL>()
        .0
        .iter()
        .map(|pair| {
            let symbol = Symbol::from_value((pair[0] << 1) | pair[1]).expect("value < 4");
            SymbolDecision::new(symbol, 1.0)
        })
        .collect()
}

/// `count` slots of uniform random symbols.
fn noise_stream(count: usize, rng: &mut Rng) -> Vec<SymbolDecision> {
    (0..count * SYMBOLS_PER_SLOT)
        .map(|_| SymbolDecision::new(rng.next_symbol(), 1.0))
        .collect()
}

/// `count` back-to-back normal downlink slots.
fn downlink_stream(count: usize, rng: &mut Rng) -> Vec<SymbolDecision> {
    let offset = NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.training.start;
    (0..count)
        .flat_map(|_| bits_to_decisions(&slot_bits(TrainingSequence::Normal1, offset, rng)))
        .collect()
}

// -- correlation --------------------------------------------------------

#[test]
fn correlation_is_antipodal_not_a_match_fraction() {
    let sequence = TrainingSequence::Normal1;
    let exact = sequence.bits().to_vec();
    let inverted: Vec<u8> = exact.iter().map(|bit| 1 - bit).collect();
    assert!((correlation_score(&exact, sequence.bits()).expect("same length") - 1.0).abs() < 1e-6);
    // A plain match fraction would report 0.0 here and hide the inversion.
    assert!(
        (correlation_score(&inverted, sequence.bits()).expect("same length") + 1.0).abs() < 1e-6
    );
    // (2a - L) / L for a = 21 of 22.
    let mut one_error = exact.clone();
    one_error[0] ^= 1;
    let score = correlation_score(&one_error, sequence.bits()).expect("same length");
    assert!((score - (2.0 * 21.0 - 22.0) / 22.0).abs() < 1e-6, "{score}");
    // Degenerate inputs.
    assert!(correlation_score(&[], &[]).is_none());
    assert!(correlation_score(&[1, 0], sequence.bits()).is_none());
}

#[test]
fn correlate_returns_one_score_per_offset_and_peaks_where_planted() {
    let mut rng = Rng::new(0xC0FF_EE01);
    let sequence = TrainingSequence::Synchronization;
    let offset = SYNC_CONTINUOUS_DOWNLINK_LAYOUT.training.start;
    let bits = slot_bits(sequence, offset, &mut rng);

    let scores = correlate(&bits, sequence);
    assert_eq!(scores.len(), BITS_PER_SLOT - sequence.len() + 1);
    assert!((scores[offset] - 1.0).abs() < 1e-6);
    assert!(scores.iter().all(|s| (-1.0..=1.0).contains(s)));

    let peak = find_training_sequence(&bits, sequence, 0.8).expect("planted sequence found");
    assert_eq!(peak.offset, offset);
    assert_eq!(peak.training_sequence, sequence);
    assert!((peak.score - 1.0).abs() < 1e-6);
    assert_eq!(correlate_at(&bits, offset, sequence), Some(peak.score));

    // Too short, unreachable offset, and a threshold nothing can meet.
    assert!(correlate(&bits[..10], sequence).is_empty());
    assert!(correlate_at(&bits, BITS_PER_SLOT, sequence).is_none());
    assert!(find_training_sequence(&bits, sequence, f32::NAN).is_none());
    assert!(find_training_sequence(&bits[..10], sequence, 0.0).is_none());
}

/// Measures row 3 of the false-lock table in the module docs.
#[test]
fn false_peak_rate_matches_the_analysis() {
    // 200 000 symbol-aligned offsets of uniform random bits. Analysis:
    // P(any of y, n, p passes at 0.80) = 1.2115e-4 per offset, so the
    // expectation is 24.2 peaks. The bound below is ~5 sigma on a Poisson
    // with that mean, so the test is stable but would still catch an
    // order-of-magnitude regression in the threshold arithmetic.
    const OFFSETS: usize = 200_000;
    let mut rng = Rng::new(0xC0FF_EE02);
    let bits: Vec<u8> = (0..OFFSETS * BITS_PER_SYMBOL + MAX_TRAINING_SEQUENCE_BITS)
        .map(|_| rng.next_bit())
        .collect();

    let mut peaks = 0_usize;
    for symbol in 0..OFFSETS {
        let offset = symbol * BITS_PER_SYMBOL;
        for candidate in DOWNLINK_CANDIDATES {
            if correlate_at(&bits, offset, candidate.training_sequence)
                .is_some_and(|score| score >= 0.80)
            {
                peaks += 1;
                break;
            }
        }
    }
    let measured = peaks as f64 / OFFSETS as f64;
    assert!(
        peaks < 50,
        "measured {peaks} false peaks in {OFFSETS} offsets ({measured:.3e}/offset); \
             analysis predicts ~24 (1.21e-4/offset)"
    );
    assert!(
        peaks > 5,
        "measured only {peaks} false peaks; analysis predicts ~24"
    );
}

// -- state machine ------------------------------------------------------

#[test]
fn a_fresh_synchronizer_is_hunting_and_reports_no_sync() {
    let sync = BurstSynchronizer::default();
    let status = sync.status();
    assert_eq!(status.state, SyncState::Hunting);
    assert!(status.sync_rate.abs() < f32::EPSILON);
    assert_eq!(status.bursts_detected, 0);
    assert_eq!(status.bursts_confirmed, 0);
    assert!(status.time.is_none());
    assert!((sync.config().correlation_threshold - 0.80).abs() < f32::EPSILON);
    assert_eq!(sync.buffered_symbols(), 0);
}

#[test]
fn reset_returns_to_the_initial_state() {
    let mut rng = Rng::new(0xC0FF_EE03);
    let mut sync = BurstSynchronizer::new(SyncConfig {
        correlation_threshold: 0.5,
        ..SyncConfig::default()
    });
    sync.push(&downlink_stream(8, &mut rng)).expect("push");
    assert_ne!(sync.status().state, SyncState::Hunting);
    sync.reset();
    assert_eq!(sync.status().state, SyncState::Hunting);
    assert_eq!(sync.buffered_symbols(), 0);
    assert_eq!(sync.status().bursts_detected, 0);
    // Configuration survives a reset; only state is cleared.
    assert!((sync.config().correlation_threshold - 0.5).abs() < f32::EPSILON);
}

#[test]
fn locks_on_a_synthetic_downlink_stream_and_counts_slots() {
    let mut rng = Rng::new(0xC0FF_EE04);
    let mut sync = BurstSynchronizer::default();
    let confirmations = sync.config().confirmations_to_lock;

    let mut bursts = Vec::new();
    let mut locked_after = None;
    for slot in 0..24_usize {
        let chunk = downlink_stream(1, &mut rng);
        let emitted = sync.push(&chunk).expect("push");
        bursts.extend(emitted);
        if locked_after.is_none() && sync.status().state == SyncState::Locked {
            locked_after = Some(slot);
        }
    }

    let status = sync.status();
    assert_eq!(status.state, SyncState::Locked);
    // Push 0 only buffers; push 1 completes the 2-slot hunting window and
    // aims at the *following* boundary; pushes 2..=1+N each contribute one
    // on-grid confirmation, and the last of them locks.
    let expected_lock_slot = HUNT_MIN_SYMBOLS / SYMBOLS_PER_SLOT - 1 + confirmations as usize;
    assert_eq!(locked_after, Some(expected_lock_slot));

    assert!(!bursts.is_empty());
    for burst in &bursts {
        assert_eq!(burst.burst_type, BurstType::NormalDownlink);
        assert_eq!(burst.bits.len(), BITS_PER_SLOT);
        assert_eq!(burst.soft.len(), BITS_PER_SLOT);
        assert_eq!(burst.training_sequence, Some(TrainingSequence::Normal1));
        assert_eq!(
            burst.training_offset,
            Some(NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.training.start)
        );
        assert!((burst.correlation - 1.0).abs() < 1e-6);
    }

    // TDMA time advances exactly one slot per burst, 1-based and wrapping
    // at 4 slots per frame (EN 300 392-2 section 9.4.3).
    for pair in bursts.windows(2) {
        assert_eq!(pair[1].time, pair[0].time.next_slot());
    }
    // The counter starts at slot 1 on the first confirmation, so the first
    // emitted burst (the N-th confirmation) carries slot number N.
    assert_eq!(bursts[0].time.slot_number, confirmations as u8);

    // Every evaluated slot was a hit.
    assert!(
        (status.sync_rate - 1.0).abs() < 1e-6,
        "{}",
        status.sync_rate
    );
    assert_eq!(status.bursts_confirmed + 1, status.bursts_detected);
    assert!(status.time.is_some());
}

#[test]
fn a_large_push_is_equivalent_to_many_small_ones() {
    let mut rng = Rng::new(0xC0FF_EE05);
    let stream = downlink_stream(20, &mut rng);

    let mut whole = BurstSynchronizer::default();
    let a = whole.push(&stream).expect("push");

    let mut piecemeal = BurstSynchronizer::default();
    let mut b = Vec::new();
    for chunk in stream.chunks(37) {
        b.extend(piecemeal.push(chunk).expect("push"));
    }

    assert_eq!(a, b);
    assert_eq!(whole.status().state, piecemeal.status().state);
    assert_eq!(
        whole.status().bursts_confirmed,
        piecemeal.status().bursts_confirmed
    );
}

#[test]
fn tolerates_a_two_symbol_timing_slip() {
    // Insert 2 extra symbols mid-stream: the slot grid shifts by 4 bits,
    // which is exactly `alignment_tolerance_bits`.
    let mut rng = Rng::new(0xC0FF_EE06);
    let mut stream = downlink_stream(10, &mut rng);
    let slip = [SymbolDecision::new(Symbol::PiOver4, 1.0); 2];
    stream.splice(8 * SYMBOLS_PER_SLOT..8 * SYMBOLS_PER_SLOT, slip);
    stream.extend(downlink_stream(10, &mut rng));

    let mut sync = BurstSynchronizer::default();
    let mut bursts = Vec::new();
    for chunk in stream.chunks(SYMBOLS_PER_SLOT) {
        bursts.extend(sync.push(chunk).expect("push"));
    }
    assert_eq!(sync.status().state, SyncState::Locked);
    assert!(sync.status().sync_rate > 0.9, "{}", sync.status().sync_rate);
    assert!(bursts.len() > 10);
}

#[test]
fn bit_errors_degrade_then_break_the_lock() {
    let offset = NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.training.start;
    // 0, 1 and 2 wrong training bits stay above the 0.80 threshold
    // (score 1.000, 0.909, 0.818); 3 wrong (0.727) does not.
    for errors in 0..=2_usize {
        let mut rng = Rng::new(0xC0FF_EE07 + errors as u64);
        let mut sync = BurstSynchronizer::default();
        for _ in 0..16 {
            let mut bits = slot_bits(TrainingSequence::Normal1, offset, &mut rng);
            for i in 0..errors {
                bits[offset + i] ^= 1;
            }
            sync.push(&bits_to_decisions(&bits)).expect("push");
        }
        let status = sync.status();
        assert_eq!(status.state, SyncState::Locked, "{errors} bit errors");
        assert!((status.sync_rate - 1.0).abs() < 1e-6, "{errors} bit errors");
    }

    // Lock first on clean slots, then corrupt the training sequence and
    // watch the lock survive `misses_to_unlock - 1` bad slots and die on
    // the next.
    let mut rng = Rng::new(0xC0FF_EE08);
    let mut sync = BurstSynchronizer::default();
    let misses_to_unlock = sync.config().misses_to_unlock;
    for _ in 0..12 {
        sync.push(&downlink_stream(1, &mut rng)).expect("push");
    }
    assert_eq!(sync.status().state, SyncState::Locked);

    let mut lost_after = None;
    for slot in 1..=misses_to_unlock + 4 {
        let mut bits = slot_bits(TrainingSequence::Normal1, offset, &mut rng);
        for i in 0..8 {
            bits[offset + i] ^= 1;
        }
        sync.push(&bits_to_decisions(&bits)).expect("push");
        if lost_after.is_none() && sync.status().state == SyncState::Hunting {
            lost_after = Some(slot);
        }
    }
    // Pushing slot N makes slot N-1 evaluable (the drift search needs
    // look-ahead), so the unlock is observed one push late.
    assert_eq!(lost_after, Some(misses_to_unlock + 1));
    assert!(sync.status().sync_rate < 1.0);
}

#[test]
fn random_symbols_never_lock() {
    // 600 slots (~8.5 s of air time) of uniform random symbols. From the
    // module docs the false-lock probability is 6.8e-12 per slot, so a lock
    // here would mean a real regression, not bad luck. Hunting peaks are
    // expected (~3 % per slot) and are exactly what `Verifying` filters.
    const SLOTS: usize = 600;
    let mut rng = Rng::new(0xC0FF_EE09);
    let mut sync = BurstSynchronizer::default();
    for _ in 0..SLOTS {
        let chunk: Vec<SymbolDecision> = (0..SYMBOLS_PER_SLOT)
            .map(|_| SymbolDecision::new(rng.next_symbol(), 1.0))
            .collect();
        let bursts = sync.push(&chunk).expect("push");
        assert!(bursts.is_empty(), "random symbols produced a burst");
        assert_ne!(sync.status().state, SyncState::Locked);
        assert!(
            sync.buffered_symbols() <= HUNT_BUFFER_SYMBOLS + SYMBOLS_PER_SLOT,
            "buffer grew to {} symbols",
            sync.buffered_symbols()
        );
    }
    assert_eq!(sync.status().state, SyncState::Hunting);
    assert_eq!(sync.status().bursts_confirmed, 0);
}

#[test]
fn memory_stays_bounded_over_a_long_locked_stream() {
    let mut rng = Rng::new(0xC0FF_EE0A);
    let mut sync = BurstSynchronizer::default();
    let mut peak_buffer = 0;
    let mut bursts = 0_usize;
    for _ in 0..500 {
        bursts += sync
            .push(&downlink_stream(1, &mut rng))
            .expect("push")
            .len();
        peak_buffer = peak_buffer.max(sync.buffered_symbols());
    }
    assert_eq!(sync.status().state, SyncState::Locked);
    assert!(bursts > 490, "only {bursts} bursts emitted");
    // Two slots plus the drift look-ahead is all that is ever retained.
    assert!(
        peak_buffer <= 2 * SYMBOLS_PER_SLOT + SYMBOLS_PER_SLOT,
        "peak buffer {peak_buffer} symbols"
    );
}

#[test]
fn set_time_overrides_the_locally_counted_position() {
    let mut rng = Rng::new(0xC0FF_EE0B);
    let mut sync = BurstSynchronizer::default();
    for _ in 0..12 {
        sync.push(&downlink_stream(1, &mut rng)).expect("push");
    }
    assert_eq!(sync.status().state, SyncState::Locked);

    // What the BSCH would say (EN 300 392-2 section 9.4.3, 1-based).
    let bsch = TdmaTime {
        slot_number: 3,
        frame_number: 17,
        multiframe_number: 42,
        hyperframe_number: 7,
    };
    sync.set_time(bsch).expect("valid TDMA time");
    assert_eq!(sync.status().time, Some(bsch));

    let bursts = sync.push(&downlink_stream(1, &mut rng)).expect("push");
    assert_eq!(bursts.len(), 1);
    assert_eq!(bursts[0].time, bsch);
    assert_eq!(sync.status().time, Some(bsch.next_slot()));

    // Out-of-range values are refused rather than silently normalized.
    assert!(
        sync.set_time(TdmaTime {
            slot_number: 5,
            ..bsch
        })
        .is_err()
    );
    assert!(
        sync.set_time(TdmaTime {
            frame_number: 0,
            ..bsch
        })
        .is_err()
    );
}

#[test]
fn locks_on_synchronization_bursts_too() {
    let mut rng = Rng::new(0xC0FF_EE0C);
    let offset = SYNC_CONTINUOUS_DOWNLINK_LAYOUT.training.start;
    let mut sync = BurstSynchronizer::default();
    let mut bursts = Vec::new();
    for _ in 0..12 {
        let bits = slot_bits(TrainingSequence::Synchronization, offset, &mut rng);
        bursts.extend(sync.push(&bits_to_decisions(&bits)).expect("push"));
    }
    assert_eq!(sync.status().state, SyncState::Locked);
    assert!(!bursts.is_empty());
    for burst in &bursts {
        assert_eq!(burst.burst_type, BurstType::Synchronization);
        assert_eq!(burst.training_offset, Some(214));
    }
}

#[test]
fn degenerate_configuration_still_behaves() {
    let mut rng = Rng::new(0xC0FF_EE0D);
    // Zeroed counters must not lock without evidence or divide by zero.
    let mut sync = BurstSynchronizer::new(SyncConfig {
        confirmations_to_lock: 0,
        misses_to_unlock: 0,
        sync_rate_window: 0,
        alignment_tolerance_bits: 0,
        ..SyncConfig::default()
    });
    for _ in 0..8 {
        sync.push(&downlink_stream(1, &mut rng)).expect("push");
    }
    let status = sync.status();
    assert_eq!(status.state, SyncState::Locked);
    assert!(status.sync_rate.is_finite());
    assert!(sync.push(&[]).expect("empty push").is_empty());
}

/// Regression: `push()` used to livelock on this exact input.
///
/// A single push carrying at least the 2-slot hunting window, containing a
/// peak that then fails verification, made the machine cycle
/// Hunting -> Verifying -> Hunting on the *same* peak forever: rejecting a
/// hypothesis reset the hunt to `consumed`, which sat exactly on the
/// rejected boundary, so nothing was monotone across the cycle. It is the
/// normal real-time case — an SDR delivers tens of thousands of symbols per
/// buffer and noise alone produces a hunting peak every ~33 slots.
#[test]
fn a_hunting_peak_followed_by_noise_in_one_push_terminates() {
    let mut rng = Rng::new(0xC0FF_EE0E);
    let offset = NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.training.start;

    // One slot that will certainly be hunted, then three of pure noise
    // that cannot confirm it — all in a single push.
    let mut stream = bits_to_decisions(&slot_bits(TrainingSequence::Normal1, offset, &mut rng));
    stream.extend(noise_stream(3, &mut rng));
    assert!(stream.len() >= 4 * SYMBOLS_PER_SLOT);

    let mut sync = BurstSynchronizer::default();
    let bursts = sync.push(&stream).expect("push must return, not spin");
    assert!(
        bursts.is_empty(),
        "an unconfirmed hypothesis emitted a burst"
    );

    let status = sync.status();
    assert_eq!(status.state, SyncState::Hunting);
    // The hypothesis was offered exactly once and then retired.
    assert!(status.bursts_detected >= 1);
    assert_eq!(status.bursts_confirmed, 0);
    assert!(
        sync.buffered_symbols() <= HUNT_BUFFER_SYMBOLS,
        "buffer left at {} symbols",
        sync.buffered_symbols()
    );

    // Pushing more noise must still return promptly.
    assert!(
        sync.push(&noise_stream(4, &mut rng))
            .expect("push")
            .is_empty()
    );
}

/// A rejected hypothesis is never re-offered, so hunting is monotone.
#[test]
fn a_rejected_hypothesis_is_not_re_offered() {
    let mut rng = Rng::new(0xC0FF_EE0F);
    let offset = NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.training.start;
    let mut stream = bits_to_decisions(&slot_bits(TrainingSequence::Normal1, offset, &mut rng));
    stream.extend(noise_stream(3, &mut rng));

    let mut sync = BurstSynchronizer::default();
    sync.push(&stream).expect("push");
    let detected = sync.status().bursts_detected;

    // Re-pushing nothing must not resurrect the retired peak, and the
    // buffered history behind `hunt_from` is never rescanned.
    sync.push(&[]).expect("empty push");
    assert_eq!(sync.status().bursts_detected, detected);
    sync.push(&noise_stream(1, &mut rng)).expect("push");
    assert_eq!(
        sync.status().bursts_detected,
        detected,
        "the same peak was offered twice"
    );
}

/// A long single push of pure noise is bounded in time and memory.
#[test]
fn one_large_push_of_noise_terminates() {
    let mut rng = Rng::new(0xC0FF_EE10);
    let mut sync = BurstSynchronizer::default();
    // 40 slots (~0.57 s of air) in one call; at ~3 % hunting peaks per slot
    // this contains a handful of hypotheses to offer and retire.
    let bursts = sync
        .push(&noise_stream(40, &mut rng))
        .expect("push must return, not spin");
    assert!(bursts.is_empty());
    assert_ne!(sync.status().state, SyncState::Locked);
    assert!(
        sync.buffered_symbols() <= HUNT_BUFFER_SYMBOLS + SYMBOLS_PER_SLOT,
        "buffer left at {} symbols",
        sync.buffered_symbols()
    );
}

/// A real stream still locks when the whole capture arrives as one push,
/// including when the first hypothesis offered is a dud.
#[test]
fn one_large_push_of_signal_after_noise_still_locks() {
    let mut rng = Rng::new(0xC0FF_EE11);
    let mut stream = noise_stream(3, &mut rng);
    stream.extend(downlink_stream(12, &mut rng));

    let mut sync = BurstSynchronizer::default();
    let bursts = sync.push(&stream).expect("push");
    assert_eq!(sync.status().state, SyncState::Locked);
    assert!(!bursts.is_empty(), "no bursts recovered after the noise");
    for burst in &bursts {
        assert_eq!(burst.burst_type, BurstType::NormalDownlink);
    }
}

#[test]
fn oversized_alignment_tolerance_is_clamped_by_new() {
    // A drift search at least a whole slot wide lets the search re-select
    // the burst one slot behind the predicted boundary, which re-derives
    // the same `next_slot`: the grid stalls. `new()` clamps it away.
    assert_eq!(
        SyncConfig::MAX_ALIGNMENT_TOLERANCE_BITS,
        (SYMBOLS_PER_SLOT - 1) * BITS_PER_SYMBOL
    );
    for requested in [BITS_PER_SLOT, 4096, usize::MAX] {
        let config = SyncConfig {
            alignment_tolerance_bits: requested,
            ..SyncConfig::default()
        };
        assert!(
            config.validate().is_err(),
            "{requested} should not validate"
        );

        let sync = BurstSynchronizer::new(config);
        assert_eq!(
            sync.config().alignment_tolerance_bits,
            SyncConfig::MAX_ALIGNMENT_TOLERANCE_BITS
        );
        // The clamp is exactly what the drift search needs: strictly less
        // than one slot, so every accepted alignment advances the grid.
        assert!(sync.tolerance_symbols() < SYMBOLS_PER_SLOT);
        assert!(sync.config().validate().is_ok());
    }

    // A runnable configuration is passed through untouched.
    let sane = SyncConfig::default();
    assert!(sane.validate().is_ok());
    assert_eq!(sane.normalized(), sane);
    assert_eq!(*BurstSynchronizer::new(sane).config(), sane);
}

#[test]
fn sync_config_validate_rejects_unrunnable_settings() {
    let bad = [
        SyncConfig {
            correlation_threshold: f32::NAN,
            ..SyncConfig::default()
        },
        SyncConfig {
            correlation_threshold: 2.0,
            ..SyncConfig::default()
        },
        SyncConfig {
            confirmations_to_lock: 0,
            ..SyncConfig::default()
        },
        SyncConfig {
            misses_to_unlock: 0,
            ..SyncConfig::default()
        },
        SyncConfig {
            sync_rate_window: 0,
            ..SyncConfig::default()
        },
    ];
    for config in bad {
        assert!(config.validate().is_err(), "{config:?} should not validate");
        // Normalizing always produces something runnable.
        let normalized = config.normalized();
        assert!(normalized.validate().is_ok(), "{normalized:?}");
    }
    // A non-finite threshold normalizes to 1.0 — only perfect matches, the
    // safe direction, never "accept everything".
    assert!(
        (SyncConfig {
            correlation_threshold: f32::NAN,
            ..SyncConfig::default()
        }
        .normalized()
        .correlation_threshold
            - 1.0)
            .abs()
            < f32::EPSILON
    );
}

/// The progress guard is unreachable through the public API (that is what
/// the clamp in [`BurstSynchronizer::new`] buys), so drive it through the
/// test-only hook and check that firing it leaves no wreckage.
#[test]
fn the_progress_guard_resets_instead_of_leaking() {
    let mut rng = Rng::new(0xC0FF_EE12);
    let offset = NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.training.start;
    let mut sync = BurstSynchronizer::default();
    for _ in 0..12 {
        sync.push(&downlink_stream(1, &mut rng)).expect("push");
    }
    assert_eq!(sync.status().state, SyncState::Locked);

    // 510 bits = 255 symbols = exactly one slot of drift, so the search can
    // select the burst one slot behind the predicted boundary and re-derive
    // the same `next_slot`.
    let stalling = SyncConfig {
        alignment_tolerance_bits: BITS_PER_SLOT,
        ..SyncConfig::default()
    };
    sync.force_config_unchecked(stalling);
    for _ in 0..6 {
        sync.push(&downlink_stream(1, &mut rng)).expect("push");
    }

    // Degrade the training sequence so the widened search prefers history.
    let mut error = None;
    for _ in 0..4 {
        let mut bits = slot_bits(TrainingSequence::Normal1, offset, &mut rng);
        bits[offset] ^= 1;
        if let Err(reported) = sync.push(&bits_to_decisions(&bits)) {
            error = Some(reported);
            break;
        }
    }
    let error = error.expect("the widened drift search should stall the grid");
    assert!(error.to_string().contains("no progress"), "{error}");

    // The aftermath: nothing retained, nothing claimed, config preserved.
    assert_eq!(sync.buffered_symbols(), 0, "the buffer leaked");
    let status = sync.status();
    assert_eq!(status.state, SyncState::Hunting);
    assert_eq!(status.bursts_detected, 0);
    assert_eq!(status.bursts_confirmed, 0);
    assert!(status.time.is_none());
    assert!(status.sync_rate.abs() < f32::EPSILON);
    assert_eq!(*sync.config(), stalling);

    // And the synchronizer is usable again: put the runnable tolerance back
    // and it re-acquires from the very next slots.
    sync.force_config_unchecked(SyncConfig::default());
    let mut bursts = Vec::new();
    for _ in 0..12 {
        bursts.extend(sync.push(&downlink_stream(1, &mut rng)).expect("push"));
    }
    assert_eq!(sync.status().state, SyncState::Locked);
    assert!(!bursts.is_empty(), "no re-acquisition after the reset");
    assert!(
        sync.buffered_symbols() <= 2 * SYMBOLS_PER_SLOT + SYMBOLS_PER_SLOT,
        "buffer at {} symbols",
        sync.buffered_symbols()
    );
}

#[test]
fn drift_order_prefers_no_drift() {
    assert_eq!(drift_order(0), vec![0]);
    assert_eq!(drift_order(2), vec![0, -1, 1, -2, 2]);
}
