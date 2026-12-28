//! From calls on the air to files and to the choice of what is heard.
#![cfg(feature = "voice")]

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::Value;
use support::air::{burst, time_of};
use support::follow::moment;
use support::rng;
use support::scratch::Scratch;
use support::tones;
use support::tunable::Tunable;
use support::tx::messages::{Channel, call, pack};
use support::tx::network::Payload;
use support::tx::script::{Script, at};
use support::tx::speech::{FRAME, Pair, full_slot};
use support::tx::stories::{self, Story, main_carrier, set_up, tell};
use support::tx::{Modulator, random_bits};
use tetra::app::events::Next;
use tetra::app::follow::Policy;
use tetra::app::live::{self, Command, Config, DeviceState, Event, Report};
use tetra::app::pump::Receiver;
use tetra::app::speech::Speech;
use tetra::audio::record::Settings;
use tetra::decode::call::CallId;
use tetra::decode::carrier::CarrierDecoder;
use tetra::decode::session::{Input, Session};
use tetra::error::TetraEarError;
use tetra::sdr::SdrSource;
use tetra::store::settings::Chase;
use tetra::voice::channel::Frame;
use tetra::voice::program::{FRAME_SAMPLES, Source, SpeechDecoder};
use tetra::voice::slots::{Slot, SlotDecoder};

fn pairs(count: usize) -> Vec<Pair> {
    let mut random = rng(81);
    (0..count)
        .map(|_| {
            [
                random_bits(&mut random, FRAME),
                random_bits(&mut random, FRAME),
            ]
        })
        .collect()
}

/// Everything recorded from the scripts, with each carrier saying `speech` in each call.
fn run(
    carriers: &mut [Script],
    slots: usize,
    speech: &[Pair],
    settings: Settings,
) -> Vec<(usize, Report)> {
    run_as(carriers, slots, speech, settings, &Policy::default(), false)
}

/// The same with a policy, and with a player if somebody listens. There is no sound server, but the player
/// takes what it is given.
fn run_as(
    carriers: &mut [Script],
    slots: usize,
    speech: &[Pair],
    settings: Settings,
    policy: &Policy,
    is_played: bool,
) -> Vec<(usize, Report)> {
    run_with(
        tones::source(),
        carriers,
        slots,
        speech,
        settings,
        policy,
        is_played,
    )
}

fn run_with(
    decoder: Source,
    carriers: &mut [Script],
    slots: usize,
    speech: &[Pair],
    settings: Settings,
    policy: &Policy,
    is_played: bool,
) -> Vec<(usize, Report)> {
    let mut random = rng(7);
    let mut session = Session::new();
    let mut sound = Speech::new(decoder);
    let mut reports = Vec::new();
    let settings_dir = std::env::temp_dir();
    sound.record(Some(settings), &mut reports);
    if is_played {
        let play = tetra::audio::play::Settings {
            server: Some(settings_dir.join("nothing")),
            ..tetra::audio::play::Settings::default()
        };
        sound.play(Some(play)).expect("a thread");
    }
    let mut receivers = Vec::new();
    for (key, script) in carriers.iter_mut().enumerate() {
        script.speak(speech.to_vec());
        receivers.push((script.downlink(slots, &mut random), CarrierDecoder::new()));
        let hz = script.hz as f64;
        let input = Input::Carrier {
            carrier: key as u32,
            hz,
        };
        assert!(session.apply(moment(0), input).is_empty());
    }
    let mut all = Vec::new();
    for slot in 0..slots {
        let now = moment(slot);
        for (key, (downlink, decoder)) in receivers.iter_mut().enumerate() {
            let burst = burst(downlink.slot(slot), time_of(slot + 1_000));
            let mut blocks = Vec::new();
            decoder.decode(&burst, &mut |heard| blocks.push(heard));
            for heard in &blocks {
                let identity = decoder.identity().copied();
                let input = Input::Block {
                    carrier: key as u32,
                    identity,
                    heard,
                };
                let _ = session.apply(now, input);
                sound.hear(now, &session, key as u32, heard, policy, &mut reports);
            }
        }
        let _ = session.apply(now, Input::Tick);
        sound.tick(now, &session, policy, &mut reports);
        all.extend(reports.drain(..).map(|report| (slot, report)));
    }
    let _ = session.reset(moment(slots));
    sound.tick(moment(slots), &session, policy, &mut reports);
    all.extend(reports.drain(..).map(|report| (slots, report)));
    all
}

fn every(scratch: &Scratch) -> Settings {
    Settings {
        every_call: true,
        ..heard(scratch)
    }
}

/// The call that is heard, exactly as it was decoded.
fn heard(scratch: &Scratch) -> Settings {
    Settings {
        clean_up: false,
        ..Settings::new(scratch.path().to_owned())
    }
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    all.sort();
    all
}

/// The recordings by group: samples and description.
fn recorded(dir: &Path) -> BTreeMap<u64, (Vec<i16>, Value)> {
    let mut all = BTreeMap::new();
    for path in files(dir) {
        let name = path.to_string_lossy().into_owned();
        assert!(!name.ends_with(".part"), "{name}");
        if name.ends_with(".wav") {
            let wav = hound::WavReader::open(&path).unwrap();
            let samples = wav.into_samples().map(Result::unwrap).collect();
            let text = fs::read_to_string(path.with_extension("json")).unwrap();
            let json: Value = serde_json::from_str(&text).unwrap();
            all.insert(json["group"].as_u64().unwrap_or(0), (samples, json));
        }
    }
    all
}

/// What these slots sound like.
fn decoded(slots: impl Iterator<Item = Option<Pair>>) -> Vec<i16> {
    let mut decoder = SlotDecoder::new(Box::new(tones::Tones::default()));
    let mut all = Vec::new();
    for slot in slots {
        let soft = slot.map(|pair| -> Vec<i16> {
            let bits = full_slot(&pair);
            bits.iter()
                .map(|b| if *b == 0 { 90 } else { -90 })
                .collect()
        });
        let slot = soft.as_ref().map_or(Slot::Missing, |soft| Slot::Full(soft));
        all.extend(decoder.decode(slot).unwrap().pcm);
    }
    all
}

fn hearing(reports: &[(usize, Report)]) -> Vec<(usize, Option<u64>)> {
    let hearing = |(slot, report): &(usize, Report)| match report {
        Report::Hearing(call) => Some((*slot, call.map(|CallId(id)| id))),
        _ => None,
    };
    reports.iter().filter_map(hearing).collect()
}

/// A clear call in timeslot 3 with traffic from the first slot to the last, without anything else.
fn plain_call() -> Script {
    let mut main = main_carrier();
    let here = Channel::slot(3, 3608);
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), here, 10);
    main.marker(at(1, 4, 3), 10).marker(at(9, 4, 3), 0);
    main
}

/// Slots with speech in eight multiframes.
const SPOKEN: usize = 8 * 17;

#[test]
fn a_call_is_recorded_sample_for_sample() {
    let scratch = Scratch::new("exact");
    let speech = pairs(200);
    let settings = heard(&scratch);
    let reports = run(&mut [plain_call()], at(11, 1, 1), &speech, settings);
    let expected = decoded(speech.iter().take(SPOKEN).cloned().map(Some));
    let all = recorded(scratch.path());
    let (samples, json) = &all[&4711];
    assert_eq!(samples.len(), SPOKEN * 480);
    assert!(*samples == expected);
    assert_eq!(json["frames"]["good"], 2 * SPOKEN);
    assert_eq!(json["talkers"][0]["radio"], 1_234_567);
    assert_eq!(json["seconds"], 8.16);
    let heard = hearing(&reports);
    assert_eq!(
        heard.iter().map(|(_, call)| *call).collect::<Vec<_>>(),
        [Some(1), None]
    );
}

/// Reports about the decoder: when, and whether it works.
fn decoder(reports: &[(usize, Report)]) -> Vec<(usize, bool)> {
    let about = |(slot, report): &(usize, Report)| match report {
        Report::Decoder(why) => Some((*slot, why.is_none())),
        _ => None,
    };
    reports.iter().filter_map(about).collect()
}

/// Works for so many frames.
#[derive(Debug)]
struct Mortal(tones::Tones, u32);

impl SpeechDecoder for Mortal {
    fn decode(&mut self, frame: &Frame) -> tetra::error::Result<[i16; FRAME_SAMPLES]> {
        self.1 = self.1.checked_sub(1).ok_or_else(gone)?;
        self.0.decode(frame)
    }
}

fn gone() -> TetraEarError {
    TetraEarError::Voice("gone".into())
}

#[test]
fn a_decoder_that_is_missing_is_reported_once_and_looked_for() {
    let mut script = plain_call();
    let scratch = Scratch::new("no_decoder");
    let mut go = |source| {
        let settings = every(&scratch);
        run_with(
            source,
            std::slice::from_mut(&mut script),
            at(5, 1, 1),
            &pairs(80),
            settings,
            &Policy::default(),
            true,
        )
    };
    let reports = go(Source::new(|| Err(gone())));
    assert_eq!(decoder(&reports), [(0, false)]);
    assert_eq!(hearing(&reports), [], "nothing is said to be heard");
    assert!(files(scratch.path()).is_empty());

    // It dies in the middle of the call, and there is another one.
    let reports = go(Source::new(|| {
        Ok(Box::new(Mortal(tones::Tones::default(), 41)))
    }));
    assert_eq!(decoder(&reports), []);
    let heard = hearing(&reports);
    assert!(
        matches!(heard[..], [(_, Some(1)), (died, None), (again, Some(1)), ..] if again - died < 8),
        "{heard:?}"
    );
}

#[test]
fn a_decoder_that_is_installed_later_is_found() {
    let looked = Arc::new(AtomicU32::new(0));
    let counter = Arc::clone(&looked);
    let source = Source::new(move || match counter.fetch_add(1, Ordering::Relaxed) {
        0..2 => Err(gone()),
        _ => Ok(Box::new(tones::Tones::default())),
    });
    let mut idle = main_carrier();
    let scratch = Scratch::new("late_decoder");
    let settings = every(&scratch);
    let slots = at(26, 1, 1);
    let policy = Policy::default();
    let reports = run_with(
        source,
        std::slice::from_mut(&mut idle),
        slots,
        &pairs(4),
        settings,
        &policy,
        false,
    );
    let seconds = |slot: usize| moment(slot).as_secs_f64() - moment(0).as_secs_f64();
    let [(0, false), (again, true)] = decoder(&reports)[..] else {
        panic!("{:?}", decoder(&reports));
    };
    assert!((20.0..20.2).contains(&seconds(again)), "{}", seconds(again));
    assert_eq!(looked.load(Ordering::Relaxed), 3);
}

#[test]
fn stolen_and_damaged_slots_take_their_time_in_the_file() {
    let scratch = Scratch::new("holes");
    let mut main = plain_call();
    tell(&mut main, at(3, 4, 3), 4711, &call::ceased(212));
    tell(&mut main, at(3, 6, 3), 4711, &call::granted(212, 1_234_570));
    main.damage(at(4, 4, 3));
    let both = pack(&[(0, 62), (0, 62)]);
    main.put(at(5, 4, 3), Payload::Halves(both.clone(), Some(both)));
    let settings = heard(&scratch);
    run(&mut [main], at(11, 1, 1), &pairs(200), settings);
    let all = recorded(scratch.path());
    let (samples, json) = &all[&4711];
    assert_eq!(samples.len(), SPOKEN * 480);
    let frames = &json["frames"];
    assert_eq!(frames["good"], 2 * SPOKEN - 6);
    assert_eq!((&frames["bad"], &frames["lost"]), (&2.into(), &4.into()));
    // Two who talk, one file.
    assert_eq!(json["talkers"].as_array().unwrap().len(), 2, "{json}");
    assert_eq!(json["talkers"][1]["radio"], 1_234_570);
}

#[test]
fn a_timeslot_used_again_is_not_taken_for_the_old_call() {
    let scratch = Scratch::new("reused");
    let Story {
        mut carriers,
        slots,
        ..
    } = stories::reused();
    let speech = pairs(200);
    run(&mut carriers, slots, &speech, every(&scratch));
    let all = recorded(scratch.path());
    assert_eq!(all.keys().copied().collect::<Vec<_>>(), [4711, 4712]);
    // The second call begins with the first frame again. Its file holds nothing of the other's.
    let (first, second) = (&all[&4711].0, &all[&4712].0);
    let of_call = decoded(speech.iter().take(second.len() / 480).cloned().map(Some));
    // The last slots are stolen by the release.
    let whole = 28 * 480;
    assert!(second.len() > whole && second[..whole] == of_call[..whole]);
    // From frame 4 of multiframe 1 to frame 1 of multiframe 3, and one slot damaged.
    assert!(first.len() <= 33 * 480, "{}", first.len() / 480);
    let of_call = decoded(speech.iter().take(20).cloned().map(Some));
    assert!(first[..20 * 480] == of_call);
}

#[test]
fn what_is_said_goes_on_when_the_call_moves() {
    let scratch = Scratch::new("moves");
    let Story {
        mut carriers,
        slots,
        ..
    } = stories::moved();
    let speech = pairs(200);
    run(&mut carriers, slots, &speech, every(&scratch));
    let samples = &recorded(scratch.path())[&4711].0;
    // 65 slots until the release. The order to move steals the whole slot 31.
    let sent = speech.iter().take(65).cloned().enumerate();
    let expected = decoded(sent.map(|(slot, pair)| (slot != 31).then_some(pair)));
    assert!(samples.len() >= expected.len());
    let same = samples
        .iter()
        .zip(&expected)
        .take_while(|(a, b)| a == b)
        .count();
    assert_eq!(same, expected.len(), "differs after {} slots", same / 480);
}

#[test]
fn encrypted_and_unknown_calls_leave_no_trace() {
    let mut unknown = main_carrier();
    unknown.site.encrypts = true;
    unknown.marker(at(0, 1, 3), 12);
    let mut end_to_end = main_carrier();
    let setup = support::tx::messages::Resource::to(support::tx::messages::To::SsiMarker(4711, 10))
        .sent_to(Channel::slot(3, 3608))
        .whole(&support::tx::messages::udata(&call::setup(
            212, 1_234_567, true,
        )));
    end_to_end
        .say(at(1, 2, 1), &[setup])
        .marker(at(1, 4, 3), 10);
    let encrypted = stories::encrypted().carriers;
    for (name, mut carriers) in [
        ("encrypted", encrypted),
        ("unknown", vec![unknown]),
        ("end-to-end", vec![end_to_end]),
    ] {
        let scratch = Scratch::new(name);
        let reports = run(&mut carriers, at(5, 9, 1), &pairs(50), every(&scratch));
        assert_eq!(reports, [], "{name}");
        assert!(files(scratch.path()).is_empty(), "{name}");
    }
}

#[test]
fn four_calls_on_one_carrier_are_told_apart() {
    let Story {
        mut carriers,
        slots,
        ..
    } = stories::full();
    // Everybody says something else.
    let mut words = pairs(4 * 51).into_iter();
    let mut said = vec![Vec::new(); 4];
    for slot in at(2, 1, 1)..at(5, 1, 1) {
        if slot / 4 % 18 != 17 {
            let pair = words.next().expect("enough");
            said[slot % 4].push(pair.clone());
            carriers[1].put(slot, Payload::Speech(pair));
        }
    }
    let scratch = Scratch::new("four_calls");
    let reports = run(&mut carriers, slots, &[], every(&scratch));
    let files = recorded(scratch.path());
    assert_eq!(
        files.keys().copied().collect::<Vec<_>>(),
        [4711, 4712, 4713, 4714]
    );
    for ((group, (samples, json)), said) in files.iter().zip(said) {
        assert_eq!(json["frames"]["good"], 102, "{group}");
        let expected = decoded(said.into_iter().map(Some));
        assert!(samples[..expected.len()] == expected, "{group} is mixed up");
    }
    // One at a time is played.
    let mut current = None;
    for (_, call) in hearing(&reports) {
        assert!(call != current);
        current = call;
    }
    assert_eq!(current, None);
}

/// Listens to the main carrier while a call goes on 975 kHz above it. Returns where the radio was tuned, and
/// the call as it was recorded.
fn trunked(rate: u32, policy: Policy) -> (Vec<(u64, bool)>, Option<Value>) {
    trunked_after(rate, policy, false)
}

/// The same. Before it, another call may be sent to a carrier that is not received at all.
fn trunked_after(rate: u32, policy: Policy, is_lured: bool) -> (Vec<(u64, bool)>, Option<Value>) {
    let (mut main, mut far) = (main_carrier(), stories::second_carrier());
    far.hz = stories::MAIN_HZ + 975_000;
    let here = Channel::slot(2, 3647);
    // After the time it takes to give up.
    let from = if is_lured { 10 } else { 3 };
    if is_lured {
        let nowhere = Channel::slot(3, 3690);
        set_up(&mut main, at(2, 2, 1), (211, 4712, 1_234_568), nowhere, 21);
    }
    set_up(&mut main, at(from, 2, 1), (212, 4711, 1_234_567), here, 20);
    far.marker(at(from, 4, 2), 20).marker(at(from + 4, 3, 2), 0);
    tell(&mut far, at(from + 4, 1, 2), 4711, &call::release(212, 13));
    let slots = at(from + 7, 1, 1);
    let signals = [main, far].map(|script| {
        let bits = script.downlink(slots, &mut rng(3)).bits;
        (script.hz, Modulator::new(&bits))
    });
    let mut source = Tunable::new(signals.to_vec())
        .rates(&[1_000_000, 2_400_000])
        .patient()
        .until(slots as u64 * 85 / 6 * u64::from(rate / 1_000));
    source.set_sample_rate(rate).expect("offered");
    let scratch = Scratch::new(&format!("trunked_{rate}_{:?}_{is_lured}", policy.chase));
    let config = Config {
        policy,
        record: Some(heard(&scratch)),
        speech: tones::source(),
        ..Config::default()
    };
    let receiver = Receiver::new(Box::new(source), None);
    let (handle, events) = live::start(receiver, config).expect("start");
    handle.send(Command::Listen(stories::MAIN_HZ));
    let mut tunings = Vec::new();
    loop {
        match events.recv_timeout(Duration::from_secs(60)) {
            Next::Event(Event::Tuned {
                centre_hz,
                hears_main,
            }) => tunings.push((centre_hz, hears_main)),
            Next::Event(Event::Device(DeviceState::Failed(_) | DeviceState::Ended))
            | Next::Over => {
                break;
            }
            Next::Event(_) => {}
            Next::Nothing => panic!("nothing happens"),
        }
    }
    drop(handle);
    let file = recorded(scratch.path()).remove(&4711);
    (tunings, file.map(|(_, about)| about))
}

#[test]
fn a_call_on_another_carrier_is_heard_from_its_channel() {
    let chase = Policy {
        hold: Some(4711),
        chase: Chase::Held,
        ..Policy::default()
    };
    let (wide, narrow, stays) = std::thread::scope(|scope| {
        let wide = scope.spawn(|| trunked(2_400_000, Policy::default()));
        let narrow = scope.spawn(|| trunked(1_000_000, chase));
        let stays = scope.spawn(|| trunked(1_000_000, Policy::default()));
        (
            wide.join().expect("wide"),
            narrow.join().expect("narrow"),
            stays.join().expect("stays"),
        )
    });
    // Both carriers fit: the radio never leaves the control channel.
    assert!(wide.0.iter().all(|(_, hears_main)| *hears_main), "{wide:?}");
    let good = |about: &Option<Value>| about.as_ref().expect("a file")["frames"]["good"].as_u64();
    let whole = good(&wide.1).expect("a number");
    assert!(whole >= 125, "{whole}");
    // They do not: it goes there, and comes back.
    let went: Vec<bool> = narrow.0.iter().map(|(_, hears_main)| *hears_main).collect();
    assert_eq!(went, [true, false, true]);
    // On the way it misses the beginning, a second at most: 33 frames of 30 ms.
    let rest = good(&narrow.1).expect("a number");
    assert!(rest < whole && rest + 33 >= whole, "{rest} of {whole}");
    // It is not allowed to.
    assert_eq!(stays.0.len(), 1);
    assert_eq!(stays.1, None);
}

#[test]
fn a_radio_that_chases_everything_does_not_get_stuck() {
    let any = || Policy {
        chase: Chase::Any,
        ..Policy::default()
    };
    let (plain, lured) = std::thread::scope(|scope| {
        let plain = scope.spawn(|| trunked(1_000_000, any()));
        let lured = scope.spawn(|| trunked_after(1_000_000, any(), true));
        (plain.join().expect("plain"), lured.join().expect("lured"))
    });
    let went = |tunings: &[(u64, bool)]| -> Vec<bool> {
        tunings.iter().map(|(_, hears_main)| *hears_main).collect()
    };
    // No group is held. It goes, hears the call and is back.
    assert_eq!(went(&plain.0), [true, false, true]);
    let good = |about: &Option<Value>| about.as_ref().expect("a file")["frames"]["good"].as_u64();
    assert!(good(&plain.1).expect("a number") >= 95, "{plain:?}");
    // There was nothing at the first place. It came back in time for the second call, and never tried the first again.
    assert_eq!(went(&lured.0), [true, false, true, false, true]);
    assert!(good(&lured.1).expect("a number") >= 95, "{lured:?}");
}

#[test]
fn encrypted_calls_are_played_on_request_and_never_recorded() {
    let noise = Policy {
        clear_only: false,
        ..Policy::default()
    };
    for story in [
        stories::encrypted(),
        stories::named_cipher(1),
        stories::end_to_end(),
    ] {
        let name = story.name;
        let mut carriers = story.carriers;
        let scratch = Scratch::new(&format!("noise_{name}"));
        let mut go = |policy: &Policy, is_played| {
            let settings = every(&scratch);
            let reports = run_as(
                &mut carriers,
                story.slots,
                &pairs(50),
                settings,
                policy,
                is_played,
            );
            assert!(files(scratch.path()).is_empty(), "{name} was recorded");
            hearing(&reports)
        };
        let heard = go(&noise, true);
        assert!(
            matches!(heard[..], [(_, Some(1)), (_, None)]),
            "{name}: {heard:?}"
        );
        // Not without the wish, and there is no use in it without a listener.
        assert_eq!(go(&Policy::default(), true), [], "{name}");
        assert_eq!(go(&noise, false), [], "{name}");
    }
}

#[test]
fn a_recording_ends_where_encryption_begins_even_if_it_is_played_on() {
    let policy = Policy {
        clear_only: false,
        ..Policy::default()
    };
    let turning = at(4, 5, 3);
    let length = |policy: &Policy| {
        let mut main = main_carrier();
        main.marker(at(0, 1, 3), 12);
        let mut signal = pack(&[(3, 2), (0, 1)]);
        signal.extend(random_bits(&mut rng(5), 121));
        main.put(turning, Payload::Halves(signal, None));
        let scratch = Scratch::new("played_on");
        let reports = run_as(
            &mut [main],
            at(8, 1, 1),
            &pairs(200),
            every(&scratch),
            policy,
            true,
        );
        let files = recorded(scratch.path());
        assert_eq!(files.len(), 1);
        (files[&0].0.len(), hearing(&reports))
    };
    let (silent, _) = length(&Policy::default());
    let (played, heard) = length(&policy);
    assert_eq!(played, silent, "noise got into the file");
    // It goes on until the end, not only until the turn.
    assert!(heard.last().expect("an end").0 > turning, "{heard:?}");
}

#[test]
fn a_call_that_turns_out_encrypted_falls_silent_at_once() {
    let scratch = Scratch::new("turns");
    let mut main = main_carrier();
    // The cell says that it does not encrypt, so this is played.
    main.marker(at(0, 1, 3), 12);
    let mut signal = pack(&[(3, 2), (0, 1)]);
    signal.extend(random_bits(&mut rng(5), 121));
    let turning = at(4, 5, 3);
    main.put(turning, Payload::Halves(signal, None));
    let reports = run(&mut [main], at(8, 1, 1), &pairs(200), every(&scratch));
    let heard = hearing(&reports);
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert_eq!(heard[1], (turning, None));
    // Nothing was known before the first SYSINFO, and nothing came after the signal.
    let (samples, _) = &recorded(scratch.path())[&0];
    let begun = heard[0].0;
    let between = (begun..turning)
        .filter(|s| s % 4 == 2 && s / 4 % 18 != 17)
        .count();
    assert!(begun > at(0, 17, 1), "{begun}");
    assert!(
        samples.len().abs_diff(between * 480) <= 480,
        "{} {between}",
        samples.len() / 480
    );
}

#[test]
fn only_the_heard_call_is_recorded_unless_all_are_wanted() {
    let script = || {
        let mut main = main_carrier();
        for (slot, number, group, marker) in
            [(2, 212, 4711, 10), (3, 213, 4712, 11), (4, 214, 4713, 12)]
        {
            let here = Channel::slot(slot, 3608);
            set_up(
                &mut main,
                at(1 + slot / 4, 2 + 4 * (slot % 4), 1),
                (number, group, 1_234_567),
                here,
                marker,
            );
            main.marker(at(2, 4, slot), marker)
                .marker(at(5, 4, slot), 0);
        }
        main
    };
    let scratch = Scratch::new("one");
    let settings = heard(&scratch);
    let reports = run(&mut [script()], at(7, 1, 1), &pairs(60), settings);
    // The newest when there was none, and that one until it ended.
    let groups: Vec<_> = recorded(scratch.path()).into_keys().collect();
    assert_eq!(groups.len(), 1, "{reports:?}");

    let scratch = Scratch::new("all");
    run(&mut [script()], at(7, 1, 1), &pairs(60), every(&scratch));
    let all = recorded(scratch.path());
    assert_eq!(all.keys().copied().collect::<Vec<_>>(), [4711, 4712, 4713]);
    assert!(
        all.values()
            .all(|(samples, _)| samples.len() == 3 * 17 * 480)
    );

    let scratch = Scratch::new("two");
    let settings = Settings {
        at_once: 2,
        ..every(&scratch)
    };
    run(&mut [script()], at(7, 1, 1), &pairs(60), settings);
    assert_eq!(recorded(scratch.path()).len(), 2);
}

/// Plays a story as samples through the whole program.
fn live(story: &mut Story, config: Config) -> Vec<Event> {
    let speech = pairs(60);
    let mut stations = Vec::new();
    for (index, script) in story.carriers.iter_mut().enumerate() {
        script.speak(speech.clone());
        let downlink = script.downlink(story.slots, &mut rng(index as u64));
        stations.push((script.hz, Modulator::new(&downlink.bits)));
    }
    let length = story.slots as u64 * 85_000 / 6 * u64::from(Tunable::RATE / 1_000) / 1_000;
    let source = Tunable::new(stations)
        .recorded_at(390_450_000)
        .until(length);
    let config = Config {
        speech: tones::source(),
        ..config
    };
    let (handle, events) = live::start(Receiver::new(Box::new(source), None), config).unwrap();
    handle.send(Command::Listen(0));
    let mut all = Vec::new();
    loop {
        match events.recv_timeout(std::time::Duration::from_secs(60)) {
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
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn the_whole_program_records_what_was_said() {
    let scratch = Scratch::new("live");
    let config = Config {
        record: Some(heard(&scratch)),
        ..Config::default()
    };
    let events = live(&mut stories::moved(), config);
    let all = recorded(scratch.path());
    let (samples, json) = &all[&4711];
    assert_eq!(all.len(), 1, "one call, although it moved");
    // Slots 4 of multiframe 1 to 2 of multiframe 5, less frames 18, and what the move cost.
    let slots = samples.len() / 480;
    assert!((60..=66).contains(&slots), "{slots}");
    assert_eq!(json["talkers"].as_array().unwrap().len(), 2, "{json}");
    let path = events.iter().find_map(|event| match event {
        Event::Speech(Report::Recorded { path, .. }) => Some(path.clone()),
        _ => None,
    });
    assert!(path.unwrap().ends_with("000001_901-9999_g4711.wav"));
}

#[test]
fn nothing_is_heard_or_written_unless_asked_for() {
    let events = live(&mut stories::talkers(), Config::default());
    assert!(!events.iter().any(|event| matches!(event, Event::Speech(_))));
}
