// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/sdr/airspy/tests.rs.
//! Hermetic coverage of the pure logic — gain mapping, rate/model
//! selection, queue sizing, serial parsing and error mapping. Anything that
//! needs libairspy or a board lives in `tests/sdr_hw.rs` behind `#[ignore]`
//! and `TETRA_HW_TESTS`.

use super::*;

/// Whether this machine has libairspy, so the tests that would otherwise
/// touch real hardware can bow out.
fn vendor_library_present() -> bool {
    NativeLibrary::open("libairspy", LIBRARY_CANDIDATES).is_ok()
}

#[test]
fn default_capabilities_cover_the_tetra_band() {
    let caps = AirspySource::default_capabilities();
    assert!(caps.freq.contains(380_000_000));
    assert!(caps.freq.contains(430_000_000));
    assert_eq!(caps.native_format, SampleFormat::Cf32);
    assert!(caps.supports_agc);
    assert!(caps.supports_bias_tee);
    // The Airspy TCXO is stable enough that ppm trimming is not offered.
    assert!(!caps.supports_ppm_correction);
}

#[test]
fn gain_steps_are_whole_indices_on_the_linearity_curve() {
    let caps = AirspySource::default_capabilities();
    assert_eq!(caps.gain.nearest_db(0.0), Some(0.0));
    assert_eq!(caps.gain.nearest_db(10.4), Some(10.0));
    assert_eq!(caps.gain.nearest_db(99.0), Some(21.0));
}

#[test]
fn linearity_steps_clamp_to_the_vendor_curve() {
    assert_eq!(linearity_step_from_db(0.0), 0);
    assert_eq!(linearity_step_from_db(10.4), 10);
    assert_eq!(linearity_step_from_db(10.5), 11);
    assert_eq!(linearity_step_from_db(21.0), LINEARITY_GAIN_STEPS - 1);
    // An RTL-SDR-shaped request (`--gain 28`) saturates at the top step
    // rather than being rejected.
    assert_eq!(linearity_step_from_db(28.0), LINEARITY_GAIN_STEPS - 1);
    assert_eq!(linearity_step_from_db(1e30), LINEARITY_GAIN_STEPS - 1);
    assert_eq!(linearity_step_from_db(f32::INFINITY), 21);
    // Anything nonsensical backs the front end off, never up.
    assert_eq!(linearity_step_from_db(-3.0), 0);
    assert_eq!(linearity_step_from_db(f32::NEG_INFINITY), 0);
    assert_eq!(linearity_step_from_db(f32::NAN), 0);
}

#[test]
fn the_gain_mapping_agrees_with_the_advertised_capability() {
    // Whatever `set_gain` would apply must be a value `nearest_db` also
    // reports, or `SdrSource::gain()` would lie about what the radio is
    // doing.
    let caps = AirspySource::default_capabilities();
    for db in [-10.0f32, 0.0, 0.4, 7.5, 13.2, 21.0, 40.0] {
        let step = f32::from(linearity_step_from_db(db));
        assert_eq!(caps.gain.nearest_db(db), Some(step), "db = {db}");
    }
}

#[test]
fn stock_sample_rates_are_ascending() {
    assert!(R2_SAMPLE_RATES.windows(2).all(|w| w[0] < w[1]));
    assert!(MINI_SAMPLE_RATES.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn the_lowest_reported_rate_is_the_one_a_tetra_channel_wants() {
    // `configure_defaults` picks `rates.first()`, so the ordering matters.
    for rates in [R2_SAMPLE_RATES, MINI_SAMPLE_RATES] {
        let mut sorted = rates.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted.first(), rates.first());
    }
    assert_eq!(R2_SAMPLE_RATES[0], 2_500_000);
    assert_eq!(MINI_SAMPLE_RATES[0], 3_000_000);
}

#[test]
fn discrete_rates_snap_the_way_the_seam_promises() {
    let r2 = SampleRateSupport::Discrete(R2_SAMPLE_RATES.to_vec());
    assert_eq!(r2.nearest(2_500_000), Some(2_500_000));
    assert_eq!(r2.nearest(2_048_000), Some(2_500_000));
    assert_eq!(r2.nearest(9_000_000), Some(10_000_000));
    let mini = SampleRateSupport::Discrete(MINI_SAMPLE_RATES.to_vec());
    assert_eq!(mini.nearest(2_048_000), Some(3_000_000));
}

#[test]
fn the_board_is_named_from_its_rate_table() {
    assert_eq!(model_from_sample_rates(R2_SAMPLE_RATES), "Airspy R2");
    assert_eq!(model_from_sample_rates(MINI_SAMPLE_RATES), "Airspy Mini");
    // Custom firmware: still usable, just not identifiable.
    assert_eq!(model_from_sample_rates(&[2_500_000]), "Airspy");
    assert_eq!(model_from_sample_rates(&[]), "Airspy");
}

#[test]
fn queue_depth_tracks_the_rate_within_bounds() {
    // 100 ms at each stock rate, once the floor stops applying.
    assert_eq!(queue_capacity_samples(10_000_000), 1_000_000);
    assert_eq!(queue_capacity_samples(6_000_000), 600_000);
    assert_eq!(queue_capacity_samples(3_000_000), 300_000);
    assert_eq!(queue_capacity_samples(2_500_000), 250_000);
    // Floor and cap.
    assert_eq!(queue_capacity_samples(0), MIN_QUEUE_SAMPLES);
    assert_eq!(queue_capacity_samples(1_000), MIN_QUEUE_SAMPLES);
    assert_eq!(queue_capacity_samples(u32::MAX), MAX_QUEUE_SAMPLES);
    // A conversion pass must always fit, or the queue could never drain.
    const { assert!(MIN_QUEUE_SAMPLES > RX_SCRATCH_SAMPLES) };
}

#[test]
fn the_queue_bounds_itself_and_counts_what_it_drops() {
    let ctx = RxContext::empty();
    ctx.prepare(2_500_000);
    let limit = queue_capacity_samples(2_500_000);

    // One transfer's worth of ramp: 1000 complex samples, I = n, Q = -n.
    let block: Vec<f32> = (0..1_000i32)
        .flat_map(|n| {
            let v = n as f32;
            [v, -v]
        })
        .collect();
    assert_eq!(block.len(), 2_000);
    ctx.push(&block, 0);
    {
        let queue = lock(&ctx.queue);
        assert_eq!(queue.samples.len(), 1_000);
        // `cf32` is pass-through, so the values arrive untouched and in order.
        assert_eq!(queue.samples[0], Complex::new(0.0, -0.0));
        assert_eq!(queue.samples[999], Complex::new(999.0, -999.0));
    }
    assert_eq!(ctx.dropped.load(Ordering::Relaxed), 0);

    // Overrun: fill past the limit and check the excess is dropped, not
    // queued, and that the *older* samples are the ones kept.
    let filler = vec![0.5f32; limit * 2];
    ctx.push(&filler, 0);
    let queue = lock(&ctx.queue);
    assert_eq!(queue.samples.len(), limit);
    assert_eq!(queue.samples[0], Complex::new(0.0, -0.0));
    drop(queue);
    assert_eq!(ctx.dropped.load(Ordering::Relaxed), 1_000);

    // Re-preparing clears the queue and the counter.
    ctx.prepare(2_500_000);
    assert_eq!(lock(&ctx.queue).samples.len(), 0);
    assert_eq!(ctx.dropped.load(Ordering::Relaxed), 0);
}

#[test]
fn transfers_larger_than_the_scratch_buffer_stay_in_order() {
    // Exercises the chunked conversion loop: three passes plus a remainder.
    let ctx = RxContext::empty();
    ctx.prepare(2_500_000);
    let count = RX_SCRATCH_SAMPLES * 3 + 7;
    let block: Vec<f32> = (0..count)
        .flat_map(|n| {
            let v = n as f32;
            [v, v + 0.5]
        })
        .collect();
    ctx.push(&block, 0);

    let queue = lock(&ctx.queue);
    assert_eq!(queue.samples.len(), count);
    for (n, sample) in queue.samples.iter().enumerate() {
        let v = n as f32;
        assert_eq!(*sample, Complex::new(v, v + 0.5), "sample {n}");
    }
}

#[test]
fn an_odd_float_count_never_splits_a_sample() {
    // A truncated transfer must not slide I into Q.
    let ctx = RxContext::empty();
    ctx.prepare(2_500_000);
    ctx.push(&[1.0, 2.0, 3.0], 0);
    let queue = lock(&ctx.queue);
    assert_eq!(queue.samples.len(), 1);
    assert_eq!(queue.samples[0], Complex::new(1.0, 2.0));
}

/// Drive the `extern "C"` RX callback with a synthetic transfer.
///
/// This is the only part of the FFI boundary that can be exercised without
/// a radio, and it is the part where a mistake is undefined behaviour
/// rather than a bad reading — so it is worth the `unsafe` in a test.
#[test]
fn the_rx_callback_fills_the_queue_and_refuses_nonsense() {
    let ctx = Arc::new(RxContext::empty());
    ctx.prepare(2_500_000);
    // Exactly what `start_stream` hands to `airspy_start_rx`.
    let leaked = Arc::into_raw(Arc::clone(&ctx));

    let mut block: Vec<f32> = (0..64).map(|n| n as f32).collect();
    let mut transfer = AirspyTransfer {
        device: ptr::null_mut(),
        ctx: leaked.cast_mut().cast(),
        samples: block.as_mut_ptr().cast(),
        sample_count: 32,
    };

    // SAFETY: `transfer` is a well-formed prefix — `ctx` is the pointer just
    // produced by `Arc::into_raw`, and `samples` points at 64 live floats,
    // i.e. exactly the `2 * sample_count` the FLOAT32_IQ contract promises.
    assert_eq!(unsafe { rx_callback(&raw mut transfer) }, 0);
    {
        let queue = lock(&ctx.queue);
        assert_eq!(queue.samples.len(), 32);
        // Interleaved I,Q — a swap here would rotate the constellation.
        assert_eq!(queue.samples[0], Complex::new(0.0, 1.0));
        assert_eq!(queue.samples[31], Complex::new(62.0, 63.0));
    }

    // An empty transfer is legal and keeps the stream running.
    transfer.sample_count = 0;
    // SAFETY: as above; `sample_count == 0` reads nothing.
    assert_eq!(unsafe { rx_callback(&raw mut transfer) }, 0);
    assert_eq!(lock(&ctx.queue).samples.len(), 32);

    // Anything the callback cannot make sense of stops the stream (non-zero
    // return) instead of building a wild slice.
    for bad_count in [-1, c_int::try_from(MAX_TRANSFER_SAMPLES + 1).expect("fits")] {
        transfer.sample_count = bad_count;
        // SAFETY: as above; these paths return before touching `samples`.
        assert_eq!(unsafe { rx_callback(&raw mut transfer) }, 1, "{bad_count}");
    }
    transfer.sample_count = 4;
    transfer.samples = ptr::null_mut();
    // SAFETY: as above; a null sample buffer is rejected before any read.
    assert_eq!(unsafe { rx_callback(&raw mut transfer) }, 1);
    transfer.ctx = ptr::null_mut();
    // SAFETY: as above; a null context is rejected first of all.
    assert_eq!(unsafe { rx_callback(&raw mut transfer) }, 1);
    // SAFETY: the null-transfer path is the very first check.
    assert_eq!(unsafe { rx_callback(ptr::null_mut()) }, 1);

    // Nothing was dropped, and the borrow the callback took never outlived
    // the call — so the leaked reference is the only one left to give back.
    assert_eq!(ctx.dropped.load(Ordering::Relaxed), 0);
    assert!(!ctx.panicked.load(Ordering::Acquire));
    // SAFETY: reclaims the one reference `Arc::into_raw` produced above,
    // exactly once, with no callback in flight.
    drop(unsafe { Arc::from_raw(leaked) });
    assert_eq!(Arc::strong_count(&ctx), 1);
}

#[test]
fn serials_round_trip_the_way_airspy_info_prints_them() {
    assert_eq!(
        parse_serial("644064DC3ACF1DCD").expect("hex"),
        0x6440_64DC_3ACF_1DCD
    );
    assert_eq!(parse_serial(" 0x1b ").expect("prefixed"), 27);
    assert_eq!(parse_serial("1B").expect("short"), 27);
    assert_eq!(format_serial(27), "000000000000001B");
    assert_eq!(format_serial(0x6440_64DC_3ACF_1DCD), "644064DC3ACF1DCD");
    let err = parse_serial("not-a-serial")
        .expect_err("rejected")
        .to_string();
    assert!(err.contains("hex"), "{err}");
}

#[test]
fn vendor_error_codes_are_named_and_the_usb_ones_carry_a_hint() {
    assert_eq!(error_code_name(0), "AIRSPY_SUCCESS");
    assert_eq!(error_code_name(-5), "AIRSPY_ERROR_NOT_FOUND");
    assert_eq!(error_code_name(-1000), "AIRSPY_ERROR_LIBUSB");
    assert_eq!(error_code_name(42), "unknown airspy error");

    let busy = Api::error("airspy_open", -6).to_string();
    assert!(busy.contains("AIRSPY_ERROR_BUSY"), "{busy}");
    assert!(busy.contains("Zadig"), "{busy}");
    // A non-USB failure gets no misleading permissions advice.
    let param = Api::error("airspy_set_freq", -2).to_string();
    assert!(param.contains("AIRSPY_ERROR_INVALID_PARAM"), "{param}");
    assert!(!param.contains("Zadig"), "{param}");
    assert!(Api::status("airspy_init", 0).is_ok());
    assert!(Api::status("airspy_init", -9999).is_err());
}

#[test]
fn the_sample_type_matches_the_vendor_enum() {
    // `AIRSPY_SAMPLE_FLOAT32_IQ` is the first discriminant and
    // `AIRSPY_SAMPLE_INT16_IQ` the third; getting these the wrong way round
    // would make the callback read INT16 data as floats.
    assert_eq!(AIRSPY_SAMPLE_TYPE_FLOAT32_IQ, 0);
    assert_eq!(AIRSPY_SAMPLE_TYPE_INT16_IQ, 2);
}

#[test]
fn the_transfer_prefix_matches_the_c_layout() {
    // Guards the deliberately truncated `airspy_transfer` declaration: the
    // four fields the callback reads must sit where a C compiler puts them.
    // Expectations are computed from the C rule (three pointers, then an
    // `int`, each at its natural alignment) rather than written as a literal,
    // so this also holds on a 32-bit host such as an armv7 SBC.
    let ptr_size = mem::size_of::<*mut c_void>();
    let ptr_align = mem::align_of::<*mut c_void>();
    assert_eq!(mem::offset_of!(AirspyTransfer, device), 0);
    assert_eq!(mem::offset_of!(AirspyTransfer, ctx), ptr_size);
    assert_eq!(mem::offset_of!(AirspyTransfer, samples), 2 * ptr_size);
    assert_eq!(mem::offset_of!(AirspyTransfer, sample_count), 3 * ptr_size);
    assert_eq!(mem::align_of::<AirspyTransfer>(), ptr_align);
    // Trailing padding only: the callback never indexes an array of these,
    // so the size is checked for shape rather than relied upon.
    assert_eq!(
        mem::size_of::<AirspyTransfer>(),
        (3 * ptr_size + mem::size_of::<c_int>()).next_multiple_of(ptr_align)
    );
}

#[test]
fn enumeration_never_fails_and_only_reports_airspys() {
    let devices = <AirspySource as SdrBackend>::enumerate();
    assert!(devices.iter().all(|d| d.backend == Backend::Airspy));
    assert!(devices.iter().all(|d| d.serial.is_some()));
    if !vendor_library_present() {
        assert!(devices.is_empty(), "no libairspy, so nothing can be found");
    }
}

#[test]
fn opening_without_the_vendor_library_is_a_clean_error() {
    if vendor_library_present() {
        // Opening here would claim real hardware; that belongs in the
        // hardware-gated suite.
        return;
    }
    let info = DeviceInfo::new(Backend::Airspy, 0, "test");
    let err = <AirspySource as SdrBackend>::open(&info).expect_err("no libairspy");
    assert!(matches!(err, TetraEarError::Sdr(_)), "{err}");
    let text = err.to_string();
    assert!(text.contains("libairspy"), "{text}");
    // The message must name what was tried, so a mis-installed driver is
    // diagnosable without a debugger.
    // Names of another platform's libraries are not tried.
    assert!(
        LIBRARY_CANDIDATES.iter().any(|name| text.contains(name)),
        "{text}"
    );
}

#[test]
fn a_malformed_serial_is_rejected_before_any_hardware_is_touched() {
    // `requested_serial` parses before it enumerates, so this holds whether
    // or not libairspy is installed.
    let info = DeviceInfo::new(Backend::Airspy, 0, "test").with_serial("zzz");
    assert!(parse_serial(info.serial.as_deref().unwrap_or_default()).is_err());
    assert!(<AirspySource as SdrBackend>::open(&info).is_err());
}

#[test]
fn the_source_type_is_send_and_object_safe() {
    // The sample pump owns the source on its own thread and the app holds a
    // `Box<dyn SdrSource>`; both must keep compiling.
    fn assert_send<T: Send>() {}
    fn assert_boxable(_: &dyn SdrSource) {}
    assert_send::<AirspySource>();
    let _ = assert_boxable;
}

/// Hands a block to the callback the way libairspy 1.0.8 and later do.
fn deliver(ctx: &Arc<RxContext>, level: f32, samples: usize, dropped: u64) {
    let mut block = vec![level; samples * 2];
    let mut transfer = AirspyTransferWithLoss {
        prefix: AirspyTransfer {
            device: ptr::null_mut(),
            ctx: Arc::as_ptr(ctx).cast_mut().cast(),
            samples: block.as_mut_ptr().cast(),
            sample_count: c_int::try_from(samples).expect("fits"),
        },
        dropped_samples: dropped,
    };
    // SAFETY: the transfer has the longer layout the context expects, its block is live, and `ctx`
    // outlives the call.
    assert_eq!(
        unsafe { rx_callback((&raw mut transfer).cast::<AirspyTransfer>()) },
        0
    );
}

#[test]
fn losses_of_the_library_and_of_the_queue_come_up_where_they_happened() {
    let ctx = Arc::new(RxContext::empty());
    ctx.prepare(1);
    ctx.reports_loss.store(true, Ordering::Relaxed);
    let limit = lock(&ctx.queue).limit;
    deliver(&ctx, 0.1, 100, 0);
    deliver(&ctx, 0.2, 100, 300);
    // Fills the queue, and has 200 samples too many.
    deliver(&ctx, 0.3, limit, 0);

    let mut reads = Vec::new();
    let mut read = |ctx: &RxContext| {
        let mut queue = lock(&ctx.queue);
        let waiting = queue.samples.len();
        let count = queue.gaps.take(usize::MAX, waiting);
        let first = queue.samples[0].re;
        queue.samples.drain(..count);
        reads.push((first, count, queue.gaps.passed()));
    };
    read(&ctx);
    read(&ctx);
    deliver(&ctx, 0.4, 50, 0);
    read(&ctx);
    assert_eq!(
        reads,
        [(0.1, 100, 0), (0.2, limit - 100, 300), (0.4, 50, 500)]
    );
}

#[test]
fn an_old_library_is_never_asked_for_its_losses() {
    // Without the flag the field behind the prefix must not be read: it belongs to nobody.
    let ctx = Arc::new(RxContext::empty());
    ctx.prepare(1);
    deliver(&ctx, 0.1, 100, 300);
    deliver(&ctx, 0.1, 100, 300);
    let mut queue = lock(&ctx.queue);
    assert_eq!(queue.gaps.take(1_000, 200), 200);
    assert_eq!(queue.gaps.passed(), 0);
}
