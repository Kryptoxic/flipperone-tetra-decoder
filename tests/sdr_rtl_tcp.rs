// Ported from Rust-TETRA-Decoder 12780f6, tests/sdr_rtl_tcp.rs.
//! RTL-TCP loopback integration tests.
//!
//! The server in every test binds an ephemeral `127.0.0.1` port.  It is a
//! protocol oracle, rather than a mock of the Rust implementation: wire bytes
//! below come from rtl_tcp's public protocol (an `RTL0` greeting followed by
//! five-byte, big-endian control messages).  No test contacts a configured or
//! real receiver.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use num_complex::Complex;
use tetra::error::TetraEarError;
use tetra::sdr::{self, Backend, DeviceInfo, Gain};

const HEADER: [u8; 12] = [
    b'R', b'T', b'L', b'0', // Magic.
    0, 0, 0, 5, // Rafael R820T tuner id; manual-gain table is therefore known.
    0, 0, 0, 29, // Gain-count field.
];
const DEFAULT_RATE_HZ: u32 = 2_048_000;

const CMD_SET_FREQUENCY: u8 = 0x01;
const CMD_SET_SAMPLE_RATE: u8 = 0x02;
const CMD_SET_GAIN_MODE: u8 = 0x03;
const CMD_SET_GAIN: u8 = 0x04;
const CMD_SET_PPM: u8 = 0x05;
const CMD_SET_BIAS_TEE: u8 = 0x0e;

fn listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback listener");
    let port = listener.local_addr().expect("listener address").port();
    (listener, port)
}

fn endpoint(port: u16) -> DeviceInfo {
    DeviceInfo::new(Backend::RtlTcp, 0, "test rtl_tcp server")
        .with_args(format!("host=127.0.0.1,port={port}"))
}

fn accept(listener: TcpListener) -> TcpStream {
    let (stream, _) = listener.accept().expect("accept loopback client");
    stream.set_nodelay(true).expect("disable Nagle");
    stream
}

fn write_fragmented_header(stream: &mut TcpStream) {
    for bytes in [&HEADER[..3], &HEADER[3..7], &HEADER[7..]] {
        stream.write_all(bytes).expect("write header fragment");
        stream.flush().expect("flush header fragment");
    }
}

fn read_commands(stream: &mut TcpStream, count: usize) -> Vec<(u8, u32)> {
    let mut bytes = vec![0_u8; count * 5];
    stream
        .read_exact(&mut bytes)
        .expect("read rtl_tcp commands");
    let (commands, remainder) = bytes.as_chunks::<5>();
    assert!(
        remainder.is_empty(),
        "command buffer has no partial command"
    );
    commands
        .iter()
        .map(|command| {
            (
                command[0],
                u32::from_be_bytes(command[1..].try_into().expect("four-byte parameter")),
            )
        })
        .collect()
}

fn assert_sample(actual: Complex<f32>, re: f32, im: f32) {
    const EPSILON: f32 = 1.0e-6;
    assert!(
        (actual.re - re).abs() <= EPSILON && (actual.im - im).abs() <= EPSILON,
        "expected {re} + j{im}, got {actual}"
    );
}

#[test]
fn loopback_open_writes_big_endian_controls_and_carries_odd_cu8_reads() {
    let (listener, port) = listener();
    let (continue_tx, continue_rx) = mpsc::sync_channel(0);
    let (commands_tx, commands_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let second_listener = listener.try_clone().expect("clone listener");
        let mut stream = accept(listener);
        write_fragmented_header(&mut stream);

        // `open` configures rate and AGC before returning.  Then the test
        // exercises retune, stopped-only rate change, manual gain, PPM, and
        // bias tee.  This reads the complete expected wire transcript.
        stream
            .write_all(&[0, 255, 128])
            .expect("write one sample plus I carry");
        stream.flush().expect("flush first sample fragment");
        continue_rx.recv().expect("release second sample byte");
        stream.write_all(&[64]).expect("complete carried sample");
        stream.flush().expect("flush second sample byte");

        let first_commands = read_commands(&mut stream, 3);
        let mut closed = [0_u8; 1];
        let _ = stream.read(&mut closed);

        let mut restarted = accept(second_listener);
        write_fragmented_header(&mut restarted);
        let second_commands = read_commands(&mut restarted, 6);
        commands_tx
            .send((first_commands, second_commands))
            .expect("return commands to test");
    });

    let mut source = sdr::open(&endpoint(port)).expect("open loopback RTL-TCP source");
    assert_eq!(source.backend(), Backend::RtlTcp);
    assert_eq!(source.sample_rate(), DEFAULT_RATE_HZ);
    assert_eq!(source.gain(), Gain::Auto);

    source.start_stream().expect("start");
    let mut samples = [Complex::new(99.0, 99.0); 2];
    assert_eq!(source.read(&mut samples).expect("first fragmented read"), 1);
    assert_sample(samples[0], -1.0, 1.0);
    assert_eq!(
        samples[1],
        Complex::new(99.0, 99.0),
        "short read touched tail"
    );

    continue_tx.send(()).expect("allow second read");
    assert_eq!(source.read(&mut samples).expect("carried read"), 1);
    assert_sample(samples[0], 1.0 / 255.0, -127.0 / 255.0);

    // Retuning is permitted while streaming, but reconfiguration of sampling
    // rate requires a stop.  The rejected operation must not emit a command.
    source
        .set_center_freq(392_500_000)
        .expect("retune running source");
    assert!(source.set_sample_rate(1_800_000).is_err());
    source.stop().expect("stop");
    source
        .set_sample_rate(1_800_000)
        .expect("change rate after stop");
    source.set_gain(Gain::Db(20.0)).expect("manual gain");
    assert_eq!(source.gain(), Gain::Db(19.7));
    source.set_freq_correction_ppm(-12).expect("ppm");
    source.set_bias_tee(true).expect("bias tee");
    source.start_stream().expect("restart with cached controls");
    source.stop().expect("final stop");

    let (first_commands, second_commands) = commands_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("complete protocol transcript");
    assert_eq!(
        first_commands,
        vec![
            (CMD_SET_SAMPLE_RATE, DEFAULT_RATE_HZ),
            (CMD_SET_GAIN_MODE, 0),
            (CMD_SET_FREQUENCY, 392_500_000),
        ]
    );
    assert_eq!(
        second_commands,
        vec![
            (CMD_SET_SAMPLE_RATE, 1_800_000),
            (CMD_SET_GAIN_MODE, 1),
            (CMD_SET_GAIN, 197), // 20 dB snaps to the R820T table's 19.7 dB.
            (CMD_SET_FREQUENCY, 392_500_000),
            (CMD_SET_PPM, u32::MAX - 11), // -12 as the protocol's u32 bits.
            (CMD_SET_BIAS_TEE, 1),
        ]
    );
    server.join().expect("server thread");
}

#[test]
fn retune_discards_the_other_half_of_a_stale_odd_cu8_pair() {
    let (eof_listener, port) = listener();
    let server = thread::spawn(move || {
        let mut stream = accept(eof_listener);
        write_fragmented_header(&mut stream);
        let _startup = read_commands(&mut stream, 2);
        // One complete sample, then an I byte from an old tuning. The peer
        // sends its corresponding Q byte only after it has received the
        // retune command, followed by one whole sample from the new tuning.
        stream
            .write_all(&[0, 255, 128])
            .expect("write old sample and partial pair");
        stream.flush().expect("flush old partial pair");
        assert_eq!(
            read_commands(&mut stream, 1),
            vec![(CMD_SET_FREQUENCY, 392_500_000)]
        );
        stream
            .write_all(&[64, 0, 255])
            .expect("write stale Q then newly aligned sample");
        stream.flush().expect("flush retuned bytes");
    });

    let mut source = sdr::open(&endpoint(port)).expect("open source");
    source.start_stream().expect("start");
    let mut out = [Complex::new(0.0, 0.0); 1];
    assert_eq!(source.read(&mut out).expect("old sample"), 1);
    assert_sample(out[0], -1.0, 1.0);
    source
        .set_center_freq(392_500_000)
        .expect("retune across partial pair");
    assert_eq!(source.read(&mut out).expect("retuned sample"), 1);
    assert_sample(out[0], -1.0, 1.0);
    source.stop().expect("stop");
    server.join().expect("server thread");
}

#[test]
fn stop_then_restart_reconnects_and_discards_a_staged_odd_cu8_pair() {
    let (listener, port) = listener();
    let server = thread::spawn(move || {
        let second_listener = listener.try_clone().expect("clone listener");
        let mut first = accept(listener);
        write_fragmented_header(&mut first);
        assert_eq!(
            read_commands(&mut first, 2),
            vec![
                (CMD_SET_SAMPLE_RATE, DEFAULT_RATE_HZ),
                (CMD_SET_GAIN_MODE, 0)
            ]
        );
        first
            .write_all(&[0, 255, 128])
            .expect("write old sample and partial pair");
        first.flush().expect("flush old partial pair");
        let mut closed = [0_u8; 1];
        match first.read(&mut closed) {
            Ok(0) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::NotConnected
                ) => {}
            Ok(count) => panic!("first connection sent unexpected {count} byte(s) before restart"),
            Err(error) => panic!("first connection did not close cleanly: {error}"),
        }

        let mut second = accept(second_listener);
        write_fragmented_header(&mut second);
        assert_eq!(
            read_commands(&mut second, 2),
            vec![
                (CMD_SET_SAMPLE_RATE, DEFAULT_RATE_HZ),
                (CMD_SET_GAIN_MODE, 0)
            ]
        );
        second
            .write_all(&[0, 255])
            .expect("write clean restarted sample");
        second.flush().expect("flush restarted sample");
    });

    let mut source = sdr::open(&endpoint(port)).expect("open source");
    let mut empty = [];
    assert_eq!(source.read(&mut empty).expect("empty pre-start read"), 0);

    source.start_stream().expect("first start");
    let mut out = [Complex::new(0.0, 0.0); 1];
    assert_eq!(source.read(&mut out).expect("old sample"), 1);
    assert_sample(out[0], -1.0, 1.0);
    source.stop().expect("stop across partial pair");
    source.start_stream().expect("restart");
    assert_eq!(source.read(&mut out).expect("restarted sample"), 1);
    assert_sample(out[0], -1.0, 1.0);
    source.stop().expect("final stop");
    server.join().expect("server thread");
}

#[test]
fn valid_header_is_required_before_any_control_is_sent() {
    let (listener, port) = listener();
    let (read_tx, read_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut stream = accept(listener);
        stream
            .write_all(b"BAD!\0\0\0\x05\0\0\0\x1d")
            .expect("write invalid greeting");
        stream.flush().expect("flush invalid greeting");
        stream
            .set_read_timeout(Some(Duration::from_millis(250)))
            .expect("set read deadline");
        let mut byte = [0_u8; 1];
        let observed = match stream.read(&mut byte) {
            Ok(count) => count,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                0
            }
            Err(error) => panic!("unexpected client read error: {error}"),
        };
        read_tx.send(observed).expect("report client bytes");
    });

    let error = sdr::open(&endpoint(port)).expect_err("invalid RTL0 magic must fail");
    assert!(matches!(error, TetraEarError::Sdr(_)));
    assert!(error.to_string().to_ascii_lowercase().contains("rtl_tcp"));
    assert_eq!(read_rx.recv().expect("server observation"), 0);
    server.join().expect("server thread");
}

#[test]
fn truncated_header_is_a_clean_open_error() {
    let (listener, port) = listener();
    let server = thread::spawn(move || {
        let mut stream = accept(listener);
        stream.write_all(b"RTL0\0\0").expect("write short header");
        stream
            .shutdown(Shutdown::Both)
            .expect("close short header peer");
    });

    let error = sdr::open(&endpoint(port)).expect_err("short header must fail");
    assert!(matches!(error, TetraEarError::Sdr(_)));
    assert!(error.to_string().to_ascii_lowercase().contains("header"));
    server.join().expect("server thread");
}

#[test]
fn trickled_header_obeys_one_absolute_deadline() {
    let (listener, port) = listener();
    let server = thread::spawn(move || {
        let mut stream = accept(listener);
        // Seven 175 ms fragments exceed the one-second total deadline.  The
        // server need not keep a failed test alive by sending the rest.
        for byte in &HEADER[..7] {
            if stream.write_all(std::slice::from_ref(byte)).is_err() {
                break;
            }
            let _ = stream.flush();
            thread::sleep(Duration::from_millis(175));
        }
    });

    let started = Instant::now();
    let error = sdr::open(&endpoint(port)).expect_err("slow greeting must time out");
    let elapsed = started.elapsed();
    assert!(matches!(error, TetraEarError::Sdr(_)));
    assert!(
        elapsed < Duration::from_millis(1_500),
        "header deadline was extended by trickled bytes: {elapsed:?}"
    );
    server.join().expect("server thread");
}

#[test]
fn stream_eof_and_stall_are_errors_not_hardware_end_of_stream() {
    let (eof_listener, port) = listener();
    let server = thread::spawn(move || {
        let mut stream = accept(eof_listener);
        write_fragmented_header(&mut stream);
        let _commands = read_commands(&mut stream, 2);
        stream.shutdown(Shutdown::Both).expect("close stream peer");
    });

    let mut source = sdr::open(&endpoint(port)).expect("open valid source");
    source.start_stream().expect("start");
    let mut out = [Complex::new(0.0, 0.0); 1];
    let error = source
        .read(&mut out)
        .expect_err("remote EOF is a live-source error");
    assert!(matches!(error, TetraEarError::Sdr(_)));
    server.join().expect("server thread");

    let (listener, port) = listener();
    let (close_tx, close_rx) = mpsc::sync_channel(0);
    let server = thread::spawn(move || {
        let mut stream = accept(listener);
        write_fragmented_header(&mut stream);
        let _commands = read_commands(&mut stream, 2);
        close_rx.recv().expect("close stalled peer");
    });

    let mut source = sdr::open(&endpoint(port)).expect("open stalled source");
    source.start_stream().expect("start stalled source");
    let started = Instant::now();
    let error = source
        .read(&mut out)
        .expect_err("stalled stream must time out");
    assert!(matches!(error, TetraEarError::Sdr(_)));
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "read did not return after its finite network deadline"
    );
    close_tx.send(()).expect("release stalled server");
    server.join().expect("server thread");
}

#[test]
fn terminal_read_error_rejects_later_controls_until_stop_and_reconnect() {
    let (listener, port) = listener();
    let server = thread::spawn(move || {
        let second_listener = listener.try_clone().expect("clone listener");
        let mut failed = accept(listener);
        write_fragmented_header(&mut failed);
        let _startup = read_commands(&mut failed, 2);
        failed
            .shutdown(Shutdown::Both)
            .expect("close failed session");

        let mut recovered = accept(second_listener);
        write_fragmented_header(&mut recovered);
        assert_eq!(
            read_commands(&mut recovered, 2),
            vec![
                (CMD_SET_SAMPLE_RATE, DEFAULT_RATE_HZ),
                (CMD_SET_GAIN_MODE, 0)
            ]
        );
        recovered
            .write_all(&[0, 255])
            .expect("write recovered sample");
        recovered.flush().expect("flush recovered sample");
    });

    let mut source = sdr::open(&endpoint(port)).expect("open source");
    source.start_stream().expect("start failed session");
    let mut out = [Complex::new(0.0, 0.0); 1];
    assert!(source.read(&mut out).is_err(), "EOF poisons the session");
    assert!(
        source.set_center_freq(421_387_500).is_err(),
        "control after a terminal stream error must fail closed"
    );
    assert!(
        source.read(&mut out).is_err(),
        "a poisoned session must not turn a second read into a false EOF"
    );

    source.stop().expect("clear failed session");
    source
        .start_stream()
        .expect("reconnect after explicit stop");
    assert_eq!(source.read(&mut out).expect("recovered sample"), 1);
    assert_sample(out[0], -1.0, 1.0);
    source.stop().expect("final stop");
    server.join().expect("server thread");
}

#[test]
fn malformed_endpoint_arguments_fail_without_opening_a_socket() {
    for args in ["host=,port=1234", "host=127.0.0.1,port=not-a-port"] {
        let info = DeviceInfo::new(Backend::RtlTcp, 0, "invalid endpoint").with_args(args);
        let error = sdr::open(&info).expect_err(args);
        assert!(matches!(error, TetraEarError::Sdr(_)));
    }
}

#[test]
fn rtl_tcp_is_named_not_enumerated_and_enumeration_never_connects() {
    let (listener, port) = listener();
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    assert!(sdr::enumerate_backend(Backend::RtlTcp).is_empty());
    thread::sleep(Duration::from_millis(50));
    match listener.accept() {
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
        Ok(_) => panic!("RTL-TCP enumeration unexpectedly opened the loopback listener on {port}"),
        Err(error) => panic!("unexpected listener error: {error}"),
    }
}
