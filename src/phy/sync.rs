// Ported from Rust-TETRA-Decoder 12780f6, src/phy/sync.rs.
//! Training-sequence correlation and burst / frame / superframe synchronization.
//!
//! Turns the symbol stream from [`crate::phy::demod`] into aligned
//! [`Burst`]es with TDMA timing attached, and reports whether the receiver is
//! locked.
//!
//! # Correlation, not "match fraction"
//!
//! [`correlate`] maps bits to ±1 (`0 → −1`, `1 → +1`) and returns the
//! normalized inner product with the training sequence, so a score is a real
//! correlation on `[-1, 1]`: `+1` is a perfect match, `0` is chance, `−1` is a
//! perfectly inverted match (which a differential demodulator with an inverted
//! decision table would produce, and which a plain match fraction hides at
//! `0.0`). For a length-`L` sequence with `a` agreeing bits the score is
//! `(2a − L) / L`, computed in integer arithmetic and converted once, so it is
//! bit-exactly reproducible across platforms.
//!
//! # The state machine
//!
//! [`BurstSynchronizer::push`] accumulates symbol decisions and runs
//!
//! ```text
//!   Hunting ──(peak ≥ threshold)──▶ Verifying ──(N on-grid hits)──▶ Locked
//!      ▲                               │                              │
//!      └───────────(one miss)──────────┘                              │
//!      └──────────────────(M consecutive misses)──────────────────────┘
//! ```
//!
//! * **Hunting** searches every *symbol-aligned* bit offset of the buffer for
//!   the synchronization training sequence `y` and for normal training
//!   sequences `n` / `p` ([`crate::phy::burst::DOWNLINK_CANDIDATES`]). A hit at
//!   bit `b` for a sequence the standard places at slot bit `o` implies a slot
//!   boundary at `b − o`. This mirrors osmo-tetra's `tetra_burst_sync.c`, which
//!   hunts `TETRA_TRAIN_SYNC` while unlocked.
//! * **Verifying** re-tests the *next* slot boundary, and the ones after it, at
//!   the predicted 255-symbol spacing. [`SyncConfig::confirmations_to_lock`]
//!   consecutive on-grid hits are required; a single miss drops straight back
//!   to hunting. The slot that triggered the hunt is deliberately *not* counted
//!   — confirmation always uses fresh evidence.
//! * **Locked** emits one [`Burst`] per slot, advances [`TdmaTime`], re-aligns
//!   by the measured drift (up to [`SyncConfig::alignment_tolerance_bits`]) and
//!   tolerates [`SyncConfig::misses_to_unlock`] consecutive misses before
//!   dropping the lock. A missed slot is emitted too, as [`BurstType::Unknown`].
//!   After samples were lost ([`BurstSynchronizer::gap`]) it verifies again, but
//!   keeps the count and goes on emitting.
//!
//! Only whole-symbol drift is searched: every standardized training-sequence
//! position is at an even bit offset (see
//! [`crate::phy::burst::CLASSIFICATION_CANDIDATES`]) and a π/4-DQPSK
//! demodulator produces whole symbols, so a half-symbol shift cannot occur.
//! `alignment_tolerance_bits` is therefore rounded down to
//! `alignment_tolerance_bits / 2` symbols.
//!
//! # Frame numbering is local until the BSCH is decoded
//!
//! The absolute TDMA position of a burst is carried in the SYNC PDU on the
//! BSCH, which lives inside the synchronization burst's block 1 and needs the
//! lower MAC to decode. Until then this module simply starts at
//! [`TdmaTime::start`] when it locks and counts one slot per burst, so
//! `slot_number` / `frame_number` / `multiframe_number` are *relative to the
//! lock point* and carry no network meaning. [`BurstSynchronizer::set_time`] is
//! the hook to overwrite them with the BSCH-derived truth; everything
//! after that point counts on from there.
//!
//! # False locks (measured)
//!
//! With the defaults of [`SyncConfig`] (`correlation_threshold` 0.80,
//! `confirmations_to_lock` 3, `alignment_tolerance_bits` 4) and a stream of
//! *uniform random bits*:
//!
//! | event | probability |
//! |-------|-------------|
//! | `y` (38 bits) passes at one offset — needs ≥ 35 of 38 agreeing | `9 178 / 2³⁸` = 3.34 × 10⁻⁸ |
//! | `n` or `p` (22 bits) passes at one offset — needs ≥ 20 of 22 | `254 / 2²²` = 6.06 × 10⁻⁵ each |
//! | any of `{y, n, p}` at one symbol-aligned offset | 1.21 × 10⁻⁴ |
//! | at least one hunting peak per 255-symbol slot (255 offsets) | 3.04 × 10⁻² (≈ 1 every 33 slots, 0.47 s) |
//! | a *verification* slot passes (5 candidate drifts × 3 sequences) | 6.06 × 10⁻⁴ |
//! | 3 consecutive verification slots pass | 2.22 × 10⁻¹⁰ |
//! | **a false lock, per slot** | 6.8 × 10⁻¹² |
//! | **mean time between false locks** | ≈ 2.1 × 10⁹ s ≈ **66 years** |
//!
//! The hunting figure is the one to remember: on noise the machine leaves
//! `Hunting` roughly twice a second, which is exactly why `Verifying` exists
//! and why no burst is emitted before `Locked`. `false_peak_rate_matches_the_analysis`
//! and `random_symbols_never_lock` in this module's tests measure the first and
//! last rows respectively.
//!
//! Residual risks that this arithmetic does **not** cover, and that need real
//! captures to characterize:
//!
//! 1. **Adjacent carrier.** A strong neighbouring TETRA carrier bleeding through
//!    the channel filter produces genuine training sequences, so the lock is
//!    real but on the wrong channel. Only the RF front end can prevent it.
//! 2. **Residual frequency offset.** Beyond roughly ±1 kHz the differential
//!    decisions rotate and correlation collapses. [`crate::phy::afc`] removes the
//!    offset. If it settled a multiple of 4.5 kHz away, every symbol is turned by
//!    whole quarters: the hunt looks for that too, see
//!    [`BurstSynchronizer::take_quarters`].
//! 3. **Inverted constellation.** A sign error upstream turns every score into
//!    its negative; scores near `−1` in [`correlate`] are the diagnostic. The
//!    synchronizer does not auto-correct for it.
//! 4. **Uplink traffic.** [`BurstSynchronizer`] hunts downlink positions only.
//!    An uplink capture will not lock, though [`crate::phy::burst::classify_burst`]
//!    recognizes uplink bursts once something else aligns them.

use std::collections::VecDeque;
use std::sync::LazyLock;

use crate::error::{Result, TetraEarError};
use crate::phy::burst::{
    Burst, BurstCandidate, DOWNLINK_CANDIDATES, MAX_TRAINING_SEQUENCE_BITS, SYMBOLS_PER_SLOT,
    TdmaTime, TrainingSequence, parse_burst_from_decisions,
};
use crate::phy::{BITS_PER_SYMBOL, SymbolDecision};

/// Symbols the hunting stage buffers before giving up and discarding history.
///
/// Three slots: enough that a slot boundary implied by a peak anywhere in the
/// most recent two slots (osmo-tetra's `TETRA_BITS_PER_TS * 2` hunting window)
/// still has its leading context in the buffer.
const HUNT_BUFFER_SYMBOLS: usize = 3 * SYMBOLS_PER_SLOT;

/// Symbols the hunting stage requires before its first search.
///
/// osmo-tetra `tetra_burst_sync.c` waits for `TETRA_BITS_PER_TS * 2` bits in
/// `RX_S_UNLOCKED` for the same reason: one slot is not enough to be sure a
/// training sequence is wholly inside the buffer.
const HUNT_MIN_SYMBOLS: usize = 2 * SYMBOLS_PER_SLOT;

/// Symbols to each side of a loss that may be wrong because of it: the filter's reach, and the
/// zeros that stand in for lost samples.
const GAP_EDGE_SYMBOLS: u64 = 40;

/// Slots in a loss that are still handed out one by one: a multiframe. Time jumps over the rest.
const MAX_LOST_SLOTS: u64 = 72;
/// For how long the network's time is remembered after a lock was lost: ten seconds. Until then the
/// symbol clock, left alone in the noise, is not off by more than [`RECALL_TOLERANCE`].
const RECALL_SYMBOLS: u64 = 180_000;
/// How far from whole slots a new lock may be to be the old cell's, a quarter of a slot.
const RECALL_TOLERANCE: u64 = 63;

/// Slots in a row that must agree before a frequency error of a quarter turn is believed, and the
/// number of slots that may pass between two of them.
const TURNED_SLOTS: u32 = 3;
const TURNED_REACH: u64 = 8;

/// A training-sequence correlation peak.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorrelationPeak {
    /// Bit offset of the peak within the searched stream.
    pub offset: usize,
    /// Normalized correlation score in `[-1, 1]`; `1.0` is a perfect match.
    pub score: f32,
    /// Which sequence matched.
    pub training_sequence: TrainingSequence,
}

/// Where the burst synchronizer currently is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncState {
    /// No candidate burst alignment; searching every symbol-aligned position.
    #[default]
    Hunting,
    /// A candidate alignment was found and is being confirmed against the
    /// predicted 255-symbol slot grid.
    Verifying,
    /// Burst alignment confirmed; slot/frame counters are being maintained.
    Locked,
}

/// A snapshot of synchronizer health, suitable for the CLI and the panel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncStatus {
    /// Current state.
    pub state: SyncState,
    /// Fraction of expected burst positions that produced a match over the
    /// recent window, in `[0, 1]`.
    ///
    /// The window is the last [`SyncConfig::sync_rate_window`] slot
    /// opportunities the machine actually evaluated (i.e. slots seen while
    /// verifying or locked); it is `0.0` until the first one. Hunting does not
    /// contribute, because while hunting there is no "expected" position.
    pub sync_rate: f32,
    /// Correlation peaks accepted since the last reset — both the peak that
    /// ends a hunt and every on-grid hit.
    pub bursts_detected: u64,
    /// Bursts that arrived where the slot grid predicted them.
    pub bursts_confirmed: u64,
    /// TDMA position of the *next* burst, once known.
    ///
    /// Local to the lock point until [`BurstSynchronizer::set_time`] is called
    /// with a BSCH-derived value — see the module docs.
    pub time: Option<TdmaTime>,
}

/// Tuning for [`BurstSynchronizer`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncConfig {
    /// Minimum normalized correlation score to accept a peak, on `[-1, 1]`.
    pub correlation_threshold: f32,
    /// On-grid bursts required to move from [`SyncState::Verifying`] to
    /// [`SyncState::Locked`]. Values below 1 are treated as 1.
    pub confirmations_to_lock: u32,
    /// Consecutive missed bursts tolerated before dropping the lock. Values
    /// below 1 are treated as 1.
    pub misses_to_unlock: u32,
    /// Tolerance, in bits, on where a burst may arrive relative to the
    /// predicted slot boundary while still counting as on-grid.
    ///
    /// Rounded down to whole symbols (`/ 2`): only whole-symbol drift is
    /// physically possible — see the module docs.
    ///
    /// **Clamped** to [`SyncConfig::MAX_ALIGNMENT_TOLERANCE_BITS`] by
    /// [`BurstSynchronizer::new`]. A drift search at least a whole slot wide is
    /// meaningless — it lets the search re-select the *previous* burst, so the
    /// slot grid stops advancing and the receiver stalls on one slot forever.
    pub alignment_tolerance_bits: usize,
    /// Number of recent burst opportunities [`SyncStatus::sync_rate`] averages
    /// over. Values below 1 are treated as 1.
    pub sync_rate_window: u32,
}

impl SyncConfig {
    /// Largest useful [`SyncConfig::alignment_tolerance_bits`]: 508 bits, i.e.
    /// 254 symbols, one symbol short of a whole timeslot.
    ///
    /// The drift search runs over `±alignment_tolerance_bits / 2` symbols. At
    /// exactly [`SYMBOLS_PER_SLOT`] symbols of drift the search can pick the
    /// burst one slot *behind* the predicted boundary, which re-derives the
    /// same boundary — the slot grid never advances and the machine makes no
    /// progress. Keeping the tolerance strictly under a slot makes every
    /// accepted alignment advance the grid by at least one symbol.
    pub const MAX_ALIGNMENT_TOLERANCE_BITS: usize =
        (SYMBOLS_PER_SLOT - 1) * crate::phy::BITS_PER_SYMBOL;

    /// Checks the configuration without changing it.
    ///
    /// [`BurstSynchronizer::new`] clamps rather than rejects, so this is for
    /// callers that would rather surface a bad setting than silently have it
    /// adjusted (a CLI flag or a config file, say).
    ///
    /// # Errors
    ///
    /// Returns [`TetraEarError::Config`] if `alignment_tolerance_bits` exceeds
    /// [`SyncConfig::MAX_ALIGNMENT_TOLERANCE_BITS`], if
    /// `correlation_threshold` is not a finite value in `[-1, 1]`, or if
    /// `confirmations_to_lock`, `misses_to_unlock` or `sync_rate_window` is
    /// zero.
    pub fn validate(&self) -> Result<()> {
        if self.alignment_tolerance_bits > Self::MAX_ALIGNMENT_TOLERANCE_BITS {
            return Err(TetraEarError::Config(format!(
                "alignment_tolerance_bits {} exceeds {} (a drift search must stay \
                 narrower than the {SYMBOLS_PER_SLOT}-symbol timeslot)",
                self.alignment_tolerance_bits,
                Self::MAX_ALIGNMENT_TOLERANCE_BITS,
            )));
        }
        if !self.correlation_threshold.is_finite()
            || !(-1.0..=1.0).contains(&self.correlation_threshold)
        {
            return Err(TetraEarError::Config(format!(
                "correlation_threshold {} is outside the [-1, 1] range of a \
                 normalized correlation",
                self.correlation_threshold,
            )));
        }
        for (name, value) in [
            ("confirmations_to_lock", self.confirmations_to_lock),
            ("misses_to_unlock", self.misses_to_unlock),
            ("sync_rate_window", self.sync_rate_window),
        ] {
            if value == 0 {
                return Err(TetraEarError::Config(format!("{name} must be at least 1")));
            }
        }
        Ok(())
    }

    /// The nearest configuration this module can actually run.
    ///
    /// Clamps `alignment_tolerance_bits` to
    /// [`SyncConfig::MAX_ALIGNMENT_TOLERANCE_BITS`], raises the three counters
    /// to at least 1, and clamps `correlation_threshold` into `[-1, 1]`
    /// (mapping a non-finite value to `1.0`, which accepts only perfect
    /// matches — the safe direction).
    #[must_use]
    pub fn normalized(self) -> Self {
        let correlation_threshold = if self.correlation_threshold.is_finite() {
            self.correlation_threshold.clamp(-1.0, 1.0)
        } else {
            1.0
        };
        Self {
            correlation_threshold,
            confirmations_to_lock: self.confirmations_to_lock.max(1),
            misses_to_unlock: self.misses_to_unlock.max(1),
            alignment_tolerance_bits: self
                .alignment_tolerance_bits
                .min(Self::MAX_ALIGNMENT_TOLERANCE_BITS),
            sync_rate_window: self.sync_rate_window.max(1),
        }
    }
}

impl Default for SyncConfig {
    /// Defaults chosen from the false-lock analysis in the module docs.
    ///
    /// `0.80` admits 2 wrong bits in a 22-bit normal training sequence and 3 in
    /// the 38-bit synchronization one — comfortably more than a working
    /// receiver sees, and still 6 × 10⁻⁵ per offset on noise. Three
    /// confirmations turn that into a false lock every ~66 years; five tolerated
    /// misses is ~71 ms of fading, under one TDMA frame.
    fn default() -> Self {
        Self {
            correlation_threshold: 0.80,
            confirmations_to_lock: 3,
            misses_to_unlock: 5,
            alignment_tolerance_bits: 4,
            sync_rate_window: 64,
        }
    }
}

// ---------------------------------------------------------------------------
// Correlation
// ---------------------------------------------------------------------------

/// Maps a bit to its antipodal value: `0 → −1`, anything else → `+1`.
#[inline]
const fn antipodal(bit: u8) -> i32 {
    if bit == 0 { -1 } else { 1 }
}

/// Normalized correlation of two equal-length bit patterns, on `[-1, 1]`.
///
/// Both inputs are read as `0` / non-zero. With `a` of the `L` positions
/// agreeing the result is exactly `(2a − L) / L`, accumulated in integers so
/// the only rounding is the final division.
///
/// Returns `None` if the lengths differ or the pattern is empty.
#[must_use]
pub fn correlation_score(window: &[u8], pattern: &[u8]) -> Option<f32> {
    if pattern.is_empty() || window.len() != pattern.len() {
        return None;
    }
    let sum: i32 = window
        .iter()
        .zip(pattern.iter())
        .map(|(&a, &b)| antipodal(a) * antipodal(b))
        .sum();
    // INVARIANT: pattern is non-empty, so the divisor is at least 1.
    let len = i32::try_from(pattern.len()).unwrap_or(i32::MAX);
    Some(sum as f32 / len as f32)
}

/// Correlation of a bit stream against a training sequence at one bit offset.
///
/// Returns `None` if the sequence does not fit at `offset`.
#[must_use]
pub fn correlate_at(bits: &[u8], offset: usize, sequence: TrainingSequence) -> Option<f32> {
    let pattern = sequence.bits();
    let window = bits.get(offset..offset.checked_add(pattern.len())?)?;
    correlation_score(window, pattern)
}

/// Normalized cross-correlation of a hard-bit stream against a training
/// sequence.
///
/// Returns one score per candidate bit offset — `bits.len() − sequence.len() + 1`
/// entries, each in `[-1, 1]` — or an empty vector if the sequence does not fit
/// at all. Offset `i` of the result is the score with the sequence starting at
/// `bits[i]`.
///
/// This is an `O(n · L)` direct correlation. `L` is at most 38 bits
/// (EN 300 392-2 §9.4.4.3.4) and the searched window is a few slots, so an FFT
/// formulation would cost more than it saves.
#[must_use]
pub fn correlate(bits: &[u8], sequence: TrainingSequence) -> Vec<f32> {
    let pattern = sequence.bits();
    let Some(count) = bits.len().checked_sub(pattern.len()).map(|n| n + 1) else {
        return Vec::new();
    };
    (0..count)
        .filter_map(|offset| correlation_score(&bits[offset..offset + pattern.len()], pattern))
        .collect()
}

/// Finds the best training-sequence match at or above `threshold`.
///
/// Scans every bit offset (see [`correlate`]) and returns the highest-scoring
/// one. Ties go to the **lowest** offset, so the result is deterministic. A
/// non-finite `threshold` matches nothing, because no comparison against `NaN`
/// succeeds.
#[must_use]
pub fn find_training_sequence(
    bits: &[u8],
    sequence: TrainingSequence,
    threshold: f32,
) -> Option<CorrelationPeak> {
    let pattern = sequence.bits();
    let count = bits.len().checked_sub(pattern.len())? + 1;
    let mut best: Option<CorrelationPeak> = None;
    for offset in 0..count {
        let Some(score) = correlation_score(&bits[offset..offset + pattern.len()], pattern) else {
            continue;
        };
        if best.is_none_or(|peak| score > peak.score) {
            best = Some(CorrelationPeak {
                offset,
                score,
                training_sequence: sequence,
            });
        }
    }
    best.filter(|peak| peak.score >= threshold)
}

// ---------------------------------------------------------------------------
// Burst synchronizer
// ---------------------------------------------------------------------------

/// Burst / frame / superframe synchronization state machine.
///
/// Consumes the demodulator's [`SymbolDecision`] stream and emits aligned
/// [`Burst`]es with TDMA timing attached. See the module docs for the state
/// diagram, the numbering caveat and the false-lock measurements.
///
/// Memory is bounded: while hunting the buffer is capped at three slots, and
/// while verifying or locked everything before the next expected slot boundary
/// (less the alignment tolerance) is discarded, so the working set never
/// exceeds a handful of slots regardless of stream length.
#[derive(Debug, Clone)]
pub struct BurstSynchronizer {
    config: SyncConfig,
    state: SyncState,
    /// Buffered symbol decisions; `decisions[0]` has absolute index `consumed`.
    decisions: Vec<SymbolDecision>,
    /// `decisions` expanded to bits, MSB first; always `2 ×` its length.
    bits: Vec<u8>,
    /// Absolute symbol index of `decisions[0]`.
    consumed: u64,
    /// Absolute symbol index of the next expected slot boundary.
    next_slot: u64,
    /// Absolute symbol index the hunt still has to search from.
    ///
    /// Monotonically non-decreasing: a bit position is offered as a slot-start
    /// hypothesis at most once, which is what makes [`BurstSynchronizer::push`]
    /// terminate (see [`BurstSynchronizer::hunt`]).
    hunt_from: u64,
    /// Absolute symbol index of the peak behind the current hypothesis.
    ///
    /// Kept so that rejecting the hypothesis can resume hunting *strictly past*
    /// it rather than re-offering the very same peak.
    hunt_peak: Option<u64>,
    /// TDMA position of the next burst.
    time: Option<TdmaTime>,
    /// Monotonic identity of the current acquisition attempt. Incremented
    /// before verifying a newly hunted grid, so consumers never carry timing
    /// learned on an old grid across an unlock/reacquire in one large push.
    acquisition_generation: u64,
    /// Consecutive on-grid hits since entering [`SyncState::Verifying`].
    confirmations: u32,
    /// Consecutive misses since the last on-grid hit.
    misses: u32,
    bursts_detected: u64,
    bursts_confirmed: u64,
    /// Hit/miss history of recent slot opportunities, newest at the back.
    window: VecDeque<bool>,
    /// Whether `time` came from the network and not from counting since the lock.
    anchored: bool,
    /// The network's time at a slot start in absolute symbols, from when a lock was lost.
    remembered: Option<(TdmaTime, u64)>,
    /// Whether the machine is verifying after a loss of known length, with the old count.
    resuming: bool,
    /// The absolute symbols that a loss may have damaged, from the first to one past the last.
    gap: (u64, u64),
    /// Where training sequences were seen turned by one, two and three quarters: the slot's first
    /// symbol, and how many slots in a row agreed.
    turned: [(u64, u32); 3],
    /// Quarter turns by which the symbols were found to be off.
    quarters: u8,
}

impl BurstSynchronizer {
    /// Creates a synchronizer with the given configuration.
    ///
    /// The configuration is passed through [`SyncConfig::normalized`] first, so
    /// an out-of-range setting is clamped (and logged) rather than rejected —
    /// this constructor is infallible by design, since a receiver should not
    /// fail to start over a tuning parameter. Use [`SyncConfig::validate`]
    /// beforehand to surface the problem instead, and [`BurstSynchronizer::config`]
    /// afterwards to read back what is actually in force.
    #[must_use]
    pub fn new(config: SyncConfig) -> Self {
        let normalized = config.normalized();
        if normalized != config {
            tracing::warn!(
                requested = ?config,
                in_force = ?normalized,
                "phy::sync: synchronizer configuration clamped to a runnable range"
            );
        }
        Self {
            config: normalized,
            state: SyncState::default(),
            decisions: Vec::new(),
            bits: Vec::new(),
            consumed: 0,
            next_slot: 0,
            hunt_from: 0,
            hunt_peak: None,
            time: None,
            acquisition_generation: 0,
            confirmations: 0,
            misses: 0,
            bursts_detected: 0,
            bursts_confirmed: 0,
            window: VecDeque::new(),
            anchored: false,
            remembered: None,
            resuming: false,
            gap: (0, 0),
            turned: [(0, 0); 3],
            quarters: 0,
        }
    }

    /// The configuration in force — the *normalized* one, which may differ
    /// from what was handed to [`BurstSynchronizer::new`].
    #[must_use]
    pub fn config(&self) -> &SyncConfig {
        &self.config
    }

    /// Drops all state and returns to [`SyncState::Hunting`].
    ///
    /// The configuration survives; the sample history, counters and TDMA time
    /// do not.
    pub fn reset(&mut self) {
        self.state = SyncState::default();
        self.decisions.clear();
        self.bits.clear();
        self.consumed = 0;
        self.next_slot = 0;
        self.hunt_from = 0;
        self.hunt_peak = None;
        self.time = None;
        self.confirmations = 0;
        self.misses = 0;
        self.bursts_detected = 0;
        self.bursts_confirmed = 0;
        self.window.clear();
        self.anchored = false;
        self.remembered = None;
        self.resuming = false;
        self.gap = (0, 0);
        self.turned = [(0, 0); 3];
        self.quarters = 0;
    }

    /// Current synchronizer health.
    #[must_use]
    pub fn status(&self) -> SyncStatus {
        SyncStatus {
            state: self.state,
            sync_rate: self.sync_rate(),
            bursts_detected: self.bursts_detected,
            bursts_confirmed: self.bursts_confirmed,
            time: self.time,
        }
    }

    /// Number of symbols currently buffered — the memory-bound observable.
    #[must_use]
    pub fn buffered_symbols(&self) -> usize {
        self.decisions.len()
    }

    /// Identity of the current synchronization acquisition.
    #[must_use]
    pub const fn acquisition_generation(&self) -> u64 {
        self.acquisition_generation
    }

    /// The TDMA position of the next slot, and how many symbols past its start
    /// the newest received symbol is (negative while the slot is still ahead).
    ///
    /// Two synchronizers fed from the same samples can compare these to find
    /// how their slot grids relate. `None` while hunting.
    fn slot_clock(&self) -> Option<(TdmaTime, i64)> {
        if self.state == SyncState::Hunting {
            return None;
        }
        let newest = self.consumed + self.decisions.len() as u64;
        Some((self.time?, newest as i64 - self.next_slot as i64))
    }

    /// Overrides the TDMA position of the next burst with an absolute one.
    ///
    /// While the PHY alone is running, [`SyncStatus::time`] only counts slots
    /// from the lock point (see the module docs). Once the lower MAC
    /// decodes a SYNC PDU from the BSCH it knows the real frame, multiframe and
    /// hyperframe numbers and calls this; counting continues from the supplied
    /// value.
    ///
    /// # Errors
    ///
    /// Returns [`TetraEarError::Decode`] if `time` violates the ranges of
    /// EN 300 392-2 §9.4.3 (see [`TdmaTime::is_valid`]).
    pub fn set_time(&mut self, time: TdmaTime) -> Result<()> {
        if !time.is_valid() {
            return Err(TetraEarError::Decode(format!(
                "TDMA time {time:?} is outside the ranges of EN 300 392-2 §9.4.3"
            )));
        }
        tracing::debug!(?time, "phy::sync: TDMA time set from the BSCH");
        self.time = Some(time);
        self.anchored = true;
        Ok(())
    }

    /// Corrects the count by `slots`, after which it is the network's. `generation` says which
    /// acquisition was meant; if there has been another since then, nothing happens.
    pub fn shift_time(&mut self, generation: u64, slots: i64) {
        if generation == self.acquisition_generation
            && let Some(time) = self.time
        {
            self.time = Some(time.shifted(slots));
            self.anchored = true;
        }
    }

    /// Whether [`SyncStatus::time`] is the network's, and not a count from the lock point.
    #[must_use]
    pub const fn is_anchored(&self) -> bool {
        self.anchored
    }

    /// Takes the TDMA time from `reference`, a carrier of the same cell. `ahead` is how many
    /// symbols more than this one it has been fed. Returns whether it did.
    ///
    /// All carriers of a base station share one set of timebase counters and
    /// their slots start within a fraction of a symbol of each other (EN 300
    /// 392-2 §7.7), so this carrier need not wait for a BSCH of its own. A slot
    /// grid that does not line up is not from that base station, or is a false
    /// lock, and is left alone.
    pub fn adopt_time(&mut self, reference: &Self, ahead: i64) -> bool {
        if self.anchored || !reference.anchored {
            return false;
        }
        let (Some((time, reference_lead)), Some((_, lead))) =
            (reference.slot_clock(), self.slot_clock())
        else {
            return false;
        };
        let slot = SYMBOLS_PER_SLOT as i64;
        let difference = reference_lead - ahead - lead;
        let slots = (difference + slot / 2).div_euclid(slot);
        if (difference - slots * slot).abs() > SHARED_TIME_TOLERANCE_SYMBOLS {
            return false;
        }
        time.offset_slots(slots)
            .is_some_and(|time| self.set_time(time).is_ok())
    }

    /// The quarter turns, 1 to 3, by which each symbol was found to be turned too far. It is told
    /// once, and the machine has begun to hunt afresh.
    ///
    /// The frequency control then sits on a wrong multiple of 4.5 kHz. The decisions look sound,
    /// but no training sequence is ever found.
    pub fn take_quarters(&mut self) -> u8 {
        std::mem::take(&mut self.quarters)
    }

    /// `symbols` symbols are missing before the next ones pushed.
    ///
    /// If there was a lock, the slot count goes on through the loss, and the machine verifies that
    /// it still holds. Every slot is handed out in the meantime, those that the loss hit as
    /// [`BurstType::Unknown`]; of a very long loss only the first [`MAX_LOST_SLOTS`]. Without a
    /// lock the hunt starts afresh.
    ///
    /// # Errors
    ///
    /// As [`BurstSynchronizer::push`].
    pub fn gap(&mut self, symbols: u64) -> Result<Vec<Burst>> {
        if self.state != SyncState::Locked && !self.resuming {
            if self.state == SyncState::Verifying {
                self.unlock("samples were lost before it was verified");
            }
            // What came before the loss cannot be joined to what comes after.
            let end = self.consumed + self.decisions.len() as u64;
            self.decisions.clear();
            self.bits.clear();
            self.consumed = end.saturating_add(symbols);
            self.hunt_from = self.consumed;
            self.hunt_peak = None;
            self.turned = [(0, 0); 3];
            return Ok(Vec::new());
        }
        let slot = SYMBOLS_PER_SLOT as u64;
        let from = self.consumed + self.decisions.len() as u64;
        let handed_out = if symbols > MAX_LOST_SLOTS * slot {
            // Whole slots are taken out, so that the grid does not move.
            MAX_LOST_SLOTS * slot + symbols % slot
        } else {
            symbols
        };
        self.state = SyncState::Verifying;
        self.resuming = true;
        self.confirmations = 0;
        self.misses = 0;
        // A loss soon after another one: what lies between is not worth telling apart.
        let from = if self.gap.1 >= self.next_slot {
            self.gap.0.min(from)
        } else {
            from.saturating_sub(GAP_EDGE_SYMBOLS)
        };
        let until = self.consumed + self.decisions.len() as u64 + handed_out + GAP_EDGE_SYMBOLS;
        self.gap = (from, until);
        let mut bursts = Vec::new();
        let mut left = handed_out as usize;
        while left > 0 {
            let part = left.min(SYMBOLS_PER_SLOT);
            bursts.extend(self.push(&[SymbolDecision::LOST; SYMBOLS_PER_SLOT][..part])?);
            left -= part;
        }
        let jumped = (symbols - handed_out) / slot;
        if let Some(time) = self.time.filter(|_| jumped > 0) {
            // Moving the clock is the same as moving everything else back.
            self.time = Some(time.advanced_slots(jumped));
        }
        Ok(bursts)
    }

    /// Whether the slot that starts at absolute symbol `start` was touched by a loss.
    fn is_damaged(&self, start: u64) -> bool {
        start < self.gap.1 && start + SYMBOLS_PER_SLOT as u64 > self.gap.0
    }

    /// Feeds demodulated symbols and returns any completed bursts.
    ///
    /// Bursts are only emitted in [`SyncState::Locked`], and while verifying after a loss of known
    /// length ([`BurstSynchronizer::gap`]). Then every slot gives one, as [`BurstType::Unknown`]
    /// if its training sequence was not recognised. A call may return an
    /// empty vector (still hunting, verifying, or simply not enough symbols
    /// yet) or several bursts at once if the caller pushed multiple slots.
    ///
    /// # Errors
    ///
    /// Returns [`TetraEarError::Decode`] if an internal buffer invariant is
    /// violated, or if the state machine fails to make progress on an
    /// iteration — both would be bugs in this module rather than bad input.
    ///
    /// **An error resets the synchronizer** ([`BurstSynchronizer::reset`]): the
    /// buffered symbols, cursors, counters and TDMA time are dropped and the
    /// state returns to [`SyncState::Hunting`], with the configuration
    /// preserved. A caller may therefore log the error and keep pushing; it
    /// costs a re-acquisition, never a leak or a stuck lock.
    pub fn push(&mut self, decisions: &[SymbolDecision]) -> Result<Vec<Burst>> {
        self.decisions.reserve(decisions.len());
        self.bits.reserve(decisions.len() * BITS_PER_SYMBOL);
        for decision in decisions {
            let (msb, lsb) = decision.bits();
            self.bits.push(msb);
            self.bits.push(lsb);
            self.decisions.push(*decision);
        }
        self.check_invariants()?;

        let mut bursts = Vec::new();
        loop {
            // Termination guard. Every iteration must advance at least one of
            // the three cursors: a successful hunt pushes `hunt_from` past the
            // peak it just offered, and every evaluated slot — hit or miss —
            // pushes `next_slot` on by one slot. If none of them moved, the
            // machine would spin forever on the same hypothesis, so say so
            // instead of hanging the caller's sample thread.
            let before = (self.consumed, self.next_slot, self.hunt_from);
            match self.state {
                SyncState::Hunting => {
                    if !self.hunt() {
                        break;
                    }
                }
                SyncState::Verifying | SyncState::Locked => {
                    if !self.slot_ready() {
                        break;
                    }
                    if let Some(burst) = self.process_slot() {
                        bursts.push(burst);
                    }
                }
            }
            if (self.consumed, self.next_slot, self.hunt_from) == before {
                // Self-heal before reporting: leaving the stalled cursors in
                // place would make every later push re-trip the guard while
                // still appending its whole input, so the buffer would grow
                // without bound and `status()` would keep claiming a lock that
                // emits nothing. A hiccup must not become a leak.
                tracing::warn!(
                    state = ?self.state,
                    buffered_symbols = self.decisions.len(),
                    "phy::sync: no progress, resetting the synchronizer"
                );
                self.reset();
                return Err(TetraEarError::Decode(
                    "phy::sync: state machine made no progress".to_owned(),
                ));
            }
        }

        if self.state != SyncState::Hunting {
            // Bound memory even while waiting for a distant slot boundary.
            let keep_from = self
                .next_slot
                .saturating_sub(self.tolerance_symbols() as u64);
            self.drop_to(keep_from);
        }
        self.check_invariants()?;
        Ok(bursts)
    }

    // -- internals ----------------------------------------------------------

    /// Alignment tolerance in whole symbols (see [`SyncConfig`]).
    fn tolerance_symbols(&self) -> usize {
        self.config.alignment_tolerance_bits / BITS_PER_SYMBOL
    }

    fn check_invariants(&self) -> Result<()> {
        if self.bits.len() != self.decisions.len() * BITS_PER_SYMBOL {
            return Err(TetraEarError::Decode(
                "phy::sync: bit buffer desynchronized from the symbol buffer".to_owned(),
            ));
        }
        if self.state != SyncState::Hunting && self.next_slot < self.consumed {
            return Err(TetraEarError::Decode(
                "phy::sync: slot grid fell behind the symbol buffer".to_owned(),
            ));
        }
        Ok(())
    }

    /// Discards buffered symbols before absolute index `abs`.
    fn drop_to(&mut self, abs: u64) {
        if abs <= self.consumed {
            return;
        }
        let wanted = usize::try_from(abs - self.consumed).unwrap_or(usize::MAX);
        let count = wanted.min(self.decisions.len());
        if count == 0 {
            return;
        }
        self.decisions.drain(..count);
        self.bits.drain(..count * BITS_PER_SYMBOL);
        self.consumed += count as u64;
        self.hunt_from = self.hunt_from.max(self.consumed);
    }

    /// Records a slot opportunity in the sync-rate window.
    fn record(&mut self, hit: bool) {
        let capacity = self.config.sync_rate_window.max(1) as usize;
        self.window.push_back(hit);
        while self.window.len() > capacity {
            self.window.pop_front();
        }
    }

    fn sync_rate(&self) -> f32 {
        if self.window.is_empty() {
            return 0.0;
        }
        let hits = self.window.iter().filter(|hit| **hit).count();
        hits as f32 / self.window.len() as f32
    }

    /// Returns to [`SyncState::Hunting`], keeping the buffered symbols so the
    /// hunt can start from what is already there.
    ///
    /// Hunting resumes **strictly past** the peak that produced the rejected
    /// hypothesis. Resuming at `consumed` instead would re-find the same peak,
    /// derive the same slot boundary, fail the same verification and loop
    /// forever inside a single [`BurstSynchronizer::push`] — the buffer is not
    /// consumed by a failed verification, so nothing else would break the tie.
    fn unlock(&mut self, reason: &'static str) {
        let resume = self
            .hunt_peak
            .map_or(self.consumed, |peak| peak.saturating_add(1));
        tracing::debug!(
            reason,
            confirmations = self.confirmations,
            misses = self.misses,
            resume_from = resume,
            "phy::sync: lock lost, hunting"
        );
        // One that was never confirmed may have had the wrong slot grid.
        if self.anchored && (self.state == SyncState::Locked || self.resuming) {
            self.remembered = self.time.map(|time| (time, self.next_slot));
        }
        self.state = SyncState::Hunting;
        self.confirmations = 0;
        self.misses = 0;
        self.time = None;
        self.anchored = false;
        self.resuming = false;
        self.hunt_peak = None;
        self.hunt_from = resume.max(self.consumed).max(self.hunt_from);
    }

    /// Searches every symbol-aligned offset for a downlink training sequence.
    ///
    /// The search always starts at `hunt_from`, which never moves backwards:
    /// finding a peak pushes it one symbol past that peak, and failing to find
    /// one pushes it past everything that was searched. So each bit position is
    /// offered as a slot-start hypothesis **at most once**, which both bounds
    /// the work done per push and guarantees the push loop terminates.
    ///
    /// Returns `true` if a slot boundary was established (state advanced to
    /// [`SyncState::Verifying`]).
    fn hunt(&mut self) -> bool {
        if self.decisions.len() < HUNT_MIN_SYMBOLS {
            return false;
        }
        let from = usize::try_from(self.hunt_from.saturating_sub(self.consumed)).unwrap_or(0);
        let mut best: Option<(usize, &BurstCandidate, f32)> = None;
        let mut turned: Option<u8> = None;
        for (symbol, window) in windows(&self.bits, from) {
            for (candidate, patterns) in DOWNLINK_CANDIDATES.iter().zip(PATTERNS.iter()) {
                let score = patterns.score(window, 0);
                if best.is_none_or(|(_, _, previous)| score > previous) {
                    best = Some((symbol, candidate, score));
                }
                for quarters in 1..4_u8 {
                    if patterns.score(window, quarters) >= self.config.correlation_threshold {
                        let place = self.consumed + symbol as u64 + SYMBOLS_PER_SLOT as u64
                            - (candidate.training_offset / BITS_PER_SYMBOL) as u64;
                        let track = &mut self.turned[usize::from(quarters) - 1];
                        if follow(track, place) >= TURNED_SLOTS {
                            turned = Some(quarters);
                        }
                    }
                }
            }
        }

        let hit = best.filter(|(_, _, score)| *score >= self.config.correlation_threshold);
        let Some((symbol, candidate, score)) = hit else {
            if let Some(quarters) = turned {
                tracing::debug!(quarters, "phy::sync: training sequences are turned");
                // What is in the buffer was received at the wrong frequency.
                self.consumed += self.decisions.len() as u64;
                self.hunt_from = self.consumed;
                self.decisions.clear();
                self.bits.clear();
                self.turned = [(0, 0); 3];
                self.quarters = quarters;
                return false;
            }
            // Everything but the trailing partial sequence has been searched.
            let searched = self
                .decisions
                .len()
                .saturating_sub(MAX_TRAINING_SEQUENCE_BITS / BITS_PER_SYMBOL);
            self.hunt_from = self.hunt_from.max(self.consumed + searched as u64);
            if self.decisions.len() > HUNT_BUFFER_SYMBOLS {
                let excess = self.decisions.len() - HUNT_BUFFER_SYMBOLS;
                self.drop_to(self.consumed + excess as u64);
            }
            self.hunt_from = self.hunt_from.max(self.consumed);
            return false;
        };

        // The sequence sits `training_offset` bits into the slot, so the slot
        // boundary is that far back. Both are even, hence exactly divisible.
        let slot_start_bits = (symbol * BITS_PER_SYMBOL) as i64 - candidate.training_offset as i64;
        let mut slot_start = slot_start_bits / BITS_PER_SYMBOL as i64;
        while slot_start < 0 {
            // The slot began before the buffer; aim at the following one.
            slot_start += SYMBOLS_PER_SLOT as i64;
        }
        let slot_start = slot_start as u64;

        // Retire this hypothesis before it is even tested: whether it is
        // confirmed or rejected, the same peak must never be offered again.
        let peak_abs = self.consumed + symbol as u64;
        self.hunt_peak = Some(peak_abs);
        self.hunt_from = self.hunt_from.max(peak_abs.saturating_add(1));

        self.bursts_detected += 1;
        self.acquisition_generation = self.acquisition_generation.wrapping_add(1);
        self.state = SyncState::Verifying;
        self.confirmations = 0;
        self.misses = 0;
        self.time = Some(TdmaTime::start());
        // Confirm against the *next* boundary: the hunted slot is not counted
        // as evidence for itself.
        self.next_slot = self.consumed + slot_start + SYMBOLS_PER_SLOT as u64;
        if let Some(time) = self.recall(self.next_slot) {
            self.time = Some(time);
            self.anchored = true;
        }
        self.drop_to(self.consumed + slot_start);
        tracing::debug!(
            burst_type = ?candidate.burst_type,
            training_sequence = ?candidate.training_sequence,
            score,
            slot_start_abs = self.consumed,
            "phy::sync: hunting -> verifying"
        );
        true
    }

    /// The network's time at the slot that starts at `place`, if a lock was lost not long ago. The
    /// symbols that came since then have been counted, and only whole slots can lie between.
    fn recall(&self, place: u64) -> Option<TdmaTime> {
        let (time, then) = self.remembered?;
        let passed = place.checked_sub(then)?;
        let slot = SYMBOLS_PER_SLOT as u64;
        let slots = (passed + slot / 2) / slot;
        let off = passed.abs_diff(slots * slot);
        (passed <= RECALL_SYMBOLS && off <= RECALL_TOLERANCE).then(|| time.shifted(slots as i64))
    }

    /// `true` when the buffer covers the next slot plus the drift search.
    fn slot_ready(&self) -> bool {
        let Ok(start) = usize::try_from(self.next_slot.saturating_sub(self.consumed)) else {
            return false;
        };
        self.next_slot >= self.consumed
            && self.decisions.len() >= start + SYMBOLS_PER_SLOT + self.tolerance_symbols()
    }

    /// Evaluates one slot opportunity, updating the state machine.
    fn process_slot(&mut self) -> Option<Burst> {
        let start = usize::try_from(self.next_slot.saturating_sub(self.consumed)).unwrap_or(0);
        let tolerance = self.tolerance_symbols();
        let time = self.time.unwrap_or_else(TdmaTime::start);

        let mut best: Option<(usize, &BurstCandidate, f32)> = None;
        for drift in drift_order(tolerance) {
            let Some(candidate_start) = start.checked_add_signed(drift) else {
                continue;
            };
            if candidate_start + SYMBOLS_PER_SLOT > self.decisions.len() {
                continue;
            }
            for candidate in DOWNLINK_CANDIDATES {
                let offset = candidate_start * BITS_PER_SYMBOL + candidate.training_offset;
                let Some(score) = correlate_at(&self.bits, offset, candidate.training_sequence)
                else {
                    continue;
                };
                if best.is_none_or(|(_, _, previous)| score > previous) {
                    best = Some((candidate_start, candidate, score));
                }
            }
        }

        let hit = best.filter(|(_, _, score)| *score >= self.config.correlation_threshold);
        let Some((slot_start, _, score)) = hit else {
            return self.miss(start, time);
        };

        self.bursts_detected += 1;
        self.bursts_confirmed += 1;
        self.misses = 0;
        self.confirmations = self.confirmations.saturating_add(1);
        self.record(true);
        self.next_slot = self.consumed + (slot_start + SYMBOLS_PER_SLOT) as u64;

        if self.state == SyncState::Verifying
            && self.confirmations >= self.config.confirmations_to_lock.max(1)
        {
            tracing::debug!(
                confirmations = self.confirmations,
                score,
                "phy::sync: verifying -> locked"
            );
            self.state = SyncState::Locked;
            self.resuming = false;
        }

        let burst = if self.state == SyncState::Locked || self.resuming {
            let slot = &self.decisions[slot_start..slot_start + SYMBOLS_PER_SLOT];
            // An uplink burst may have correlated better than the downlink one. The slot still
            // counts, but nothing is known about it.
            parse_burst_from_decisions(slot, time)
                .ok()
                .filter(|burst| burst.burst_type.is_downlink())
                .or_else(|| Burst::unknown(slot, time).ok())
        } else {
            None
        }
        .map(|burst| Burst {
            sync_generation: self.acquisition_generation,
            time_known: self.anchored,
            ..burst
        });

        self.time = Some(time.next_slot());
        burst
    }

    /// Handles a slot opportunity with no acceptable correlation.
    ///
    /// The slot grid always moves on by one slot, even when the miss costs the
    /// lock: the slot was consumed either way, and an unconditionally advancing
    /// `next_slot` is half of what makes the push loop's progress guard sound.
    ///
    /// `start` is where the slot begins in the buffer. If there is a lock, or was one before a
    /// loss, the slot is handed out all the same. One that a loss has damaged says nothing about
    /// the lock.
    fn miss(&mut self, start: usize, time: TdmaTime) -> Option<Burst> {
        let known = self.state == SyncState::Locked || self.resuming;
        let burst = self
            .decisions
            .get(start..)
            .filter(|_| known)
            .and_then(|slot| Burst::unknown(slot, time).ok())
            .map(|burst| Burst {
                sync_generation: self.acquisition_generation,
                time_known: self.anchored,
                ..burst
            });
        let damaged = known && self.is_damaged(self.next_slot);
        self.record(false);
        self.next_slot += SYMBOLS_PER_SLOT as u64;
        self.time = Some(time.next_slot());
        if damaged {
            return burst;
        }
        self.misses = self.misses.saturating_add(1);
        self.confirmations = 0;
        if !known {
            self.unlock("verification failed");
        } else if self.misses >= self.config.misses_to_unlock.max(1) {
            self.unlock("too many consecutive missed bursts");
        }
        burst
    }
}

/// How far apart, in symbols, two carriers' slot starts may be and still count
/// as the same timebase. They are transmitted within 1/4 symbol; the rest is
/// slack for the two receivers' independent symbol timing.
const SHARED_TIME_TOLERANCE_SYMBOLS: i64 = 4;

/// Notes that a turned training sequence implies a slot starting at `place`, and returns how many
/// slots in a row have agreed. Noise gives single ones all the time, but not in step.
fn follow(track: &mut (u64, u32), place: u64) -> u32 {
    let slot = SYMBOLS_PER_SLOT as u64;
    let passed = place.saturating_sub(track.0);
    let slots = (passed + slot / 2) / slot;
    if passed <= 1 && track.1 > 0 {
        // The same one again, seen by a search that overlaps.
    } else if track.1 > 0
        && (1..=TURNED_REACH).contains(&slots)
        && passed.abs_diff(slots * slot) <= 1
    {
        *track = (place, track.1 + 1);
    } else {
        *track = (place, 1);
    }
    track.1
}

/// A training sequence packed into the low bits of a word, as sent and with every symbol turned
/// by one, two and three quarters.
struct Pattern {
    words: [u64; 4],
    len: u32,
}

/// One for each of [`DOWNLINK_CANDIDATES`], in the same order.
static PATTERNS: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
    DOWNLINK_CANDIDATES
        .iter()
        .map(|candidate| Pattern::new(candidate.training_sequence.bits()))
        .collect()
});

impl Pattern {
    fn new(bits: &[u8]) -> Self {
        let words = [0_u8, 1, 2, 3].map(|quarters| {
            bits.as_chunks::<BITS_PER_SYMBOL>()
                .0
                .iter()
                .fold(0, |word, pair| {
                    // Counted in quarter turns from +π/4, table 5.1.
                    let sent = match pair {
                        [0, 0] => 0,
                        [0, _] => 1,
                        [_, 0] => 3,
                        _ => 2,
                    };
                    let received = [0b00, 0b01, 0b11, 0b10][usize::from(sent + quarters) % 4];
                    word << BITS_PER_SYMBOL | received
                })
        });
        Self {
            words,
            len: bits.len() as u32,
        }
    }

    /// The score of [`correlation_score`] for the first bits of `window`, which holds
    /// [`MAX_TRAINING_SEQUENCE_BITS`].
    fn score(&self, window: u64, quarters: u8) -> f32 {
        let bits = window >> (MAX_TRAINING_SEQUENCE_BITS as u32 - self.len);
        let wrong = (bits ^ self.words[usize::from(quarters)]).count_ones();
        (self.len as f32 - 2.0 * wrong as f32) / self.len as f32
    }
}

/// Every stretch of [`MAX_TRAINING_SEQUENCE_BITS`] bits that begins with a symbol, from symbol
/// `from` on, packed into a word with the first bit on top.
fn windows(bits: &[u8], from: usize) -> impl Iterator<Item = (usize, u64)> + '_ {
    let length = MAX_TRAINING_SEQUENCE_BITS;
    let bits = bits.get(from * BITS_PER_SYMBOL..).unwrap_or(&[]);
    let (head, rest) = bits.split_at(bits.len().min(length - BITS_PER_SYMBOL));
    let mut word = head.iter().fold(0_u64, |w, bit| w << 1 | u64::from(*bit));
    rest.as_chunks::<BITS_PER_SYMBOL>()
        .0
        .iter()
        .enumerate()
        .map(move |(i, pair)| {
            word = (word << 2 | u64::from(pair[0]) << 1 | u64::from(pair[1])) & ((1 << length) - 1);
            (from + i, word)
        })
}

/// Candidate drifts in symbols, ordered by magnitude so ties prefer no drift.
fn drift_order(tolerance: usize) -> Vec<isize> {
    let mut order = Vec::with_capacity(2 * tolerance + 1);
    order.push(0_isize);
    for magnitude in 1..=tolerance {
        let magnitude = isize::try_from(magnitude).unwrap_or(isize::MAX);
        order.push(-magnitude);
        order.push(magnitude);
    }
    order
}

impl Default for BurstSynchronizer {
    fn default() -> Self {
        Self::new(SyncConfig::default())
    }
}

#[cfg(test)]
#[path = "../../tests/unit/phy/sync/tests.rs"]
mod tests;
