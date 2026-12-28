// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/sdr/spyserver/tests.rs.
use super::*;

#[test]
fn endpoint_accepts_url_and_key_value_forms() {
    let url = DeviceInfo::new(Backend::SpyServer, 0, "test").with_args("sdr://192.0.2.10:5555");
    assert_eq!(
        SpyServerSource::endpoint(&url).unwrap(),
        ("192.0.2.10".into(), 5555)
    );

    let keyed =
        DeviceInfo::new(Backend::SpyServer, 0, "test").with_args("host=radio.local,port=6000");
    assert_eq!(
        SpyServerSource::endpoint(&keyed).unwrap(),
        ("radio.local".into(), 6000)
    );

    let defaulted = DeviceInfo::new(Backend::SpyServer, 0, "test");
    assert_eq!(
        SpyServerSource::endpoint(&defaulted).unwrap(),
        (DEFAULT_HOST.into(), DEFAULT_PORT)
    );

    let url_option =
        DeviceInfo::new(Backend::SpyServer, 0, "test").with_args("sdr://radio:5555/gain_index=7");
    assert!(SpyServerSource::endpoint(&url_option).is_err());
}

#[test]
fn advertised_rates_follow_inclusive_decimation_stages() {
    let wire = WireInfo {
        max_rate: 10_000_000,
        stages: 3,
        max_gain_index: 0,
        min_decimation: 1,
        forced_format: 0,
    };
    assert_eq!(rates(wire).unwrap(), [1_250_000, 2_500_000, 5_000_000]);
    assert_eq!(decimation_for(wire, 2_500_000).unwrap(), 2);
}

#[test]
fn client_sync_iq_bounds_not_analog_bandwidth_limit_tuning() {
    let sync = Sync {
        can_control: false,
        gain: 4,
        iq_freq: 421_387_500,
        min_iq_freq: 24_000_000,
        max_iq_freq: 1_766_000_000,
    };
    let caps = capabilities(sync, &[10_000_000], IqFormat::I16);
    assert!(caps.freq.contains(421_387_500));
    assert_eq!(
        caps.sample_rates,
        SampleRateSupport::Discrete(vec![10_000_000])
    );
    assert_eq!(caps.native_format, SampleFormat::Cs16);
}

#[test]
fn parser_rejects_truncated_or_malformed_protocol_bodies() {
    assert!(parse_device(&[0; 47]).is_err());
    assert!(parse_sync(&[0; 35]).is_err());
    assert!(u32_at(&[0; 3], 0).is_err());
    assert!(
        rates(WireInfo {
            max_rate: 1,
            stages: 32,
            max_gain_index: 0,
            min_decimation: 0,
            forced_format: 0,
        })
        .is_err()
    );
}

#[test]
fn client_sync_accepts_a_bounded_word_aligned_extension() {
    let mut sync = [0_u8; 40];
    sync[..4].copy_from_slice(&1_u32.to_le_bytes());
    sync[12..16].copy_from_slice(&421_387_500_u32.to_le_bytes());
    sync[20..24].copy_from_slice(&24_000_000_u32.to_le_bytes());
    sync[24..28].copy_from_slice(&1_766_000_000_u32.to_le_bytes());
    assert_eq!(parse_sync(&sync).unwrap().iq_freq, 421_387_500);
    assert!(parse_sync(&[0; 44]).is_err());
}

#[test]
fn read_setting_echo_is_an_exact_frequency_acknowledgement() {
    let mut echo = [0_u8; 8];
    echo[..4].copy_from_slice(&SET_IQ_FREQUENCY.to_le_bytes());
    echo[4..].copy_from_slice(&421_412_500_u32.to_le_bytes());
    assert!(setting_echoes(&echo, SET_IQ_FREQUENCY, 421_412_500));
    assert!(!setting_echoes(&echo, SET_IQ_FREQUENCY, 421_387_500));
    assert!(!setting_echoes(&echo[..7], SET_IQ_FREQUENCY, 421_412_500));
}

fn queued_source(format: IqFormat) -> SpyServerSource {
    let wire = WireInfo {
        max_rate: 10_000_000,
        stages: 1,
        max_gain_index: 0,
        min_decimation: 0,
        forced_format: format.setting(),
    };
    let sync = Sync {
        can_control: true,
        gain: 0,
        iq_freq: 421_387_500,
        min_iq_freq: 400_000_000,
        max_iq_freq: 450_000_000,
    };
    SpyServerSource {
        stream: None,
        info: DeviceInfo::new(Backend::SpyServer, 0, "unit test"),
        caps: capabilities(sync, &[5_000_000, 10_000_000], format),
        host: String::new(),
        port: DEFAULT_PORT,
        wire,
        format,
        can_control: true,
        center_hz: u64::from(sync.iq_freq),
        rate_hz: 10_000_000,
        gain_index: None,
        streaming: true,
        pending: VecDeque::new(),
        last_sequence: None,
        lost: 0,
    }
}

#[test]
fn uint8_iq_applies_the_message_digital_gain() {
    let mut source = queued_source(IqFormat::U8);
    source
        .queue_iq(Message {
            ty: MSG_UINT8_IQ,
            flags: 20,
            sequence: 0,
            body: vec![255, 128],
        })
        .unwrap();
    let sample = source.pending.pop_front().unwrap();
    assert!((sample.re - 127.0 / 1280.0).abs() < 1.0e-7);
    assert_eq!(sample.im, 0.0);
}

#[test]
fn int16_iq_applies_the_message_digital_gain() {
    let mut source = queued_source(IqFormat::I16);
    let mut body = Vec::new();
    body.extend_from_slice(&16_384_i16.to_le_bytes());
    body.extend_from_slice(&(-16_384_i16).to_le_bytes());
    source
        .queue_iq(Message {
            ty: MSG_INT16_IQ,
            flags: 20,
            sequence: 0,
            body,
        })
        .unwrap();
    let sample = source.pending.pop_front().unwrap();
    assert!((sample.re - 0.05).abs() < 1.0e-7);
    assert!((sample.im + 0.05).abs() < 1.0e-7);
}

#[test]
fn malformed_iq_body_is_rejected_before_queueing() {
    let mut source = queued_source(IqFormat::I16);
    assert!(
        source
            .queue_iq(Message {
                ty: MSG_INT16_IQ,
                flags: 0,
                sequence: 0,
                body: vec![0, 0, 0],
            })
            .is_err()
    );
    assert!(source.pending.is_empty());
}

#[test]
fn gain_index_argument_is_raw_and_optional() {
    let configured = DeviceInfo::new(Backend::SpyServer, 0, "test")
        .with_args("host=radio,port=5555,gain_index=21");
    assert_eq!(
        SpyServerSource::configured_gain_index(&configured).unwrap(),
        Some(21)
    );

    let endpoint = DeviceInfo::new(Backend::SpyServer, 0, "test").with_args("sdr://radio:5555");
    assert_eq!(
        SpyServerSource::configured_gain_index(&endpoint).unwrap(),
        None
    );

    let malformed =
        DeviceInfo::new(Backend::SpyServer, 0, "test").with_args("host=radio,gain_index=high");
    assert!(SpyServerSource::configured_gain_index(&malformed).is_err());
}

#[test]
fn gain_index_requires_permission_and_reported_range() {
    let mut source = queued_source(IqFormat::I16);
    source.gain_index = Some(5);
    let wire = WireInfo {
        max_gain_index: 10,
        ..source.wire
    };
    let permitted = Sync {
        can_control: true,
        gain: 0,
        iq_freq: 421_387_500,
        min_iq_freq: 400_000_000,
        max_iq_freq: 450_000_000,
    };
    assert!(source.validate_gain_index(wire, permitted).is_ok());
    assert!(
        source
            .validate_gain_index(
                wire,
                Sync {
                    can_control: false,
                    ..permitted
                }
            )
            .is_err()
    );
    source.gain_index = Some(11);
    assert!(source.validate_gain_index(wire, permitted).is_err());
    source.gain_index = Some(0);
    assert!(
        source
            .validate_gain_index(
                WireInfo {
                    max_gain_index: 0,
                    ..wire
                },
                permitted
            )
            .is_err()
    );
}
