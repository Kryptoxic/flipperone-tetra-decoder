//! The program at work, from samples to events.

mod support;

use std::time::Duration;

use support::follow::{line, protocol};
use support::rng;
use support::source::{Scripted, Step};
use support::tunable::Tunable;
use support::tx::Modulator;
use support::tx::messages::{Channel, Resource, To, call, udata};
use support::tx::script::{Script, at};
use support::tx::stories::{self, MAIN_HZ, Story, main_carrier, set_up, tell};
use tetra::app::events::{Events, Next, Notice, channel};
use tetra::app::follow::Policy;
use tetra::app::live::{Command, Config, DeviceState, Event, Guard, Handle, Spectrum, start};
use tetra::app::pump::Receiver;
use tetra::app::scan::Range;
use tetra::decode::session;
use tetra::error::TetraEarError;
use tetra::sdr::Gain;
use tetra::store::settings::Chase;

/// The scripts as signals.
fn signals(carriers: &[Script], slots: usize) -> Vec<(u64, Modulator)> {
    let one = |(index, script): (usize, &Script)| {
        let downlink = script.downlink(slots, &mut rng(index as u64));
        (script.hz, Modulator::new(&downlink.bits))
    };
    carriers.iter().enumerate().map(one).collect()
}

fn samples(slots: usize) -> u64 {
    slots as u64 * 85_000 / 6 * u64::from(Tunable::RATE / 1_000) / 1_000
}

fn begin(source: Tunable, policy: Policy) -> (Handle, Events<Event>) {
    let config = Config {
        policy,
        ..Config::default()
    };
    start(Receiver::new(Box::new(source), None), config).expect("start")
}

/// Everything until the end, or until the receiver is gone.
fn all(events: &Events<Event>) -> Vec<Event> {
    let mut all = Vec::new();
    loop {
        match events.recv_timeout(Duration::from_secs(60)) {
            Next::Event(event) => {
                let is_last = matches!(
                    event,
                    Event::Device(DeviceState::Ended | DeviceState::Failed(_))
                );
                all.push(event);
                if is_last {
                    return all;
                }
            }
            Next::Nothing => panic!("nothing happens"),
            Next::Over => return all,
        }
    }
}

/// The next event. It does not take long.
fn soon(events: &Events<Event>) -> Event {
    match events.recv_timeout(Duration::from_secs(20)) {
        Next::Event(event) => event,
        other => panic!("{other:?}"),
    }
}

/// What was heard, without what is said about cells and slots.
fn told(events: &[Event]) -> Vec<String> {
    let mut lines = Vec::new();
    for event in events {
        if let Event::Heard { event, .. } = event
            && !matches!(
                event,
                session::Event::Slot { .. }
                    | session::Event::Cell(_)
                    | session::Event::CarrierFound { .. }
            )
        {
            lines.push(line(event));
        }
    }
    lines
}

fn play(story: &Story, events: usize) -> (Handle, Events<Event>) {
    let source = Tunable::new(signals(&story.carriers, story.slots))
        .recorded_at(390_450_000)
        .until(samples(story.slots));
    let config = Config {
        events,
        ..Config::default()
    };
    let (handle, events) = start(Receiver::new(Box::new(source), None), config).expect("start");
    handle.send(Command::Listen(0));
    (handle, events)
}

const MOVED: [&str; 4] = [
    "start #1 cc1 id 212 group 4711 from 1234567 talks 1234567 clear at 390.2125 s3 m10",
    "change #1 cc1 id 212 group 4711 from 1234567 talks 1234570 clear at 390.5125 s2 m20",
    "talk #1 1234570",
    "end #1 released",
];

#[test]
fn a_recording_is_followed_to_its_end() {
    let (_handle, events) = play(&stories::moved(), 1_024);
    let events = all(&events);
    assert_eq!(told(&events), MOVED);
    assert_eq!(events[0], Event::Device(DeviceState::Running));
    let stats = events.iter().rev().find_map(|event| match event {
        Event::Stats(stats) => Some(stats),
        _ => None,
    });
    let stats = stats.expect("figures at the end");
    assert_eq!(stats.lost_samples, 0);
    let known = stats.carriers.iter().filter(|c| c.cell.is_some());
    assert_eq!(known.count(), 2, "{stats:?}");
}

#[test]
fn every_story_is_told_the_same_from_samples_as_from_bits() {
    std::thread::scope(|scope| {
        for story in stories::all() {
            scope.spawn(move || {
                let (_handle, events) = play(&story, 1_024);
                let mut expected = protocol(&story.carriers, story.slots);
                expected.retain(|line| !line.starts_with("cell") && !line.starts_with("carrier"));
                assert_eq!(told(&all(&events)), expected, "{}", story.name);
            });
        }
    });
}

#[test]
fn a_watcher_that_sleeps_loses_no_call() {
    // Two events may wait. The program stands still until the watcher wakes up.
    let (_handle, events) = play(&stories::moved(), 2);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(told(&all(&events)), MOVED);
}

/// A call on the main carrier's cell that is sent to the carrier with this number at 25 kHz times
/// it above 300 MHz, and is released there.
fn far_call(number: u64) -> (Vec<Script>, usize) {
    let mut main = main_carrier();
    let mut far = stories::second_carrier();
    far.hz = 300_012_500 + number * 25_000;
    // The first cell is found and identified by then.
    set_up(
        &mut main,
        at(3, 2, 1),
        (212, 4711, 1_234_567),
        Channel::slot(2, number),
        20,
    );
    far.marker(at(3, 4, 2), 20).marker(at(7, 3, 2), 0);
    tell(&mut far, at(7, 1, 2), 4711, &call::release(212, 13));
    // Heard only by who is back on the main carrier.
    let status = Resource::to(To::Ssi(4711)).whole(&udata(&call::status(1_234_567, 40_000)));
    main.say(at(9, 5, 1), &[status]);
    (vec![main, far], at(10, 1, 1))
}

/// The tunings in between.
fn tunings(events: &[Event]) -> Vec<(u64, bool)> {
    let tuned = events.iter().filter_map(|event| match event {
        Event::Tuned {
            centre_hz,
            hears_main,
        } => Some((*centre_hz, *hears_main)),
        _ => None,
    });
    tuned.collect()
}

#[test]
fn the_radio_moves_to_receive_two_carriers_together() {
    // 600 kHz above the main carrier. The window is 800 kHz wide.
    let (carriers, slots) = far_call(3632);
    let source = Tunable::new(signals(&carriers, slots))
        .patient()
        .until(samples(slots));
    let (handle, events) = begin(source, Policy::default());
    handle.send(Command::Listen(MAIN_HZ));
    let events = all(&events);
    let expected = [
        "start #1 cc1 id 212 group 4711 from 1234567 talks 1234567 clear at 390.8125 s2 m20 \
         outside",
        "end #1 released",
        "message 1234567 to 4711: status 40000",
    ];
    assert_eq!(told(&events), expected);
    let tunings = tunings(&events);
    assert_eq!(tunings.len(), 2, "{tunings:?}");
    assert!(tunings.iter().all(|(_, hears_main)| *hears_main));
    let centre = tunings[1].0;
    assert!((390_425_000..=390_600_000).contains(&centre), "{centre}");
}

#[test]
fn the_radio_leaves_the_main_carrier_only_if_it_is_allowed_to() {
    // 1.2 MHz above the main carrier.
    let (carriers, slots) = far_call(3656);
    let signals = signals(&carriers, slots);
    let run = |policy| {
        let source = Tunable::new(signals.clone())
            .patient()
            .until(samples(slots));
        let (handle, events) = begin(source, policy);
        handle.send(Command::Listen(MAIN_HZ));
        all(&events)
    };
    let (stays, leaves) = std::thread::scope(|scope| {
        let stays = scope.spawn(|| run(Policy::default()));
        let leaves = scope.spawn(|| {
            run(Policy {
                hold: Some(4711),
                chase: Chase::Held,
                ..Policy::default()
            })
        });
        (stays.join().expect("run"), leaves.join().expect("run"))
    });
    let home = MAIN_HZ + 31_250;
    assert_eq!(tunings(&stays), [(home, true)]);
    assert!(told(&stays)[0].ends_with("outside"), "it is reported");
    let away = 391_412_500 + 31_250;
    assert_eq!(
        tunings(&leaves),
        [(home, true), (away, false), (home, true)]
    );
    let lines = told(&leaves);
    assert_eq!(lines[1], "end #1 released", "{lines:?}");
    assert_eq!(lines[2], "message 1234567 to 4711: status 40000");
}

#[test]
fn a_scan_finds_the_cell_to_listen_to() {
    let story = stories::talkers();
    let source = Tunable::new(signals(&story.carriers, 800))
        .patient()
        .ppm(8.0);
    let (handle, events) = begin(source, Policy::default());
    handle.send(Command::Scan(Range {
        low_hz: 389_000_000,
        high_hz: 391_000_000,
    }));
    let survey = loop {
        match soon(&events) {
            Event::Scanned(survey) => break survey,
            Event::Device(DeviceState::Failed(why)) => panic!("{why}"),
            _ => {}
        }
    };
    assert!(survey.is_complete);
    assert_eq!(survey.stations.len(), 1);
    let main = survey.frequency_hz(&survey.stations[0]) as u64;
    assert_eq!(main, MAIN_HZ);
    handle.send(Command::Listen(main));
    // What the scan learnt about the receiver is still known.
    let stats = loop {
        if let Event::Stats(stats) = soon(&events) {
            break stats;
        }
    };
    assert!((stats.ppm.expect("known") + 8.0).abs() < 0.5, "{stats:?}");
    assert!((stats.carriers[0].hz - MAIN_HZ as f64).abs() < 100.0);
    // A new task ends the one before at once.
    handle.send(Command::Scan(Range {
        low_hz: 380_000_000,
        high_hz: 400_000_000,
    }));
    handle.send(Command::Rest);
    loop {
        if let Event::Scanned(survey) = soon(&events) {
            assert!(!survey.is_complete);
            break;
        }
    }
    handle.stop();
    while events.recv().is_some() {}
}

#[test]
fn what_the_receiver_refuses_is_told_and_does_no_harm() {
    let backwards = Command::Scan(Range {
        low_hz: 391_000_000,
        high_hz: 390_000_000,
    });
    let nowhere = Command::Listen(5_000_000_000);
    let wait = |events: &Events<Event>| loop {
        match events.recv_timeout(Duration::from_secs(20)) {
            Next::Event(Event::Device(DeviceState::Refused(why))) => return Some(why),
            Next::Event(Event::Tuned { hears_main, .. }) => {
                assert!(hears_main);
                return None;
            }
            Next::Event(Event::Device(DeviceState::Failed(why))) => panic!("{why}"),
            Next::Event(_) => {}
            other => panic!("{other:?}"),
        }
    };
    let source = Tunable::new(Vec::new()).patient();
    let (handle, events) = begin(source, Policy::default());
    handle.send(nowhere.clone());
    assert!(wait(&events).expect("refused").contains("out of range"));
    handle.send(backwards.clone());
    assert!(wait(&events).expect("refused").contains("no width"));
    handle.send(Command::Listen(MAIN_HZ));
    assert_eq!(wait(&events), None);
    // All at once. What was refused before is not taken for an answer to what is asked now.
    handle.send(nowhere);
    handle.send(backwards);
    handle.send(Command::Listen(MAIN_HZ));
    while wait(&events).is_some() {}
}

#[test]
fn a_receiver_that_panics_is_a_failure_and_not_the_end() {
    let source = Scripted::new([Step::Give(20_000), Step::Panic]);
    let journal = source.journal.clone();
    let config = Config::default();
    let receiver = Receiver::new(Box::new(source), None);
    let (handle, events) = start(receiver, config).expect("start");
    handle.send(Command::Gain(Gain::Auto));
    handle.send(Command::Listen(390_000_000));
    let events_so_far = all(&events);
    let last = events_so_far.last().expect("an event");
    assert!(
        matches!(last, Event::Device(DeviceState::Failed(_))),
        "{last:?}"
    );
    assert_eq!(
        journal.lock().unwrap().last().map(String::as_str),
        Some("close")
    );
    // Later commands are answered as well.
    handle.send(Command::Listen(390_000_000));
    assert!(matches!(
        events.recv(),
        Some(Event::Device(DeviceState::Failed(_)))
    ));
    drop(handle);
    assert_eq!(events.recv(), None);
}

#[test]
fn a_decoder_may_panic_three_times() {
    let mut guard = Guard::new(3);
    assert_eq!(guard.run(|| Ok(1)).unwrap(), Some(1));
    for _ in 0..3 {
        assert_eq!(
            guard.run(|| -> Result<(), _> { panic!("a bug") }).unwrap(),
            None
        );
        assert_eq!(guard.run(|| Ok(1)).unwrap(), Some(1));
    }
    let error = guard
        .run(|| -> Result<(), _> { panic!("a {}", "bug") })
        .expect_err("enough");
    assert!(error.to_string().contains("a bug"), "{error}");
    let error = guard.run(|| -> Result<(), _> { Err(TetraEarError::invalid("x")) });
    assert!(error.is_err());
}

// The channel.

#[derive(Debug, PartialEq)]
enum Note {
    Kept(u32),
    Newest(u32),
}

impl Notice for Note {
    fn replaces(&self) -> Option<u8> {
        matches!(self, Self::Newest(_)).then_some(0)
    }
}

#[test]
fn only_the_newest_of_what_may_be_missed_waits() {
    let (sender, events) = channel(2);
    for n in 0..1_000 {
        sender.send(Note::Newest(n));
    }
    sender.send(Note::Kept(1));
    sender.send(Note::Newest(1_000));
    sender.send(Note::Kept(2));
    assert_eq!(events.recv(), Some(Note::Kept(1)));
    assert_eq!(events.recv(), Some(Note::Newest(1_000)));
    assert_eq!(events.recv(), Some(Note::Kept(2)));
    assert_eq!(events.try_recv(), Next::Nothing);
    drop(sender);
    assert_eq!(events.try_recv(), Next::Over);
}

#[test]
fn a_full_channel_makes_the_sender_wait_and_loses_nothing() {
    let (sender, events) = channel(3);
    let (told, done) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        for n in 0..100 {
            sender.send(Note::Kept(n));
            told.send(n).expect("the test is there");
        }
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(done.try_iter().count(), 3, "it waits");
    for n in 0..100 {
        assert_eq!(events.recv(), Some(Note::Kept(n)));
    }
    assert_eq!(events.recv(), None);
    worker.join().expect("worker");
}

#[test]
fn nobody_waits_for_ever() {
    // Released: what does not fit is dropped, and the end is seen all the same.
    let (sender, events) = channel(1);
    let release = sender.release();
    let worker = std::thread::spawn(move || {
        for n in 0..5 {
            sender.send(Note::Kept(n));
        }
    });
    release.release();
    worker.join().expect("worker");
    assert_eq!(events.recv(), Some(Note::Kept(0)));
    assert_eq!(events.recv(), None);
    // Nobody watches.
    let (sender, events) = channel(1);
    let worker = std::thread::spawn(move || {
        for n in 0..5 {
            sender.send(Note::Kept(n));
        }
    });
    drop(events);
    worker.join().expect("worker");
}

#[test]
fn the_spectrum_is_what_may_be_missed() {
    let spectrum = Event::Spectrum(Spectrum {
        centre_hz: 0,
        power: Vec::new(),
    });
    assert!(spectrum.replaces().is_some());
    assert!(Event::Restarted.replaces().is_none());
    assert!(Event::Device(DeviceState::Ended).replaces().is_none());
}
