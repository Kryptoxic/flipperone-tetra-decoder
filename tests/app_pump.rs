//! The read thread: whole blocks, honest numbers, and a device that is always given back.

mod support;

use std::io::Read;
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use support::scratch::Scratch;
use support::source::{Scripted, Step};
use tetra::app::pump::{Block, Pump, PumpConfig, Received, Receiver};
use tetra::error::SdrError;
use tetra::sdr::claim::Claim;

/// The scripted receiver runs at 1 Msps, so a block of 1 ms has 1 000 samples.
fn start(source: Scripted, queue_blocks: usize) -> Pump {
    let config = PumpConfig {
        block_ms: 1,
        queue_blocks,
    };
    Pump::start(Receiver::new(Box::new(source), None), config).expect("start")
}

fn block(pump: &Pump) -> Block {
    match pump.recv() {
        Received::Block(block) => block,
        other => panic!("expected a block, got {other:?}"),
    }
}

/// Every sample carries its number, so a block can be checked against what it says.
fn check(block: &Block) {
    for (index, sample) in block.samples.iter().enumerate() {
        assert_eq!(sample.re as u64, block.first + index as u64);
    }
}

#[test]
fn reads_of_any_length_become_whole_blocks() {
    let steps = [1, 999, 700, 700, 700, 5_000, 400].map(Step::Give);
    let pump = start(Scripted::new(steps).recording(), 2);
    for number in 0..8 {
        let block = block(&pump);
        assert_eq!((block.first, block.lost), (number * 1_000, 0));
        assert_eq!(block.samples.len(), 1_000);
        check(&block);
    }
    // 500 are left, which is no block.
    assert!(matches!(pump.recv(), Received::End));
    assert!(matches!(pump.recv(), Received::End), "and it stays so");
}

#[test]
fn a_gap_is_marked_at_its_block_and_the_numbers_go_on() {
    let steps = [
        Step::Give(1_000),
        Step::Lose(77),
        Step::Give(1_300),
        // In the middle of a block: the 300 before it are given up.
        Step::Lose(50),
        Step::Give(2_000),
    ];
    let pump = start(Scripted::new(steps).recording(), 2);
    let mut got = Vec::new();
    while let Received::Block(block) = pump.recv() {
        check(&block);
        got.push((block.first, block.lost));
    }
    assert_eq!(got, [(0, 0), (1_077, 77), (2_427, 350), (3_427, 0)]);
    assert_eq!(pump.stats().lost_samples, 427);
    assert_eq!(pump.stats().dropped_blocks, 0);
}

#[test]
fn a_late_consumer_loses_the_oldest_blocks_and_is_told() {
    let (go, wait) = channel();
    let source = Scripted::new([
        Step::Give(1_000),
        Step::Lose(10),
        Step::Give(9_000),
        Step::Wait(wait),
    ]);
    let pump = start(source, 3);
    // Ten blocks are read, three can wait. Nobody takes one before all are there.
    while pump.stats().dropped_blocks < 7 {
        thread::yield_now();
    }
    let first = block(&pump);
    check(&first);
    assert_eq!((first.first, first.lost), (7_010, 7_010));
    assert_eq!(block(&pump).lost, 0);
    assert_eq!(block(&pump).first, 9_010);
    go.send(()).expect("the pump is there");
    assert!(matches!(pump.recv(), Received::End));
    assert_eq!(pump.stats().dropped_blocks, 7);
    assert_eq!(pump.stats().lost_samples, 7_010);
}

#[test]
fn a_recording_waits_for_a_late_consumer() {
    let pump = start(Scripted::new([Step::Give(50_000)]).recording(), 2);
    let mut blocks = 0;
    while let Received::Block(block) = pump.recv() {
        assert_eq!(block.first, blocks * 1_000);
        blocks += 1;
        thread::yield_now();
    }
    assert_eq!(blocks, 50);
    assert_eq!(pump.stats().dropped_blocks, 0);
}

#[test]
fn buffers_are_used_again_but_never_while_somebody_holds_them() {
    let pump = start(Scripted::new([Step::Give(300_000)]).recording(), 2);
    let kept = block(&pump);
    let mut seen = std::collections::HashSet::new();
    while let Received::Block(block) = pump.recv() {
        check(&block);
        assert!(!Arc::ptr_eq(&block.samples, &kept.samples));
        seen.insert(Arc::as_ptr(&block.samples).cast::<()>());
    }
    check(&kept);
    assert!(seen.len() <= 6, "{} buffers for 299 blocks", seen.len());
}

#[test]
fn a_retune_marks_the_samples_that_may_still_be_old() {
    let (go, wait) = channel();
    let (go_on, wait_again) = channel();
    let mut source = Scripted::new([
        Step::Give(1_000),
        Step::Wait(wait),
        Step::Give(500),
        Step::Wait(wait_again),
        Step::Give(5_500),
    ])
    .recording();
    source.stale = Duration::from_millis(2);
    let pump = start(source, 10);
    assert!(block(&pump).settled);
    pump.set_center_freq(5);
    go.send(()).expect("send");
    go_on.send(()).expect("send");
    let mut blocks = Vec::new();
    while let Received::Block(block) = pump.recv() {
        blocks.push((block.center_hz, block.settled));
    }
    // Out of range: refused, reported once, and nothing changes.
    assert!(pump.take_refused().is_some());
    assert!(pump.take_refused().is_none());
    assert_eq!(blocks, [(390_000_000, true); 6]);

    let (go, wait) = channel();
    let mut source =
        Scripted::new([Step::Give(1_000), Step::Wait(wait), Step::Give(6_000)]).recording();
    source.stale = Duration::from_millis(2);
    let pump = start(source, 10);
    assert!(block(&pump).settled);
    pump.set_center_freq(400_000_000);
    go.send(()).expect("send");
    let mut blocks = Vec::new();
    while let Received::Block(block) = pump.recv() {
        blocks.push((block.center_hz, block.settled));
    }
    // The read that was under way belongs to the old frequency or to the unsettled time.
    let new = blocks
        .iter()
        .position(|b| b.0 == 400_000_000)
        .expect("retuned");
    assert!(new <= 1);
    assert_eq!(blocks[new..new + 2], [(400_000_000, false); 2]);
    assert!(blocks[new + 3..].iter().all(|b| *b == (400_000_000, true)));
}

#[test]
fn a_receiver_pulled_out_ends_in_unplugged_after_the_last_block() {
    let pump = start(Scripted::new([Step::Give(1_000), Step::Unplug]), 4);
    let _ = block(&pump);
    match pump.recv() {
        Received::Failed(error) => {
            assert!(
                matches!(error.sdr(), Some(SdrError::Unplugged(_))),
                "{error}"
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(pump.recv(), Received::End));
}

#[test]
fn every_way_out_stops_closes_and_gives_back_in_that_order() {
    let scratch = Scratch::new("order");
    for (name, last) in [
        ("end", None),
        ("unplugged", Some(Step::Unplug)),
        ("panic", Some(Step::Panic)),
        ("stop", Some(Step::Give(usize::MAX))),
    ] {
        let socket = scratch.path().join(name);
        let listener = UnixListener::bind(&socket).expect("bind");
        let source = Scripted::new([Step::Give(1_000)].into_iter().chain(last));
        let journal = Arc::clone(&source.journal);
        let theirs = Arc::clone(&journal);
        // flipctl: grants the claim, then waits for the connection to close.
        let flipctl = thread::spawn(move || {
            let (mut connection, _) = listener.accept().expect("accept");
            let mut request = [0; 1_024];
            let _ = connection.read(&mut request).expect("request");
            std::io::Write::write_all(&mut connection, b"HTTP/1.1 200 OK\r\n\r\n{}\n")
                .expect("grant");
            let mut rest = Vec::new();
            let _ = connection.read_to_end(&mut rest);
            theirs
                .lock()
                .expect("journal")
                .push("given back".to_owned());
        });
        let claim = Claim::usb_from(&socket, "1-1", Duration::ZERO).expect("claim");
        let receiver = Receiver::new(Box::new(source), Some(claim));
        let pump = Pump::start(
            receiver,
            PumpConfig {
                block_ms: 1,
                queue_blocks: 2,
            },
        )
        .expect("start");
        if name != "stop" {
            while matches!(pump.recv(), Received::Block(_)) {}
        }
        pump.stop();
        flipctl.join().expect("flipctl");
        assert_eq!(
            *journal.lock().expect("journal"),
            ["start", "stop", "close", "given back"],
            "{name}"
        );
    }
}

#[test]
fn a_rate_that_does_not_fit_milliseconds_is_refused() {
    let mut source = Scripted::new([]);
    tetra::sdr::SdrSource::set_sample_rate(&mut source, 2_000_500).expect("set");
    let error = Pump::start(Receiver::new(Box::new(source), None), PumpConfig::default())
        .expect_err("refused");
    assert!(
        matches!(error.sdr(), Some(SdrError::Unsupported(_))),
        "{error}"
    );
}
