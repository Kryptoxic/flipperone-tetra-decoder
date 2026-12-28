use super::*;

// --- band base -------------------------------------------------------

#[test]
fn band_base_covers_every_4bit_value() {
    for band in 0..=FREQUENCY_BAND_MAX {
        // TS 100 392-15 table 1 leaves 0 and 10 to 15 undefined.
        let expected = (1..=9)
            .contains(&band)
            .then(|| u64::from(band) * 100_000_000);
        assert_eq!(band_base_hz(band), expected, "band {band}");
    }
    // Spot checks against EN 300 392-2 §5.5 band bases.
    assert_eq!(band_base_hz(3), Some(300_000_000));
    assert_eq!(band_base_hz(4), Some(400_000_000));
}

#[test]
fn band_base_rejects_out_of_range() {
    assert_eq!(band_base_hz(FREQUENCY_BAND_MAX + 1), None);
    assert_eq!(band_base_hz(u8::MAX), None);
}

// --- offset ----------------------------------------------------------

#[test]
fn offset_matches_etsi_and_reference_table() {
    // EN 300 392-2 §5.5 / analyze_iq.py CARRIER_OFFSET_HZ (0, 6250, -6250, 12500).
    assert_eq!(offset_hz(0), Some(0));
    assert_eq!(offset_hz(1), Some(6_250));
    assert_eq!(offset_hz(2), Some(-6_250));
    assert_eq!(offset_hz(3), Some(12_500));
}

#[test]
fn offset_rejects_out_of_range() {
    assert_eq!(offset_hz(OFFSET_MAX + 1), None);
    assert_eq!(offset_hz(u8::MAX), None);
}

// --- duplex spacing --------------------------------------------------

#[test]
fn duplex_spacing_matches_ts_100_392_15_table_2() {
    // 10 MHz duplex is the common 380-400 / 410-430 case (bands 3 & 4).
    assert_eq!(duplex_spacing_hz(3, 0), Some(10_000_000));
    assert_eq!(duplex_spacing_hz(4, 0), Some(10_000_000));
    // Band 1 special cases.
    assert_eq!(duplex_spacing_hz(1, 0), Some(1_600_000));
    assert_eq!(duplex_spacing_hz(1, 1), Some(4_500_000));
    // 45 MHz duplex (bands 8 & 9, spacing code 1).
    assert_eq!(duplex_spacing_hz(8, 1), Some(45_000_000));
    assert_eq!(duplex_spacing_hz(9, 1), Some(45_000_000));
    // Assorted defined cells.
    assert_eq!(duplex_spacing_hz(3, 3), Some(8_000_000));
    assert_eq!(duplex_spacing_hz(4, 4), Some(5_000_000));
    assert_eq!(duplex_spacing_hz(6, 4), Some(30_000_000));
    assert_eq!(duplex_spacing_hz(4, 5), Some(9_500_000));
}

#[test]
fn duplex_spacing_code_2_is_zero_in_every_defined_band() {
    for band in 0..=FREQUENCY_BAND_MAX {
        let expected = (1..=9).contains(&band).then_some(0);
        assert_eq!(duplex_spacing_hz(band, 2), expected, "band {band}");
    }
}

#[test]
fn duplex_spacing_reserved_cells_return_none() {
    // -1 cells in the table: reserved for future standardization.
    assert_eq!(duplex_spacing_hz(0, 0), None); // row 0, band 0
    assert_eq!(duplex_spacing_hz(2, 1), None); // row 1, band 2
    assert_eq!(duplex_spacing_hz(0, 6), None); // row 6 entirely reserved
    assert_eq!(duplex_spacing_hz(5, 5), None);
}

#[test]
fn duplex_spacing_rejects_out_of_range_fields() {
    assert_eq!(duplex_spacing_hz(FREQUENCY_BAND_MAX + 1, 0), None);
    assert_eq!(duplex_spacing_hz(3, DUPLEX_SPACING_MAX + 1), None);
}

#[test]
fn the_example_of_the_specification_comes_out() {
    // TS 100 392-15 annex A.
    let plan = FrequencyPlan::new(3, 3600, 3, 0, false);
    assert_eq!(plan.downlink_hz(), Some(390_012_500.0));
    assert_eq!(plan.uplink_hz(), Some(380_012_500.0));
}

// --- published real-world downlink frequencies -----------------------
//
// Anchor: the 380-400 MHz emergency band. Published band description
// (electronics-notes.com "TETRA Radio Interface, Bands & Frequencies",
// echoing EN 300 392-2 §5.5): the lowest base-station radio channel 1 has
// *carrier number 3600*, sits in the 300 MHz reference band, and uses the
// +12.5 kHz offset so the channel's lower edge meets the 390 MHz band edge.
//   downlink = 300e6 + 3600*25e3 + 12.5e3 = 390.0125 MHz  (DL 390-395)
//   uplink   = downlink - 10 MHz          = 380.0125 MHz  (UL 380-385)

#[test]
fn published_380mhz_band_channel_1() {
    let plan = FrequencyPlan::new(3, 3600, 3, 0, false);
    assert_eq!(plan.downlink_hz(), Some(390_012_500.0));
    // Normal operation: uplink is 10 MHz below the downlink.
    assert_eq!(plan.uplink_hz(), Some(380_012_500.0));
}

#[test]
fn published_410mhz_band_channel_1() {
    // 410-430 MHz civil band, same channel-1-at-band-edge convention: the
    // 420 MHz downlink band edge is carrier 800 in the 400 MHz band with the
    // +12.5 kHz offset. downlink = 400e6 + 800*25e3 + 12.5e3 = 420.0125 MHz
    // (DL 420-425), uplink 10 MHz below = 410.0125 MHz (UL 410-415).
    let plan = FrequencyPlan::new(4, 800, 3, 0, false);
    assert_eq!(plan.downlink_hz(), Some(420_012_500.0));
    assert_eq!(plan.uplink_hz(), Some(410_012_500.0));
}

#[test]
fn round_band_edge_is_exact() {
    // Sanity anchor: band 4, carrier 0, zero offset lands exactly on 400 MHz.
    let plan = FrequencyPlan::new(4, 0, 0, 2, false);
    assert_eq!(plan.downlink_hz(), Some(400_000_000.0));
}

// --- structural properties ------------------------------------------

#[test]
fn consecutive_carriers_differ_by_25khz() {
    let a = FrequencyPlan::new(4, 800, 0, 0, false)
        .downlink_hz()
        .unwrap();
    let b = FrequencyPlan::new(4, 801, 0, 0, false)
        .downlink_hz()
        .unwrap();
    assert_eq!(b - a, 25_000.0);
}

#[test]
fn offset_codes_shift_by_expected_fractions() {
    let base = FrequencyPlan::new(4, 800, 0, 0, false)
        .downlink_hz()
        .unwrap();
    let plus_625 = FrequencyPlan::new(4, 800, 1, 0, false)
        .downlink_hz()
        .unwrap();
    let minus_625 = FrequencyPlan::new(4, 800, 2, 0, false)
        .downlink_hz()
        .unwrap();
    let plus_125 = FrequencyPlan::new(4, 800, 3, 0, false)
        .downlink_hz()
        .unwrap();
    assert_eq!(plus_625 - base, 6_250.0);
    assert_eq!(minus_625 - base, -6_250.0);
    assert_eq!(plus_125 - base, 12_500.0);
}

#[test]
fn uplink_is_downlink_minus_duplex_in_normal_operation() {
    let plan = FrequencyPlan::new(4, 800, 0, 0, false);
    let dl = plan.downlink_hz().unwrap();
    let ul = plan.uplink_hz().unwrap();
    assert_eq!(dl - ul, 10_000_000.0); // band 4, duplex code 0 -> 10 MHz
}

#[test]
fn reverse_operation_puts_uplink_above_downlink() {
    let plan = FrequencyPlan::new(4, 800, 0, 0, true);
    let dl = plan.downlink_hz().unwrap();
    let ul = plan.uplink_hz().unwrap();
    assert_eq!(ul - dl, 10_000_000.0);
}

#[test]
fn downlink_is_independent_of_duplex_and_reverse() {
    // The downlink must not move when only uplink-related fields change.
    let a = FrequencyPlan::new(4, 800, 3, 0, false).downlink_hz();
    let b = FrequencyPlan::new(4, 800, 3, 5, true).downlink_hz();
    assert_eq!(a, b);
}

// --- reserved / undefined inputs never panic ------------------------

#[test]
fn out_of_range_fields_return_none_not_panic() {
    assert_eq!(FrequencyPlan::new(16, 0, 0, 0, false).downlink_hz(), None);
    assert_eq!(
        FrequencyPlan::new(4, CARRIER_MAX + 1, 0, 0, false).downlink_hz(),
        None
    );
    assert_eq!(FrequencyPlan::new(4, 800, 4, 0, false).downlink_hz(), None);
}

#[test]
fn uplink_with_reserved_duplex_returns_none_but_downlink_ok() {
    // Band 4, duplex code 5 is reserved (-1); the downlink is still defined.
    let plan = FrequencyPlan::new(4, 800, 0, 6, false);
    assert!(plan.downlink_hz().is_some());
    assert_eq!(plan.uplink_hz(), None);
    assert_eq!(plan.frequency_hz(Link::Uplink), None);
}

#[test]
fn negative_result_returns_none() {
    // Band 0, carrier 0, -6.25 kHz offset would be a negative frequency.
    assert_eq!(FrequencyPlan::new(0, 0, 2, 2, false).downlink_hz(), None);
}

#[test]
fn every_valid_downlink_is_representable_exactly_in_f64() {
    // Max downlink = 9*100e6 + 4095*25e3 + 12500 < 2^31, exact in f64.
    let plan = FrequencyPlan::new(9, CARRIER_MAX, 3, 2, false);
    let dl = plan.downlink_hz().unwrap();
    assert_eq!(dl, 900_000_000.0 + 4095.0 * 25_000.0 + 12_500.0);
    assert_eq!(dl.fract(), 0.0);
}
