//! Looking after a receiver: finding it, losing it, resting it, and what is kept.

mod support;

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use support::panel;
use support::rng;
use support::scratch::Scratch;
use support::tunable::Tunable;
use support::tx::Modulator;
use support::tx::messages::{Channel, Resource, To, call, short};
use support::tx::script::{Script, at};
use support::tx::stories::{self, MAIN_HZ, main_carrier, set_up};
use tetra::app::board::{Board, Filter, Offer, Radio, Settings, Task, Trouble, What};
use tetra::app::pump::Receiver;
use tetra::app::station::{Config, Order, Shelf, Station, Unused, search_order};
use tetra::error::{Result, TetraEarError};
use tetra::store::settings::{self, Band};
use tetra::ui::model::Key;
use tetra::ui::model::live::LivePage;
use tetra::ui::model::spectrum::SpectrumPage;
use tetra::ui::nav::{Effect, Nav};

/// What happens when a receiver is opened.
#[derive(Clone)]
enum Outcome {
    Works,
    /// Pulled out after so many samples.
    Until(u64),
    Refused,
    Takes(Duration),
}

/// A USB port that a test plugs things into.
#[derive(Clone)]
struct Port {
    is_plugged: Arc<Mutex<bool>>,
    outcomes: Arc<Mutex<VecDeque<Outcome>>>,
    opened: Arc<AtomicUsize>,
    signals: Vec<(u64, Modulator)>,
}

impl Port {
    /// The outcomes come one after the other, and the last one stays.
    fn new(is_plugged: bool, scripts: &[Script], slots: usize, outcomes: &[Outcome]) -> Self {
        let signal = |script: &Script| {
            let bits = script.downlink(slots, &mut rng(3)).bits;
            (script.hz, Modulator::new(&bits))
        };
        Self {
            is_plugged: Arc::new(Mutex::new(is_plugged)),
            outcomes: Arc::new(Mutex::new(outcomes.iter().cloned().collect())),
            opened: Arc::default(),
            signals: scripts.iter().map(signal).collect(),
        }
    }

    fn plug(&self, is_plugged: bool) {
        *self.is_plugged.lock().expect("port") = is_plugged;
    }

    fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }
}

impl Shelf for Port {
    fn offers(&mut self) -> Result<Vec<Offer>> {
        let offer = Offer {
            key: "Test 1".to_owned(),
            name: "Test".to_owned(),
            port: "1-1".to_owned(),
            is_known: true,
            missing: None,
        };
        let is_plugged = *self.is_plugged.lock().expect("port");
        Ok(is_plugged.then_some(offer).into_iter().collect())
    }

    fn open(&mut self, key: &str) -> Result<Receiver> {
        assert_eq!(key, "Test 1");
        self.opened.fetch_add(1, Ordering::SeqCst);
        let outcome = {
            let mut outcomes = self.outcomes.lock().expect("outcomes");
            if outcomes.len() > 1 {
                outcomes.pop_front()
            } else {
                outcomes.front().cloned()
            }
        };
        let source = Tunable::new(self.signals.clone())
            .rates(&[Tunable::RATE, 10_000_000])
            .patient();
        let source = match outcome.unwrap_or(Outcome::Works) {
            Outcome::Works => source,
            Outcome::Until(samples) => {
                // It is gone from the bus as well.
                self.plug(false);
                source.until(samples)
            }
            Outcome::Refused => return Err(TetraEarError::refused("another app has it")),
            Outcome::Takes(time) => {
                std::thread::sleep(time);
                source
            }
        };
        Ok(Receiver::new(Box::new(source), None))
    }
}

/// A call that goes on for `multiframes` seconds. The network repeats the set-up for whoever comes late.
fn long_call(multiframes: usize) -> (Vec<Script>, usize) {
    let mut main = main_carrier();
    for multiframe in 1..multiframes {
        let here = Channel::slot(3, stories::MAIN);
        set_up(
            &mut main,
            at(multiframe, 2, 1),
            (212, 4711, 1_234_567),
            here,
            10,
        );
    }
    main.marker(at(1, 4, 3), 10);
    (vec![main], at(multiframes, 1, 1))
}

fn files(dir: &Scratch) -> Config {
    Config {
        settings: Some(dir.path().join(settings::FILE)),
        exports: Some(dir.path().join("exports")),
        recordings: Some(dir.path().join("recordings")),
        // No sound server at all.
        server: Some(dir.path().join("nothing")),
        live: tetra::app::live::Config {
            #[cfg(feature = "voice")]
            speech: support::tones::source(),
            ..tetra::app::live::Config::default()
        },
        ..Config::default()
    }
}

/// A band around the main carrier, so that a scan is short.
fn narrow(settings: &mut Settings) {
    settings.bands = vec![Band::parse("389.9-390.7").expect("a band")];
}

/// Keeps settings where the station finds them.
fn prepared(config: &Config, change: impl FnOnce(&mut Settings)) {
    let mut settings = panel::settings();
    narrow(&mut settings);
    change(&mut settings);
    settings::save(config.settings.as_ref().expect("a path"), &settings).expect("save");
}

fn begin(port: &Port, config: Config) -> Station {
    Station::start(Box::new(port.clone()), config, || {}).expect("start")
}

#[track_caller]
fn wait(station: &Station, what: &str, mut is_so: impl FnMut(&Board) -> bool) {
    let start = Instant::now();
    while !is_so(&station.board()) {
        let board = station.board();
        assert!(
            start.elapsed() < Duration::from_secs(40),
            "no {what}: {:?} {:?} {:?}",
            board.radio,
            board.task,
            board.calls
        );
        drop(board);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn is_trouble(board: &Board, trouble: Trouble) -> bool {
    matches!(board.radio, Radio::Trouble(now, _) if now == trouble)
}

/// Presses a key as the window would. Returns whether something was asked for.
fn press(nav: &mut Nav, station: &Station, key: Key) {
    let effects = {
        let mut board = station.board();
        let _ = nav.view(&mut board);
        nav.key(key, false, 20, &board)
    };
    for effect in effects {
        match effect {
            Effect::Order(order) => station.send(order),
            other => panic!("{other:?}"),
        }
    }
}

#[cfg(feature = "voice")]
#[test]
fn the_bandwidth_goes_up_to_ten_while_listening() {
    let dir = Scratch::new("bandwidth");
    let (scripts, slots) = long_call(40);
    let port = Port::new(true, &scripts, slots, &[Outcome::Works]);
    let config = files(&dir);
    prepared(&config, |_| {});
    let path = config.settings.clone().expect("a path");
    let station = begin(&port, config);
    station.send(Order::Listen(MAIN_HZ));
    wait(&station, "call", |board| board.hearing.is_some());
    let rate = |board: &Board| board.device.as_ref().map(|device| device.sample_rate);
    assert_eq!(rate(&station.board()), Some(Tunable::RATE));

    // The spectrum, its width, and the last line of the list.
    let mut nav = Nav::new(&station.board());
    nav.open(Box::new(SpectrumPage::default()));
    press(&mut nav, &station, Key::Run);
    press(&mut nav, &station, Key::Up);
    press(&mut nav, &station, Key::Ok);
    assert_eq!(nav.depth(), 3, "back at the spectrum");
    wait(&station, "wide receiver", |board| {
        board.radio == Radio::Ready && rate(board) == Some(10_000_000)
    });
    // It goes on with what it did, and shows more.
    assert_eq!(station.board().task, Task::Listen(MAIN_HZ));
    wait(&station, "call again", |board| board.hearing.is_some());
    station.send(Order::Watch(true));
    wait(&station, "wide spectrum", |board| {
        board
            .spectrum
            .as_ref()
            .is_some_and(|spectrum| spectrum.power.len() >= 16_000)
    });
    assert_eq!(port.opened(), 2);
    drop(station);
    // It is kept for this receiver.
    let kept = settings::load(&path).settings;
    assert_eq!(kept.radios["Test 1"].sample_rate, Some(10_000_000));
}

#[test]
fn only_the_chosen_network_is_heard() {
    // A clear call goes on in the other network all the time, on a carrier that is received as well.
    let dir = Scratch::new("chosen_network");
    let mut main = main_carrier();
    main.marker(at(1, 4, 3), 12);
    main.site.encrypts = true;
    let hidden = Resource::to(To::SsiMarker(0x12_3456, 12)).encrypted();
    for multiframe in 1..100 {
        main.say(at(multiframe, 6, 3), &[hidden.whole(&[1; 40])]);
    }
    let mut other = main_carrier();
    other.hz = stories::SECOND_HZ;
    other.site.main = support::tx::coding::MainCarrier::at(other.hz);
    (other.site.cell.mnc, other.site.cell.colour) = (9998, 7);
    for multiframe in (1..99).step_by(3) {
        let here = Channel::slot(2, stories::SECOND);
        set_up(
            &mut other,
            at(multiframe, 2, 1),
            (212, 4711, 1_234_567),
            here,
            10,
        );
    }
    let port = Port::new(true, &[main, other], at(100, 1, 1), &[Outcome::Works]);
    let config = files(&dir);
    prepared(&config, |settings| settings.play_encrypted = true);
    let station = begin(&port, config);
    station.send(Order::Listen(MAIN_HZ));
    wait(&station, "both calls", |board| {
        let group = |mnc| board.calls.values().any(|call| call.cell.mnc == mnc);
        group(9998) && group(9999) && board.is_all_encrypted()
    });
    let until = Instant::now() + Duration::from_secs(1);
    let mut heard = 0;
    while Instant::now() < until {
        let board = station.board();
        if let Some(call) = board.heard() {
            assert_eq!(call.cell.mnc, 9999, "the wrong network");
            heard += 1;
        }
        drop(board);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(heard > 0, "nothing was heard");
    // The page shows no carrier of the other network.
    let mut nav = Nav::new(&station.board());
    nav.open(Box::new(LivePage::default()));
    let text = format!("{:?}", nav.view(&mut station.board()).body);
    assert!(!text.contains("Carrier 1/2"), "{text}");
}

#[test]
fn an_encrypted_call_is_played_and_silenced_with_one_key() {
    let dir = Scratch::new("play_encrypted");
    // The network repeats who the call is for, encrypted as everything.
    let mut main = main_carrier();
    // A cell that denies it is believed until the first of these messages, see `app_speech`.
    main.site.encrypts = true;
    main.marker(at(1, 4, 3), 12);
    let hidden = Resource::to(To::SsiMarker(0x12_3456, 12)).encrypted();
    for multiframe in 1..100 {
        main.say(at(multiframe, 6, 3), &[hidden.whole(&[1; 40])]);
    }
    let port = Port::new(true, &[main], at(100, 1, 1), &[Outcome::Works]);
    let config = files(&dir);
    prepared(&config, |settings| settings.record = true);
    let station = begin(&port, config);
    station.send(Order::Listen(MAIN_HZ));
    let mut nav = Nav::new(&station.board());
    nav.open(Box::new(LivePage::default()));
    let key = |nav: &mut Nav| nav.view(&mut station.board()).keys[1];
    wait(&station, "encrypted call", |board| board.is_all_encrypted());
    assert_eq!(key(&mut nav), "Play");
    assert_eq!(station.board().hearing, None);
    press(&mut nav, &station, Key::View);
    wait(&station, "noise", |board| board.hearing.is_some());
    assert_eq!(key(&mut nav), "Stop");
    press(&mut nav, &station, Key::View);
    wait(&station, "silence", |board| board.hearing.is_none());
    drop(station);
    let recordings = dir.path().join("recordings");
    let count = std::fs::read_dir(recordings).map_or(0, Iterator::count);
    assert_eq!(count, 0, "it was recorded");
}

#[test]
fn three_keys_from_the_first_start_to_a_voice() {
    let dir = Scratch::new("four_keys");
    let (scripts, slots) = long_call(120);
    let port = Port::new(true, &scripts, slots, &[Outcome::Works]);
    let config = files(&dir);
    // Only the band is given, to make the scan short. Everything else is as on the first day.
    let mut first = Settings::default();
    narrow(&mut first);
    settings::save(config.settings.as_ref().expect("a path"), &first).expect("save");
    let station = begin(&port, config);
    let mut nav = Nav::new(&station.board());
    wait(&station, "receiver", |board| board.radio == Radio::Ready);

    press(&mut nav, &station, Key::View); // Scan
    press(&mut nav, &station, Key::Run); // Accept
    wait(&station, "carrier", |board| !board.stations.is_empty());
    press(&mut nav, &station, Key::Ok); // The carrier
    wait(&station, "call", |board| board.hearing.is_some());
    assert_eq!(station.board().task, Task::Listen(MAIN_HZ));
    // Who comes in the middle of a call hears it before the network repeats who it is for.
    wait(&station, "group", |board| {
        board.heard().and_then(tetra::app::board::group) == Some(4711)
    });
}

#[test]
fn it_waits_for_a_receiver_and_goes_on_after_it_was_pulled_out() {
    let dir = Scratch::new("unplug");
    let (scripts, slots) = long_call(30);
    let seconds = |count: u64| Outcome::Until(count * u64::from(Tunable::RATE));
    let outcomes = [seconds(6), Outcome::Works];
    let port = Port::new(false, &scripts, slots, &outcomes);
    let config = files(&dir);
    prepared(&config, |_| {});
    let station = begin(&port, config);
    wait(&station, "advice", |b| is_trouble(b, Trouble::NoReceiver));
    station.send(Order::Listen(MAIN_HZ));
    port.plug(true);
    wait(&station, "loss", |b| is_trouble(b, Trouble::Unplugged));
    let gone = station.board().clone();
    assert_eq!(gone.task, Task::Listen(MAIN_HZ));
    let ended = gone
        .log(Filter::Calls)
        .all(|entry| matches!(&entry.what, What::Call { ended, .. } if ended.is_some()));
    assert!(ended && gone.log(Filter::Calls).count() >= 1);
    port.plug(true);
    // By itself.
    wait(&station, "return", |b| {
        b.radio == Radio::Ready && !b.calls.is_empty()
    });
    let back = station.board().clone();
    drop(station);

    // Whatever page was open, it has something sensible to show in either state, and Back works.
    for scene in panel::all() {
        let mut nav = scene.nav;
        for mut board in [scene.board, gone.clone(), back.clone(), Board::default()] {
            let view = nav.view(&mut board);
            assert!(!view.keys[0].is_empty(), "{}", scene.name);
            for key in [Key::Down, Key::Left, Key::Up] {
                nav.key(key, false, 9, &board);
                let _ = nav.view(&mut board);
            }
        }
    }
    let mut nav = Nav::new(&gone);
    let view = format!("{:?}", nav.view(&mut gone.clone()));
    assert!(view.contains("SDR unplugged"), "{view}");
}

#[test]
fn a_receiver_that_somebody_uses_is_tried_again_on_request_only() {
    let dir = Scratch::new("in_use");
    let port = Port::new(true, &[], 0, &[Outcome::Refused, Outcome::Works]);
    let config = files(&dir);
    prepared(&config, |_| {});
    let station = begin(&port, config);
    wait(&station, "refusal", |b| is_trouble(b, Trouble::InUse));
    std::thread::sleep(Duration::from_millis(1_500));
    assert_eq!(port.opened(), 1);
    station.send(Order::Retry);
    wait(&station, "receiver", |b| b.radio == Radio::Ready);
    assert_eq!(port.opened(), 2);
}

#[test]
fn it_rests_when_nobody_looks_or_hears() {
    let dir = Scratch::new("rest");
    let port = Port::new(true, &[], 0, &[Outcome::Works]);
    let mut config = files(&dir);
    config.rest_after = Some(Duration::from_millis(300));
    prepared(&config, |_| {});
    let woken = Arc::new(AtomicUsize::new(0));
    let theirs = Arc::clone(&woken);
    let wake = move || {
        theirs.fetch_add(1, Ordering::SeqCst);
    };
    let station = Station::start(Box::new(port.clone()), config, wake).expect("start");
    wait(&station, "receiver", |b| b.radio == Radio::Ready);
    station.send(Order::Listen(MAIN_HZ));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(station.board().radio, Radio::Ready);
    station.send(Order::Visible(false));
    std::thread::sleep(Duration::from_millis(100));
    let before = woken.load(Ordering::SeqCst);
    wait(&station, "rest", |b| matches!(b.radio, Radio::Resting(_)));
    // Nobody is woken who does not look.
    assert_eq!(woken.load(Ordering::SeqCst), before);
    station.send(Order::Visible(true));
    wait(&station, "receiver again", |b| b.radio == Radio::Ready);
    let board = station.board();
    assert_eq!(board.task, Task::Listen(MAIN_HZ));
    assert!(
        board
            .notices
            .iter()
            .any(|notice| notice.contains("switched off"))
    );
    drop(board);
    assert_eq!(port.opened(), 2);
    let before = woken.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_secs(1));
    assert!(woken.load(Ordering::SeqCst) - before <= 11);
}

#[test]
fn a_program_without_a_speech_decoder_says_so_once() {
    let dir = Scratch::new("no-speech");
    let (scripts, slots) = long_call(10);
    let outcomes = [Outcome::Until(u64::from(Tunable::RATE)), Outcome::Works];
    let port = Port::new(true, &scripts, slots, &outcomes);
    #[cfg_attr(not(feature = "voice"), expect(unused_mut))]
    let mut config = files(&dir);
    #[cfg(feature = "voice")]
    {
        config.live.speech = tetra::voice::program::Source::program(None);
    }
    prepared(&config, |_| {});
    let station = begin(&port, config);
    // It is offered to install one, or said that this program has no use for it.
    let about = |board: &mut Board| {
        let notices = std::mem::take(&mut board.notices);
        let told = notices.iter().filter(|n| n.contains("speech decoder"));
        told.count() + usize::from(std::mem::take(&mut board.offers_speech))
    };
    wait(&station, "notice", |b| b.lacks_decoder);
    assert_eq!(about(&mut station.board()), 1);
    // The receiver is started again, and nothing more is said.
    station.send(Order::Listen(MAIN_HZ));
    wait(&station, "loss", |b| is_trouble(b, Trouble::Unplugged));
    port.plug(true);
    wait(&station, "receiver", |b| b.radio == Radio::Ready);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(about(&mut station.board()), 0);
}

#[cfg(feature = "voice")]
#[test]
fn a_speech_decoder_is_installed_on_request() {
    use tetra::app::board::Install;
    use tetra::voice::install::Installer;

    let dir = Scratch::new("install-speech");
    let target = dir.path().join("tetra-speech");
    let port = Port::new(false, &[], 0, &[]);
    let begin_with = |script: &str| {
        let mut config = files(&dir);
        config.installer = Some(Installer::with_script(script.to_owned(), target.clone()));
        prepared(&config, |_| {});
        begin(&port, config)
    };
    let left = || dir.path().join("speech-build").exists();

    // It works without a receiver.
    let station = begin_with("echo 'speech: the cable is cut' >&2; exit 1");
    station.send(Order::InstallSpeech);
    wait(&station, "failure", |b| {
        b.install == Install::Failed("the cable is cut".to_owned())
    });
    assert!(!left());
    drop(station);

    let station = begin_with(
        "echo one; echo; echo two >&2; test -f \"$TMPDIR/decoder.c\" && sleep 1.2 && echo 1 > \"$TETRA_SPEECH\"",
    );
    station.send(Order::InstallSpeech);
    wait(
        &station,
        "output",
        |b| matches!(&b.install, Install::Running { output, .. } if output[..] == ["one", "two"]),
    );
    wait(&station, "clock", |b| {
        matches!(b.install, Install::Running { seconds: 1.., .. })
    });
    // A second time while it is going on changes nothing.
    station.send(Order::InstallSpeech);
    wait(&station, "success", |b| b.install == Install::Done);
    assert!(target.exists() && !left());
    drop(station);

    // Closing the program ends all that was started.
    let station = begin_with("sleep 300 & echo $! > \"$TETRA_SPEECH.pid\"; wait");
    station.send(Order::InstallSpeech);
    let pid = dir.path().join("tetra-speech.pid");
    wait(&station, "child", |_| {
        std::fs::read_to_string(&pid).is_ok_and(|text| text.ends_with('\n'))
    });
    let pid = std::fs::read_to_string(&pid).unwrap();
    drop(station);
    assert!(!left());
    let end = Instant::now() + Duration::from_secs(5);
    let state = || std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()));
    // Killed is enough: who collects it depends on the machine.
    while state().is_ok_and(|text| !text.contains(") Z ")) {
        assert!(Instant::now() < end, "still running");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn time_without_use_is_counted_from_the_last_use() {
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let limit = Some(Duration::from_secs(600));
    let mut unused = Unused::default();
    assert!(!unused.is_over(after(0), false, limit));
    assert!(!unused.is_over(after(599), false, limit));
    assert!(!unused.is_over(after(600), true, limit));
    assert!(!unused.is_over(after(601), false, limit));
    assert!(!unused.is_over(after(1_200), false, limit));
    assert!(unused.is_over(after(1_201), false, limit));
    assert!(!unused.is_over(after(90_000), false, None));
}

#[test]
fn the_last_cell_is_heard_again_after_a_restart() {
    let dir = Scratch::new("resume");
    let (scripts, slots) = long_call(30);
    let port = Port::new(true, &scripts, slots, &[Outcome::Works]);
    let config = files(&dir);
    prepared(&config, |settings| settings.resume = true);
    let station = begin(&port, config.clone());
    station.send(Order::Listen(MAIN_HZ));
    wait(&station, "cell", |b| b.settings.last.is_some());
    let mut settings = station.board().settings.clone();
    settings.volume = 15;
    // It must not undo what the station has noted.
    settings.last = None;
    station.send(Order::Set(Box::new(settings)));
    assert_eq!(station.board().settings.volume, 15);
    drop(station);

    let station = begin(&port, config);
    assert_eq!(station.board().task, Task::Listen(MAIN_HZ));
    assert_eq!(station.board().settings.volume, 15);
    assert_eq!(station.board().settings.recent, [MAIN_HZ]);
    wait(&station, "call", |b| !b.calls.is_empty());
}

#[test]
fn it_ends_within_a_second_even_while_a_receiver_is_opened() {
    let dir = Scratch::new("end");
    let (scripts, slots) = long_call(30);
    for outcome in [Outcome::Works, Outcome::Takes(Duration::from_secs(3))] {
        let port = Port::new(true, &scripts, slots, &[outcome]);
        let config = files(&dir);
        prepared(&config, |settings| settings.record = true);
        let station = begin(&port, config);
        station.send(Order::Listen(MAIN_HZ));
        while port.opened() == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(500));
        let start = Instant::now();
        drop(station);
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
    }
}

#[test]
fn what_was_heard_is_exported() {
    let dir = Scratch::new("export");
    let mut main = main_carrier();
    let words = "Grüße, café, 3 µs";
    for multiframe in 1..20 {
        let text = call::short_data(1_234_570, &short::text(5, words));
        stories::tell(&mut main, at(multiframe, 5, 1), 4711, &text);
    }
    let port = Port::new(true, &[main], at(20, 1, 1), &[Outcome::Works]);
    let config = files(&dir);
    prepared(&config, |settings| {
        settings.content = true;
        settings.resume = true;
        settings.last = Some(settings::LastCell { hz: MAIN_HZ });
    });
    let station = begin(&port, config);
    wait(&station, "text", |b| b.log(Filter::Messages).count() >= 1);
    station.send(Order::Export);
    wait(&station, "file", |b| !b.notices.is_empty());
    let notice = station.board().notices[0].clone();
    let (_, path) = notice.split_once(" saved to ").expect("a path");
    let text = fs::read_to_string(PathBuf::from(path)).expect("the file");
    assert!(text.contains(words), "{text}");
    for line in text.lines() {
        serde_json::from_str::<serde_json::Value>(line).expect("JSON");
    }
}

#[test]
fn base_stations_are_searched_first() {
    let mut bands = settings::BANDS.to_vec();
    bands.push(Band::parse("806-825").expect("a band"));
    let mhz: Vec<(u64, u64)> = search_order(&bands)
        .iter()
        .map(|range| (range.low_hz / 1_000_000, range.high_hz / 1_000_000))
        .collect();
    let expected = [
        (390, 400),
        (420, 430),
        (460, 470),
        (806, 825),
        (380, 390),
        (410, 420),
        (450, 460),
    ];
    assert_eq!(mhz, expected);
    bands.iter_mut().for_each(|band| band.on = false);
    assert!(search_order(&bands).is_empty());
}
