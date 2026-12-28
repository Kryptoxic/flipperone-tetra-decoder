use super::*;
use crate::phy::BITS_PER_SYMBOL;

/// A tiny deterministic PRNG (xorshift64*) so the synthetic payloads in
/// these tests are reproducible without a dependency.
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

/// Builds a 510-bit slot from a layout: training sequence in place, random
/// bits everywhere else.
fn synthetic_slot(layout: &BurstLayout, sequence: TrainingSequence, rng: &mut Rng) -> Vec<u8> {
    let mut bits: Vec<u8> = (0..BITS_PER_SLOT).map(|_| rng.next_bit()).collect();
    // Training sequence 3 fragments, so continuous/discontinuous is decided
    // by the layout rather than by chance.
    for field in layout.fields {
        if field.kind != BurstFieldKind::NormalTrainingSequence3 {
            continue;
        }
        // `q11 to q22` / `q1 to q10` / `q21 to q22` / `q1 to q2`: the label
        // tells us which slice of q the field carries.
        let start = match field.label {
            "q11 to q22" => 10,
            "q21 to q22" => 20,
            _ => 0,
        };
        for (i, bit) in NORMAL_TRAINING_SEQUENCE_3[start..start + field.range.len]
            .iter()
            .enumerate()
        {
            bits[field.range.start + i] = *bit;
        }
    }
    assert_eq!(layout.training.len, sequence.len());
    bits[layout.training.start..layout.training.end()].copy_from_slice(sequence.bits());
    bits
}

fn bits_to_symbols(bits: &[u8]) -> Vec<Symbol> {
    bits.as_chunks::<BITS_PER_SYMBOL>()
        .0
        .iter()
        .map(|pair| Symbol::from_value((pair[0] << 1) | pair[1]).expect("value < 4"))
        .collect()
}

// -- burst fields (EN 300 392-2 §9.4.4.3) -------------------------------

#[test]
fn training_sequence_lengths_match_the_standard() {
    // EN 300 392-2 §9.4.4.3.2 eq. 9.4/9.5/9.6, §9.4.4.3.3 eq. 9.9,
    // §9.4.4.3.4 eq. 9.11; osmo-tetra n_bits/p_bits/q_bits/x_bits/y_bits.
    assert_eq!(TrainingSequence::Normal1.len(), 22);
    assert_eq!(TrainingSequence::Normal2.len(), 22);
    assert_eq!(TrainingSequence::Normal3.len(), 22);
    assert_eq!(TrainingSequence::Extended.len(), 30);
    assert_eq!(TrainingSequence::Synchronization.len(), 38);
    assert_eq!(MAX_TRAINING_SEQUENCE_BITS, 38);
    for sequence in TrainingSequence::ALL {
        assert!(!sequence.is_empty());
        assert!(
            sequence.bits().iter().all(|bit| *bit <= 1),
            "{sequence:?} must be 0/1 bits"
        );
        assert!(sequence.clause().starts_with("EN 300 392-2 §9.4.4.3"));
    }
}

#[test]
fn frequency_correction_field_follows_equations_9_1_to_9_3() {
    assert_eq!(FREQUENCY_CORRECTION_FIELD.len(), 80);
    // eq. 9.1: f1..f8 = 1.
    assert!(FREQUENCY_CORRECTION_FIELD[0..8].iter().all(|b| *b == 1));
    // eq. 9.2: f9..f72 = 0.
    assert!(FREQUENCY_CORRECTION_FIELD[8..72].iter().all(|b| *b == 0));
    // eq. 9.3: f73..f80 = 1.
    assert!(FREQUENCY_CORRECTION_FIELD[72..80].iter().all(|b| *b == 1));
    // eq. 9.12: tail bits.
    assert_eq!(TAIL_BITS, [1, 1, 0, 0]);
}

// -- burst layouts (EN 300 392-2 §9.4.4.2) ------------------------------

#[test]
fn every_layout_partitions_its_burst_and_span() {
    for layout in ALL_LAYOUTS {
        let mut cursor = layout.span.start;
        for field in layout.fields {
            assert_eq!(
                field.range.start, cursor,
                "{}: field {} starts at {} not {cursor}",
                layout.name, field.label, field.range.start
            );
            assert!(field.range.len > 0, "{}: empty field", layout.name);
            cursor = field.range.end();
        }
        assert_eq!(
            cursor,
            layout.span.end(),
            "{}: fields do not fill the span",
            layout.name
        );
        assert!(layout.span.end() <= BITS_PER_SLOT, "{}", layout.name);
        // A burst occupies either the whole slot or exactly one subslot
        // (EN 300 392-2 §9.4.4.1, figure 9.4).
        assert!(
            layout.span.len == BITS_PER_SLOT || layout.span.len == BITS_PER_SUBSLOT,
            "{}: span {} bits",
            layout.name,
            layout.span.len
        );

        // The modulated part is the span minus its guard periods, and
        // matches table 9.2's Snmax.
        let guard: usize = layout.ranges(BurstFieldKind::Guard).map(|r| r.len).sum();
        assert_eq!(
            layout.burst.len + guard,
            layout.span.len,
            "{}: burst + guard != span",
            layout.name
        );
    }
}

#[test]
fn layout_snmax_matches_table_9_2() {
    // Table 9.2, "Snmax" column, in modulation symbols.
    let expected = [
        (&NORMAL_CONTINUOUS_DOWNLINK_LAYOUT, 255),
        (&NORMAL_DISCONTINUOUS_DOWNLINK_LAYOUT, 246),
        (&SYNC_CONTINUOUS_DOWNLINK_LAYOUT, 255),
        (&SYNC_DISCONTINUOUS_DOWNLINK_LAYOUT, 246),
        (&NORMAL_UPLINK_LAYOUT, 231),
        (&CONTROL_UPLINK_SUBSLOT1_LAYOUT, 103),
        (&CONTROL_UPLINK_SUBSLOT2_LAYOUT, 103),
    ];
    for (layout, snmax) in expected {
        assert_eq!(
            layout.burst.len,
            snmax * BITS_PER_SYMBOL,
            "{}: Snmax",
            layout.name
        );
    }
    // Table 9.2, "d burst delay" column, in modulation symbols.
    assert_eq!(NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.burst.start, 0);
    assert_eq!(SYNC_CONTINUOUS_DOWNLINK_LAYOUT.burst.start, 0);
    assert_eq!(NORMAL_DISCONTINUOUS_DOWNLINK_LAYOUT.burst.start, 5 * 2);
    assert_eq!(SYNC_DISCONTINUOUS_DOWNLINK_LAYOUT.burst.start, 5 * 2);
    assert_eq!(NORMAL_UPLINK_LAYOUT.burst.start, 17 * 2);
    assert_eq!(CONTROL_UPLINK_SUBSLOT1_LAYOUT.burst.start, 17 * 2);
    // 144,5 symbols: the only odd (half-symbol) burst start in the system.
    assert_eq!(CONTROL_UPLINK_SUBSLOT2_LAYOUT.burst.start, 289);
    assert_eq!(CONTROL_UPLINK_SUBSLOT2_LAYOUT.burst.start % 2, 1);
}

#[test]
fn training_offsets_match_osmo_tetra() {
    // osmo-tetra tetra_burst_sync.c: a SYNC burst is rejected unless the
    // training sequence sits at bit 214, a NORM burst unless it sits at 244.
    assert_eq!(SYNC_CONTINUOUS_DOWNLINK_LAYOUT.training.start, 214);
    assert_eq!(SYNC_DISCONTINUOUS_DOWNLINK_LAYOUT.training.start, 214);
    assert_eq!(NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.training.start, 244);
    assert_eq!(NORMAL_DISCONTINUOUS_DOWNLINK_LAYOUT.training.start, 244);
    // osmo-tetra SB_BLK1_OFFSET / SB_BBK_OFFSET / SB_BLK2_OFFSET and the
    // NDB_* equivalents.
    assert_eq!(
        SYNC_CONTINUOUS_DOWNLINK_LAYOUT.block1(),
        Some(BitRange::new(94, 120))
    );
    assert_eq!(
        SYNC_CONTINUOUS_DOWNLINK_LAYOUT.block2(),
        Some(BitRange::new(282, 216))
    );
    assert_eq!(
        SYNC_CONTINUOUS_DOWNLINK_LAYOUT.broadcast(),
        vec![BitRange::new(252, 30)]
    );
    assert_eq!(
        SYNC_CONTINUOUS_DOWNLINK_LAYOUT.frequency_correction(),
        Some(BitRange::new(14, 80))
    );
    assert_eq!(
        NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.block1(),
        Some(BitRange::new(14, 216))
    );
    assert_eq!(
        NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.block2(),
        Some(BitRange::new(282, 216))
    );
    assert_eq!(
        NORMAL_CONTINUOUS_DOWNLINK_LAYOUT.broadcast(),
        vec![BitRange::new(230, 14), BitRange::new(266, 16)]
    );
    // The broadcast block is always 30 bits (§9.4.4.2.0).
    for layout in ALL_LAYOUTS {
        let broadcast: usize = layout.broadcast().iter().map(|r| r.len).sum();
        assert!(broadcast == 0 || broadcast == 30, "{}", layout.name);
    }
}

#[test]
fn discontinuous_bursts_reuse_the_continuous_field_offsets() {
    // The 5-symbol lead guard of the discontinuous forms exactly replaces
    // q11..q20, so every later field lands on the same slot bit. This is
    // what lets one BurstType cover both forms.
    let pairs = [
        (
            &NORMAL_CONTINUOUS_DOWNLINK_LAYOUT,
            &NORMAL_DISCONTINUOUS_DOWNLINK_LAYOUT,
        ),
        (
            &SYNC_CONTINUOUS_DOWNLINK_LAYOUT,
            &SYNC_DISCONTINUOUS_DOWNLINK_LAYOUT,
        ),
    ];
    for (continuous, discontinuous) in pairs {
        for kind in [
            BurstFieldKind::Block1,
            BurstFieldKind::Block2,
            BurstFieldKind::BroadcastBits,
            BurstFieldKind::FrequencyCorrection,
        ] {
            let a: Vec<_> = continuous.ranges(kind).collect();
            let b: Vec<_> = discontinuous.ranges(kind).collect();
            assert_eq!(a, b, "{:?} moved between forms", kind);
        }
        assert_eq!(continuous.training, discontinuous.training);
    }
}

#[test]
fn burst_types_map_to_their_layouts() {
    for layout in ALL_LAYOUTS {
        let mapped = layout
            .burst_type
            .layout()
            .expect("every classified burst type has a layout");
        assert_eq!(mapped.burst_type, layout.burst_type);
    }
    assert!(BurstType::Linearization.layout().is_none());
    assert_eq!(
        BurstType::ControlDownlink.layout().map(|l| l.clause),
        Some("EN 300 392-2 §9.4.4.2.7")
    );
}

#[test]
fn classification_candidates_sit_on_symbol_boundaries() {
    for candidate in CLASSIFICATION_CANDIDATES {
        assert_eq!(
            candidate.training_offset % BITS_PER_SYMBOL,
            0,
            "{candidate:?} is not symbol aligned"
        );
        assert!(candidate.training_offset + candidate.training_sequence.len() <= BITS_PER_SLOT);
    }
    // The downlink subset is exactly the downlink candidates, in order.
    let downlink: Vec<_> = CLASSIFICATION_CANDIDATES
        .iter()
        .filter(|c| c.burst_type.is_downlink())
        .copied()
        .collect();
    assert_eq!(downlink, DOWNLINK_CANDIDATES.to_vec());
}

// -- classification -----------------------------------------------------

#[test]
fn classifies_a_synthetic_burst_of_every_layout() {
    let mut rng = Rng::new(0x5EED_0001);
    let cases: [(&BurstLayout, TrainingSequence, BurstType); 6] = [
        (
            &SYNC_CONTINUOUS_DOWNLINK_LAYOUT,
            TrainingSequence::Synchronization,
            BurstType::Synchronization,
        ),
        (
            &SYNC_DISCONTINUOUS_DOWNLINK_LAYOUT,
            TrainingSequence::Synchronization,
            BurstType::Synchronization,
        ),
        (
            &NORMAL_CONTINUOUS_DOWNLINK_LAYOUT,
            TrainingSequence::Normal1,
            BurstType::NormalDownlink,
        ),
        (
            &NORMAL_CONTINUOUS_DOWNLINK_LAYOUT,
            TrainingSequence::Normal2,
            BurstType::NormalDownlink,
        ),
        (
            &NORMAL_UPLINK_LAYOUT,
            TrainingSequence::Normal1,
            BurstType::NormalUplink,
        ),
        (
            &CONTROL_UPLINK_SUBSLOT1_LAYOUT,
            TrainingSequence::Extended,
            BurstType::ControlUplink,
        ),
    ];
    for (layout, sequence, expected) in cases {
        let bits = synthetic_slot(layout, sequence, &mut rng);
        let (burst_type, peak) = classify_burst(&bits).expect("clean burst classifies");
        assert_eq!(burst_type, expected, "{}", layout.name);
        assert_eq!(peak.training_sequence, sequence, "{}", layout.name);
        assert_eq!(peak.offset, layout.training.start, "{}", layout.name);
        assert!((peak.score - 1.0).abs() < 1e-6, "{}", layout.name);
    }
}

#[test]
fn separates_continuous_from_discontinuous_downlink() {
    let mut rng = Rng::new(0x5EED_0002);
    // A discontinuous burst has guard bits where q11..q20 would be. Force
    // them to the complement of q11..q20 so the probe cannot be fooled.
    let mut bits = synthetic_slot(
        &NORMAL_DISCONTINUOUS_DOWNLINK_LAYOUT,
        TrainingSequence::Normal1,
        &mut rng,
    );
    for (i, bit) in NORMAL_TRAINING_SEQUENCE_3[10..20].iter().enumerate() {
        bits[i] = 1 - *bit;
    }
    let (burst_type, _) = classify_burst(&bits).expect("classifies");
    assert_eq!(burst_type, BurstType::ControlDownlink);

    let bits = synthetic_slot(
        &NORMAL_CONTINUOUS_DOWNLINK_LAYOUT,
        TrainingSequence::Normal1,
        &mut rng,
    );
    let (burst_type, _) = classify_burst(&bits).expect("classifies");
    assert_eq!(burst_type, BurstType::NormalDownlink);
}

#[test]
fn classification_tolerates_two_bit_errors_but_not_three() {
    let mut rng = Rng::new(0x5EED_0003);
    let layout = &NORMAL_CONTINUOUS_DOWNLINK_LAYOUT;
    let clean = synthetic_slot(layout, TrainingSequence::Normal1, &mut rng);
    for errors in 0..=2 {
        let mut bits = clean.clone();
        for i in 0..errors {
            bits[layout.training.start + i] ^= 1;
        }
        let (burst_type, _) = classify_burst(&bits)
            .unwrap_or_else(|e| panic!("{errors} errors should classify: {e}"));
        assert_eq!(burst_type, BurstType::NormalDownlink);
    }
    // 3 of 22 wrong -> score 16/22 = 0.727 < 0.80.
    let mut bits = clean;
    for i in 0..3 {
        bits[layout.training.start + i] ^= 1;
    }
    assert!(classify_burst(&bits).is_err());
}

#[test]
fn classification_rejects_short_and_random_input() {
    assert!(classify_burst(&[]).is_err());
    assert!(classify_burst(&vec![0_u8; BITS_PER_SLOT - 1]).is_err());
    let mut rng = Rng::new(0x5EED_0004);
    let mut rejected = 0;
    for _ in 0..64 {
        let bits: Vec<u8> = (0..BITS_PER_SLOT).map(|_| rng.next_bit()).collect();
        if classify_burst(&bits).is_err() {
            rejected += 1;
        }
    }
    assert_eq!(rejected, 64, "random slots must not classify");
    // A non-finite threshold rejects everything.
    let bits = synthetic_slot(
        &NORMAL_CONTINUOUS_DOWNLINK_LAYOUT,
        TrainingSequence::Normal1,
        &mut rng,
    );
    assert!(classify_burst_with_threshold(&bits, f32::NAN).is_err());
    assert!(classify_burst_with_threshold(&bits, 1.0).is_ok());
}

// -- parsing ------------------------------------------------------------

#[test]
fn parse_burst_slices_a_slot_and_keeps_the_layout_addressable() {
    let mut rng = Rng::new(0x5EED_0005);
    let bits = synthetic_slot(
        &SYNC_CONTINUOUS_DOWNLINK_LAYOUT,
        TrainingSequence::Synchronization,
        &mut rng,
    );
    let symbols = bits_to_symbols(&bits);
    let burst = parse_burst(&symbols, TdmaTime::start()).expect("parses");

    assert_eq!(burst.burst_type, BurstType::Synchronization);
    assert_eq!(burst.bits.len(), BITS_PER_SLOT);
    assert_eq!(burst.bits, bits);
    assert!(
        burst
            .soft
            .iter()
            .all(|soft| soft.abs() == burst.soft[0].abs()),
        "hard symbols are all equally sure"
    );
    assert_eq!(
        burst.training_sequence,
        Some(TrainingSequence::Synchronization)
    );
    assert_eq!(burst.training_offset, Some(214));
    assert!((burst.correlation - 1.0).abs() < 1e-6);
    assert_eq!(burst.time, TdmaTime::start());

    // The layout addresses the slot directly.
    assert_eq!(
        burst.field(BurstFieldKind::SynchronizationTrainingSequence),
        Some(&SYNCHRONIZATION_TRAINING_SEQUENCE[..])
    );
    assert_eq!(
        burst.field(BurstFieldKind::Block1).map(<[u8]>::len),
        Some(120)
    );
    assert_eq!(
        burst.field(BurstFieldKind::Block2).map(<[u8]>::len),
        Some(216)
    );

    // Extra symbols beyond the slot are ignored, short input is refused.
    let mut long = symbols.clone();
    long.push(Symbol::PiOver4);
    assert!(parse_burst(&long, TdmaTime::start()).is_ok());
    assert!(parse_burst(&symbols[..SYMBOLS_PER_SLOT - 1], TdmaTime::start()).is_err());
}

#[test]
fn parse_burst_from_decisions_keeps_what_is_known_of_each_bit() {
    let mut rng = Rng::new(0x5EED_0006);
    let bits = synthetic_slot(
        &NORMAL_CONTINUOUS_DOWNLINK_LAYOUT,
        TrainingSequence::Normal2,
        &mut rng,
    );
    let decisions: Vec<SymbolDecision> = bits_to_symbols(&bits)
        .into_iter()
        .enumerate()
        .map(|(i, symbol)| SymbolDecision::new(symbol, 0.5 + 0.5 * (i % 2) as f32))
        .collect();
    let burst = parse_burst_from_decisions(&decisions, TdmaTime::start()).expect("parses");
    assert_eq!(burst.burst_type, BurstType::NormalDownlink);
    assert_eq!(burst.bits, bits);
    assert_eq!(burst.soft.len(), BITS_PER_SLOT);
    for (bit, soft) in burst.bits.iter().zip(&burst.soft) {
        assert_eq!(*bit == 0, *soft > 0, "positive means 0");
    }
    // Every other symbol was half as strong.
    let ratio = f32::from(burst.soft[2].abs()) / f32::from(burst.soft[0].abs());
    assert!((ratio - 2.0).abs() < 0.05, "{ratio}");
    assert!(parse_burst_from_decisions(&decisions[..1], TdmaTime::start()).is_err());
}

// -- TDMA timing (EN 300 392-2 §9.4.3) ----------------------------------

#[test]
fn slot_geometry_matches_the_standard() {
    // EN 300 392-2 section 9.4.4: 255 symbols = 510 bits per slot.
    assert_eq!(BITS_PER_SLOT, 510);
    assert_eq!(BITS_PER_SUBSLOT, 255);
    // 14.167 ms per slot, 56.67 ms per frame, 1.02 s per multiframe.
    assert!((SLOT_DURATION_MS - 14.1667).abs() < 1e-3);
    assert!((FRAME_DURATION_MS - 56.667).abs() < 1e-2);
    assert!((MULTIFRAME_DURATION_MS - 1_020.0).abs() < 1e-1);
}

#[test]
fn burst_types_know_their_direction() {
    assert!(BurstType::Synchronization.is_downlink());
    assert!(BurstType::ControlDownlink.is_downlink());
    assert!(!BurstType::NormalUplink.is_downlink());
    assert!(!BurstType::ControlUplink.is_downlink());
    assert!(!BurstType::Linearization.is_downlink());
}

#[test]
fn tdma_counters_carry_correctly() {
    let mut time = TdmaTime::start();
    assert_eq!(time, TdmaTime::default());
    assert!(time.is_valid());

    // One full frame: 4 slots.
    for _ in 0..SLOTS_PER_FRAME {
        time.advance_slot();
    }
    assert_eq!(time.slot_number, 1);
    assert_eq!(time.frame_number, 2);

    // One full multiframe from the start: 4 * 18 slots.
    let mut time = TdmaTime::start();
    for _ in 0..u32::from(SLOTS_PER_FRAME) * u32::from(FRAMES_PER_MULTIFRAME) {
        time.advance_slot();
    }
    assert_eq!(
        time,
        TdmaTime {
            slot_number: 1,
            frame_number: 1,
            multiframe_number: 2,
            hyperframe_number: 0
        }
    );

    // One full hyperframe: 4 * 18 * 60 slots.
    let mut time = TdmaTime::start();
    let slots_per_hyperframe = u32::from(SLOTS_PER_FRAME)
        * u32::from(FRAMES_PER_MULTIFRAME)
        * u32::from(MULTIFRAMES_PER_HYPERFRAME);
    for _ in 0..slots_per_hyperframe {
        time.advance_slot();
        assert!(time.is_valid());
    }
    assert_eq!(
        time,
        TdmaTime {
            slot_number: 1,
            frame_number: 1,
            multiframe_number: 1,
            hyperframe_number: 1
        }
    );
}

#[test]
fn sync_pdu_timing_uses_the_standard_field_offsets_and_bases() {
    // EN 300 392-2 V3.8.1 table 21.76: TN is encoded 0..3 while
    // FN/MN are encoded 1..18 and 1..60 respectively.
    let mut type1 = [0_u8; 60];
    type1[10..12].copy_from_slice(&[1, 0]); // encoded 2 -> TN3
    type1[12..17].copy_from_slice(&[1, 0, 0, 1, 0]); // FN18
    type1[17..23].copy_from_slice(&[1, 1, 1, 1, 0, 0]); // MN60
    assert_eq!(
        TdmaTime::from_sync_pdu_type1(&type1),
        Some(TdmaTime {
            slot_number: 3,
            frame_number: 18,
            multiframe_number: 60,
            hyperframe_number: 0,
        })
    );
}

#[test]
fn sync_pdu_timing_rejects_truncation_and_reserved_frame_counters() {
    assert_eq!(TdmaTime::from_sync_pdu_type1(&[0; 22]), None);

    let type1 = [0_u8; 60]; // TN1 but reserved FN0/MN0.
    assert_eq!(TdmaTime::from_sync_pdu_type1(&type1), None);
}

#[test]
fn tdma_time_relative_mapping_skips_missed_slots_without_reanchoring() {
    let local_anchor = TdmaTime {
        slot_number: 2,
        frame_number: 3,
        multiframe_number: 4,
        hyperframe_number: 0,
    };
    let air_anchor = TdmaTime {
        slot_number: 4,
        frame_number: 17,
        multiframe_number: 59,
        hyperframe_number: 0,
    };
    let local_later = local_anchor.advanced_slots(7);
    assert_eq!(local_later.slots_since(local_anchor), Some(7));
    assert_eq!(
        air_anchor.advanced_slots(7),
        TdmaTime {
            slot_number: 3,
            frame_number: 1,
            multiframe_number: 60,
            hyperframe_number: 0,
        }
    );

    // A clock restarted by sync-loss cannot be interpreted by an old
    // carrier anchor: its counter is earlier, not a wrapped future value.
    assert_eq!(TdmaTime::start().slots_since(local_anchor), None);
}

#[test]
fn tdma_time_advanced_slots_matches_next_slot_with_nonzero_and_wrapping_hyperframes() {
    // A BSCH has no hyperframe field, but a running anchor does. Verify
    // the arithmetic does not add that counter twice when carrying it.
    let nonzero_hyperframe = TdmaTime {
        slot_number: 4,
        frame_number: 18,
        multiframe_number: 60,
        hyperframe_number: 7,
    };
    assert_eq!(
        nonzero_hyperframe.advanced_slots(1),
        nonzero_hyperframe.next_slot()
    );

    let wrapping_hyperframe = TdmaTime {
        hyperframe_number: u16::MAX,
        ..nonzero_hyperframe
    };
    assert_eq!(
        wrapping_hyperframe.advanced_slots(1),
        wrapping_hyperframe.next_slot()
    );
}

#[test]
fn advance_slot_normalizes_out_of_range_counters() {
    // The fields are pub, so a caller can hand us anything a malformed
    // SYNC PDU produced. `slot_number: u8::MAX` used to overflow.
    for invalid in [
        TdmaTime {
            slot_number: u8::MAX,
            frame_number: u8::MAX,
            multiframe_number: u8::MAX,
            hyperframe_number: u16::MAX,
        },
        TdmaTime {
            slot_number: 0,
            ..TdmaTime::start()
        },
        TdmaTime {
            slot_number: SLOTS_PER_FRAME + 1,
            ..TdmaTime::start()
        },
        TdmaTime {
            frame_number: 0,
            ..TdmaTime::start()
        },
        TdmaTime {
            frame_number: FRAMES_PER_MULTIFRAME + 1,
            ..TdmaTime::start()
        },
        TdmaTime {
            multiframe_number: 0,
            ..TdmaTime::start()
        },
        TdmaTime {
            multiframe_number: MULTIFRAMES_PER_HYPERFRAME + 1,
            ..TdmaTime::start()
        },
    ] {
        assert!(!invalid.is_valid(), "{invalid:?} should be invalid");
        let mut time = invalid;
        time.advance_slot();
        assert_eq!(time, TdmaTime::start(), "from {invalid:?}");
        assert!(time.is_valid());
        assert_eq!(invalid.next_slot(), TdmaTime::start());
    }

    // Advancing is closed over valid values, so no reachable state can
    // overflow: walk a whole hyperframe and re-check the invariant.
    let mut time = TdmaTime::start();
    for _ in 0..u32::from(SLOTS_PER_FRAME)
        * u32::from(FRAMES_PER_MULTIFRAME)
        * u32::from(MULTIFRAMES_PER_HYPERFRAME)
    {
        time.advance_slot();
        assert!(time.is_valid());
    }
}

#[test]
fn next_slot_does_not_mutate_the_original() {
    let time = TdmaTime::start();
    assert_eq!(time.next_slot().slot_number, 2);
    assert_eq!(time.slot_number, 1);
}

#[test]
fn bit_range_maps_the_standards_one_based_numbering() {
    // "BN 245 to 266" of a burst starting at slot bit 0.
    let range = BitRange::bn(245, 266, 0);
    assert_eq!(range, BitRange::new(244, 22));
    assert_eq!(range.end(), 266);
    // "BN 235 to 256" of a burst delayed by 5 symbols lands identically.
    assert_eq!(BitRange::bn(235, 256, 10), range);
    let bits: Vec<u8> = (0..BITS_PER_SLOT).map(|i| (i % 2) as u8).collect();
    assert_eq!(range.slice(&bits).map(<[u8]>::len), Some(22));
    assert!(BitRange::new(BITS_PER_SLOT, 1).slice(&bits).is_none());
}
