//! Boards and pages as they may turn up on the panel, for the tests that read them and those that
//! draw them.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use tetra::app::board::Identity;
use tetra::app::board::{
    Board, Device, Filter, Gain, GainSupport, Install, Offer, Output, Radio, Settings, Station,
    Task, Trouble,
};
use tetra::app::live::{CarrierStats, Event, Report, Spectrum, Stats};
use tetra::app::scan::Range;
use tetra::decode::carrier::Counts;
use tetra::decode::session::{self, Session};
use tetra::ui::model::carriers::CarriersPage;
use tetra::ui::model::cell::CellPage;
use tetra::ui::model::groups::{GroupPage, GroupsPage};
use tetra::ui::model::live::LivePage;
use tetra::ui::model::log::{EntryPage, LogPage};
use tetra::ui::model::settings::{
    BandsPage, BandwidthPage, MorePage, ReceiverPage, SettingsPage, TunePage,
};
use tetra::ui::model::spectrum::SpectrumPage;
use tetra::ui::model::text::{Question, Reading};
use tetra::ui::model::{Key, PageModel};
use tetra::ui::nav::Nav;

use super::follow::{follow, moment};
use super::tx::script::{Script, at};
use super::tx::stories::{self, MAIN_HZ, Story};

/// Something to look at.
pub struct Scene {
    pub name: &'static str,
    pub board: Board,
    pub nav: Nav,
    /// Lines that a page to read is scrolled down.
    pub down: usize,
}

pub fn settings() -> Settings {
    Settings {
        notice_read: true,
        ..Settings::default()
    }
}

pub fn device() -> Device {
    Device {
        key: "RTL-SDR 00000001".to_owned(),
        name: "rtlsdr #0: Generic RTL2832U OEM".to_owned(),
        sample_rate: 2_400_000,
        rates: vec![1_024_000, 2_048_000, 2_400_000],
        gain: Gain::Db(28.0),
        gains: GainSupport::Steps(vec![0.0, 9.0, 19.7, 28.0, 36.4, 49.6]),
        has_bias_tee: true,
        has_ppm: true,
    }
}

pub fn offers() -> Vec<Offer> {
    let offer = |name: &str, port: &str, is_known| Offer {
        key: format!("{name} 1"),
        name: name.to_owned(),
        port: port.to_owned(),
        is_known,
        missing: None,
    };
    let mut offers = vec![
        Offer {
            key: device().key,
            ..offer("RTL-SDR", "1-1", true)
        },
        offer("USB device 1d50:60ff", "1-2", false),
        offer("SDRplay", "1-3", true),
    ];
    offers[2].missing = Some((Trouble::NeedsSdrPlay, "no libsdrplay_api".to_owned()));
    offers
}

/// With a receiver that works.
pub fn ready() -> Board {
    let mut board = Board::new(settings());
    // A fixed time of day would depend on the zone of the machine.
    board.start(device(), SystemTime::UNIX_EPOCH);
    board.offers = offers();
    board
}

fn found_cell(colour_code: u8) -> Identity {
    Identity {
        mcc: 901,
        mnc: 9999,
        colour_code,
    }
}

fn identity(script: &Script) -> Identity {
    let cell = &script.site.cell;
    Identity {
        mcc: cell.mcc,
        mnc: cell.mnc,
        colour_code: cell.colour,
    }
}

fn stats(board: &mut Board, story: &Story, now: Duration) {
    let carriers = story.carriers.iter().enumerate();
    let carriers = carriers.map(|(key, script)| CarrierStats {
        carrier: key as u32,
        hz: script.hz as f64,
        cell: Some(identity(script)),
        is_main: key == 0,
        is_locked: true,
        strength_db: 24.0,
        counts: Counts {
            blocks: 1_000,
            good: 980,
        },
    });
    let stats = Stats {
        at: now,
        lost_samples: 0,
        ppm: Some(-1.3),
        carriers: carriers.collect(),
    };
    board.apply(&Event::Stats(Box::new(stats)));
}

/// In the middle of a story, listening to its main carrier. `change` is applied to the board first.
pub fn during(story: &Story, slots: usize, change: impl FnOnce(&mut Board)) -> Board {
    let mut board = ready();
    change(&mut board);
    board.task = Task::Listen(MAIN_HZ);
    let mut session = Session::new();
    follow(&mut session, &story.carriers, slots, &mut |slot, event| {
        let at = moment(slot);
        let event = event.clone();
        // The first call is heard, if it is clear.
        if let session::Event::Talker { call, .. } = &event
            && !matches!(
                board.silence(call),
                Some(tetra::app::board::Silence::Verdict(_))
            )
        {
            let hearing = Report::Hearing(Some(call.id));
            board.apply(&Event::Heard {
                at,
                event: event.clone(),
            });
            board.apply(&Event::Speech(hearing));
            board.apply(&Event::Speech(Report::Output(Output::Playing)));
            return;
        }
        board.apply(&Event::Heard { at, event });
    });
    stats(&mut board, story, moment(slots));
    board
}

/// What a scan may find: `count` carriers of three networks.
pub fn found(count: usize) -> Vec<Station> {
    let sysinfo = once("found", &stories::talkers(), at(1, 2, 1), |_| {}).cells[0].sysinfo;
    (0..count)
        .map(|index| {
            let mut identity = found_cell(index as u8 % 60 + 1);
            (identity.mcc, identity.mnc) = [(901, 9999), (901, 9998), (1, 1)][index % 3];
            Station {
                hz: 390_012_500.0 + index as f64 * 75_000.0,
                identity,
                sysinfo: sysinfo.filter(|_| index % 4 == 1),
                is_main: index % 4 != 3,
                strength_db: 9.0 + (index * 7 % 31) as f32,
                good: Some(0.97),
            }
        })
        .collect()
}

/// Noise with two carriers.
pub fn spectrum() -> Spectrum {
    let mut random = 1_u32;
    let power = (0..4_800_i32).map(|bin| {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        // Between half and twice the mean, as an average of a few spectra has it.
        let ripple = 0.5 + 1.5 * (random >> 16) as f32 / 65_536.0;
        // The main carrier is 87.5 kHz below the centre.
        let carriers = [
            (-87_500, 4e-5),
            (212_500, 8e-7),
            (-612_500, 6e-8),
            (700_000, 3e-6),
        ];
        let shape = |&(hz, level): &(i32, f32)| {
            let beyond = (((bin - 2_400) * 500 - hz).abs() - 9_000).max(0);
            level * 10_f32.powf(-(beyond as f32) / 1_500.0)
        };
        ripple * (1e-9 + carriers.iter().map(shape).sum::<f32>())
    });
    Spectrum {
        centre_hz: MAIN_HZ + 87_500,
        power: power.collect(),
    }
}

/// A page on top of the first one.
pub fn on(page: impl PageModel + 'static) -> Nav {
    let mut nav = Nav::default();
    nav.open(Box::new(page));
    nav
}

fn scene(name: &'static str, board: Board, nav: Nav) -> Scene {
    Scene {
        name,
        board,
        nav,
        down: 0,
    }
}

fn trouble(name: &'static str, trouble: Trouble, why: &str) -> Scene {
    let mut board = Board::new(settings());
    board.radio = Radio::Trouble(trouble, why.to_owned());
    scene(name, board, Nav::default())
}

/// The longest things a name can be: 24 of the widest letters.
fn widest(board: &mut Board) {
    board.settings.set_name(4711, "WWWWWWWWWWWWWWWWWWWWWWWW");
}

/// As [`during`]. The same story up to the same slot is played once: the tests need each many times. Whatever
/// `change` does must follow from `name`.
fn once(name: &'static str, story: &Story, slots: usize, change: impl FnOnce(&mut Board)) -> Board {
    static PLAYED: Mutex<BTreeMap<&str, Board>> = Mutex::new(BTreeMap::new());
    let mut played = PLAYED.lock().unwrap_or_else(PoisonError::into_inner);
    let board = played.entry(name);
    board
        .or_insert_with(|| during(story, slots, change))
        .clone()
}

/// A log of a few calls, from three stories. Played once, like the others.
fn some_calls() -> Board {
    static PLAYED: OnceLock<Board> = OnceLock::new();
    let play = || {
        let mut calls = ready();
        for story in [stories::encrypted(), stories::talkers(), stories::reused()] {
            // Each as if the receiver had been started again.
            let mut session = Session::new();
            follow(
                &mut session,
                &story.carriers,
                story.slots,
                &mut |slot, event| {
                    let (at, event) = (moment(slot), event.clone());
                    calls.apply(&Event::Heard { at, event });
                },
            );
            calls.halt();
            calls.start(device(), SystemTime::UNIX_EPOCH);
        }
        calls
    };
    PLAYED.get_or_init(play).clone()
}

/// Every page in every state worth looking at.
pub fn all() -> Vec<Scene> {
    let mut all = vec![
        trouble("no_receiver", Trouble::NoReceiver, "Nothing is plugged in"),
        trouble("in_use", Trouble::InUse, "flipctl lent it to another app"),
        trouble(
            "unsuitable",
            Trouble::Unsuitable,
            "it tunes from 0 to 30 MHz",
        ),
        trouble(
            "needs_sdrplay",
            Trouble::NeedsSdrPlay,
            "no libsdrplay_api.so.3",
        ),
        trouble(
            "driver_missing",
            Trouble::DriverMissing,
            "no librtlsdr.so.0",
        ),
        trouble("unplugged", Trouble::Unplugged, "no device"),
        trouble("failed", Trouble::Failed, "rtlsdr_read_sync gave -9"),
    ];
    let mut resting = Board::new(settings());
    resting.radio = Radio::Resting(10);
    all.push(scene("resting", resting, Nav::default()));
    all.push(scene("starting", Board::new(settings()), Nav::default()));

    // The first page.
    all.push(scene("carriers_nothing_yet", ready(), Nav::default()));
    let mut nothing = ready();
    (nothing.was_scanned, nothing.unidentified) = (true, 3);
    all.push(scene("carriers_nothing_found", nothing, Nav::default()));
    let mut scanning = ready();
    scanning.stations = found(2);
    scanning.task = Task::Scan {
        range: Range {
            low_hz: 390_000_000,
            high_hz: 400_000_000,
        },
        done: 0.42,
    };
    all.push(scene("carriers_scanning", scanning, Nav::default()));
    let mut some = ready();
    some.stations = found(4);
    let station = some.stations[1].clone();
    all.push(scene("carriers_some", some.clone(), Nav::default()));
    let mut many = ready();
    many.stations = found(40);
    all.push(scene("carriers_many", many, Nav::default()));
    all.push(scene("bands", ready(), on(BandsPage)));
    all.push(scene("cell_found", some, on(CellPage::new(&station))));

    // Listening.
    let story = stories::talkers();
    let middle = at(3, 1, 1);
    let talking = once("1", &story, middle, |_| {});
    let mut heard_cell = talking.clone();
    let mut here = found(1).remove(0);
    here.hz = MAIN_HZ as f64;
    here.identity = identity(&story.carriers[0]);
    here.sysinfo = talking.cells[0].sysinfo;
    here.strength_db = 24.0;
    heard_cell.stations = vec![here.clone()];
    all.push(scene(
        "cell_heard",
        heard_cell.clone(),
        on(CellPage::new(&here)),
    ));
    let mut nav = on(CellPage::new(&here));
    let _ = nav.key(Key::Run, false, 0, &heard_cell);
    all.push(scene("cell_details", heard_cell.clone(), nav));
    let entry = talking.log(Filter::All).next().expect("a call").number;
    let live = |name, board| scene(name, board, on(LivePage::default()));
    all.push(live("live_call", talking.clone()));
    let mut named = talking.clone();
    named.settings.set_name(4711, "Main gate");
    all.push(live("live_named", named));
    all.push(live("live_waiting", once("2", &story, at(1, 1, 1), |_| {})));
    all.push(live(
        "live_held",
        once("3", &story, middle, |board| {
            board.settings.held = Some(4711);
            board.settings.mute = true;
            widest(board);
        }),
    ));
    all.push(live(
        "live_encrypted",
        once("4", &stories::encrypted(), at(2, 6, 1), |_| {}),
    ));
    let cipher = stories::named_cipher(1);
    let hidden = once("10", &cipher, at(2, 6, 1), |_| {});
    all.push(live("live_cipher", hidden.clone()));
    let mut noise = hidden.clone();
    noise.settings.play_encrypted = true;
    let call = *noise.calls.keys().next().expect("a call");
    noise.apply(&Event::Speech(Report::Hearing(Some(call))));
    noise.apply(&Event::Speech(Report::Output(Output::Playing)));
    all.push(live("live_noise", noise));
    let mut here = here.clone();
    here.sysinfo = hidden.cells[0].sysinfo;
    let mut found = hidden;
    found.stations = vec![here.clone()];
    all.push(scene("carriers_cipher", found.clone(), Nav::default()));
    let mut nav = on(CellPage::new(&here));
    let _ = nav.key(Key::Run, false, 0, &found);
    all.push(scene("cell_cipher", found.clone(), nav));
    let hidden_entry = found.log(Filter::Calls).next().expect("a call").number;
    all.push(scene(
        "entry_encrypted",
        found,
        on(EntryPage::new(hidden_entry)),
    ));
    all.push(live(
        "live_end_to_end",
        once("11", &stories::end_to_end(), at(2, 6, 1), |_| {}),
    ));
    all.push(live(
        "live_two_carriers",
        once("5", &stories::moved(), at(4, 1, 1), |_| {}),
    ));
    let mut four = once("12", &stories::full(), at(4, 1, 1), |_| {});
    four.hearing = four.calls.keys().next().copied();
    four.output = Output::Playing;
    all.push(live("live_four_calls", four));
    let mut idle = ready();
    idle.task = Task::Listen(MAIN_HZ);
    all.push(live("live_no_signal", idle));
    let mut gone = Board::new(settings());
    gone.task = Task::Listen(MAIN_HZ);
    gone.radio = Radio::Trouble(Trouble::Unplugged, "gone".to_owned());
    all.push(live("live_unplugged", gone));

    // The log.
    all.push(scene("log_empty", ready(), on(LogPage::default())));
    let story = stories::messages();
    let quiet = once("6", &story, story.slots, |_| {});
    all.push(scene("log_calls", some_calls(), on(LogPage::default())));
    all.push(scene("log_messages", quiet.clone(), on(LogPage::default())));
    let wide = once("7", &stories::talkers(), stories::talkers().slots, widest);
    all.push(scene("log_wide", wide, on(LogPage::default())));
    all.push(scene(
        "entry_call",
        talking.clone(),
        on(EntryPage::new(entry)),
    ));
    let told = once("8", &story, story.slots, |board| {
        board.settings.content = true
    });
    let number = |board: &Board| {
        let entry = board.log(Filter::Messages).last();
        entry.expect("a message").number
    };
    let page = EntryPage::new(number(&told));
    all.push(scene("entry_message", told, on(page)));
    let page = EntryPage::new(number(&quiet));
    all.push(scene("entry_message_hidden", quiet, on(page)));

    // The spectrum.
    let mut board = heard_cell.clone();
    board.apply(&Event::Spectrum(spectrum()));
    all.push(scene(
        "spectrum",
        board,
        on(SpectrumPage::at(MAIN_HZ as f64)),
    ));
    all.push(scene(
        "spectrum_empty",
        ready(),
        on(SpectrumPage::default()),
    ));

    // Groups and settings.
    let grouped = once("9", &stories::talkers(), middle, |board| {
        board.settings.held = Some(4711);
        board.settings.skipped.extend([9, 16_777_215]);
        board.settings.set_name(16_777_215, "Everybody");
        widest(board);
    });
    all.push(scene("groups", grouped, on(GroupsPage)));
    all.push(scene("groups_none", ready(), on(GroupsPage)));
    all.push(scene("group", talking, on(GroupPage::new(4711))));
    all.push(scene("more", ready(), on(MorePage)));
    let mut last = scene("more_end", ready(), on(MorePage));
    last.down = 5;
    all.push(last);
    all.push(scene("settings", ready(), on(SettingsPage::default())));
    all.push(scene("receiver", ready(), on(ReceiverPage::default())));
    let mut wide = ready();
    let device = wide.device.as_mut().expect("a device");
    (device.rates, device.sample_rate) = (
        vec![2_500_000, 3_000_000, 6_000_000, 10_000_000],
        10_000_000,
    );
    let kept = tetra::app::board::settings::Radio {
        sample_rate: Some(10_000_000),
        ..tetra::app::board::settings::Radio::default()
    };
    wide.settings.radios.insert(device.key.clone(), kept);
    all.push(scene("bandwidth", wide, on(BandwidthPage)));
    let mut tuned = ready();
    tuned.settings.used(420_037_500);
    tuned.settings.used(MAIN_HZ);
    all.push(scene("tune", tuned, on(TunePage)));

    // To read.
    all.push(scene("help", ready(), on(Reading::help())));
    all.push(scene("about", ready(), on(Reading::about())));
    let mut last = scene("about_end", ready(), on(Reading::about()));
    last.down = 100;
    all.push(last);
    let first = Board::new(Settings::default());
    let question = Question::legal(&first, Vec::new());
    all.push(scene("legal", first, on(question)));
    let mut noticed = ready();
    noticed
        .tell("52 events saved to /home/user/.local/share/tetra-app/exports/20260101-120000.jsonl");
    all.push(scene("notice", noticed, Nav::default()));
    let mut silent = ready();
    let missing = "the speech decoder is not installed. The user guide says how";
    silent.apply(&Event::Speech(Report::Decoder(Some(missing.to_owned()))));
    all.push(scene("no_speech", silent.clone(), Nav::default()));
    let states = [
        (
            "speech_running",
            Install::Running {
                seconds: 17,
                output: [
                    "== checking 361169 bytes ==",
                    "== compiling ==",
                    "decoder.c",
                    "sdec_tet.c",
                    "sub_sc_d.c",
                    "sub_dsp.c",
                ]
                .map(str::to_owned)
                .to_vec(),
            },
        ),
        ("speech_done", Install::Done),
        (
            "speech_failed",
            Install::Failed(
                "the download from ETSI has failed. Is there an internet connection?".to_owned(),
            ),
        ),
    ];
    for (name, state) in states {
        let mut board = silent.clone();
        board.install = state;
        all.push(scene(name, board, Nav::default()));
    }
    all
}
