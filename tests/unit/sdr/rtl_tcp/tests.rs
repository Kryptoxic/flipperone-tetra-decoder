use std::cell::Cell;
use std::io::Write;
use std::net::TcpListener;
use std::thread;

use super::*;

thread_local! {
    static TIME: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// 10 ms of samples.
const PIECE: usize = 20_480;

/// The server is this test. It sends what a dongle would have sent in the time that passes on a clock which
/// is also this test's.
#[test]
fn samples_that_never_come_are_noticed_and_counted_once() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("address").port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        stream
            .write_all(b"RTL0\0\0\0\x05\0\0\0\x1d")
            .expect("header");
        stream
    });
    let info = DeviceInfo::new(Backend::RtlTcp, 0, "test")
        .with_args(format!("host=127.0.0.1,port={port}"));
    let mut source = RtlTcpSource::open(&info).expect("open");
    let mut stream = server.join().expect("server");
    source.set_sample_rate(2_048_000).expect("rate");
    source.clock = || TIME.get();
    source.start_stream().expect("start");

    let mut out = vec![Complex::new(0.0, 0.0); PIECE];
    let mut piece = |source: &mut RtlTcpSource, after_ms: u64| {
        TIME.set(TIME.get() + Duration::from_millis(after_ms));
        stream.write_all(&[127; 2 * PIECE]).expect("send");
        let mut got = 0;
        while got < PIECE {
            got += source.read(&mut out[got..]).expect("read");
        }
    };
    for _ in 0..300 {
        piece(&mut source, 10);
    }
    // Late, but made good: the network was slow, and nothing is missing.
    piece(&mut source, 210);
    for _ in 0..20 {
        piece(&mut source, 0);
    }
    for _ in 0..300 {
        piece(&mut source, 10);
    }
    assert_eq!(source.lost_samples(), 0);

    // 300 ms that never come.
    piece(&mut source, 310);
    let mut noticed = None;
    for number in 0..500 {
        piece(&mut source, 10);
        if source.lost_samples() > 0 {
            noticed.get_or_insert(number);
        }
    }
    let lost = source.lost_samples() as f64 / 2_048_000.0;
    assert!((0.29..=0.301).contains(&lost), "{lost} s");
    assert!(
        noticed.is_some_and(|pieces| pieces <= 200),
        "after {noticed:?} pieces"
    );
}
