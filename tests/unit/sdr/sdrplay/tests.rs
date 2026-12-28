// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/sdr/sdrplay/tests.rs.
//! Hermetic coverage of the pure logic — the transcribed struct layouts, the
//! gain ladder, bandwidth and band selection, model naming, serial parsing,
//! drop detection and sample conversion. Anything that needs `sdrplay_api`,
//! the SDRplay service, or a real RSP lives in `tests/sdr_hw.rs` behind
//! `#[ignore]` and `TETRA_HW_TESTS`.

use proptest::prelude::*;
use proptest::test_runner::FileFailurePersistence;

use super::*;

/// `sdrplay_api_Overload_Corrected`, the second discriminant of
/// `sdrplay_api_PowerOverloadCbEventIdT` (`sdrplay_api_callback.h`, lines
/// 7-8).
///
/// Named here rather than in the backend because production code only ever
/// asks "is this `OVERLOAD_DETECTED`?" — everything else, known or not, is
/// read as "corrected" — so a constant for it in `src/` would be dead code.
const OVERLOAD_CORRECTED: c_int = 1;

/// Whether this machine has the SDRplay API, so the tests that would otherwise
/// touch real hardware can bow out.
fn vendor_library_present() -> bool {
    NativeLibrary::open_with_paths("sdrplay_api", LIBRARY_CANDIDATES, &library_search_paths())
        .is_ok()
}

// -- transcribed ABI ------------------------------------------------------

/// The `const _: () = assert!(..)` guards in the module already fail the
/// *build* on a transcription slip; this restates them as a test so the
/// expected numbers appear in the suite's output and a reviewer can see what
/// the layout is supposed to be without reading the FFI section.
#[test]
fn transcribed_struct_layouts_match_the_v3_15_headers() {
    assert_eq!(size_of::<FsFreqT>(), 16);
    assert_eq!(size_of::<SyncUpdateT>(), 8);
    assert_eq!(size_of::<ResetFlagsT>(), 3);
    assert_eq!(size_of::<Rsp1aParamsT>(), 2);
    assert_eq!(size_of::<Rsp2ParamsT>(), 1);
    assert_eq!(size_of::<RspDuoParamsT>(), 4);
    assert_eq!(size_of::<RspDxParamsT>(), 12);
    assert_eq!(size_of::<DevParamsT>(), 64);
    assert_eq!(size_of::<GainValuesT>(), 12);
    assert_eq!(size_of::<GainT>(), 24);
    assert_eq!(size_of::<RfFreqT>(), 16);
    assert_eq!(size_of::<DcOffsetTunerT>(), 12);
    assert_eq!(size_of::<TunerParamsT>(), 72);
    assert_eq!(size_of::<DcOffsetT>(), 2);
    assert_eq!(size_of::<DecimationT>(), 3);
    assert_eq!(size_of::<AgcT>(), 20);
    assert_eq!(size_of::<ControlParamsT>(), 32);
    assert_eq!(size_of::<Rsp1aTunerParamsT>(), 1);
    assert_eq!(size_of::<Rsp2TunerParamsT>(), 16);
    assert_eq!(size_of::<RspDuoResetSlaveFlagsT>(), 2);
    assert_eq!(size_of::<RspDuoTunerParamsT>(), 16);
    assert_eq!(size_of::<RspDxTunerParamsT>(), 4);
    assert_eq!(size_of::<RxChannelParamsT>(), 144);
    assert_eq!(size_of::<DeviceT>(), 96);
    assert_eq!(size_of::<DeviceParamsT>(), 24);
    assert_eq!(size_of::<ErrorInfoT>(), 1540);
    assert_eq!(size_of::<StreamCbParamsT>(), 20);
    assert_eq!(size_of::<GainCbParamT>(), 16);
    assert_eq!(size_of::<PowerOverloadCbParamT>(), 4);
    assert_eq!(size_of::<EventParamsT>(), 16);
    assert_eq!(size_of::<CallbackFnsT>(), 24);

    // The alignments that actually shift fields around.
    assert_eq!(align_of::<DeviceT>(), 8);
    assert_eq!(align_of::<DevParamsT>(), 8);
    assert_eq!(align_of::<TunerParamsT>(), 8);
    assert_eq!(align_of::<RxChannelParamsT>(), 8);
    assert_eq!(align_of::<EventParamsT>(), 8);
}

/// `Option<extern "C" fn>` must be exactly one pointer wide, or
/// `sdrplay_api_CallbackFnsT` would not be the struct the API expects and
/// `None` would not be the NULL it reads for "no tuner B".
#[test]
fn optional_callbacks_are_null_pointer_optimized() {
    assert_eq!(size_of::<Option<StreamCallback>>(), size_of::<*mut u8>());
    assert_eq!(size_of::<Option<EventCallback>>(), size_of::<*mut u8>());
}

#[test]
fn a_zeroed_device_slot_is_empty_and_invalid() {
    let device = DeviceT::zeroed();
    assert_eq!(device.serial(), "");
    assert_eq!(device.valid, 0);
    assert!(device.dev.is_null());
}

#[test]
fn device_serials_stop_at_the_nul_and_are_trimmed() {
    let mut device = DeviceT::zeroed();
    for (slot, byte) in device.ser_no.iter_mut().zip(b" 2404081160 \0trailing") {
        *slot = *byte as c_char;
    }
    assert_eq!(device.serial(), "2404081160");
}

// -- API version policy ---------------------------------------------------

#[test]
fn only_the_transcribed_api_versions_are_accepted() {
    assert!(!SUPPORTED_API_VERSIONS.is_empty());
    for version in SUPPORTED_API_VERSIONS {
        assert!(is_supported_api_version(*version), "{version}");
    }
    // 3.15 is what the local headers say, and `float` cannot hold it exactly,
    // so the comparison must tolerate the representation error.
    assert!(is_supported_api_version(3.15));
    assert!(is_supported_api_version(3.15_f64 as f32));

    // Layouts moved across 3.x (RSPdx params, RSP1B, RSPdxR2), so a
    // neighbouring release must be refused, not guessed at. The release right
    // below 3.15 is spelled arithmetically because its literal happens to be
    // an approximation of pi, which clippy rightly objects to.
    let one_release_earlier = 3.15_f32 - 0.01;
    assert!(!is_supported_api_version(one_release_earlier));
    for version in [0.0, 2.13, 3.07, 3.08, 3.12, 3.16, 4.0, f32::NAN] {
        assert!(!is_supported_api_version(version), "{version}");
    }
}

// -- library discovery ----------------------------------------------------

#[test]
fn library_candidates_cover_every_supported_platform() {
    assert!(LIBRARY_CANDIDATES.contains(&"sdrplay_api.dll"));
    assert!(LIBRARY_CANDIDATES.contains(&"libsdrplay_api.so.3"));
    assert!(LIBRARY_CANDIDATES.contains(&"libsdrplay_api.dylib"));
    // The Unix installers' documented destination, which is not always on the
    // default macOS search path.
    assert!(
        LIBRARY_CANDIDATES
            .iter()
            .any(|c| c.starts_with("/usr/local/lib/"))
    );
}

#[test]
fn installation_relative_names_are_per_platform_and_non_empty() {
    let names = installation_relative_names();
    assert!(!names.is_empty());
    if cfg!(windows) {
        // The installer keeps per-architecture subdirectories; the bare name
        // is the fallback for a hand-assembled directory.
        assert!(names.iter().all(|n| n.ends_with("sdrplay_api.dll")));
        assert!(names.iter().any(|n| n.contains('\\')));
        assert!(names.iter().any(|n| n == "sdrplay_api.dll"));
    } else {
        assert!(names.iter().all(|n| n.starts_with("libsdrplay_api.")));
    }
}

/// Discovery must be total: no panic, and no relative paths smuggled into the
/// list the loader treats as installation paths.
#[test]
fn library_search_paths_are_absolute_and_never_panic() {
    for path in library_search_paths() {
        assert!(
            path.is_absolute(),
            "{} is not an installation path",
            path.display()
        );
        assert!(path.file_name().is_some());
    }
}

// -- model identification -------------------------------------------------

#[test]
fn hardware_ids_map_to_the_right_model_names() {
    // Straight from the `SDRPLAY_RSP*_ID` defines in sdrplay_api.h.
    for (hw_ver, name) in [
        (1u8, "SDRplay RSP1"),
        (2, "SDRplay RSP2"),
        (3, "SDRplay RSPduo"),
        (4, "SDRplay RSPdx"),
        (6, "SDRplay RSP1B"),
        (7, "SDRplay RSPdx-R2"),
        (255, "SDRplay RSP1A"),
    ] {
        assert_eq!(model_name(hw_ver), name, "hwVer {hw_ver}");
    }
    // The RSP1A is 255, not 5 — the one id that is easy to get wrong.
    assert_eq!(model_name(HW_VER_RSP1A), "SDRplay RSP1A");
    assert_ne!(model_name(5), model_name(HW_VER_RSP1A));
    // An id from a future board is named generically, never guessed.
    assert_eq!(model_name(0), "SDRplay RSP");
    assert_eq!(model_name(200), "SDRplay RSP");
}

#[test]
fn bias_tee_support_is_reported_per_model() {
    // Boards with a bias-T output.
    for hw_ver in [
        HW_VER_RSP1A,
        HW_VER_RSP1B,
        HW_VER_RSP2,
        HW_VER_RSPDUO,
        HW_VER_RSPDX,
    ] {
        assert!(has_bias_tee(hw_ver), "hwVer {hw_ver}");
    }
    assert!(has_bias_tee(HW_VER_RSPDX_R2));
    // The original RSP1 has no bias-T control at all. The RSP1B does: its
    // product specification explicitly documents an onboard Bias-T.
    assert!(!has_bias_tee(HW_VER_RSP1));
    // Unknown boards claim nothing.
    assert!(!has_bias_tee(0));
}

// -- bandwidth ------------------------------------------------------------

#[test]
fn bandwidth_is_the_widest_standard_filter_inside_the_sample_rate() {
    // The headline case: the default 2 MS/s picks sdrplay_api_BW_1_536.
    assert_eq!(bandwidth_for_sample_rate(DEFAULT_SAMPLE_RATE_HZ), 1536);
    assert_eq!(bandwidth_for_sample_rate(2_048_000), 1536);
    assert_eq!(bandwidth_for_sample_rate(5_500_000), 5000);
    // Exactly on a filter width, that filter is the answer (Nyquist, not past
    // it: `bwType` is the total signal bandwidth and `fsHz` the complex rate).
    assert_eq!(bandwidth_for_sample_rate(6_000_000), 6000);
    assert_eq!(bandwidth_for_sample_rate(7_999_999), 7000);
    assert_eq!(bandwidth_for_sample_rate(8_000_000), 8000);
    assert_eq!(bandwidth_for_sample_rate(MAX_SAMPLE_RATE_HZ), 8000);
    assert_eq!(bandwidth_for_sample_rate(1_536_000), 1536);
    // Below the narrowest filter there is nothing to choose but the narrowest.
    assert_eq!(bandwidth_for_sample_rate(100_000), 200);
    assert_eq!(bandwidth_for_sample_rate(0), 200);

    // Whatever it returns must be a value the enum actually spells.
    for rate in [2_000_000, 3_000_000, 5_500_000, 7_777_777, 10_660_000] {
        assert!(
            BANDWIDTHS_KHZ.contains(&bandwidth_for_sample_rate(rate)),
            "{rate}"
        );
    }
}

// -- LNA tables -----------------------------------------------------------

#[test]
fn the_rsp1b_lna_table_matches_the_spec_at_the_tetra_band() {
    // Spec v3.15 §5, "LNA GR (dB) by Frequency Range and LNAstate for RSP1B",
    // row 60-420 MHz — which is where a 390 MHz TETRA downlink sits.
    let table = lna_gr_table(HW_VER_RSP1B, 390_000_000);
    assert_eq!(table, &[0, 6, 12, 18, 20, 26, 32, 38, 57, 62]);
    // `RSPIA_NUM_LNA_STATES` is 10, and the spec says the RSP1A block covers
    // the RSP1B too.
    assert_eq!(table.len(), 10);
    assert_eq!(lna_gr_table(HW_VER_RSP1A, 390_000_000), table);
}

#[test]
fn lna_tables_switch_at_the_documented_band_edges() {
    // RSP1B: the AM band ends at 50 MHz, one of only two places it differs
    // from the RSP1A (which runs to 60).
    assert_eq!(lna_gr_table(HW_VER_RSP1B, 49_000_000).len(), 7);
    assert_eq!(lna_gr_table(HW_VER_RSP1B, 55_000_000).len(), 10);
    assert_eq!(lna_gr_table(HW_VER_RSP1A, 55_000_000).len(), 7);
    assert_eq!(lna_gr_table(HW_VER_RSP1A, 65_000_000).len(), 10);

    // `RSPIA_NUM_LNA_STATES_LBAND` is 9.
    assert_eq!(lna_gr_table(HW_VER_RSP1B, 1_500_000_000).len(), 9);
    // 420-1000 MHz is a different 10-entry row, not the VHF one.
    assert_eq!(
        lna_gr_table(HW_VER_RSP1B, 500_000_000),
        &[0, 7, 13, 19, 20, 27, 33, 39, 45, 64]
    );

    // Counts that match the vendor's own `*_NUM_LNA_STATES*` defines.
    assert_eq!(lna_gr_table(HW_VER_RSP2, 100_000_000).len(), 9);
    assert_eq!(lna_gr_table(HW_VER_RSP2, 500_000_000).len(), 6);
    assert_eq!(lna_gr_table(HW_VER_RSPDUO, 390_000_000).len(), 10);
    assert_eq!(lna_gr_table(HW_VER_RSPDX, 300_000_000).len(), 28);
    assert_eq!(lna_gr_table(HW_VER_RSPDX, 100_000_000).len(), 27);
    assert_eq!(lna_gr_table(HW_VER_RSPDX, 500_000_000).len(), 21);
    assert_eq!(lna_gr_table(HW_VER_RSPDX_R2, 1_500_000_000).len(), 19);
    assert_eq!(lna_gr_table(HW_VER_RSP1, 390_000_000).len(), 4);

    // An unrecognized board falls back to the one state that is always valid.
    assert_eq!(lna_gr_table(0, 390_000_000), &[0]);
    assert_eq!(lna_gr_table(99, 1_000_000), &[0]);
}

/// Every table's first entry is 0 dB (no RF attenuation), which is what makes
/// the ladder's minimum total reduction exactly `MIN_GAIN_REDUCTION_DB`.
#[test]
fn every_lna_table_starts_at_zero_reduction() {
    for hw_ver in [
        HW_VER_RSP1,
        HW_VER_RSP1A,
        HW_VER_RSP1B,
        HW_VER_RSP2,
        HW_VER_RSPDUO,
        HW_VER_RSPDX,
        HW_VER_RSPDX_R2,
        0,
    ] {
        for hz in [
            1_000_000u64,
            30_000_000,
            100_000_000,
            390_000_000,
            1_500_000_000,
        ] {
            let table = lna_gr_table(hw_ver, hz);
            assert!(!table.is_empty(), "hwVer {hw_ver} at {hz} Hz");
            assert_eq!(table[0], 0, "hwVer {hw_ver} at {hz} Hz");
            // LNAstate is an `unsigned char`, so a table longer than 256 could
            // not be indexed by the API at all.
            assert!(table.len() <= 256);
        }
    }
}

// -- the gain ladder ------------------------------------------------------

#[test]
fn the_gain_ladder_is_strictly_monotonic_in_gain() {
    for hw_ver in [
        HW_VER_RSP1,
        HW_VER_RSP1A,
        HW_VER_RSP1B,
        HW_VER_RSP2,
        HW_VER_RSPDUO,
        HW_VER_RSPDX,
        0,
    ] {
        for hz in [1_000_000u64, 390_000_000, 500_000_000, 1_500_000_000] {
            let ladder = gain_ladder(lna_gr_table(hw_ver, hz));
            assert!(!ladder.is_empty(), "hwVer {hw_ver} at {hz} Hz");
            for pair in ladder.windows(2) {
                assert!(
                    pair[1].total_gr_db < pair[0].total_gr_db,
                    "hwVer {hw_ver} at {hz} Hz: {pair:?} is not increasing in gain"
                );
            }
            // Rung 0 is the least gain, the last rung the most.
            assert_eq!(
                ladder[0].total_gr_db,
                ladder.iter().map(|s| s.total_gr_db).max().unwrap_or(0)
            );
        }
    }
}

#[test]
fn every_ladder_rung_is_a_setting_the_api_will_accept() {
    let table = lna_gr_table(HW_VER_RSP1B, 390_000_000);
    let ladder = gain_ladder(table);
    for step in &ladder {
        assert!(
            (MIN_GAIN_REDUCTION_DB..=MAX_GAIN_REDUCTION_DB).contains(&step.g_rdb),
            "{step:?} is outside the API's 20..=59 dB gRdB range"
        );
        let lna_state = usize::from(step.lna_state);
        assert!(
            lna_state < table.len(),
            "{step:?} names an LNAstate this band does not have"
        );
        // The rung's arithmetic must be self-consistent, or `gain()` would
        // report a total the hardware is not set to.
        assert_eq!(step.total_gr_db, i32::from(table[lna_state]) + step.g_rdb);
    }
}

#[test]
fn the_ladder_spans_the_whole_reachable_gain_range() {
    let table = lna_gr_table(HW_VER_RSP1B, 390_000_000);
    let ladder = gain_ladder(table);
    let max_lna = i32::from(*table.iter().max().unwrap_or(&0));

    // Least gain: every dB of reduction the band can muster.
    assert_eq!(ladder[0].total_gr_db, max_lna + MAX_GAIN_REDUCTION_DB);
    // Most gain: no RF attenuation, minimum IF reduction.
    let best = ladder.last().expect("non-empty");
    assert_eq!(best.total_gr_db, MIN_GAIN_REDUCTION_DB);
    assert_eq!(best.lna_state, 0);
    assert_eq!(best.g_rdb, MIN_GAIN_REDUCTION_DB);

    // Consecutive rungs are exactly 1 dB apart, which is what lets the index
    // be read as "dB above this band's minimum gain".
    for pair in ladder.windows(2) {
        assert_eq!(pair[0].total_gr_db - pair[1].total_gr_db, 1);
    }
    assert_eq!(
        ladder.len(),
        (max_lna + MAX_GAIN_REDUCTION_DB - 19) as usize
    );
}

/// IF gain is given up before RF gain, so a modest total reduction must leave
/// the LNA alone — the choice that favours noise figure.
#[test]
fn the_ladder_prefers_if_reduction_over_rf_attenuation() {
    let ladder = gain_ladder(lna_gr_table(HW_VER_RSP1B, 390_000_000));
    // Anything reachable with gRdB alone uses LNAstate 0.
    for step in &ladder {
        if step.total_gr_db <= MAX_GAIN_REDUCTION_DB {
            assert_eq!(step.lna_state, 0, "{step:?}");
        }
    }
    // Past 59 dB the LNA has to come in, and it comes in by the smallest
    // usable step rather than jumping to the top.
    let deep = ladder
        .iter()
        .find(|s| s.total_gr_db == 63)
        .expect("63 dB total reduction is reachable at 390 MHz");
    assert_eq!(deep.lna_state, 1); // 6 dB of LNA GR
    assert_eq!(deep.g_rdb, 57);
}

#[test]
fn an_empty_table_still_yields_one_usable_rung() {
    let ladder = gain_ladder(&[]);
    assert_eq!(ladder.len(), 1);
    assert_eq!(ladder[0].lna_state, 0);
    assert_eq!(ladder[0].g_rdb, MIN_GAIN_REDUCTION_DB);
}

// -- gain index mapping ---------------------------------------------------

#[test]
fn gain_requests_clamp_onto_the_ladder() {
    let len = gain_ladder(lna_gr_table(HW_VER_RSP1B, 390_000_000)).len();
    let last = len - 1;

    assert_eq!(gain_index_from_db(0.0, len), 0);
    assert_eq!(gain_index_from_db(10.4, len), 10);
    assert_eq!(gain_index_from_db(10.5, len), 11);
    assert_eq!(gain_index_from_db(30.0, len), 30);

    // An RTL-SDR-shaped request saturates rather than being rejected.
    assert_eq!(gain_index_from_db(1e30, len), last);
    assert_eq!(gain_index_from_db(f32::INFINITY, len), last);
    // Anything nonsensical backs the front end off, never up.
    assert_eq!(gain_index_from_db(-3.0, len), 0);
    assert_eq!(gain_index_from_db(f32::NEG_INFINITY, len), 0);
    assert_eq!(gain_index_from_db(f32::NAN, len), 0);

    // A degenerate ladder cannot produce an out-of-bounds index.
    assert_eq!(gain_index_from_db(5.0, 1), 0);
    assert_eq!(gain_index_from_db(5.0, 0), 0);
}

/// Whatever `set_gain` would apply must be a value the advertised
/// [`GainSupport`] also reports, or [`SdrSource::gain`] would lie about what
/// the radio is doing.
#[test]
fn the_gain_mapping_agrees_with_the_advertised_capability() {
    let len = gain_ladder(lna_gr_table(HW_VER_RSP1B, 390_000_000)).len();
    let support = GainSupport::Range {
        min_db: 0.0,
        max_db: (len - 1) as f32,
        step_db: 1.0,
    };
    for db in [-10.0f32, 0.0, 0.4, 7.5, 13.2, 40.0, 99.0, 1e6] {
        let index = gain_index_from_db(db, len) as f32;
        assert_eq!(support.nearest_db(db), Some(index), "db = {db}");
    }
}

#[test]
fn the_default_rung_sits_in_the_middle_of_the_ladder() {
    let ladder = gain_ladder(lna_gr_table(HW_VER_RSP1B, 390_000_000));
    let index = default_gain_index(ladder.len());
    assert!(index < ladder.len());
    // Middle, so the AGC has room to move in both directions, and some RF
    // attenuation is already in.
    assert_eq!(index, (ladder.len() - 1) / 2);
    assert!(ladder[index].lna_state > 0);

    // Total on a degenerate ladder.
    assert_eq!(default_gain_index(1), 0);
    assert_eq!(default_gain_index(0), 0);
}

// -- drop detection -------------------------------------------------------

#[test]
fn contiguous_blocks_report_no_loss() {
    assert_eq!(dropped_between(0, 1_008, 1_008), 0);
    assert_eq!(dropped_between(1_008, 1_008, 2_016), 0);
    assert_eq!(dropped_between(0, 0, 0), 0);
}

#[test]
fn a_forward_jump_is_counted_as_upstream_loss() {
    // The API skipped 240 samples between blocks.
    assert_eq!(dropped_between(1_000, 1_008, 2_248), 240);
    assert_eq!(dropped_between(0, 1, 2), 1);
}

#[test]
fn a_backward_jump_is_a_counter_reset_not_four_billion_lost_samples() {
    // `firstSampleNum` went backwards: the counter restarted, so nothing was
    // lost as far as this code can tell.
    assert_eq!(dropped_between(5_000, 1_000, 0), 0);
    assert_eq!(dropped_between(5_000, 1_000, 5_999), 0);
    // A genuine wrap of the u32 counter is still counted correctly.
    assert_eq!(dropped_between(u32::MAX - 100, 50, u32::MAX - 40), 10);
    assert_eq!(dropped_between(u32::MAX - 10, 11, 5), 5);
}

// -- sample conversion ----------------------------------------------------

#[test]
fn deinterleaved_samples_use_the_documented_q15_scaling() {
    let xi = [0i16, 32_767, -32_768, 16_384];
    let xq = [-32_768i16, 0, 32_767, -16_384];
    let mut out = [Complex::new(9.0f32, 9.0); 4];
    assert_eq!(deinterleaved_to_complex(&xi, &xq, &mut out), 4);

    assert_eq!(out[0], Complex::new(0.0, -1.0));
    assert!((out[1].re - 0.999_969_5).abs() < 1e-6);
    assert_eq!(out[1].im, 0.0);
    assert_eq!(out[2].re, -1.0);
    assert_eq!(out[3], Complex::new(0.5, -0.5));

    // Everything lands inside the envelope the seam promises.
    for s in &out {
        assert!((-1.0..=1.0).contains(&s.re) && (-1.0..=1.0).contains(&s.im));
    }
}

#[test]
fn conversion_stops_at_the_shortest_slice() {
    let xi = [1i16, 2, 3];
    let xq = [4i16, 5];
    let mut out = [Complex::new(0.0f32, 0.0); 8];
    assert_eq!(deinterleaved_to_complex(&xi, &xq, &mut out), 2);
    // The untouched tail is left alone, as `read`'s short-read contract needs.
    assert_eq!(out[2], Complex::new(0.0, 0.0));

    let mut tiny = [Complex::new(0.0f32, 0.0); 1];
    assert_eq!(deinterleaved_to_complex(&xi, &xq, &mut tiny), 1);
    assert_eq!(deinterleaved_to_complex(&[], &[], &mut out), 0);
    assert_eq!(deinterleaved_to_complex(&xi, &xq, &mut []), 0);
}

// -- the RX FIFO ----------------------------------------------------------

/// Drive [`RxContext`] exactly as the stream callback would, without any of
/// the FFI. `first` is the block's `firstSampleNum`.
fn push_block(ctx: &RxContext, first: u32, count: usize, reset: bool, retuned: bool) {
    let xi: Vec<i16> = (0..count)
        .map(|i| i16::try_from(i % 100).unwrap_or(0))
        .collect();
    let xq: Vec<i16> = xi.iter().map(|v| -v).collect();
    ctx.push(&xi, &xq, first, reset, retuned);
}

/// Drain the FIFO the way [`SdrSource::read`] does.
fn drain(ctx: &RxContext) -> Vec<Complex<f32>> {
    let mut queue = lock(&ctx.queue);
    let mut all = Vec::new();
    while !queue.samples.is_empty() {
        let waiting = queue.samples.len();
        let count = queue.gaps.take(waiting, waiting);
        all.extend(queue.samples.drain(..count));
    }
    all
}

#[test]
fn contiguous_pushes_queue_every_sample_and_report_no_loss() {
    let ctx = RxContext::empty();
    ctx.prepare(DEFAULT_SAMPLE_RATE_HZ);
    push_block(&ctx, 0, 1_008, false, false);
    push_block(&ctx, 1_008, 1_008, false, false);
    push_block(&ctx, 2_016, 1_008, false, false);

    assert_eq!(drain(&ctx).len(), 3 * 1_008);
    assert_eq!(ctx.dropped_samples(), 0);
}

#[test]
fn the_first_block_is_never_read_as_loss() {
    let ctx = RxContext::empty();
    ctx.prepare(DEFAULT_SAMPLE_RATE_HZ);
    // A stream that starts at a large, arbitrary sample number — there is no
    // previous block to be discontinuous with.
    push_block(&ctx, 4_000_000, 1_008, false, false);
    assert_eq!(ctx.dropped_samples(), 0);
}

#[test]
fn a_flagged_parameter_change_is_counted_separately_from_real_loss() {
    let ctx = RxContext::empty();
    ctx.prepare(DEFAULT_SAMPLE_RATE_HZ);
    // Past the start-up window, so the two remaining buckets are the ones
    // under test.
    ctx.delivered.store(
        u64::from(DEFAULT_SAMPLE_RATE_HZ) / STARTUP_GRACE_DIVISOR + 1,
        Ordering::Relaxed,
    );

    push_block(&ctx, 0, 1_008, false, false);
    // `firstSampleNum` skips on a block the API flagged as carrying a
    // gain/RF/Fs change. That is expected — the front end recalibrates — but
    // it is still *measured*, so real USB loss cannot hide behind an AGC step.
    push_block(&ctx, 50_000, 1_008, false, true);
    let expected: u64 = 50_000 - 1_008;
    assert_eq!(ctx.param_change_dropped.load(Ordering::Relaxed), expected);
    assert_eq!(ctx.upstream_dropped.load(Ordering::Relaxed), 0);

    // And the block after it is measured against the *new* baseline.
    push_block(&ctx, 51_008, 1_008, false, false);
    assert_eq!(ctx.upstream_dropped.load(Ordering::Relaxed), 0);

    // Only the unflagged case warns, so only it lands in `upstream_dropped`.
    push_block(&ctx, 51_008 + 1_008 + 64, 1_008, false, false);
    assert_eq!(ctx.upstream_dropped.load(Ordering::Relaxed), 64);
    // The running total has both once, and survives a restart.
    let _ = drain(&ctx);
    assert_eq!(lock(&ctx.queue).gaps.passed(), expected + 64);
    ctx.prepare(2_048_000);
    assert_eq!(ctx.upstream_dropped.load(Ordering::Relaxed), 0);
    assert_eq!(lock(&ctx.queue).gaps.passed(), expected + 64);
}

#[test]
fn a_gap_comes_up_with_the_first_sample_behind_it() {
    let ctx = RxContext::empty();
    ctx.prepare(DEFAULT_SAMPLE_RATE_HZ);
    push_block(&ctx, 0, 1_000, false, false);
    push_block(&ctx, 1_500, 1_000, false, false);
    let mut queue = lock(&ctx.queue);
    assert_eq!(queue.gaps.take(5_000, 2_000), 1_000);
    assert_eq!(queue.gaps.passed(), 0);
    assert_eq!(queue.gaps.take(5_000, 1_000), 1_000);
    assert_eq!(queue.gaps.passed(), 500);
}

#[test]
fn a_reset_clears_the_queue_and_the_sequence() {
    let ctx = RxContext::empty();
    ctx.prepare(DEFAULT_SAMPLE_RATE_HZ);
    push_block(&ctx, 0, 1_008, false, false);
    // `reset != 0`: the API re-initialised, so what is queued predates a
    // discontinuity. Only the reset block's own samples survive.
    push_block(&ctx, 99_999, 512, true, false);
    assert_eq!(drain(&ctx).len(), 512);
    assert_eq!(ctx.dropped_samples(), 0);
}

#[test]
fn sustained_upstream_loss_is_counted_once_the_stream_has_settled() {
    let ctx = RxContext::empty();
    ctx.prepare(DEFAULT_SAMPLE_RATE_HZ);
    // Walk past the start-up window first, contiguously.
    let grace = usize::try_from(u64::from(DEFAULT_SAMPLE_RATE_HZ) / STARTUP_GRACE_DIVISOR)
        .expect("the grace window fits in a usize");
    let block = 4_096;
    let mut next = 0u32;
    while usize::try_from(next).unwrap_or(usize::MAX) <= grace {
        push_block(&ctx, next, block, false, false);
        // Drain as we go, or the FIFO would overrun and that loss would mask
        // the upstream loss this test is about.
        let _ = drain(&ctx);
        next = next.wrapping_add(u32::try_from(block).expect("block fits"));
    }
    assert_eq!(ctx.dropped_samples(), 0);

    // Now skip 240 samples: past the window, that is a real overrun upstream.
    push_block(&ctx, next + 240, block, false, false);
    assert_eq!(ctx.dropped_samples(), 240);
}

#[test]
fn start_up_loss_is_accounted_separately_from_sustained_loss() {
    let ctx = RxContext::empty();
    ctx.prepare(DEFAULT_SAMPLE_RATE_HZ);
    push_block(&ctx, 0, 1_008, false, false);
    // The reproducible `sdrplay_api_Init` transient, inside the window.
    push_block(&ctx, 1_008 + 8_736, 1_008, false, false);

    assert_eq!(ctx.startup_dropped.load(Ordering::Relaxed), 8_736);
    assert_eq!(ctx.upstream_dropped.load(Ordering::Relaxed), 0);
    // It is still visible in the total, just not as a warning.
    assert_eq!(ctx.dropped_samples(), 8_736);
}

#[test]
fn a_full_queue_drops_the_tail_and_keeps_streaming() {
    let ctx = RxContext::empty();
    // The smallest queue this backend ever allocates.
    ctx.prepare(1);
    let limit = {
        let queue = lock(&ctx.queue);
        queue.limit
    };
    assert_eq!(limit, MIN_QUEUE_SAMPLES);

    // Fill it exactly, contiguously, then offer one more block with nowhere
    // to go.
    let block = 8_192;
    let mut next = 0u32;
    while usize::try_from(next).unwrap_or(usize::MAX) < limit {
        push_block(&ctx, next, block, false, false);
        next = next.wrapping_add(u32::try_from(block).expect("block fits"));
    }
    push_block(&ctx, next, block, false, false);

    let drained = drain(&ctx);
    assert_eq!(
        drained.len(),
        limit,
        "the FIFO must not grow past its limit"
    );
    assert_eq!(ctx.overrun_dropped.load(Ordering::Relaxed), block as u64);
    // Every sample that *was* kept is still a valid normalized sample.
    for sample in &drained {
        assert!((-1.0..=1.0).contains(&sample.re));
        assert_eq!(sample.im, -sample.re);
    }
}

#[test]
fn prepare_clears_everything_from_a_previous_stream() {
    let ctx = RxContext::empty();
    ctx.prepare(DEFAULT_SAMPLE_RATE_HZ);
    push_block(&ctx, 0, 1_008, false, false);
    push_block(&ctx, 99_999, 1_008, false, false);
    ctx.panicked.store(true, Ordering::Release);
    ctx.device_lost.store(true, Ordering::Release);
    assert!(ctx.dropped_samples() > 0);

    ctx.prepare(DEFAULT_SAMPLE_RATE_HZ);
    assert_eq!(drain(&ctx).len(), 0);
    assert_eq!(ctx.dropped_samples(), 0);
    assert!(!ctx.panicked.load(Ordering::Acquire));
    assert!(!ctx.device_lost.load(Ordering::Acquire));
}

// -- queue sizing ---------------------------------------------------------

#[test]
fn queue_capacity_tracks_the_rate_within_bounds() {
    // 500 ms at 2 MS/s is 1 M samples, comfortably inside the bounds.
    assert_eq!(queue_capacity_samples(DEFAULT_SAMPLE_RATE_HZ), 1_000_000);
    for rate in [0, 1, 250_000, 2_000_000, 10_660_000, u32::MAX] {
        let capacity = queue_capacity_samples(rate);
        assert!(
            (MIN_QUEUE_SAMPLES..=MAX_QUEUE_SAMPLES).contains(&capacity),
            "{rate}"
        );
    }
    // Monotonic in the rate, so a faster radio never gets a smaller buffer.
    assert!(queue_capacity_samples(10_000_000) >= queue_capacity_samples(2_000_000));
}

#[test]
fn queue_absorbs_the_backlog_that_overflowed_100_ms() {
    // A live RSP1B run at 2.048 MS/s overran a 204,800-sample queue by about
    // 175,000 samples when the API delivered a stall's backlog at once.
    let ctx = RxContext::empty();
    ctx.prepare(2_048_000);
    let backlog = 204_800 + 175_000;
    let block = 1_344;
    let mut next = 0u32;
    while (next as usize) < backlog {
        push_block(&ctx, next, block, false, false);
        next += u32::try_from(block).expect("block fits");
    }
    assert_eq!(ctx.overrun_dropped.load(Ordering::Relaxed), 0);
}

#[test]
fn drop_reports_are_spaced_but_the_first_is_immediate() {
    let now = Instant::now();
    assert!(drop_report_due(None, now));
    assert!(!drop_report_due(Some(now), now));
    assert!(!drop_report_due(Some(now), now + DROP_REPORT_INTERVAL / 2));
    assert!(drop_report_due(Some(now), now + DROP_REPORT_INTERVAL));
}

// -- device selection -----------------------------------------------------

#[test]
fn a_serial_can_come_from_either_the_field_or_the_device_args() {
    let bare = DeviceInfo::new(Backend::SdrPlay, 0, "RSP");
    assert_eq!(requested_serial(&bare), None);

    let field = bare.clone().with_serial("2404081160");
    assert_eq!(requested_serial(&field).as_deref(), Some("2404081160"));

    // `--device sdrplay --device-args serial=…` is the hand-written route.
    let args = bare.clone().with_args("serial=2404081160");
    assert_eq!(requested_serial(&args).as_deref(), Some("2404081160"));

    // An enumerated device carries both, and they agree.
    let both = bare
        .clone()
        .with_serial("2404081160")
        .with_args("serial=2404081160");
    assert_eq!(requested_serial(&both).as_deref(), Some("2404081160"));

    // The field wins when they disagree, because that is what `open` was
    // handed directly.
    let conflicting = bare
        .clone()
        .with_serial("1111111111")
        .with_args("serial=2222222222");
    assert_eq!(
        requested_serial(&conflicting).as_deref(),
        Some("1111111111")
    );

    // Blank values mean "unspecified", not "the empty serial".
    assert_eq!(requested_serial(&bare.clone().with_serial("  ")), None);
    assert_eq!(requested_serial(&bare.clone().with_args("serial=")), None);
    assert_eq!(requested_serial(&bare.with_args("serial=   ")), None);
}

#[test]
fn device_lists_are_described_without_panicking() {
    assert_eq!(describe_devices(&[]), "none");

    let mut device = DeviceT::zeroed();
    device.hw_ver = HW_VER_RSP1B;
    for (slot, byte) in device.ser_no.iter_mut().zip(b"2404081160") {
        *slot = *byte as c_char;
    }
    assert_eq!(describe_devices(&[device]), "SDRplay RSP1B [2404081160]");
    assert_eq!(
        describe_devices(&[device, DeviceT::zeroed()]),
        "SDRplay RSP1B [2404081160], SDRplay RSP []"
    );
}

// -- capabilities ---------------------------------------------------------

#[test]
fn default_capabilities_cover_the_tetra_band() {
    let caps = SdrplaySource::default_capabilities();
    assert!(caps.freq.contains(380_000_000));
    assert!(caps.freq.contains(430_000_000));
    // The RSP family tunes from a few kHz to 2 GHz.
    assert!(caps.freq.contains(1_000));
    assert!(caps.freq.contains(2_000_000_000));
    assert!(!caps.freq.contains(2_000_000_001));

    assert_eq!(caps.native_format, SampleFormat::Cs16);
    assert!(caps.supports_agc);
    // `devParams->ppm` is a first-class control, unlike libairspy's absence of
    // one.
    assert!(caps.supports_ppm_correction);
    // The model is unknown until a device is selected, so nothing is claimed.
    assert!(!caps.supports_bias_tee);
}

#[test]
fn the_advertised_sample_rate_range_matches_the_vendor_figures() {
    let caps = SdrplaySource::default_capabilities();
    assert!(caps.sample_rates.accepts(DEFAULT_SAMPLE_RATE_HZ));
    assert!(caps.sample_rates.accepts(MIN_SAMPLE_RATE_HZ));
    assert!(caps.sample_rates.accepts(MAX_SAMPLE_RATE_HZ));
    // Rates below the ADC minimum snap up rather than being invented: the
    // API's decimator is deliberately not exposed (see the module docs).
    assert_eq!(caps.sample_rates.nearest(48_000), Some(MIN_SAMPLE_RATE_HZ));
    assert_eq!(
        caps.sample_rates.nearest(u32::MAX),
        Some(MAX_SAMPLE_RATE_HZ)
    );
    // The app's habitual 2.048 MS/s is inside the range, so no snap warning.
    assert!(caps.sample_rates.accepts(2_048_000));
}

#[test]
fn the_agc_setpoint_is_valid_at_the_default_sample_rate() {
    // Spec v3.15 §2.5.3: -72 <= setPoint_dBfs <= -20 below 8.064 MS/s.
    const { assert!(DEFAULT_SAMPLE_RATE_HZ < 8_064_000) };
    assert!((-72..=-20).contains(&AGC_SETPOINT_DBFS));
}

#[test]
fn agc_setpoint_bounds_follow_the_api_rate_bands() {
    assert_eq!(agc_setpoint_bounds(2_000_000), (-72, -20));
    assert_eq!(agc_setpoint_bounds(8_063_999), (-72, -20));
    assert_eq!(agc_setpoint_bounds(8_064_000), (-60, -20));
    assert_eq!(agc_setpoint_bounds(9_216_000), (-60, -20));
    assert_eq!(agc_setpoint_bounds(9_216_001), (-48, -20));
}

#[test]
fn hdr_is_limited_to_the_documented_fixed_centres() {
    for hz in [
        135_000, 175_000, 220_000, 250_000, 340_000, 475_000, 516_000, 875_000, 1_125_000,
        1_900_000,
    ] {
        assert!(is_hdr_center_frequency(hz), "{hz}");
    }
    for hz in [
        0,
        134_999,
        500_000,
        1_000_000,
        1_999_999,
        2_000_000,
        390_562_500,
    ] {
        assert!(!is_hdr_center_frequency(hz), "{hz}");
    }
}

#[test]
fn hdr_uses_the_documented_lif_delivery_plan() {
    assert_eq!(
        delivery_plan(DEFAULT_SAMPLE_RATE_HZ, true).expect("2 MS/s HDR plan"),
        DeliveryPlan {
            adc_rate_hz: HDR_ADC_SAMPLE_RATE_HZ,
            if_type: IF_1_620,
            bandwidth_khz: HDR_ANALOG_BANDWIDTH_KHZ,
        }
    );
    assert_eq!(
        delivery_plan(3_000_000, false).expect("normal zero-IF plan"),
        DeliveryPlan {
            adc_rate_hz: 3_000_000,
            if_type: IF_ZERO,
            bandwidth_khz: 1536,
        }
    );
    assert!(delivery_plan(2_048_000, true).is_err());
    assert!(delivery_plan(3_000_000, true).is_err());
}

#[test]
fn front_end_arguments_parse_and_define_gain_precedence() {
    let args = DeviceArgs::parse(
        "antenna=A,hdr=on,hdr_bw=1200,rf_notch=on,dab_notch=off,bias_t=on,lna_state=3,agc=50hz,agc_setpoint=-30",
    );
    let settings = FrontEndOptions::parse(&args).expect("valid front-end arguments");
    assert_eq!(settings.antenna, Some(Antenna::A));
    assert_eq!(settings.hdr, Some(true));
    assert_eq!(settings.hdr_bw, Some(2));
    assert_eq!(settings.lna_state, Some(3));
    assert_eq!(settings.if_gr, None);
    assert_eq!(settings.agc, Some(AgcMode::Hz50));
    assert_eq!(settings.agc_for_gain(false), AgcMode::Hz50);

    let manual = FrontEndOptions::parse(&DeviceArgs::parse("lna_state=0,if_gr=35,agc=off"))
        .expect("manual IF gain with disabled AGC is valid");
    assert_eq!(manual.agc_for_gain(true), AgcMode::Off);
}

#[test]
fn front_end_argument_conflicts_and_unknowns_are_rejected() {
    for args in [
        "decimation=2",
        "antenna=D",
        "hdr_bw=600",
        "if_gr=19",
        "if_gr=35,agc=50hz",
        "agc=off,agc_setpoint=-30",
        "unrelated=value",
    ] {
        assert!(
            FrontEndOptions::parse(&DeviceArgs::parse(args)).is_err(),
            "{args}"
        );
    }
}

#[test]
fn front_end_tables_select_hdr_and_hiz_state_limits() {
    let hdr = FrontEndOptions::parse(&DeviceArgs::parse("hdr=on"))
        .expect("HDR syntax is valid before model gating");
    assert_eq!(
        front_end_lna_gr_table(HW_VER_RSPDX_R2, 875_000, hdr).len(),
        22
    );
    assert_eq!(
        front_end_lna_gr_table(HW_VER_RSPDX_R2, 390_562_500, hdr),
        lna_gr_table(HW_VER_RSPDX_R2, 390_562_500)
    );

    let hiz = FrontEndOptions::parse(&DeviceArgs::parse("antenna=hiz"))
        .expect("Hi-Z syntax is valid before model gating");
    assert_eq!(
        front_end_lna_gr_table(HW_VER_RSP2, 1_000_000, hiz),
        &[0, 6, 12, 18, 37]
    );
}

#[test]
fn front_end_model_band_and_rate_validation_is_hermetic() {
    let hdr =
        FrontEndOptions::parse(&DeviceArgs::parse("hdr=on,hdr_bw=500")).expect("valid HDR syntax");
    assert!(hdr.validate(HW_VER_RSPDX_R2, 875_000, 2_000_000).is_ok());
    assert!(hdr.validate(HW_VER_RSPDX_R2, 875_000, 2_048_000).is_err());
    assert!(hdr.validate(HW_VER_RSPDX_R2, 875_000, 3_000_000).is_err());
    assert!(hdr.validate(HW_VER_RSPDX_R2, 1_000_000, 2_000_000).is_err());
    assert!(hdr.validate(HW_VER_RSP1B, 875_000, 2_000_000).is_err());

    let hiz = FrontEndOptions::parse(&DeviceArgs::parse("antenna=hiz,lna_state=4"))
        .expect("valid Hi-Z syntax");
    assert!(hiz.validate(HW_VER_RSP2, 1_000_000, 2_000_000).is_ok());
    assert!(hiz.validate(HW_VER_RSP2, 30_000_000, 2_000_000).is_err());

    let c_port =
        FrontEndOptions::parse(&DeviceArgs::parse("antenna=C")).expect("valid RSPdx C-port syntax");
    assert!(
        c_port
            .validate(HW_VER_RSPDX_R2, 200_000_000, 2_000_000)
            .is_ok()
    );
    assert!(
        c_port
            .validate(HW_VER_RSPDX_R2, 200_000_001, 2_000_000)
            .is_err()
    );

    let agc = FrontEndOptions::parse(&DeviceArgs::parse("agc=50hz,agc_setpoint=-61"))
        .expect("valid AGC syntax");
    assert!(
        agc.validate(HW_VER_RSPDX_R2, 390_562_500, 8_000_000)
            .is_ok()
    );
    assert!(
        agc.validate(HW_VER_RSPDX_R2, 390_562_500, 8_064_000)
            .is_err()
    );
}

#[test]
fn restricted_front_ends_have_a_safe_initial_frequency() {
    let hdr = FrontEndOptions::parse(&DeviceArgs::parse("hdr=on")).expect("valid HDR syntax");
    assert_eq!(
        initial_center_frequency(HW_VER_RSPDX_R2, hdr),
        DEFAULT_CENTER_FREQ_HZ
    );

    let c_port =
        FrontEndOptions::parse(&DeviceArgs::parse("antenna=C")).expect("valid C-port syntax");
    assert_eq!(
        initial_center_frequency(HW_VER_RSPDX_R2, c_port),
        100_000_000
    );

    let hiz = FrontEndOptions::parse(&DeviceArgs::parse("antenna=hiz")).expect("valid Hi-Z syntax");
    assert_eq!(initial_center_frequency(HW_VER_RSP2, hiz), 1_000_000);
}

// -- capability publication -----------------------------------------------

/// The gain descriptor a source advertises and the ladder it actually drives
/// must describe the same index set.
///
/// This is the regression pin for the placeholder-capability bug: the ladder
/// is seeded at construction and the first tune lands in the *same* band, so a
/// `refresh_gain_ladder` that only republished `caps` when the ladder
/// *changed* left `Range { 0, 0, 1 }` in place for the whole session.
#[test]
fn the_advertised_gain_range_matches_the_ladder_length() {
    for hw_ver in [HW_VER_RSP1B, HW_VER_RSP1A, HW_VER_RSP1, HW_VER_RSPDX, 0] {
        for hz in [DEFAULT_CENTER_FREQ_HZ, 390_562_500, 1_500_000_000] {
            let ladder = gain_ladder(lna_gr_table(hw_ver, hz));
            let expected = GainSupport::Range {
                min_db: 0.0,
                max_db: (ladder.len() - 1) as f32,
                step_db: 1.0,
            };
            // What `sync_gain_capability` publishes, spelled out here so the
            // two cannot drift: a range whose top is the last rung.
            assert_eq!(
                expected.nearest_db(1e9),
                Some((ladder.len() - 1) as f32),
                "hwVer {hw_ver} at {hz} Hz"
            );
            assert_eq!(expected.nearest_db(-1e9), Some(0.0));
            // And it agrees with the mapping `set_gain` uses.
            for db in [0.0f32, 3.0, 17.0, 1e6, -1.0] {
                assert_eq!(
                    expected.nearest_db(db),
                    Some(gain_index_from_db(db, ladder.len()) as f32),
                    "hwVer {hw_ver} at {hz} Hz, db = {db}"
                );
            }
        }
    }
}

/// A placeholder descriptor would advertise a single rung; every real band
/// offers many, which is what makes the pin above meaningful.
#[test]
fn the_placeholder_gain_range_is_distinguishable_from_a_real_one() {
    let placeholder = SdrplaySource::default_capabilities().gain;
    assert_eq!(
        placeholder,
        GainSupport::Range {
            min_db: 0.0,
            max_db: 0.0,
            step_db: 1.0,
        }
    );
    let real = gain_ladder(lna_gr_table(HW_VER_RSP1B, 390_562_500));
    assert!(
        real.len() > 50,
        "a real ladder has many rungs, got {}",
        real.len()
    );
}

// -- error mapping --------------------------------------------------------

#[test]
fn service_errors_carry_the_service_hint_and_others_do_not() {
    // The two codes that in practice mean "the background service is not
    // there", which is the most common first-run failure.
    assert_eq!(service_hint(SERVICE_NOT_RESPONDING), SERVICE_HINT);
    assert_eq!(service_hint(INVALID_SERVICE_VERSION), SERVICE_HINT);
    assert!(service_hint(SERVICE_NOT_RESPONDING).contains("service"));

    // Everything else is left to speak for itself.
    for code in [SUCCESS, FAIL, OUT_OF_RANGE, HW_VER_ERROR, 2, 9, 99, -1] {
        assert_eq!(service_hint(code), "", "code {code}");
    }
}

// -- the `extern "C"` shims ------------------------------------------------

/// Hand a context to the stream callback exactly as the API would.
///
/// The `Arc::into_raw` / `Arc::from_raw` pairing mirrors production: the
/// callback only ever *borrows* the context, so the reference is reclaimed
/// here once the calls are done.
fn with_raw_context(prepare_rate: u32, body: impl FnOnce(&Arc<RxContext>, *mut c_void)) {
    let ctx = Arc::new(RxContext::empty());
    ctx.prepare(prepare_rate);
    let leaked = Arc::into_raw(Arc::clone(&ctx));
    body(&ctx, leaked.cast_mut().cast::<c_void>());
    // SAFETY: `leaked` came from `Arc::into_raw` immediately above and is
    // reclaimed exactly once. `body` has returned, so no borrow survives —
    // the callbacks under test are synchronous and spawn nothing.
    drop(unsafe { Arc::from_raw(leaked) });
}

fn stream_params(first_sample_num: u32, num_samples: u32) -> StreamCbParamsT {
    StreamCbParamsT {
        first_sample_num,
        gr_changed: 0,
        rf_changed: 0,
        fs_changed: 0,
        num_samples,
    }
}

/// Invoke the real `extern "C"` stream callback against stack buffers.
fn call_stream(ctx_ptr: *mut c_void, params: &mut StreamCbParamsT, count: usize, reset: u32) {
    let mut xi: Vec<i16> = (0..count)
        .map(|i| i16::try_from(i % 1000).unwrap_or(0))
        .collect();
    let mut xq: Vec<i16> = xi.iter().map(|v| -v).collect();
    // SAFETY: this is exactly the contract the SDRplay API promises and the
    // callback documents — `xi`/`xq` each hold `num_samples` initialized,
    // 2-byte-aligned `short`s that outlive the call, `params` points at an
    // initialized `sdrplay_api_StreamCbParamsT`, and `ctx_ptr` is the
    // `Arc<RxContext>` pointer from `with_raw_context`, whose allocation
    // outlives this call.
    unsafe {
        stream_a_callback(
            xi.as_mut_ptr(),
            xq.as_mut_ptr(),
            &raw mut *params,
            u32::try_from(count).unwrap_or(u32::MAX),
            reset,
            ctx_ptr,
        );
    }
}

fn queued(ctx: &RxContext) -> usize {
    lock(&ctx.queue).samples.len()
}

#[test]
fn the_stream_callback_queues_a_block_and_scales_it() {
    with_raw_context(DEFAULT_SAMPLE_RATE_HZ, |ctx, ptr| {
        let mut params = stream_params(0, 512);
        call_stream(ptr, &mut params, 512, 0);

        assert_eq!(queued(ctx), 512);
        assert_eq!(ctx.dropped_samples(), 0);
        let samples = {
            let mut queue = lock(&ctx.queue);
            queue.samples.drain(..).collect::<Vec<_>>()
        };
        // Q15 scaling, and `xq == -xi` as the helper built them.
        assert_eq!(samples[0], Complex::new(0.0, 0.0));
        assert_eq!(samples[1], Complex::new(1.0 / 32_768.0, -1.0 / 32_768.0));
        for sample in &samples {
            assert!((-1.0..=1.0).contains(&sample.re));
            assert_eq!(sample.im, -sample.re);
        }
    });
}

#[test]
fn the_stream_callback_guards_every_null_and_the_size_bound() {
    // A null context is the one case that cannot be reported anywhere, so it
    // must simply return. Nothing to assert but the absence of a crash.
    let mut params = stream_params(0, 8);
    let mut xi = [0i16; 8];
    let mut xq = [0i16; 8];
    // SAFETY: a null `cbContext` is exactly the case under test; the callback
    // is required to detect it before dereferencing anything.
    unsafe {
        stream_a_callback(
            xi.as_mut_ptr(),
            xq.as_mut_ptr(),
            &raw mut params,
            8,
            0,
            ptr::null_mut(),
        );
    }

    with_raw_context(DEFAULT_SAMPLE_RATE_HZ, |ctx, cb| {
        // Null sample buffers, and a zero-length block: dropped, not queued.
        // SAFETY: the callback's contract permits it to be handed a block it
        // must refuse; `params` and `cb` are valid for the call.
        unsafe {
            stream_a_callback(ptr::null_mut(), xq.as_mut_ptr(), &raw mut params, 8, 0, cb);
            stream_a_callback(xi.as_mut_ptr(), ptr::null_mut(), &raw mut params, 8, 0, cb);
            stream_a_callback(xi.as_mut_ptr(), xq.as_mut_ptr(), &raw mut params, 0, 0, cb);
            // A null `params` is tolerated too — `firstSampleNum` is simply
            // unavailable, and the block is still good data.
            stream_a_callback(xi.as_mut_ptr(), xq.as_mut_ptr(), ptr::null_mut(), 8, 0, cb);
        }
        assert_eq!(
            queued(ctx),
            8,
            "only the null-params block should have queued"
        );
        assert_eq!(ctx.oversized_blocks.load(Ordering::Relaxed), 0);

        // A block longer than this build believes possible is refused and
        // *counted*, because it means the callback ABI is not what was
        // transcribed.
        //
        // NOTE: declaring a length the buffers below do not have is sound
        // *only* because `stream_a_callback` tests `count >
        // MAX_CALLBACK_SAMPLES` **before** `slice::from_raw_parts`. Moving the
        // bound check after the slice construction would not make this test
        // fail — it would make the test itself undefined behaviour. Change the
        // two together or not at all.
        let huge = u32::try_from(MAX_CALLBACK_SAMPLES + 1).unwrap_or(u32::MAX);
        // SAFETY: the callback must reject the declared length before it
        // builds a slice, so the two 8-element buffers are never read.
        unsafe {
            stream_a_callback(
                xi.as_mut_ptr(),
                xq.as_mut_ptr(),
                &raw mut params,
                huge,
                0,
                cb,
            );
        }
        assert_eq!(queued(ctx), 8, "an oversized block must not be queued");
        assert_eq!(ctx.oversized_blocks.load(Ordering::Relaxed), 1);
    });
}

#[test]
fn the_stream_callback_routes_reset_and_parameter_changes() {
    with_raw_context(DEFAULT_SAMPLE_RATE_HZ, |ctx, cb| {
        // Walk past the start-up window so the buckets are distinguishable.
        let grace = u64::from(DEFAULT_SAMPLE_RATE_HZ) / STARTUP_GRACE_DIVISOR;
        ctx.delivered.store(grace + 1, Ordering::Relaxed);

        let mut params = stream_params(0, 256);
        call_stream(cb, &mut params, 256, 0);
        let mut params = stream_params(256, 256);
        call_stream(cb, &mut params, 256, 0);
        assert_eq!(ctx.dropped_samples(), 0);

        // A gap on a block the API flagged `grChanged`: measured, but filed
        // separately from real USB loss.
        let mut params = stream_params(512 + 4_000, 256);
        params.gr_changed = 1;
        call_stream(cb, &mut params, 256, 0);
        assert_eq!(ctx.param_change_dropped.load(Ordering::Relaxed), 4_000);
        assert_eq!(ctx.upstream_dropped.load(Ordering::Relaxed), 0);

        // The same gap on an unflagged block is the case an operator can act
        // on.
        let mut params = stream_params(512 + 4_000 + 256 + 4_000, 256);
        call_stream(cb, &mut params, 256, 0);
        assert_eq!(ctx.upstream_dropped.load(Ordering::Relaxed), 4_000);

        // `reset != 0` empties the FIFO: what is queued predates the
        // discontinuity.
        assert!(queued(ctx) > 0);
        let mut params = stream_params(0, 64);
        call_stream(cb, &mut params, 64, 1);
        assert_eq!(queued(ctx), 64);
    });
}

/// Invoke the real `extern "C"` event callback.
fn call_event(ctx_ptr: *mut c_void, event_id: c_int, params: *mut EventParamsT) {
    // SAFETY: this is the contract the SDRplay API promises — `params` is
    // either null or points at an initialized `sdrplay_api_EventParamsT` whose
    // active member matches `event_id`, and `ctx_ptr` is the
    // `Arc<RxContext>` pointer from `with_raw_context`.
    unsafe { event_callback(event_id, TUNER_A, params, ctx_ptr) };
}

#[test]
fn the_event_callback_records_a_gain_change() {
    with_raw_context(DEFAULT_SAMPLE_RATE_HZ, |ctx, cb| {
        let mut params = EventParamsT {
            gain: GainCbParamT {
                g_rdb: 53,
                lna_g_rdb: 12,
                curr_gain: 32.89,
            },
        };
        call_event(cb, EVENT_GAIN_CHANGE, &raw mut params);

        assert!(ctx.gain_event.load(Ordering::Acquire));
        assert_eq!(ctx.event_g_rdb.load(Ordering::Relaxed), 53);
        assert_eq!(ctx.event_lna_g_rdb.load(Ordering::Relaxed), 12);
        let gain = f64::from_bits(ctx.event_system_gain_bits.load(Ordering::Relaxed));
        assert!((gain - 32.89).abs() < 1e-9, "{gain}");
        // Nothing else was disturbed.
        assert!(!ctx.device_lost.load(Ordering::Acquire));
        assert!(!ctx.overload_pending.load(Ordering::Acquire));
    });
}

#[test]
fn the_event_callback_records_an_overload_and_its_correction() {
    with_raw_context(DEFAULT_SAMPLE_RATE_HZ, |ctx, cb| {
        let mut detected = EventParamsT {
            power_overload: PowerOverloadCbParamT {
                power_overload_change_type: OVERLOAD_DETECTED,
            },
        };
        call_event(cb, EVENT_POWER_OVERLOAD_CHANGE, &raw mut detected);
        assert!(ctx.overload_pending.load(Ordering::Acquire));
        assert!(ctx.overload_detected.load(Ordering::Relaxed));
        assert_eq!(ctx.overload_tuner.load(Ordering::Relaxed), TUNER_A);

        // `sdrplay_api_Overload_Corrected` is the same event with the other
        // discriminant, and still needs acknowledging.
        ctx.overload_pending.store(false, Ordering::Release);
        let mut corrected = EventParamsT {
            power_overload: PowerOverloadCbParamT {
                power_overload_change_type: OVERLOAD_CORRECTED,
            },
        };
        call_event(cb, EVENT_POWER_OVERLOAD_CHANGE, &raw mut corrected);
        assert!(ctx.overload_pending.load(Ordering::Acquire));
        assert!(!ctx.overload_detected.load(Ordering::Relaxed));

        // A missing payload is read as "detected" — the cautious direction,
        // which warns rather than staying quiet.
        ctx.overload_detected.store(false, Ordering::Relaxed);
        call_event(cb, EVENT_POWER_OVERLOAD_CHANGE, ptr::null_mut());
        assert!(ctx.overload_detected.load(Ordering::Relaxed));
    });
}

#[test]
fn the_event_callback_makes_device_loss_terminal() {
    for event in [EVENT_DEVICE_REMOVED, EVENT_DEVICE_FAILURE] {
        with_raw_context(DEFAULT_SAMPLE_RATE_HZ, |ctx, cb| {
            assert!(!ctx.device_lost.load(Ordering::Acquire));
            call_event(cb, event, ptr::null_mut());
            assert!(ctx.device_lost.load(Ordering::Acquire), "event {event}");
        });
    }
}

#[test]
fn the_event_callback_ignores_rspduo_mode_changes_and_unknown_ids() {
    with_raw_context(DEFAULT_SAMPLE_RATE_HZ, |ctx, cb| {
        // The RSPduo master/slave mode this backend never enters, plus an id
        // from some future API. Neither may disturb the stream.
        call_event(cb, EVENT_RSPDUO_MODE_CHANGE, ptr::null_mut());
        call_event(cb, 9_999, ptr::null_mut());
        assert!(!ctx.device_lost.load(Ordering::Acquire));
        assert!(!ctx.overload_pending.load(Ordering::Acquire));
        assert!(!ctx.gain_event.load(Ordering::Acquire));
        assert!(!ctx.panicked.load(Ordering::Acquire));
    });

    // A null context must be survivable here too.
    // SAFETY: a null `cbContext` is exactly the case under test.
    unsafe {
        event_callback(
            EVENT_DEVICE_REMOVED,
            TUNER_A,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
}

// -- properties -----------------------------------------------------------

proptest! {
    // Pinned explicitly, because proptest's default would put it in the wrong
    // place: this module is loaded into `src/sdr/sdrplay.rs` with `#[path]`,
    // so the default "next to the source file" rule resolves to
    // `src/sdr/tests/unit/sdr/sdrplay/tests.txt` — a generated file under
    // `src/`, which the layout rules forbid. Anyone adding a `proptest!` to
    // another `#[path]`-loaded test module needs this line too.
    #![proptest_config(ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(
            "tests/unit/sdr/sdrplay/tests.proptest-regressions",
        ))),
        ..ProptestConfig::default()
    })]

    /// The ladder must be well-formed for *any* table, including the
    /// non-monotonic ones the spec really does print (the RSP1's
    /// `[0, 24, 19, 43]`, the RSP2's L-band `[0, 5, 21, 15, 15, 34]`).
    #[test]
    fn gain_ladder_is_well_formed_for_any_table(
        table in proptest::collection::vec(0u8..=90, 0..=28)
    ) {
        let ladder = gain_ladder(&table);
        prop_assert!(!ladder.is_empty());

        for step in &ladder {
            prop_assert!((MIN_GAIN_REDUCTION_DB..=MAX_GAIN_REDUCTION_DB).contains(&step.g_rdb));
            if table.is_empty() {
                prop_assert_eq!(step.lna_state, 0);
                continue;
            }
            let state = usize::from(step.lna_state);
            prop_assert!(state < table.len());
            // The rung's arithmetic is self-consistent.
            prop_assert_eq!(step.total_gr_db, i32::from(table[state]) + step.g_rdb);

            // "Lowest LNA state that fits": no candidate with *less* RF
            // attenuation could have served this total.
            let better = table
                .iter()
                .enumerate()
                .filter(|(_, gr)| i32::from(**gr) < i32::from(table[state]))
                .any(|(_, gr)| {
                    let g = step.total_gr_db - i32::from(*gr);
                    (MIN_GAIN_REDUCTION_DB..=MAX_GAIN_REDUCTION_DB).contains(&g)
                });
            prop_assert!(!better, "{:?} is not the lowest LNA state that fits", step);
        }

        // Always strictly increasing in gain — that is what makes the index
        // meaningful at all.
        for pair in ladder.windows(2) {
            prop_assert!(pair[1].total_gr_db < pair[0].total_gr_db);
        }

        // The stronger "exactly 1 dB per rung" property holds whenever the
        // table has no hole wider than the 39 dB the IF control spans, which
        // is true of every table the spec publishes. A hypothetical table with
        // a wider hole (`[58, 0]`, say) leaves totals that no `(LNAstate,
        // gRdB)` pair can reach, and the ladder correctly omits them rather
        // than inventing a rung.
        let mut sorted: Vec<i32> = table.iter().map(|gr| i32::from(*gr)).collect();
        sorted.sort_unstable();
        sorted.dedup();
        let span = MAX_GAIN_REDUCTION_DB - MIN_GAIN_REDUCTION_DB;
        let bridgeable = sorted.windows(2).all(|w| w[1] - w[0] <= span);
        if bridgeable {
            for pair in ladder.windows(2) {
                prop_assert_eq!(pair[0].total_gr_db - pair[1].total_gr_db, 1);
            }
        }

        // Every index the capability advertises resolves to a rung.
        for db in [0.0f32, 1.0, 1e6, -1e6, f32::NAN] {
            prop_assert!(gain_index_from_db(db, ladder.len()) < ladder.len());
        }
    }
}

// -- loading, when the vendor library happens to be here ------------------

/// Loading must be total whether or not the SDRplay API is installed: an
/// absent library is a clean error naming what was tried, never a panic.
///
/// Deliberately routed through `api()` rather than `Api::load()`. `load`
/// hands back an owned `Api`, and dropping it would drop its `NativeLibrary`
/// and unmap a DLL on which `sdrplay_api_Open` has already succeeded and whose
/// threads are running (spec v3.15 §6) — a use-after-unmap in what is supposed
/// to be a hermetic `cargo test`. `api()` parks the handle in the process-wide
/// cache, which is never dropped, so only the `Arc` clone goes away here.
#[test]
fn loading_reports_cleanly_either_way() {
    match api() {
        Ok(handle) => {
            assert!(vendor_library_present());
            assert!(is_supported_api_version(handle.version));
            assert!(!handle.library.resolved_name().is_empty());
            // Cached, so a second call is the same allocation rather than a
            // second `sdrplay_api_Open`.
            let again = api().expect("the cached handle is still good");
            assert!(Arc::ptr_eq(&handle, &again));
        }
        Err(e) => {
            let text = e.to_string();
            assert!(text.contains("sdrplay"), "{text}");
        }
    }
}

/// Enumeration is infallible by contract: no SDRplay API, no service, or no
/// radio all mean "no devices", and every device reported must be tagged for
/// this backend and reopenable from the args it carries.
#[test]
fn enumeration_never_fails_and_tags_what_it_finds() {
    let devices = <SdrplaySource as SdrBackend>::enumerate();
    if devices.is_empty() {
        return;
    }
    for device in &devices {
        assert_eq!(device.backend, Backend::SdrPlay);
        assert!(device.label.starts_with("SDRplay"));
        // A serial the API reported must be round-trippable through the args
        // string, which is what `--device-args serial=…` relies on.
        if let Some(serial) = &device.serial {
            assert_eq!(device.parsed_args().get("serial"), Some(serial.as_str()));
            assert_eq!(requested_serial(device).as_deref(), Some(serial.as_str()));
        }
    }
}
