use super::*;

#[test]
fn symbol_values_round_trip() {
    for (index, symbol) in Symbol::ALL.iter().enumerate() {
        let value = u8::try_from(index).expect("index < 4 fits in u8");
        assert_eq!(symbol.value(), value);
        assert_eq!(Symbol::from_value(value), Some(*symbol));
    }
    assert_eq!(Symbol::from_value(4), None);
    assert_eq!(Symbol::from_value(u8::MAX), None);
}

#[test]
fn phase_table_matches_etsi_table_5_1() {
    // EN 300 392-2 Table 5.1.
    assert!((Symbol::PiOver4.phase_transition_rad() - PI / 4.0).abs() < 1e-15);
    assert!((Symbol::ThreePiOver4.phase_transition_rad() - 3.0 * PI / 4.0).abs() < 1e-15);
    assert!((Symbol::MinusPiOver4.phase_transition_rad() + PI / 4.0).abs() < 1e-15);
    assert!((Symbol::MinusThreePiOver4.phase_transition_rad() + 3.0 * PI / 4.0).abs() < 1e-15);
}

#[test]
fn adjacent_transitions_are_pi_over_two_apart() {
    let mut angles: Vec<f64> = PHASE_TRANSITIONS_RAD.to_vec();
    angles.sort_by(|a, b| a.partial_cmp(b).expect("no NaN in the phase table"));
    for pair in angles.windows(2) {
        assert!((pair[1] - pair[0] - PI / 2.0).abs() < 1e-12);
    }
}

#[test]
fn the_first_bit_is_the_most_significant() {
    assert_eq!(symbol_to_bits(Symbol::PiOver4), (0, 0));
    assert_eq!(symbol_to_bits(Symbol::ThreePiOver4), (0, 1));
    assert_eq!(symbol_to_bits(Symbol::MinusPiOver4), (1, 0));
    assert_eq!(symbol_to_bits(Symbol::MinusThreePiOver4), (1, 1));

    for symbol in Symbol::ALL {
        let (msb, lsb) = symbol_to_bits(symbol);
        assert_eq!((msb << 1) | lsb, symbol.value());
    }
}

#[test]
fn symbols_to_bits_flattens_msb_first() {
    let symbols = [Symbol::MinusPiOver4, Symbol::ThreePiOver4];
    assert_eq!(symbols_to_bits(&symbols), vec![1, 0, 0, 1]);
    assert_eq!(symbols_to_bits(&[]).len(), 0);
}

#[test]
fn decisions_to_symbols_keeps_the_symbols() {
    let decisions = [
        SymbolDecision::new(Symbol::PiOver4, 1.0),
        SymbolDecision::new(Symbol::MinusThreePiOver4, 0.5),
    ];
    assert_eq!(
        decisions_to_symbols(&decisions),
        vec![Symbol::PiOver4, Symbol::MinusThreePiOver4]
    );
}
