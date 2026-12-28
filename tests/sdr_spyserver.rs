// Ported from Rust-TETRA-Decoder 12780f6, tests/sdr_spyserver.rs.
//! SpyServer loopback integration tests.
//!
//! Each test serves the public SpyServer wire format from an ephemeral local
//! TCP listener. They exercise the exported `sdr::open`/`SdrSource` seam and
//! never contact a configured receiver.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use num_complex::Complex;
use tetra::sdr::{self, Backend, DeviceInfo, SampleRateSupport};

const PROTOCOL: u32 = (2 << 24) | 1700;
const CMD_HELLO: u32 = 0;
const CMD_SET_SETTING: u32 = 2;
const CMD_PING: u32 = 3;
const SET_STREAMING: u32 = 1;
const MSG_DEVICE_INFO: u32 = 0;
const MSG_CLIENT_SYNC: u32 = 1;
const MSG_PONG: u32 = 2;
const MSG_INT16_IQ: u32 = 101;
const CENTER_HZ: u32 = 421_387_500;
const RETUNED_HZ: u32 = 421_412_500;

fn listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback listener");
    let port = listener.local_addr().expect("listener address").port();
    (listener, port)
}

fn endpoint(port: u16) -> DeviceInfo {
    DeviceInfo::new(Backend::SpyServer, 0, "test SpyServer")
        .with_args(format!("sdr://127.0.0.1:{port}"))
}

fn accept(listener: TcpListener) -> TcpStream {
    let (stream, _) = listener.accept().expect("accept loopback client");
    stream.set_nodelay(true).expect("disable Nagle");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("bound server read");
    stream
}

fn read_command(stream: &mut TcpStream) -> (u32, Vec<u8>) {
    let mut header = [0_u8; 8];
    stream.read_exact(&mut header).expect("read command header");
    let command = u32::from_le_bytes(header[..4].try_into().expect("command type"));
    let size = u32::from_le_bytes(header[4..].try_into().expect("command size")) as usize;
    assert!(size <= 256, "command body exceeds protocol bound: {size}");
    let mut body = vec![0; size];
    stream.read_exact(&mut body).expect("read command body");
    (command, body)
}

fn setting(body: &[u8]) -> (u32, u32) {
    assert_eq!(body.len(), 8, "setting target is two u32 values");
    (
        u32::from_le_bytes(body[..4].try_into().expect("setting id")),
        u32::from_le_bytes(body[4..].try_into().expect("setting value")),
    )
}

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

fn device_info() -> Vec<u8> {
    device_info_with_max_gain(0)
}

fn device_info_with_max_gain(max_gain_index: u32) -> Vec<u8> {
    // SpyServerDeviceInfo, exactly the twelve u32 fields in the public header.
    words(&[
        1,              // Airspy One
        0x1234_5678,    // device serial
        10_000_000,     // maximum sample rate
        8_000_000,      // maximum analogue bandwidth; not a sample-rate cap
        3,              // decimation stages, inclusive endpoint
        0,              // gain-stage count
        max_gain_index, // maximum raw server gain index
        400_000_000,    // minimum device frequency
        450_000_000,    // maximum device frequency
        12,             // ADC resolution
        1,              // minimum IQ decimation
        2,              // forced Int16 IQ
    ])
}

fn sync(iq_frequency: u32) -> Vec<u8> {
    // SpyServerClientSync's documented nine-word prefix. Recent real servers
    // append one unknown-compatible word, so the loopback uses that 40-byte
    // form and requires the client to retain the documented prefix offsets.
    // Control is available here; this transcript exercises acknowledgement.
    words(&[
        1,
        0,
        CENTER_HZ,
        iq_frequency,
        iq_frequency,
        400_000_000,
        450_000_000,
        400_000_000,
        450_000_000,
        0, // observed extension; semantics are not published
    ])
}

fn int16_iq(samples: &[(i16, i16)]) -> Vec<u8> {
    let mut body = Vec::with_capacity(samples.len() * 4);
    for &(i, q) in samples {
        body.extend_from_slice(&i.to_le_bytes());
        body.extend_from_slice(&q.to_le_bytes());
    }
    body
}

fn message(message_type: u32, stream_type: u32, sequence: u32, body: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(20 + body.len());
    packet.extend_from_slice(&PROTOCOL.to_le_bytes());
    packet.extend_from_slice(&message_type.to_le_bytes());
    packet.extend_from_slice(&stream_type.to_le_bytes());
    packet.extend_from_slice(&sequence.to_le_bytes());
    packet.extend_from_slice(&(body.len() as u32).to_le_bytes());
    packet.extend_from_slice(body);
    packet
}

fn write_fragmented(stream: &mut TcpStream, packet: &[u8]) {
    let boundaries = [3, 11, 20];
    let mut start = 0;
    for end in boundaries.into_iter().chain(std::iter::once(packet.len())) {
        if end > start && start < packet.len() {
            stream
                .write_all(&packet[start..end.min(packet.len())])
                .expect("write packet fragment");
            stream.flush().expect("flush packet fragment");
            start = end;
        }
    }
}

fn send_handshake_at(stream: &mut TcpStream, iq_frequency: u32) {
    let (command, body) = read_command(stream);
    assert_eq!(command, CMD_HELLO, "client starts with HELLO");
    assert!(body.len() >= 4, "HELLO includes protocol version");
    assert_eq!(
        u32::from_le_bytes(body[..4].try_into().expect("HELLO protocol")),
        PROTOCOL
    );
    write_fragmented(stream, &message(MSG_DEVICE_INFO, 0, 1, &device_info()));
    write_fragmented(stream, &message(MSG_CLIENT_SYNC, 0, 2, &sync(iq_frequency)));
}

fn send_handshake(stream: &mut TcpStream) {
    send_handshake_at(stream, CENTER_HZ);
}

fn send_handshake_with_gain(stream: &mut TcpStream, max_gain_index: u32) {
    let (command, body) = read_command(stream);
    assert_eq!(command, CMD_HELLO, "client starts with HELLO");
    assert!(body.len() >= 4, "HELLO includes protocol version");
    write_fragmented(
        stream,
        &message(
            MSG_DEVICE_INFO,
            0,
            1,
            &device_info_with_max_gain(max_gain_index),
        ),
    );
    write_fragmented(stream, &message(MSG_CLIENT_SYNC, 0, 2, &sync(CENTER_HZ)));
}

fn wait_for_stream_enabled(stream: &mut TcpStream) {
    for _ in 0..8 {
        let (command, body) = read_command(stream);
        if command == CMD_SET_SETTING {
            let (target, value) = setting(&body);
            if target == SET_STREAMING && value == 1 {
                return;
            }
        }
    }
    panic!("client did not enable IQ streaming within its bounded setup transcript");
}

fn assert_configured_gain_then_stream(stream: &mut TcpStream, gain_index: u32) {
    let mut saw_gain = false;
    for _ in 0..8 {
        let (command, body) = read_command(stream);
        if command != CMD_SET_SETTING {
            continue;
        }
        let (target, value) = setting(&body);
        if target == 2 {
            assert_eq!(value, gain_index, "raw gain index is preserved on wire");
            saw_gain = true;
        }
        if target == SET_STREAMING && value == 1 {
            assert!(saw_gain, "gain is configured before streaming starts");
            return;
        }
    }
    panic!("client did not configure raw gain and start streaming");
}

fn assert_sample(actual: Complex<f32>, re: f32, im: f32) {
    const EPSILON: f32 = 1.0e-6;
    assert!(
        (actual.re - re).abs() <= EPSILON && (actual.im - im).abs() <= EPSILON,
        "expected {re} + j{im}, got {actual}"
    );
}

#[test]
fn fragmented_handshake_normalizes_int16_and_preserves_message_leftovers() {
    let (listener, port) = listener();
    let server = thread::spawn(move || {
        let mut stream = accept(listener);
        send_handshake(&mut stream);
        wait_for_stream_enabled(&mut stream);
        // One wire body has three samples while the first caller buffer holds
        // two. The third must stay queued for the next public `read` call.
        let iq = int16_iq(&[(16_384, -16_384), (-32_768, 32_767), (0, 8_192)]);
        stream
            .write_all(&message(MSG_INT16_IQ, 1, 3, &iq))
            .expect("write Int16 IQ");
        stream.flush().expect("flush Int16 IQ");
    });

    let mut source = sdr::open(&endpoint(port)).expect("open loopback SpyServer");
    assert_eq!(source.backend(), Backend::SpyServer);
    assert_eq!(source.center_freq(), u64::from(CENTER_HZ));
    assert!(matches!(
        &source.capabilities().sample_rates,
        SampleRateSupport::Discrete(rates) if rates.as_slice() == [1_250_000, 2_500_000, 5_000_000]
    ));

    source.start_stream().expect("start stream");
    let mut first = [Complex::new(99.0, 99.0); 2];
    assert_eq!(source.read(&mut first).expect("read first IQ"), 2);
    assert_sample(first[0], 0.5, -0.5);
    assert_sample(first[1], -1.0, 32_767.0 / 32_768.0);

    let mut second = [Complex::new(99.0, 99.0); 2];
    assert_eq!(source.read(&mut second).expect("read queued IQ"), 1);
    assert_sample(second[0], 0.0, 0.25);
    assert_eq!(
        second[1],
        Complex::new(99.0, 99.0),
        "short read preserves tail"
    );
    source.stop().expect("stop stream");
    server.join().expect("server thread");
}

#[test]
fn retune_discards_iq_before_the_matching_client_sync() {
    let (listener, port) = listener();
    let server = thread::spawn(move || {
        let mut stream = accept(listener);
        send_handshake(&mut stream);
        wait_for_stream_enabled(&mut stream);

        stream
            .write_all(&message(MSG_INT16_IQ, 1, 3, &int16_iq(&[(1_024, -1_024)])))
            .expect("write initial IQ");
        stream.flush().expect("flush initial IQ");

        let (command, body) = read_command(&mut stream);
        assert_eq!(command, CMD_SET_SETTING, "retune is a setting command");
        assert_eq!(setting(&body), (101, RETUNED_HZ));
        let (command, body) = read_command(&mut stream);
        assert_eq!(command, CMD_PING, "retune probes for a readback fence");
        assert!(body.is_empty(), "PING has no protocol body");

        // These two old-frequency messages and the unrelated synchronization
        // event are already queued on TCP. Only samples after the matching
        // ClientSync may reach the caller.
        stream
            .write_all(&message(MSG_INT16_IQ, 1, 4, &int16_iq(&[(7_000, 7_000)])))
            .expect("write stale IQ before sync");
        stream
            .write_all(&message(MSG_CLIENT_SYNC, 0, 5, &sync(CENTER_HZ)))
            .expect("write nonmatching sync");
        stream
            .write_all(&message(MSG_INT16_IQ, 1, 6, &int16_iq(&[(6_000, 6_000)])))
            .expect("write stale IQ after wrong sync");
        stream
            .write_all(&message(MSG_CLIENT_SYNC, 0, 7, &sync(RETUNED_HZ)))
            .expect("write matching sync");
        stream
            .write_all(&message(MSG_INT16_IQ, 1, 8, &int16_iq(&[(2_048, -4_096)])))
            .expect("write retuned IQ");
        stream.flush().expect("flush retune transcript");
    });

    let mut source = sdr::open(&endpoint(port)).expect("open loopback SpyServer");
    source.start_stream().expect("start stream");
    let mut out = [Complex::new(0.0, 0.0); 1];
    assert_eq!(source.read(&mut out).expect("read initial IQ"), 1);
    assert_sample(out[0], 1_024.0 / 32_768.0, -1_024.0 / 32_768.0);

    source
        .set_center_freq(u64::from(RETUNED_HZ))
        .expect("retune after matching sync");
    assert_eq!(source.center_freq(), u64::from(RETUNED_HZ));
    assert_eq!(source.read(&mut out).expect("read retuned IQ"), 1);
    assert_sample(out[0], 2_048.0 / 32_768.0, -4_096.0 / 32_768.0);
    source.stop().expect("stop stream");
    server.join().expect("server thread");
}

#[test]
fn configured_gain_index_is_preserved_and_reapplied_on_reconnect() {
    let (listener, port) = listener();
    let server = thread::spawn(move || {
        let second_listener = listener.try_clone().expect("clone listener");
        let mut first = accept(listener);
        send_handshake_with_gain(&mut first, 21);
        assert_configured_gain_then_stream(&mut first, 7);
        let (command, body) = read_command(&mut first);
        assert_eq!(command, CMD_SET_SETTING, "stop is a setting command");
        assert_eq!(setting(&body), (SET_STREAMING, 0));

        let mut second = accept(second_listener);
        send_handshake_with_gain(&mut second, 21);
        assert_configured_gain_then_stream(&mut second, 7);
    });

    let raw_args = format!("host=127.0.0.1,port={port},gain_index=7");
    let info = DeviceInfo::new(Backend::SpyServer, 0, "test SpyServer").with_args(&raw_args);
    let mut source = sdr::open(&info).expect("open loopback SpyServer");
    assert_eq!(source.device().args.as_deref(), Some(raw_args.as_str()));
    source.start_stream().expect("start stream");
    source.stop().expect("stop stream");
    source.start_stream().expect("reconnect and restore stream");
    source.stop().expect("final stop stream");
    server.join().expect("server thread");
}

#[test]
fn pong_without_readback_restarts_the_iq_session_before_returning_samples() {
    let (listener, port) = listener();
    let server = thread::spawn(move || {
        let second_listener = listener.try_clone().expect("clone listener");
        let mut first = accept(listener);
        send_handshake(&mut first);
        wait_for_stream_enabled(&mut first);
        first
            .write_all(&message(MSG_INT16_IQ, 1, 3, &int16_iq(&[(1_024, -1_024)])))
            .expect("write initial IQ");
        first.flush().expect("flush initial IQ");

        let (command, body) = read_command(&mut first);
        assert_eq!(command, CMD_SET_SETTING, "retune is a setting command");
        assert_eq!(setting(&body), (101, RETUNED_HZ));
        let (command, body) = read_command(&mut first);
        assert_eq!(command, CMD_PING, "retune probes for a readback fence");
        assert!(body.is_empty(), "PING has no protocol body");
        first
            .write_all(&message(MSG_INT16_IQ, 1, 4, &int16_iq(&[(7_000, 7_000)])))
            .expect("write stale IQ before PONG");
        first
            .write_all(&message(MSG_PONG, 0, 5, &[]))
            .expect("write uncorrelated PONG");
        first.flush().expect("flush fallback transcript");

        let mut second = accept(second_listener);
        send_handshake_at(&mut second, RETUNED_HZ);
        wait_for_stream_enabled(&mut second);
        second
            .write_all(&message(MSG_INT16_IQ, 1, 3, &int16_iq(&[(2_048, -4_096)])))
            .expect("write fresh-session IQ");
        second.flush().expect("flush fresh-session IQ");
    });

    let mut source = sdr::open(&endpoint(port)).expect("open loopback SpyServer");
    source.start_stream().expect("start stream");
    let mut out = [Complex::new(0.0, 0.0); 1];
    assert_eq!(source.read(&mut out).expect("read initial IQ"), 1);
    assert_sample(out[0], 1_024.0 / 32_768.0, -1_024.0 / 32_768.0);

    source
        .set_center_freq(u64::from(RETUNED_HZ))
        .expect("retune through fresh session");
    assert_eq!(source.center_freq(), u64::from(RETUNED_HZ));
    assert_eq!(source.read(&mut out).expect("read fresh-session IQ"), 1);
    assert_sample(out[0], 2_048.0 / 32_768.0, -4_096.0 / 32_768.0);
    source.stop().expect("stop stream");
    server.join().expect("server thread");
}

#[test]
fn a_jump_in_the_message_numbers_is_a_gap_before_that_block() {
    let (listener, port) = listener();
    let server = thread::spawn(move || {
        let mut stream = accept(listener);
        send_handshake(&mut stream);
        wait_for_stream_enabled(&mut stream);
        // Numbers 5 and 6 never arrive. 8 is no block of samples, and no loss.
        for (kind, number) in [
            (MSG_INT16_IQ, 3),
            (MSG_INT16_IQ, 4),
            (MSG_INT16_IQ, 7),
            (MSG_CLIENT_SYNC, 8),
            (MSG_INT16_IQ, 9),
        ] {
            let body = if kind == MSG_INT16_IQ {
                int16_iq(&[(number as i16, 0); 10])
            } else {
                sync(CENTER_HZ)
            };
            stream
                .write_all(&message(kind, 1, number, &body))
                .expect("write message");
        }
        stream.flush().expect("flush messages");
    });
    let mut source = sdr::open(&endpoint(port)).expect("open loopback SpyServer");
    source.start_stream().expect("start stream");
    let mut out = [Complex::new(0.0, 0.0); 10];
    let mut lost = Vec::new();
    for _ in 0..4 {
        assert_eq!(source.read(&mut out).expect("read"), 10);
        lost.push(source.lost_samples());
    }
    assert_eq!(lost, [0, 0, 20, 20]);
    server.join().expect("server thread");
}
