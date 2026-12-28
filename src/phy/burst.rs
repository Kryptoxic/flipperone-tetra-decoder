// Ported from Rust-TETRA-Decoder 12780f6, src/phy/burst.rs.
//! TETRA burst, slot, and frame structures.
//!
//! The burst fields and modulation-bit allocations of **ETSI EN 300 392-2**
//! §9.4.4. `tests/phy_layouts.rs` compares them with the tables of the standard.
//!
//! # Where the bit patterns come from
//!
//! The training sequences, the frequency-correction field and the tail bits in
//! this module were transcribed from **ETSI EN 300 392-2 V3.8.1 (2016-08),
//! clause 9.4.4.3** (equations 9.1 to 9.12), and independently cross-checked
//! against **osmo-tetra**
//! `src/phy/tetra_burst.c` (arrays `n_bits`, `p_bits`, `q_bits`, `x_bits`,
//! `y_bits`, `f_bits`, `t_bits`), retrieved from
//! <https://raw.githubusercontent.com/osmocom/osmo-tetra/master/src/phy/tetra_burst.c>.
//! All five training sequences agree bit-for-bit between the two sources.
//!
//! The burst layouts below likewise come from EN 300 392-2 tables 9.2 (burst
//! delays) and 9.3 / 9.5 / 9.7 / 9.9 / 9.10 / 9.12 (modulation-bit
//! allocations); the two downlink layouts agree with osmo-tetra's
//! `build_norm_c_d_burst` / `build_sync_c_d_burst` and with the `SB_*` /
//! `NDB_*` offset macros in `tetra_burst.c`.
//!
//! # Numbering
//!
//! TETRA counts timeslots 1..=4, frames 1..=18 and multiframes 1..=60
//! (EN 300 392-2 §9.4.3); hyperframes wrap at 2^16. [`TdmaTime`] keeps that
//! 1-based convention rather than re-basing to 0, so values can be compared
//! against a MAC-BROADCAST / SYNC PDU without an off-by-one conversion.
//!
//! Bit numbering inside a burst, on the other hand, is **0-based** here, while
//! the standard's tables use 1-based "BN" (bit number) columns. Every
//! [`BitRange`] in this module is therefore `BN - 1`; the doc comment on each
//! layout gives the standard's 1-based numbers so the transcription can be
//! checked against the tables directly.

use std::f32::consts::FRAC_1_SQRT_2;

use crate::error::{Result, TetraEarError};
use crate::phy::sync::{CorrelationPeak, correlate_at, correlation_score};
use crate::phy::{Symbol, SymbolDecision};

/// Modulation symbols in one TETRA timeslot.
///
/// EN 300 392-2 §9.4.4: a timeslot carries 255 modulation symbols
/// (= 510 bits) in 14.167 ms.
pub const SYMBOLS_PER_SLOT: usize = 255;

/// Bits in one TETRA timeslot: `SYMBOLS_PER_SLOT * BITS_PER_SYMBOL`.
pub const BITS_PER_SLOT: usize = SYMBOLS_PER_SLOT * crate::phy::BITS_PER_SYMBOL;

/// Bits in one TETRA **subslot** — half a timeslot, 127.5 symbols.
///
/// EN 300 392-2 §9.4.4.1, figure 9.4: the control uplink burst occupies one
/// subslot. 127.5 symbols is not a whole number of symbols, but it *is* a whole
/// number of bits (255), which is why subslot 2 starts on a half-symbol
/// boundary — see [`CONTROL_UPLINK_SUBSLOT2_LAYOUT`].
pub const BITS_PER_SUBSLOT: usize = BITS_PER_SLOT / 2;

/// Timeslots per TDMA frame. EN 300 392-2 §9.4.3.
pub const SLOTS_PER_FRAME: u8 = 4;

/// TDMA frames per multiframe. EN 300 392-2 §9.4.3 (frame 18 is the control
/// frame).
pub const FRAMES_PER_MULTIFRAME: u8 = 18;

/// Multiframes per hyperframe. EN 300 392-2 §9.4.3.
pub const MULTIFRAMES_PER_HYPERFRAME: u8 = 60;

/// Duration of one timeslot, in milliseconds (255 symbols at 18 kbaud).
///
/// EN 300 392-2 §9.4.3: 14.167 ms, i.e. `255 / 18000` s.
pub const SLOT_DURATION_MS: f64 =
    1_000.0 * SYMBOLS_PER_SLOT as f64 / crate::phy::SYMBOL_RATE_HZ as f64;

/// Duration of one TDMA frame (4 slots), in milliseconds — 56.67 ms.
pub const FRAME_DURATION_MS: f64 = SLOT_DURATION_MS * SLOTS_PER_FRAME as f64;

/// Duration of one multiframe (18 frames), in milliseconds — 1.02 s.
pub const MULTIFRAME_DURATION_MS: f64 = FRAME_DURATION_MS * FRAMES_PER_MULTIFRAME as f64;

// ---------------------------------------------------------------------------
// EN 300 392-2 §9.4.4.3 — burst fields
// ---------------------------------------------------------------------------

/// π/4-DQPSK **normal training sequence 1**, `(n1, n2, …, n22)`.
///
/// EN 300 392-2 §9.4.4.3.2, equation 9.4; osmo-tetra `n_bits[22]`.
/// Table 9.13 makes the choice between sequence 1 and 2 a flag for the logical
/// channels carried by blocks 1 and 2: sequence 1 means one logical channel
/// spans the burst (TCH or SCH/F).
pub const NORMAL_TRAINING_SEQUENCE_1: [u8; 22] = [
    1, 1, 0, 1, 0, 0, 0, 0, 1, 1, 1, 0, 1, 0, 0, 1, 1, 1, 0, 1, 0, 0,
];

/// π/4-DQPSK **normal training sequence 2**, `(p1, p2, …, p22)`.
///
/// EN 300 392-2 §9.4.4.3.2, equation 9.5; osmo-tetra `p_bits[22]`.
/// Per table 9.13 it flags two logical channels on the burst
/// (STCH + TCH, STCH + STCH, SCH/HD + SCH/HD or SCH/HD + BNCH).
pub const NORMAL_TRAINING_SEQUENCE_2: [u8; 22] = [
    0, 1, 1, 1, 1, 0, 1, 0, 0, 1, 0, 0, 0, 0, 1, 1, 0, 1, 1, 1, 1, 0,
];

/// π/4-DQPSK **normal training sequence 3**, `(q1, q2, …, q22)`.
///
/// EN 300 392-2 §9.4.4.3.2, equation 9.6; osmo-tetra `q_bits[22]`.
/// This is the "supplementary training sequence spread over two consecutive
/// downlink bursts": `q11..q22` open a burst and `q1..q10` close it (or
/// `q21..q22` / `q1..q2` on the discontinuous variants), so the full sequence
/// only appears across a burst boundary. Because of that split it is **not**
/// used as a burst-detection candidate; see [`CLASSIFICATION_CANDIDATES`].
pub const NORMAL_TRAINING_SEQUENCE_3: [u8; 22] = [
    1, 0, 1, 1, 0, 1, 1, 1, 0, 0, 0, 0, 0, 1, 1, 0, 1, 0, 1, 1, 0, 1,
];

/// π/4-DQPSK **extended training sequence**, `(x1, x2, …, x30)`.
///
/// EN 300 392-2 §9.4.4.3.3, equation 9.9; osmo-tetra `x_bits[30]`. Used by the
/// control uplink burst only.
pub const EXTENDED_TRAINING_SEQUENCE: [u8; 30] = [
    1, 0, 0, 1, 1, 1, 0, 1, 0, 0, 0, 0, 1, 1, 1, 0, 1, 0, 0, 1, 1, 1, 0, 1, 0, 0, 0, 0, 1, 1,
];

/// π/4-DQPSK **synchronization training sequence**, `(y1, y2, …, y38)`.
///
/// EN 300 392-2 §9.4.4.3.4, equation 9.11; osmo-tetra `y_bits[38]`. Used by the
/// synchronization downlink bursts, and the sequence a cold receiver hunts for
/// first (see [`crate::phy::sync`]).
pub const SYNCHRONIZATION_TRAINING_SEQUENCE: [u8; 38] = [
    1, 1, 0, 0, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 0, 1, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0, 1,
    1, 0, 0, 1, 1, 1,
];

/// π/4-DQPSK **tail bits**, `(t1, t2, t3, t4)`.
///
/// EN 300 392-2 §9.4.4.3.5, equation 9.12; osmo-tetra `t_bits[4]`.
pub const TAIL_BITS: [u8; 4] = [1, 1, 0, 0];

/// Length of the frequency-correction field, in bits. EN 300 392-2 §9.4.4.3.1.
pub const FREQUENCY_CORRECTION_BITS: usize = 80;

/// π/4-DQPSK **frequency-correction field**, `(f1, f2, …, f80)`.
///
/// EN 300 392-2 §9.4.4.3.1, equations 9.1 to 9.3; osmo-tetra `f_bits[80]`:
///
/// ```text
/// (f1,  f2,  …, f8)  = (1, 1, …, 1)   eq. 9.1
/// (f9,  f10, …, f72) = (0, 0, …, 0)   eq. 9.2
/// (f73, f74, …, f80) = (1, 1, …, 1)   eq. 9.3
/// ```
///
/// Under π/4-DQPSK this generates an unmodulated carrier 2.25 kHz above the
/// nominal frequency, bracketed by four symbol periods of unmodulated carrier
/// 6.75 kHz below it — which is what makes it usable for coarse AFC.
pub const FREQUENCY_CORRECTION_FIELD: [u8; FREQUENCY_CORRECTION_BITS] =
    frequency_correction_field();

/// Builds [`FREQUENCY_CORRECTION_FIELD`] from equations 9.1 to 9.3.
const fn frequency_correction_field() -> [u8; FREQUENCY_CORRECTION_BITS] {
    let mut field = [0_u8; FREQUENCY_CORRECTION_BITS];
    let mut i = 0;
    while i < 8 {
        // eq. 9.1: f1..f8 = 1 (0-based 0..8).
        field[i] = 1;
        // eq. 9.3: f73..f80 = 1 (0-based 72..80).
        field[72 + i] = 1;
        i += 1;
    }
    // eq. 9.2: f9..f72 = 0, already the array's initial value.
    field
}

/// The longest π/4-DQPSK training sequence, in bits (the synchronization one).
pub const MAX_TRAINING_SEQUENCE_BITS: usize = SYNCHRONIZATION_TRAINING_SEQUENCE.len();

// ---------------------------------------------------------------------------
// Burst types and training sequences
// ---------------------------------------------------------------------------

/// TETRA burst formats.
///
/// EN 300 392-2 §9.4.4, table 9.2.
///
/// # `ControlDownlink`
///
/// The standard knows no "control downlink burst". [`BurstType::ControlDownlink`] is the **normal
/// discontinuous downlink burst** of §9.4.4.2.7, which a base station uses in timesharing (rather
/// than continuous) transmission mode: see [`NORMAL_DISCONTINUOUS_DOWNLINK_LAYOUT`].
///
/// Each variant covers both the continuous and the discontinuous form where the
/// standard defines both, because the two forms place every field at the *same*
/// slot-relative bit offset (the 5-symbol lead guard of the discontinuous form
/// exactly replaces `q11..q20`). Only [`BurstType::NormalDownlink`] versus
/// [`BurstType::ControlDownlink`] distinguishes them, and only weakly — see
/// [`classify_burst`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum BurstType {
    /// A slot in which no training sequence was recognised where one belongs: faded, disturbed, or
    /// lost by the receiver. Later layers have to know that the slot went by.
    Unknown = 0,
    /// Normal uplink burst (NUB) — §9.4.4.2.4, table 9.5.
    NormalUplink = 1,
    /// Normal **continuous** downlink burst (NDB) — §9.4.4.2.5, table 9.7.
    NormalDownlink = 2,
    /// Control uplink burst (CB) — §9.4.4.2.1, table 9.3.
    ControlUplink = 3,
    /// Normal **discontinuous** downlink burst — §9.4.4.2.7, table 9.10.
    /// (See the note on the type.)
    ControlDownlink = 4,
    /// Synchronization downlink burst (SB) — §9.4.4.2.6, table 9.9
    /// (continuous) and §9.4.4.2.8, table 9.12 (discontinuous).
    Synchronization = 5,
    /// Linearization burst (LB) — §9.4.4.2.2 (uplink) and §9.4.4.2.3
    /// (downlink). Carries no useful bits and its timing is set only by the
    /// power-time mask of §6.4.5, so it has no bit-level layout.
    Linearization = 6,
}

impl BurstType {
    /// `true` for the downlink (base-station → mobile) formats.
    ///
    /// [`BurstType::Linearization`] exists in both directions (§9.4.4.2.2 and
    /// §9.4.4.2.3) and reports `false`.
    #[must_use]
    pub const fn is_downlink(self) -> bool {
        matches!(
            self,
            BurstType::NormalDownlink | BurstType::ControlDownlink | BurstType::Synchronization
        )
    }

    /// The modulation-bit allocation of this burst format.
    ///
    /// Returns `None` for [`BurstType::Linearization`], which has none, and for
    /// [`BurstType::Unknown`].
    #[must_use]
    pub fn layout(self) -> Option<&'static BurstLayout> {
        match self {
            BurstType::NormalUplink => Some(&NORMAL_UPLINK_LAYOUT),
            BurstType::NormalDownlink => Some(&NORMAL_CONTINUOUS_DOWNLINK_LAYOUT),
            BurstType::ControlUplink => Some(&CONTROL_UPLINK_SUBSLOT1_LAYOUT),
            BurstType::ControlDownlink => Some(&NORMAL_DISCONTINUOUS_DOWNLINK_LAYOUT),
            BurstType::Synchronization => Some(&SYNC_CONTINUOUS_DOWNLINK_LAYOUT),
            BurstType::Linearization | BurstType::Unknown => None,
        }
    }
}

/// The training sequences a burst may carry.
///
/// EN 300 392-2 §9.4.4.3.2 to §9.4.4.3.4 define five π/4-DQPSK sequences: three
/// normal training sequences (the first two of which also flag how many logical
/// channels the burst carries — table 9.13), an extended training sequence used
/// by the control uplink burst, and the synchronization training sequence used
/// by the synchronization downlink bursts.
///
/// π/8-D8PSK has its own 33-bit and 45-bit sequences (equations 9.7, 9.8 and
/// 9.10). This crate demodulates π/4-DQPSK only, so they are not modelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TrainingSequence {
    /// Normal training sequence 1, `n1..n22` (22 bits) — §9.4.4.3.2 eq. 9.4.
    Normal1,
    /// Normal training sequence 2, `p1..p22` (22 bits) — §9.4.4.3.2 eq. 9.5.
    Normal2,
    /// Normal training sequence 3, `q1..q22` (22 bits) — §9.4.4.3.2 eq. 9.6.
    ///
    /// Split across two consecutive downlink bursts, so it never appears
    /// contiguously in one slot.
    Normal3,
    /// Extended training sequence, `x1..x30` (30 bits) — §9.4.4.3.3 eq. 9.9.
    Extended,
    /// Synchronization training sequence, `y1..y38` (38 bits) — §9.4.4.3.4
    /// eq. 9.11.
    Synchronization,
}

impl TrainingSequence {
    /// Every π/4-DQPSK training sequence, in standard order.
    pub const ALL: [TrainingSequence; 5] = [
        TrainingSequence::Normal1,
        TrainingSequence::Normal2,
        TrainingSequence::Normal3,
        TrainingSequence::Extended,
        TrainingSequence::Synchronization,
    ];

    /// The sequence's bits, `0` or `1`, in transmission order.
    #[must_use]
    pub const fn bits(self) -> &'static [u8] {
        match self {
            TrainingSequence::Normal1 => &NORMAL_TRAINING_SEQUENCE_1,
            TrainingSequence::Normal2 => &NORMAL_TRAINING_SEQUENCE_2,
            TrainingSequence::Normal3 => &NORMAL_TRAINING_SEQUENCE_3,
            TrainingSequence::Extended => &EXTENDED_TRAINING_SEQUENCE,
            TrainingSequence::Synchronization => &SYNCHRONIZATION_TRAINING_SEQUENCE,
        }
    }

    /// The sequence's length in bits (22, 22, 22, 30 or 38).
    #[must_use]
    pub const fn len(self) -> usize {
        self.bits().len()
    }

    /// Always `false`; no TETRA training sequence is empty.
    ///
    /// Present only because clippy asks for it wherever `len` exists.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        false
    }

    /// The clause of EN 300 392-2 that defines this sequence.
    #[must_use]
    pub const fn clause(self) -> &'static str {
        match self {
            TrainingSequence::Normal1 | TrainingSequence::Normal2 | TrainingSequence::Normal3 => {
                "EN 300 392-2 §9.4.4.3.2"
            }
            TrainingSequence::Extended => "EN 300 392-2 §9.4.4.3.3",
            TrainingSequence::Synchronization => "EN 300 392-2 §9.4.4.3.4",
        }
    }
}

// ---------------------------------------------------------------------------
// Burst layouts (EN 300 392-2 §9.4.4.2)
// ---------------------------------------------------------------------------

/// A contiguous run of bits inside a timeslot, as a 0-based `[start, start+len)`
/// range.
///
/// The standard's tables number bits from 1 ("BN"); a [`BitRange`] holds
/// `BN - 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BitRange {
    /// 0-based index of the first bit.
    pub start: usize,
    /// Number of bits.
    pub len: usize,
}

impl BitRange {
    /// Builds a range from a 0-based start and a length.
    #[must_use]
    pub const fn new(start: usize, len: usize) -> Self {
        Self { start, len }
    }

    /// Builds a range from the standard's inclusive 1-based bit numbers,
    /// shifted by `burst_start` (the burst's own offset within the slot).
    ///
    /// `bn(1, 12, 0)` is "BN 1 to 12" of a burst that starts at slot bit 0.
    #[must_use]
    pub const fn bn(first: usize, last: usize, burst_start: usize) -> Self {
        Self {
            start: burst_start + first - 1,
            len: last + 1 - first,
        }
    }

    /// One past the last bit of the range.
    #[must_use]
    pub const fn end(self) -> usize {
        self.start + self.len
    }

    /// Borrows this range out of a bit buffer, or `None` if it does not fit.
    #[must_use]
    pub fn slice(self, bits: &[u8]) -> Option<&[u8]> {
        bits.get(self.start..self.end())
    }
}

/// What a [`BurstField`] carries.
///
/// EN 300 392-2 §9.4.4.2.0 and §9.4.4.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BurstFieldKind {
    /// Guard period: no modulation is required of the transmitter (§9.4.4.1).
    Guard,
    /// Tail bits `t1..t4` — §9.4.4.3.5.
    TailBits,
    /// Phase adjustment bits `h*1..h*2` — §9.4.4.3.6, table 9.15.
    PhaseAdjustment,
    /// A fragment of normal training sequence 3 (`q…`) — §9.4.4.3.2.
    NormalTrainingSequence3,
    /// Normal training sequence 1 or 2 (`n1..n22` / `p1..p22`) — §9.4.4.3.2.
    NormalTrainingSequence,
    /// Extended training sequence `x1..x30` — §9.4.4.3.3.
    ExtendedTrainingSequence,
    /// Synchronization training sequence `y1..y38` — §9.4.4.3.4.
    SynchronizationTrainingSequence,
    /// Frequency-correction field `f1..f80` — §9.4.4.3.1.
    FrequencyCorrection,
    /// Scrambled block 1 (`bkn1`, 216 bits; `sb`, 120 bits on sync bursts).
    Block1,
    /// Scrambled block 2 (`bkn2`, 216 bits), or a downlink linearization burst.
    Block2,
    /// Scrambled broadcast bits (`bb`), 30 bits total, possibly in two pieces.
    BroadcastBits,
    /// Scrambled control bits (`cb`) of the control uplink burst.
    ControlBits,
}

/// One field of a burst: what it is, what the standard calls it, and where it
/// sits inside the 510-bit timeslot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BurstField {
    /// What the field carries.
    pub kind: BurstFieldKind,
    /// The standard's name for the field's bits, e.g. `"bkn1(1) to bkn1(216)"`.
    pub label: &'static str,
    /// Slot-relative, 0-based bit range.
    pub range: BitRange,
}

impl BurstField {
    /// Builds a field.
    #[must_use]
    pub const fn new(kind: BurstFieldKind, label: &'static str, range: BitRange) -> Self {
        Self { kind, label, range }
    }
}

/// The modulation-bit allocation of one burst format, positioned inside the
/// 510-bit timeslot.
///
/// EN 300 392-2 §9.4.4.2. `span` is the burst's whole occupancy (guard periods
/// included) and `burst` is the modulated part; `fields` partitions `burst`
/// exactly, and `span \ burst` is exactly the guard fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BurstLayout {
    /// The burst format this layout describes.
    pub burst_type: BurstType,
    /// The clause of EN 300 392-2 that defines it.
    pub clause: &'static str,
    /// Human-readable name, as used in the standard.
    pub name: &'static str,
    /// The burst's whole occupancy in the slot, guard periods included.
    ///
    /// 510 bits for the continuous downlink bursts, 255 (one subslot) for the
    /// control uplink burst, 510 for everything else.
    pub span: BitRange,
    /// The modulated part of the burst — table 9.2's `Snmax`, in bits, starting
    /// at `2 ×` table 9.2's burst delay `d`.
    pub burst: BitRange,
    /// Where the burst's *detection* training sequence sits.
    ///
    /// This is the sequence [`classify_burst`] correlates against: `n`/`p` for
    /// normal bursts, `x` for the control uplink burst, `y` for the
    /// synchronization bursts. The split `q` fragments are not usable for
    /// detection and are not named here.
    pub training: BitRange,
    /// Which sequences may occupy [`BurstLayout::training`].
    pub training_sequences: &'static [TrainingSequence],
    /// Every field of the burst, guard periods included, in transmission order.
    pub fields: &'static [BurstField],
}

impl BurstLayout {
    /// All ranges of a given kind, in transmission order.
    pub fn ranges(&self, kind: BurstFieldKind) -> impl Iterator<Item = BitRange> + '_ {
        self.fields
            .iter()
            .filter(move |field| field.kind == kind)
            .map(|field| field.range)
    }

    /// The first range of a given kind, if the burst has one.
    #[must_use]
    pub fn first_range(&self, kind: BurstFieldKind) -> Option<BitRange> {
        self.ranges(kind).next()
    }

    /// Scrambled block 1 (`bkn1`, or `sb` on a synchronization burst).
    #[must_use]
    pub fn block1(&self) -> Option<BitRange> {
        self.first_range(BurstFieldKind::Block1)
    }

    /// Scrambled block 2 (`bkn2`).
    #[must_use]
    pub fn block2(&self) -> Option<BitRange> {
        self.first_range(BurstFieldKind::Block2)
    }

    /// The frequency-correction field, on the synchronization bursts only.
    #[must_use]
    pub fn frequency_correction(&self) -> Option<BitRange> {
        self.first_range(BurstFieldKind::FrequencyCorrection)
    }

    /// The scrambled broadcast bits, in transmission order.
    ///
    /// The normal downlink bursts split the 30-bit broadcast block either side
    /// of the training sequence (14 bits + 16 bits, §9.4.4.2.5); the
    /// synchronization bursts carry all 30 in one piece (§9.4.4.2.6). The lower MAC
    /// re-joins them before decoding the AACH.
    #[must_use]
    pub fn broadcast(&self) -> Vec<BitRange> {
        self.ranges(BurstFieldKind::BroadcastBits).collect()
    }
}

// --- Normal continuous downlink burst, EN 300 392-2 §9.4.4.2.5, table 9.7 ---
// Table 9.2: Snmax = 255 symbols, burst delay d = 0, so BN 1 maps to slot bit 0.
// osmo-tetra `build_norm_c_d_burst` and NDB_* offsets agree with every row.

const NDB_C_FIELDS: &[BurstField] = &[
    // BN 1..12: normal training sequence 3, q11 to q22.
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence3,
        "q11 to q22",
        BitRange::bn(1, 12, 0),
    ),
    // BN 13..14: phase adjustment bits ha1, ha2 (table 9.15: n1 = 8, n2 = 122).
    BurstField::new(
        BurstFieldKind::PhaseAdjustment,
        "ha1 to ha2",
        BitRange::bn(13, 14, 0),
    ),
    // BN 15..230: scrambled block 1. osmo-tetra NDB_BLK1_OFFSET = 14.
    BurstField::new(
        BurstFieldKind::Block1,
        "bkn1(1) to bkn1(216)",
        BitRange::bn(15, 230, 0),
    ),
    // BN 231..244: scrambled broadcast bits. osmo-tetra NDB_BBK1_OFFSET = 230.
    BurstField::new(
        BurstFieldKind::BroadcastBits,
        "bb(1) to bb(14)",
        BitRange::bn(231, 244, 0),
    ),
    // BN 245..266: normal training sequence n1..n22 or p1..p22.
    // osmo-tetra: `tetra_burst_sync.c` requires train_seq_offs == 244.
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence,
        "n1 to n22 or p1 to p22",
        BitRange::bn(245, 266, 0),
    ),
    // BN 267..282: scrambled broadcast bits. osmo-tetra NDB_BBK2_OFFSET = 266.
    BurstField::new(
        BurstFieldKind::BroadcastBits,
        "bb(15) to bb(30)",
        BitRange::bn(267, 282, 0),
    ),
    // BN 283..498: scrambled block 2. osmo-tetra NDB_BLK2_OFFSET = 282.
    BurstField::new(
        BurstFieldKind::Block2,
        "bkn2(1) to bkn2(216)",
        BitRange::bn(283, 498, 0),
    ),
    // BN 499..500: phase adjustment bits hb1, hb2 (table 9.15: n1 = 123, n2 = 249).
    BurstField::new(
        BurstFieldKind::PhaseAdjustment,
        "hb1 to hb2",
        BitRange::bn(499, 500, 0),
    ),
    // BN 501..510: normal training sequence 3, q1 to q10.
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence3,
        "q1 to q10",
        BitRange::bn(501, 510, 0),
    ),
];

/// Normal **continuous** downlink burst — EN 300 392-2 §9.4.4.2.5, table 9.7.
///
/// Fills the whole slot (table 9.2: `Snmax` = 255 symbols, `d` = 0). The
/// detection training sequence `n`/`p` sits at slot bits 244..266, matching
/// osmo-tetra's `train_seq_offs == 244` check in `tetra_burst_sync.c`.
pub const NORMAL_CONTINUOUS_DOWNLINK_LAYOUT: BurstLayout = BurstLayout {
    burst_type: BurstType::NormalDownlink,
    clause: "EN 300 392-2 §9.4.4.2.5",
    name: "normal continuous downlink burst",
    span: BitRange::new(0, BITS_PER_SLOT),
    burst: BitRange::new(0, BITS_PER_SLOT),
    training: BitRange::bn(245, 266, 0),
    training_sequences: NORMAL_TRAINING_SEQUENCES,
    fields: NDB_C_FIELDS,
};

// --- Normal discontinuous downlink burst, §9.4.4.2.7, table 9.10 ---
// Table 9.2: Snmax = 246 symbols, d = 5 symbols, so BN 1 maps to slot bit 10
// and an 8-bit (4-symbol) guard period closes the slot. Every content field
// therefore lands on exactly the same slot bit as in the continuous burst.

/// Slot bit at which the discontinuous downlink bursts begin: `2 × d`, `d` = 5
/// symbols (EN 300 392-2 table 9.2).
const DISCONTINUOUS_DOWNLINK_START: usize = 10;

const NDB_D_FIELDS: &[BurstField] = &[
    BurstField::new(
        BurstFieldKind::Guard,
        "guard period (5 symbols)",
        BitRange::new(0, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence3,
        "q21 to q22",
        BitRange::bn(1, 2, DISCONTINUOUS_DOWNLINK_START),
    ),
    // Table 9.15: hg1, hg2 (n1 = 3, n2 = 117).
    BurstField::new(
        BurstFieldKind::PhaseAdjustment,
        "hg1 to hg2",
        BitRange::bn(3, 4, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::Block1,
        "bkn1(1) to bkn1(216)",
        BitRange::bn(5, 220, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::BroadcastBits,
        "bb(1) to bb(14)",
        BitRange::bn(221, 234, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence,
        "n1 to n22 or p1 to p22",
        BitRange::bn(235, 256, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::BroadcastBits,
        "bb(15) to bb(30)",
        BitRange::bn(257, 272, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::Block2,
        "bkn2(1) to bkn2(216)",
        BitRange::bn(273, 488, DISCONTINUOUS_DOWNLINK_START),
    ),
    // Table 9.15: hh1, hh2 (n1 = 118, n2 = 244).
    BurstField::new(
        BurstFieldKind::PhaseAdjustment,
        "hh1 to hh2",
        BitRange::bn(489, 490, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence3,
        "q1 to q2",
        BitRange::bn(491, 492, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::Guard,
        "guard period (4 symbols)",
        BitRange::new(502, 8),
    ),
];

/// Normal **discontinuous** downlink burst — EN 300 392-2 §9.4.4.2.7,
/// table 9.10.
///
/// Modelled by [`BurstType::ControlDownlink`] (see that variant's note). 246
/// symbols delayed by 5 (table 9.2), which places `n`/`p` at slot bits
/// 244..266 — byte-identical to the continuous burst, so the two can only be
/// told apart by the presence of `q11..q20` in slot bits 0..10.
pub const NORMAL_DISCONTINUOUS_DOWNLINK_LAYOUT: BurstLayout = BurstLayout {
    burst_type: BurstType::ControlDownlink,
    clause: "EN 300 392-2 §9.4.4.2.7",
    name: "normal discontinuous downlink burst",
    span: BitRange::new(0, BITS_PER_SLOT),
    burst: BitRange::new(DISCONTINUOUS_DOWNLINK_START, 492),
    training: BitRange::bn(235, 256, DISCONTINUOUS_DOWNLINK_START),
    training_sequences: NORMAL_TRAINING_SEQUENCES,
    fields: NDB_D_FIELDS,
};

// --- Synchronization continuous downlink burst, §9.4.4.2.6, table 9.9 ---
// osmo-tetra `build_sync_c_d_burst`; SB_BLK1_OFFSET = 94, SB_BBK_OFFSET = 252,
// SB_BLK2_OFFSET = 282, and `tetra_burst_sync.c` requires y at offset 214.

const SB_C_FIELDS: &[BurstField] = &[
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence3,
        "q11 to q22",
        BitRange::bn(1, 12, 0),
    ),
    // Table 9.15: hc1, hc2 (n1 = 8, n2 = 108).
    BurstField::new(
        BurstFieldKind::PhaseAdjustment,
        "hc1 to hc2",
        BitRange::bn(13, 14, 0),
    ),
    BurstField::new(
        BurstFieldKind::FrequencyCorrection,
        "f1 to f80",
        BitRange::bn(15, 94, 0),
    ),
    BurstField::new(
        BurstFieldKind::Block1,
        "sb(1) to sb(120)",
        BitRange::bn(95, 214, 0),
    ),
    BurstField::new(
        BurstFieldKind::SynchronizationTrainingSequence,
        "y1 to y38",
        BitRange::bn(215, 252, 0),
    ),
    BurstField::new(
        BurstFieldKind::BroadcastBits,
        "bb(1) to bb(30)",
        BitRange::bn(253, 282, 0),
    ),
    BurstField::new(
        BurstFieldKind::Block2,
        "bkn2(1) to bkn2(216)",
        BitRange::bn(283, 498, 0),
    ),
    // Table 9.15: hd1, hd2 (n1 = 109, n2 = 249).
    BurstField::new(
        BurstFieldKind::PhaseAdjustment,
        "hd1 to hd2",
        BitRange::bn(499, 500, 0),
    ),
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence3,
        "q1 to q10",
        BitRange::bn(501, 510, 0),
    ),
];

/// Synchronization **continuous** downlink burst — EN 300 392-2 §9.4.4.2.6,
/// table 9.9.
///
/// Carries the frequency-correction field (`f1..f80`, slot bits 14..94), the
/// 120-bit synchronization block 1 that becomes the BSCH, and the 38-bit
/// synchronization training sequence at slot bits 214..252 — the anchor a cold
/// receiver hunts for.
pub const SYNC_CONTINUOUS_DOWNLINK_LAYOUT: BurstLayout = BurstLayout {
    burst_type: BurstType::Synchronization,
    clause: "EN 300 392-2 §9.4.4.2.6",
    name: "synchronization continuous downlink burst",
    span: BitRange::new(0, BITS_PER_SLOT),
    burst: BitRange::new(0, BITS_PER_SLOT),
    training: BitRange::bn(215, 252, 0),
    training_sequences: SYNCHRONIZATION_TRAINING_SEQUENCES,
    fields: SB_C_FIELDS,
};

// --- Synchronization discontinuous downlink burst, §9.4.4.2.8, table 9.12 ---

const SB_D_FIELDS: &[BurstField] = &[
    BurstField::new(
        BurstFieldKind::Guard,
        "guard period (5 symbols)",
        BitRange::new(0, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence3,
        "q21 to q22",
        BitRange::bn(1, 2, DISCONTINUOUS_DOWNLINK_START),
    ),
    // Table 9.15: hi1, hi2 (n1 = 3, n2 = 103).
    BurstField::new(
        BurstFieldKind::PhaseAdjustment,
        "hi1 to hi2",
        BitRange::bn(3, 4, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::FrequencyCorrection,
        "f1 to f80",
        BitRange::bn(5, 84, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::Block1,
        "sb(1) to sb(120)",
        BitRange::bn(85, 204, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::SynchronizationTrainingSequence,
        "y1 to y38",
        BitRange::bn(205, 242, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::BroadcastBits,
        "bb(1) to bb(30)",
        BitRange::bn(243, 272, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::Block2,
        "bkn2(1) to bkn2(216)",
        BitRange::bn(273, 488, DISCONTINUOUS_DOWNLINK_START),
    ),
    // Table 9.15: hj1, hj2 (n1 = 104, n2 = 244).
    BurstField::new(
        BurstFieldKind::PhaseAdjustment,
        "hj1 to hj2",
        BitRange::bn(489, 490, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence3,
        "q1 to q2",
        BitRange::bn(491, 492, DISCONTINUOUS_DOWNLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::Guard,
        "guard period (4 symbols)",
        BitRange::new(502, 8),
    ),
];

/// Synchronization **discontinuous** downlink burst — EN 300 392-2 §9.4.4.2.8,
/// table 9.12.
///
/// Same fields as the continuous form, delayed by 5 symbols and shortened by
/// the split `q` fragments, which leaves every field — including `y` at slot
/// bits 214..252 — at an identical slot offset. That is why
/// [`BurstType::Synchronization`] covers both forms.
pub const SYNC_DISCONTINUOUS_DOWNLINK_LAYOUT: BurstLayout = BurstLayout {
    burst_type: BurstType::Synchronization,
    clause: "EN 300 392-2 §9.4.4.2.8",
    name: "synchronization discontinuous downlink burst",
    span: BitRange::new(0, BITS_PER_SLOT),
    burst: BitRange::new(DISCONTINUOUS_DOWNLINK_START, 492),
    training: BitRange::bn(205, 242, DISCONTINUOUS_DOWNLINK_START),
    training_sequences: SYNCHRONIZATION_TRAINING_SEQUENCES,
    fields: SB_D_FIELDS,
};

// --- Normal uplink burst, §9.4.4.2.4, table 9.5 ---
// Table 9.2: Snmax = 231 symbols, d = 17 symbols -> BN 1 at slot bit 34, and a
// 7-symbol (14-bit) guard closes the slot: 17 + 231 + 7 = 255 symbols.

/// Slot bit at which the uplink bursts begin: `2 × d`, `d` = 17 symbols
/// (EN 300 392-2 table 9.2).
const UPLINK_START: usize = 34;

const NUB_FIELDS: &[BurstField] = &[
    BurstField::new(
        BurstFieldKind::Guard,
        "guard period (17 symbols)",
        BitRange::new(0, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::TailBits,
        "t1 to t4",
        BitRange::bn(1, 4, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::Block1,
        "bkn1(1) to bkn1(216)",
        BitRange::bn(5, 220, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::NormalTrainingSequence,
        "n1 to n22 or p1 to p22",
        BitRange::bn(221, 242, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::Block2,
        "bkn2(1) to bkn2(216)",
        BitRange::bn(243, 458, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::TailBits,
        "t1 to t4",
        BitRange::bn(459, 462, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::Guard,
        "guard period (7 symbols)",
        BitRange::new(496, 14),
    ),
];

/// Normal uplink burst (NUB) — EN 300 392-2 §9.4.4.2.4, table 9.5.
///
/// Its `n`/`p` sits at slot bits 254..276, ten bits later than the downlink
/// bursts', which is what lets [`classify_burst`] tell the two apart.
pub const NORMAL_UPLINK_LAYOUT: BurstLayout = BurstLayout {
    burst_type: BurstType::NormalUplink,
    clause: "EN 300 392-2 §9.4.4.2.4",
    name: "normal uplink burst",
    span: BitRange::new(0, BITS_PER_SLOT),
    burst: BitRange::new(UPLINK_START, 462),
    training: BitRange::bn(221, 242, UPLINK_START),
    training_sequences: NORMAL_TRAINING_SEQUENCES,
    fields: NUB_FIELDS,
};

// --- Control uplink burst, §9.4.4.2.1, table 9.3 ---
// Table 9.2: Snmax = 103 symbols; d = 17 symbols in subslot 1 and 144,5 symbols
// in subslot 2. A subslot is 127,5 symbols = 255 bits.

const CB_SSN1_FIELDS: &[BurstField] = &[
    BurstField::new(
        BurstFieldKind::Guard,
        "guard period (17 symbols)",
        BitRange::new(0, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::TailBits,
        "t1 to t4",
        BitRange::bn(1, 4, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::ControlBits,
        "cb(1) to cb(84)",
        BitRange::bn(5, 88, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::ExtendedTrainingSequence,
        "x1 to x30",
        BitRange::bn(89, 118, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::ControlBits,
        "cb(85) to cb(168)",
        BitRange::bn(119, 202, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::TailBits,
        "t1 to t4",
        BitRange::bn(203, 206, UPLINK_START),
    ),
    BurstField::new(
        BurstFieldKind::Guard,
        "guard period (7,5 symbols)",
        BitRange::new(240, 15),
    ),
];

/// Control uplink burst (CB) in **subslot 1** — EN 300 392-2 §9.4.4.2.1,
/// table 9.3.
///
/// Occupies the first 255 bits of the slot only; `x1..x30` sits at slot bits
/// 122..152.
pub const CONTROL_UPLINK_SUBSLOT1_LAYOUT: BurstLayout = BurstLayout {
    burst_type: BurstType::ControlUplink,
    clause: "EN 300 392-2 §9.4.4.2.1",
    name: "control uplink burst (subslot 1)",
    span: BitRange::new(0, BITS_PER_SUBSLOT),
    burst: BitRange::new(UPLINK_START, 206),
    training: BitRange::bn(89, 118, UPLINK_START),
    training_sequences: EXTENDED_TRAINING_SEQUENCES,
    fields: CB_SSN1_FIELDS,
};

/// Slot bit at which the subslot-2 control uplink burst begins: `2 × d`,
/// `d` = 144,5 symbols (EN 300 392-2 table 9.2). **Odd** — see the layout note.
const CONTROL_UPLINK_SUBSLOT2_START: usize = 289;

const CB_SSN2_FIELDS: &[BurstField] = &[
    BurstField::new(
        BurstFieldKind::Guard,
        "guard period (17 symbols)",
        BitRange::new(BITS_PER_SUBSLOT, 34),
    ),
    BurstField::new(
        BurstFieldKind::TailBits,
        "t1 to t4",
        BitRange::bn(1, 4, CONTROL_UPLINK_SUBSLOT2_START),
    ),
    BurstField::new(
        BurstFieldKind::ControlBits,
        "cb(1) to cb(84)",
        BitRange::bn(5, 88, CONTROL_UPLINK_SUBSLOT2_START),
    ),
    BurstField::new(
        BurstFieldKind::ExtendedTrainingSequence,
        "x1 to x30",
        BitRange::bn(89, 118, CONTROL_UPLINK_SUBSLOT2_START),
    ),
    BurstField::new(
        BurstFieldKind::ControlBits,
        "cb(85) to cb(168)",
        BitRange::bn(119, 202, CONTROL_UPLINK_SUBSLOT2_START),
    ),
    BurstField::new(
        BurstFieldKind::TailBits,
        "t1 to t4",
        BitRange::bn(203, 206, CONTROL_UPLINK_SUBSLOT2_START),
    ),
    BurstField::new(
        BurstFieldKind::Guard,
        "guard period (7,5 symbols)",
        BitRange::new(495, 15),
    ),
];

/// Control uplink burst (CB) in **subslot 2** — EN 300 392-2 §9.4.4.2.1,
/// table 9.3, with the subslot-2 burst delay of table 9.2.
///
/// # Half-symbol offset
///
/// Table 9.2 gives the subslot-2 burst delay as **144,5 symbol durations**, so
/// this burst starts on a half-symbol boundary: slot bit 289, an *odd* number.
/// Every other burst format starts on an even bit, i.e. on a symbol boundary.
///
/// A π/4-DQPSK demodulator recovers whole symbols, so a bit stream sampled on
/// the slot's symbol grid cannot represent this burst's bits at all — its
/// symbols are offset by half a symbol period from that grid. The layout is
/// recorded here for completeness (and for a future uplink receiver with its
/// own timing instance), but it is deliberately **excluded** from
/// [`CLASSIFICATION_CANDIDATES`]; [`classify_burst`] will never return it.
pub const CONTROL_UPLINK_SUBSLOT2_LAYOUT: BurstLayout = BurstLayout {
    burst_type: BurstType::ControlUplink,
    clause: "EN 300 392-2 §9.4.4.2.1",
    name: "control uplink burst (subslot 2)",
    span: BitRange::new(BITS_PER_SUBSLOT, BITS_PER_SUBSLOT),
    burst: BitRange::new(CONTROL_UPLINK_SUBSLOT2_START, 206),
    training: BitRange::bn(89, 118, CONTROL_UPLINK_SUBSLOT2_START),
    training_sequences: EXTENDED_TRAINING_SEQUENCES,
    fields: CB_SSN2_FIELDS,
};

/// The sequences that may occupy a normal burst's training field (table 9.13).
const NORMAL_TRAINING_SEQUENCES: &[TrainingSequence] =
    &[TrainingSequence::Normal1, TrainingSequence::Normal2];

/// The sequence that occupies a synchronization burst's training field.
const SYNCHRONIZATION_TRAINING_SEQUENCES: &[TrainingSequence] =
    &[TrainingSequence::Synchronization];

/// The sequence that occupies a control uplink burst's training field.
const EXTENDED_TRAINING_SEQUENCES: &[TrainingSequence] = &[TrainingSequence::Extended];

/// Every π/4-DQPSK burst layout defined by EN 300 392-2 §9.4.4.2.
///
/// [`BurstType::Linearization`] is absent: §9.4.4.2.2 and §9.4.4.2.3 give it no
/// bit allocation at all.
pub const ALL_LAYOUTS: &[&BurstLayout] = &[
    &NORMAL_CONTINUOUS_DOWNLINK_LAYOUT,
    &NORMAL_DISCONTINUOUS_DOWNLINK_LAYOUT,
    &SYNC_CONTINUOUS_DOWNLINK_LAYOUT,
    &SYNC_DISCONTINUOUS_DOWNLINK_LAYOUT,
    &NORMAL_UPLINK_LAYOUT,
    &CONTROL_UPLINK_SUBSLOT1_LAYOUT,
    &CONTROL_UPLINK_SUBSLOT2_LAYOUT,
];

// ---------------------------------------------------------------------------
// Classification
// ---------------------------------------------------------------------------

/// One hypothesis [`classify_burst`] tests: "sequence `s` sits at slot bit `o`".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BurstCandidate {
    /// The burst format this hypothesis implies.
    pub burst_type: BurstType,
    /// The training sequence to correlate against.
    pub training_sequence: TrainingSequence,
    /// Slot-relative bit offset at which it is expected.
    pub training_offset: usize,
}

impl BurstCandidate {
    /// Builds a candidate.
    #[must_use]
    const fn new(
        burst_type: BurstType,
        training_sequence: TrainingSequence,
        training_offset: usize,
    ) -> Self {
        Self {
            burst_type,
            training_sequence,
            training_offset,
        }
    }
}

/// The burst hypotheses tested by [`classify_burst`], most specific first.
///
/// Ties are broken by order, so the 38-bit synchronization sequence is tested
/// before the 22-bit normal ones. Two formats are deliberately absent:
///
/// * [`BurstType::ControlDownlink`] — indistinguishable from
///   [`BurstType::NormalDownlink`] at the training sequence (both put `n`/`p`
///   at slot bit 244); [`classify_burst`] separates them afterwards with the
///   `q11..q20` probe.
/// * the subslot-2 control uplink burst — starts on a half-symbol boundary and
///   so has no representation on the slot's bit grid (see
///   [`CONTROL_UPLINK_SUBSLOT2_LAYOUT`]).
///
/// Every offset here is **even**, i.e. a symbol boundary. [`crate::phy::sync`]
/// relies on that to search only symbol-aligned positions.
pub const CLASSIFICATION_CANDIDATES: &[BurstCandidate] = &[
    // §9.4.4.2.6 table 9.9 / §9.4.4.2.8 table 9.12: y1..y38 at BN 215 / 205.
    BurstCandidate::new(
        BurstType::Synchronization,
        TrainingSequence::Synchronization,
        214,
    ),
    // §9.4.4.2.5 table 9.7 / §9.4.4.2.7 table 9.10: n/p at BN 245 / 235.
    BurstCandidate::new(BurstType::NormalDownlink, TrainingSequence::Normal1, 244),
    BurstCandidate::new(BurstType::NormalDownlink, TrainingSequence::Normal2, 244),
    // §9.4.4.2.4 table 9.5: n/p at BN 221, burst delayed by 17 symbols.
    BurstCandidate::new(BurstType::NormalUplink, TrainingSequence::Normal1, 254),
    BurstCandidate::new(BurstType::NormalUplink, TrainingSequence::Normal2, 254),
    // §9.4.4.2.1 table 9.3: x1..x30 at BN 89, burst delayed by 17 symbols.
    BurstCandidate::new(BurstType::ControlUplink, TrainingSequence::Extended, 122),
];

/// The hypotheses a **downlink** receiver tests, in order.
///
/// The subset of [`CLASSIFICATION_CANDIDATES`] with
/// [`BurstType::is_downlink`]. [`crate::phy::sync::BurstSynchronizer`] hunts
/// and verifies against exactly these, which is what osmo-tetra's
/// `tetra_burst_sync.c` does (`TETRA_TRAIN_SYNC` while unlocked, plus
/// `TETRA_TRAIN_NORM_1` / `_2` once locked).
pub const DOWNLINK_CANDIDATES: &[BurstCandidate] = &[
    BurstCandidate::new(
        BurstType::Synchronization,
        TrainingSequence::Synchronization,
        214,
    ),
    BurstCandidate::new(BurstType::NormalDownlink, TrainingSequence::Normal1, 244),
    BurstCandidate::new(BurstType::NormalDownlink, TrainingSequence::Normal2, 244),
];

/// Default minimum normalized correlation for [`classify_burst`] to commit to a
/// burst format.
///
/// `0.80` on the `[-1, 1]` scale of [`crate::phy::sync::correlate`] means "at
/// most `⌊L(1 − 0.8)/2⌋` wrong bits": 2 of 22 for a normal sequence, 3 of 30 for
/// the extended one, 3 of 38 for the synchronization one. Matches
/// [`crate::phy::sync::SyncConfig::correlation_threshold`]'s default so that a
/// burst the synchronizer accepts is a burst this function can classify.
pub const DEFAULT_CLASSIFICATION_THRESHOLD: f32 = 0.80;

/// Slot bits carrying `q11..q20` on a **continuous** downlink burst and guard
/// bits on a **discontinuous** one (EN 300 392-2 tables 9.7 and 9.10).
const CONTINUITY_PROBE: BitRange = BitRange::new(0, 10);

/// Minimum score on [`CONTINUITY_PROBE`] for a downlink burst to be judged
/// continuous.
///
/// `0.80` over 10 bits means at least 9 of 10 agree. On uncorrelated bits that
/// happens with probability `11 / 2^10 ≈ 1.1 %`, so the probe is *weak*: it is
/// only used to choose between [`BurstType::NormalDownlink`] and
/// [`BurstType::ControlDownlink`], never to accept or reject a burst.
const CONTINUITY_THRESHOLD: f32 = 0.80;

/// Classifies a burst from its 510 slot-aligned bits.
///
/// Correlates every hypothesis in [`CLASSIFICATION_CANDIDATES`] against `bits`
/// at *its own* standardized position (EN 300 392-2 §9.4.4.2) and returns the
/// best-scoring one, together with the peak that justified it. `bits` must be
/// aligned to the start of the slot; finding that alignment is
/// [`crate::phy::sync::BurstSynchronizer`]'s job.
///
/// # Continuous versus discontinuous downlink
///
/// A normal continuous downlink burst (§9.4.4.2.5) and a normal discontinuous
/// one (§9.4.4.2.7) are identical from slot bit 10 onwards. They are separated
/// by a 10-bit probe: slot bits 0..10 carry `q11..q20` on the continuous burst
/// and guard bits on the discontinuous one. With only 10 bits of evidence
/// this is a *hint*, not a decision — expect roughly 1 % of discontinuous
/// bursts to be reported as continuous on noise alone. The returned
/// [`CorrelationPeak`] always describes the `n`/`p` match, never the probe.
///
/// # Errors
///
/// Returns [`TetraEarError::Decode`] if `bits` is shorter than
/// [`BITS_PER_SLOT`], or if no hypothesis reaches
/// [`DEFAULT_CLASSIFICATION_THRESHOLD`]. Notably it never guesses: an
/// unclassifiable slot is an error, not a `NormalDownlink`.
pub fn classify_burst(bits: &[u8]) -> Result<(BurstType, CorrelationPeak)> {
    classify_burst_with_threshold(bits, DEFAULT_CLASSIFICATION_THRESHOLD)
}

/// [`classify_burst`] with an explicit acceptance threshold on `[-1, 1]`.
///
/// # Errors
///
/// As [`classify_burst`], but against `threshold`. A non-finite `threshold`
/// rejects everything (no comparison against `NaN` succeeds).
pub fn classify_burst_with_threshold(
    bits: &[u8],
    threshold: f32,
) -> Result<(BurstType, CorrelationPeak)> {
    let slot = bits.get(..BITS_PER_SLOT).ok_or_else(|| {
        TetraEarError::Decode(format!(
            "burst classification needs {BITS_PER_SLOT} bits (EN 300 392-2 §9.4.4), got {}",
            bits.len()
        ))
    })?;

    let mut best: Option<(BurstType, CorrelationPeak)> = None;
    for candidate in CLASSIFICATION_CANDIDATES {
        let Some(score) =
            correlate_at(slot, candidate.training_offset, candidate.training_sequence)
        else {
            continue;
        };
        let better = best.as_ref().is_none_or(|(_, peak)| score > peak.score);
        if better {
            best = Some((
                candidate.burst_type,
                CorrelationPeak {
                    offset: candidate.training_offset,
                    score,
                    training_sequence: candidate.training_sequence,
                },
            ));
        }
    }

    let Some((burst_type, peak)) = best.filter(|(_, peak)| peak.score >= threshold) else {
        return Err(TetraEarError::Decode(format!(
            "no EN 300 392-2 §9.4.4.2 training sequence found at its expected slot position \
             (best score {:.3} < {threshold:.3})",
            best.map_or(f32::NAN, |(_, peak)| peak.score),
        )));
    };

    // Separate the continuous (§9.4.4.2.5) from the discontinuous
    // (§9.4.4.2.7) normal downlink burst; see the function docs.
    let burst_type = if burst_type == BurstType::NormalDownlink && !is_continuous_downlink(slot) {
        BurstType::ControlDownlink
    } else {
        burst_type
    };

    Ok((burst_type, peak))
}

/// `true` if slot bits 0..10 look like `q11..q20` rather than a guard period.
fn is_continuous_downlink(slot: &[u8]) -> bool {
    let Some(window) = CONTINUITY_PROBE.slice(slot) else {
        return true;
    };
    // q11..q20 are the 11th..20th bits of normal training sequence 3.
    let Some(pattern) = NORMAL_TRAINING_SEQUENCE_3.get(10..20) else {
        // INVARIANT: normal training sequence 3 is 22 bits (eq. 9.6).
        return true;
    };
    correlation_score(window, pattern).is_some_and(|score| score >= CONTINUITY_THRESHOLD)
}

// ---------------------------------------------------------------------------
// TDMA timing
// ---------------------------------------------------------------------------

/// TDMA timing counters: which slot of which frame of which multiframe.
///
/// EN 300 392-2 §9.4.3. All three of `slot_number`, `frame_number` and
/// `multiframe_number` are **1-based**, as in the standard and in the
/// SYNC/SYSINFO PDUs; `hyperframe_number` is a free-running 16-bit counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TdmaTime {
    /// Timeslot within the frame, 1..=4.
    pub slot_number: u8,
    /// Frame within the multiframe, 1..=18.
    pub frame_number: u8,
    /// Multiframe within the hyperframe, 1..=60.
    pub multiframe_number: u8,
    /// Hyperframe counter, wrapping at 2^16.
    pub hyperframe_number: u16,
}

impl std::fmt::Display for TdmaTime {
    /// Hyperframe, multiframe, frame and timeslot: `7/03/18/2`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            slot_number,
            frame_number,
            multiframe_number,
            hyperframe_number,
        } = self;
        write!(
            f,
            "{hyperframe_number}/{multiframe_number:02}/{frame_number:02}/{slot_number}"
        )
    }
}

/// Slots in a hyperframe: 60 multiframes of 18 frames of 4 (§9.3.8).
pub const SLOTS_PER_HYPERFRAME: u64 =
    SLOTS_PER_FRAME as u64 * FRAMES_PER_MULTIFRAME as u64 * MULTIFRAMES_PER_HYPERFRAME as u64;

impl TdmaTime {
    /// The first slot of the first frame of the first multiframe of hyperframe 0.
    #[must_use]
    pub const fn start() -> Self {
        Self {
            slot_number: 1,
            frame_number: 1,
            multiframe_number: 1,
            hyperframe_number: 0,
        }
    }

    /// `true` if every counter is inside its range (§9.4.3).
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.slot_number >= 1
            && self.slot_number <= SLOTS_PER_FRAME
            && self.frame_number >= 1
            && self.frame_number <= FRAMES_PER_MULTIFRAME
            && self.multiframe_number >= 1
            && self.multiframe_number <= MULTIFRAMES_PER_HYPERFRAME
    }

    /// Decodes the timing fields of a CRC-valid BSCH SYNC PDU type-1 block.
    ///
    /// EN 300 392-2 V3.8.1 table 21.76 places the two-bit timeslot value at
    /// bits 11..12, then frame number at 13..17 and multiframe number at
    /// 18..23 (one-based table bit numbering). The encoded timeslot is
    /// zero-based (`00` = timeslot 1), while frame and multiframe values are
    /// already one-based. A SYNC PDU has no hyperframe number, so a newly
    /// acquired carrier begins at hyperframe zero.
    ///
    /// Returns `None` for truncated blocks or reserved timing values. Callers
    /// must only use a value from a CRC-valid SB1/BSCH decode.
    #[must_use]
    pub fn from_sync_pdu_type1(bits: &[u8]) -> Option<Self> {
        const TIMESLOT_START: usize = 10;
        const FRAME_START: usize = 12;
        const MULTIFRAME_START: usize = 17;
        const TIMING_END: usize = 23;

        if bits.len() < TIMING_END {
            return None;
        }
        let timeslot = ((bits[TIMESLOT_START] & 1) << 1 | (bits[TIMESLOT_START + 1] & 1)) + 1;
        let frame_number = bits_to_u8(bits, FRAME_START, 5);
        let multiframe_number = bits_to_u8(bits, MULTIFRAME_START, 6);
        let time = Self {
            slot_number: timeslot,
            frame_number,
            multiframe_number,
            hyperframe_number: 0,
        };
        time.is_valid().then_some(time)
    }

    /// Returns the number of slots from `earlier` to `self` when both values
    /// belong to the same locally counted synchronizer timeline.
    ///
    /// This is intentionally non-wrapping: an old timing anchor cannot be
    /// applied after the synchronizer has reset and restarted its local clock.
    #[must_use]
    pub fn slots_since(self, earlier: Self) -> Option<u64> {
        self.slot_index()?.checked_sub(earlier.slot_index()?)
    }

    /// Moves by a signed number of slots, around the end of the count if need be: hyperframe 65535
    /// is followed by 0. A time that is not valid counts as the start.
    #[must_use]
    pub fn shifted(self, slots: i64) -> Self {
        let whole = SLOTS_PER_HYPERFRAME as i64 * (i64::from(u16::MAX) + 1);
        let index = self.slot_index().unwrap_or(0) as i64;
        // Reduced first, so that nothing can overflow.
        let moved = (index + slots % whole).rem_euclid(whole);
        Self::start().advanced_slots(moved as u64)
    }

    /// Moves by a signed number of slots; `None` before slot zero of the count.
    #[must_use]
    pub(crate) fn offset_slots(self, slots: i64) -> Option<Self> {
        let index = self.slot_index()?.checked_add_signed(slots)?;
        Some(Self::start().advanced_slots(index))
    }

    /// Advances by an arbitrary number of slots without an O(slots) loop.
    #[must_use]
    pub(crate) fn advanced_slots(self, slots: u64) -> Self {
        let slots_per_hyperframe = u64::from(SLOTS_PER_FRAME)
            * u64::from(FRAMES_PER_MULTIFRAME)
            * u64::from(MULTIFRAMES_PER_HYPERFRAME);
        let index = self.slot_index().unwrap_or(0).saturating_add(slots);
        let hyperframes = index / slots_per_hyperframe;
        let within_hyperframe = index % slots_per_hyperframe;
        let multiframe =
            within_hyperframe / (u64::from(FRAMES_PER_MULTIFRAME) * u64::from(SLOTS_PER_FRAME));
        let within_multiframe =
            within_hyperframe % (u64::from(FRAMES_PER_MULTIFRAME) * u64::from(SLOTS_PER_FRAME));
        let frame = within_multiframe / u64::from(SLOTS_PER_FRAME);
        let slot = within_multiframe % u64::from(SLOTS_PER_FRAME);
        Self {
            // All terms are bounded by the standard counter widths.
            slot_number: slot as u8 + 1,
            frame_number: frame as u8 + 1,
            multiframe_number: multiframe as u8 + 1,
            hyperframe_number: hyperframes as u16,
        }
    }

    fn slot_index(self) -> Option<u64> {
        if !self.is_valid() {
            return None;
        }
        let slots_per_hyperframe = u64::from(SLOTS_PER_FRAME)
            * u64::from(FRAMES_PER_MULTIFRAME)
            * u64::from(MULTIFRAMES_PER_HYPERFRAME);
        Some(
            u64::from(self.hyperframe_number) * slots_per_hyperframe
                + u64::from(self.multiframe_number - 1)
                    * u64::from(FRAMES_PER_MULTIFRAME)
                    * u64::from(SLOTS_PER_FRAME)
                + u64::from(self.frame_number - 1) * u64::from(SLOTS_PER_FRAME)
                + u64::from(self.slot_number - 1),
        )
    }

    /// Advances by one timeslot, carrying into frame / multiframe / hyperframe.
    ///
    /// The hyperframe counter wraps at 2^16 rather than overflowing.
    ///
    /// # Normalization
    ///
    /// The counter fields are `pub` because higher layers fill them straight from a
    /// SYNC/SYSINFO PDU, so a caller can hand this method a value outside the
    /// ranges of EN 300 392-2 §9.4.3 (a malformed PDU, or a `TdmaTime` built
    /// literally). Rather than overflow `slot_number` — which panics in debug
    /// and wraps to the invalid `0` in release — an invalid instant is logged
    /// and **reset to [`TdmaTime::start`]**. [`TdmaTime::is_valid`] is
    /// therefore an invariant of every value this method produces.
    pub fn advance_slot(&mut self) {
        if !self.is_valid() {
            tracing::warn!(
                slot_number = self.slot_number,
                frame_number = self.frame_number,
                multiframe_number = self.multiframe_number,
                "phy::burst: TDMA time outside EN 300 392-2 §9.4.3, resetting to slot 1"
            );
            *self = Self::start();
            return;
        }
        self.slot_number += 1;
        if self.slot_number <= SLOTS_PER_FRAME {
            return;
        }
        self.slot_number = 1;
        self.frame_number += 1;
        if self.frame_number <= FRAMES_PER_MULTIFRAME {
            return;
        }
        self.frame_number = 1;
        self.multiframe_number += 1;
        if self.multiframe_number <= MULTIFRAMES_PER_HYPERFRAME {
            return;
        }
        self.multiframe_number = 1;
        self.hyperframe_number = self.hyperframe_number.wrapping_add(1);
    }

    /// The same instant advanced by one timeslot.
    #[must_use]
    pub fn next_slot(mut self) -> Self {
        self.advance_slot();
        self
    }
}

impl Default for TdmaTime {
    fn default() -> Self {
        Self::start()
    }
}

/// Read up to eight MSB-first bits from a fixed-size PHY field.
fn bits_to_u8(bits: &[u8], start: usize, len: usize) -> u8 {
    bits[start..start + len]
        .iter()
        .fold(0_u8, |value, bit| (value << 1) | (bit & 1))
}

// ---------------------------------------------------------------------------
// Bursts
// ---------------------------------------------------------------------------

/// The largest soft value of a bit, in [`Burst::soft`].
pub const SOFT_MAX: i16 = 127;

/// The soft value of a bit in a symbol of average strength, exactly on its ideal phase, is this
/// times `sqrt(1/2)`. It leaves room for symbols twice as strong before they are clipped.
const SOFT_SCALE: f32 = 64.0;

/// One slot of one carrier.
///
/// `bits` holds the slot's [`BITS_PER_SLOT`] hard bits in transmission order. It is the whole slot:
/// the caller cuts it up with the ranges of [`BurstType::layout`]. That lets the lower MAC join the
/// two parts of the broadcast block without this layer knowing about logical channels.
#[derive(Debug, Clone, PartialEq)]
pub struct Burst {
    /// The detected burst format.
    pub burst_type: BurstType,
    /// When the burst was received.
    pub time: TdmaTime,
    /// Whether [`Burst::time`] is the network's. If not, it counts from where the lock began.
    pub time_known: bool,
    /// Identity of the synchronizer acquisition that produced this burst.
    ///
    /// This is not an air-interface counter. It prevents a TDMA-time anchor
    /// recovered from one BSCH from being applied after a lost-lock/reacquire
    /// transition within the same input batch.
    pub sync_generation: u64,
    /// The burst's hard bits, in transmission order.
    pub bits: Vec<u8>,
    /// How sure each bit is, from -[`SOFT_MAX`] to [`SOFT_MAX`]. Positive means 0, and 0 means that
    /// nothing is known.
    ///
    /// Scaled by the mean strength of the slot: a symbol that arrived weaker than its neighbours
    /// counts for less, but a weak slot as much as a strong one.
    pub soft: Vec<i16>,
    /// Distance of the turns between symbols from their ideal places, as a share of their mean
    /// size, over the root of 2 because every turn has the noise of two symbols. 0 is perfect,
    /// noise alone gives about 0.8. `None` if nothing was received.
    pub error_vector: Option<f32>,
    /// The training sequence that matched, if one was identified.
    pub training_sequence: Option<TrainingSequence>,
    /// Bit offset of the matched training sequence within `bits`.
    pub training_offset: Option<usize>,
    /// Normalized correlation score of the training-sequence match, in `[0, 1]`.
    pub correlation: f32,
}

impl Burst {
    /// A slot whose training sequence was not recognised.
    ///
    /// # Errors
    ///
    /// Returns [`TetraEarError::Decode`] if there are fewer than [`SYMBOLS_PER_SLOT`] decisions.
    pub fn unknown(decisions: &[SymbolDecision], time: TdmaTime) -> Result<Self> {
        let slot = decisions.get(..SYMBOLS_PER_SLOT).ok_or_else(|| {
            TetraEarError::Decode(format!(
                "burst needs {SYMBOLS_PER_SLOT} symbols (EN 300 392-2 §9.4.4), got {}",
                decisions.len()
            ))
        })?;
        let sum: f32 = slot.iter().map(|d| d.soft[0].hypot(d.soft[1])).sum();
        let mean = sum / SYMBOLS_PER_SLOT as f32;
        let usable = mean > 0.0 && mean.is_finite();
        let scale = if usable { SOFT_SCALE / mean } else { 0.0 };
        let mut bits = Vec::with_capacity(BITS_PER_SLOT);
        let mut soft = Vec::with_capacity(BITS_PER_SLOT);
        let mut errors = 0.0;
        for decision in slot {
            let (first, second) = decision.bits();
            for (bit, value) in [(first, decision.soft[0]), (second, decision.soft[1])] {
                bits.push(bit);
                let limit = f32::from(SOFT_MAX);
                // A value that is not a number becomes 0 in the conversion.
                soft.push((value * scale).round().clamp(-limit, limit) as i16);
                // Every ideal turn has both its parts at sqrt(1/2).
                errors += ((value / mean).abs() - FRAC_1_SQRT_2).powi(2);
            }
        }
        Ok(Self {
            burst_type: BurstType::Unknown,
            time,
            time_known: false,
            sync_generation: 0,
            bits,
            soft,
            error_vector: usable.then(|| (errors / (2 * SYMBOLS_PER_SLOT) as f32).sqrt()),
            training_sequence: None,
            training_offset: None,
            correlation: 0.0,
        })
    }

    /// The burst's modulation-bit allocation, or `None` for a linearization
    /// burst (which has none).
    #[must_use]
    pub fn layout(&self) -> Option<&'static BurstLayout> {
        self.burst_type.layout()
    }

    /// Borrows a field of the burst out of [`Burst::bits`].
    ///
    /// Returns `None` if the burst format has no layout or no field of that
    /// kind, or if `bits` is too short.
    #[must_use]
    pub fn field(&self, kind: BurstFieldKind) -> Option<&[u8]> {
        self.layout()?.first_range(kind)?.slice(&self.bits)
    }
}

/// Slices a slot's worth of hard symbols into a [`Burst`], every bit equally sure.
///
/// Takes the first [`SYMBOLS_PER_SLOT`] symbols of `symbols`, which must already be aligned to the
/// slot boundary, and classifies them with [`classify_burst`].
///
/// # Errors
///
/// Returns [`TetraEarError::Decode`] if fewer than [`SYMBOLS_PER_SLOT`] symbols
/// were supplied, or if
/// [`classify_burst`] finds no training sequence at any standardized position.
pub fn parse_burst(symbols: &[Symbol], time: TdmaTime) -> Result<Burst> {
    let decisions: Vec<SymbolDecision> = symbols
        .iter()
        .take(SYMBOLS_PER_SLOT)
        .map(|symbol| SymbolDecision::new(*symbol, 1.0))
        .collect();
    parse_burst_from_decisions(&decisions, time)
}

/// [`parse_burst`] for soft decisions.
///
/// # Errors
///
/// As [`parse_burst`].
pub fn parse_burst_from_decisions(decisions: &[SymbolDecision], time: TdmaTime) -> Result<Burst> {
    let burst = Burst::unknown(decisions, time)?;
    let (burst_type, peak) = classify_burst(&burst.bits)?;
    Ok(Burst {
        burst_type,
        training_sequence: Some(peak.training_sequence),
        training_offset: Some(peak.offset),
        correlation: peak.score,
        ..burst
    })
}

#[cfg(test)]
#[path = "../../tests/unit/phy/burst/tests.rs"]
mod tests;
