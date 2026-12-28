//! The training sequences and burst layouts of the decoder, bit for bit against the tables of
//! EN 300 392-2 V3.8.1.

use std::collections::HashMap;
use std::ops::RangeInclusive;

use tetra::phy::burst::{
    ALL_LAYOUTS, BITS_PER_SLOT, BurstFieldKind, BurstLayout, NORMAL_CONTINUOUS_DOWNLINK_LAYOUT,
    NORMAL_TRAINING_SEQUENCE_1, NORMAL_TRAINING_SEQUENCE_2, NORMAL_TRAINING_SEQUENCE_3,
    SYNC_CONTINUOUS_DOWNLINK_LAYOUT, SYNCHRONIZATION_TRAINING_SEQUENCE,
};
use tetra::phy::{SymbolDecision, decisions_to_symbols, symbol_to_bits};

/// The training sequences of clause 9.4.4.3 and the continuous downlink bursts of tables 9.7 and 9.9. Bits are numbered from 1.
const SHEET: &str = "\
| Normal 1 (`n`), 22 bits | `11 01 00 00 11 10 10 01 11 01 00` |
| Normal 2 (`p`), 22 bits | `01 11 10 10 01 00 00 11 01 11 10` |
| Normal 3 (`q`), 22 bits | `10 11 01 11 00 00 01 10 10 11 01` |
| Synchronisation (`y`), 38 bits | `11 00 00 01 10 01 11 00 11 10 10 01 11 00 00 01 10 01 11` |

| Normal burst | | Synchronisation burst | |
|---|---|---|---|
| 1–12 | `q11..q22` | 1–12 | `q11..q22` |
| 13–14 | phase adjustment | 13–14 | phase adjustment |
| 15–230 | block 1, 216 bits | 15–94 | frequency correction |
| 231–244 | broadcast bits 1–14 | 95–214 | synchronisation block, 120 bits |
| 245–266 | `n` or `p` | 215–252 | `y` |
| 267–282 | broadcast bits 15–30 | 253–282 | broadcast bits 1–30 |
| 283–498 | block 2, 216 bits | 283–498 | block 2, 216 bits |
| 499–500 | phase adjustment | 499–500 | phase adjustment |
| 501–510 | `q1..q10` | 501–510 | `q1..q10` |
";

/// The cells of every table row in the sheet.
fn rows() -> impl Iterator<Item = Vec<&'static str>> {
    SHEET
        .lines()
        .filter(|line| line.starts_with('|'))
        .map(|line| line.trim_matches('|').split('|').map(str::trim).collect())
}

fn sequence(name: &str) -> Vec<u8> {
    let row = rows().find(|row| row[0].starts_with(name)).unwrap();
    let digits = row[1].chars().filter(char::is_ascii_digit);
    digits.map(|digit| digit as u8 - b'0').collect()
}

#[test]
fn training_sequences_are_those_of_the_sheet() {
    assert_eq!(sequence("Normal 1"), NORMAL_TRAINING_SEQUENCE_1);
    assert_eq!(sequence("Normal 2"), NORMAL_TRAINING_SEQUENCE_2);
    assert_eq!(sequence("Normal 3"), NORMAL_TRAINING_SEQUENCE_3);
    assert_eq!(
        sequence("Synchronisation ("),
        SYNCHRONIZATION_TRAINING_SEQUENCE
    );
}

/// What the sheet says about each bit, numbered from 1, in the two columns starting at `column`.
fn sheet(column: usize) -> HashMap<usize, String> {
    let mut found = HashMap::new();
    let head = |row: &Vec<&str>| row[0] == "Normal burst";
    let table = rows()
        .skip_while(|row| !head(row))
        .take_while(|row| row.len() == 4);
    for row in table {
        let Some((from, to)) = row[column].split_once('–') else {
            continue;
        };
        let (Ok(from), Ok(to)) = (from.parse(), to.parse()) else {
            continue;
        };
        let range: RangeInclusive<usize> = from..=to;
        for bit in range {
            let before = found.insert(bit, row[column + 1].to_owned());
            assert!(before.is_none(), "bit {bit} is in the sheet twice");
        }
    }
    assert_eq!(found.len(), BITS_PER_SLOT);
    found
}

fn check(layout: &BurstLayout, column: usize) {
    let sheet = sheet(column);
    let mut covered = 0;
    for field in layout.fields {
        let text = match field.kind {
            BurstFieldKind::PhaseAdjustment => "phase adjustment",
            BurstFieldKind::NormalTrainingSequence3 => "`q1",
            BurstFieldKind::NormalTrainingSequence => "`n` or `p`",
            BurstFieldKind::SynchronizationTrainingSequence => "`y`",
            BurstFieldKind::FrequencyCorrection => "frequency correction",
            BurstFieldKind::Block1 if column == 2 => "synchronisation block",
            BurstFieldKind::Block1 => "block 1",
            BurstFieldKind::Block2 => "block 2",
            BurstFieldKind::BroadcastBits => "broadcast bits",
            other => panic!("{other:?} does not belong into a downlink burst"),
        };
        for bit in field.range.start..field.range.end() {
            let expected = &sheet[&(bit + 1)];
            assert!(
                expected.starts_with(text),
                "bit {}: {expected}, not {text}",
                bit + 1
            );
            covered += 1;
        }
    }
    assert_eq!(covered, BITS_PER_SLOT);
}

#[test]
fn downlink_layouts_are_those_of_the_sheet() {
    check(&NORMAL_CONTINUOUS_DOWNLINK_LAYOUT, 0);
    check(&SYNC_CONTINUOUS_DOWNLINK_LAYOUT, 2);
    assert!(ALL_LAYOUTS.len() >= 2);
}

#[test]
fn every_symbol_has_the_bits_of_table_5_1() {
    // Decisions made from the bits' signs must give the bits back.
    for index in 0..4 {
        let symbol = tetra::phy::Symbol::from_value(index).unwrap();
        let decision = SymbolDecision::new(symbol, 1.0);
        let (first, second) = symbol_to_bits(symbol);
        assert_eq!(decision.soft.map(|v| u8::from(v < 0.0)), [first, second]);
        assert_eq!(decisions_to_symbols(&[decision]), [symbol]);
    }
}
