//! Stopping. In a program of its own, because it counts threads.

mod support;

use std::time::{Duration, Instant};

use support::rng;
use support::tunable::Tunable;
use support::tx::Modulator;
use support::tx::stories::{MAIN_HZ, main_carrier};
use tetra::app::events::Next;
use tetra::app::live::{Command, Config, DeviceState, Event, start};
use tetra::app::pump::Receiver;
use tetra::app::scan::Range;

/// The names of this program's threads.
fn threads() -> Vec<String> {
    let tasks = std::fs::read_dir("/proc/self/task").expect("Linux");
    tasks
        .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("comm")).ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| name == "receiver" || name == "decoder")
        .collect()
}

#[test]
fn stopping_takes_no_time_and_leaves_nothing_behind() {
    let signal = Modulator::new(&main_carrier().downlink(400, &mut rng(1)).bits);
    let range = Range {
        low_hz: 380_000_000,
        high_hz: 400_000_000,
    };
    // What it does, whether anybody watches meanwhile, and after what the receiver is pulled out.
    let cases = [
        ("nothing", None, true, None),
        ("resting", Some(Command::Rest), true, None),
        ("scanning", Some(Command::Scan(range)), true, None),
        ("listening", Some(Command::Listen(MAIN_HZ)), true, None),
        (
            "listening unwatched",
            Some(Command::Listen(MAIN_HZ)),
            false,
            None,
        ),
        (
            "unplugged",
            Some(Command::Listen(MAIN_HZ)),
            true,
            Some(300_000),
        ),
    ];
    for (name, command, watched, unplugged) in cases {
        let mut source = Tunable::new(vec![(MAIN_HZ, signal.clone())]);
        if let Some(after) = unplugged {
            source = source.until(after);
        }
        let journal = source.journal.clone();
        let config = Config {
            events: if watched { 1_024 } else { 1 },
            ..Config::default()
        };
        let (handle, events) = start(Receiver::new(Box::new(source), None), config).unwrap();
        if let Some(command) = command {
            handle.send(command);
        }
        let until = Instant::now() + Duration::from_secs(1);
        let mut failed = false;
        while watched && Instant::now() < until {
            if let Next::Event(event) = events.recv_timeout(Duration::from_millis(50)) {
                failed |= matches!(event, Event::Device(DeviceState::Failed(_)));
            }
        }
        std::thread::sleep(until.saturating_duration_since(Instant::now()));
        assert_eq!(failed, unplugged.is_some(), "{name}");
        assert!(!threads().is_empty(), "{name}: it is running");

        let before = Instant::now();
        handle.stop();
        let took = before.elapsed();
        println!("{name}: {took:?}");
        assert!(took < Duration::from_millis(500), "{name}: {took:?}");
        assert_eq!(threads(), Vec::<String>::new(), "{name}");
        let journal = journal.lock().unwrap();
        assert_eq!(journal.last().map(String::as_str), Some("close"), "{name}");
        // The end is seen.
        while events.recv().is_some() {}
    }
}
