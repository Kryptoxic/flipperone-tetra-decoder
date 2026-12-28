//! What the pages show and what the keys do, without drawing.

mod support;

use std::time::{Duration, SystemTime};

use support::panel::{self, during, offers, on, ready, settings};
use support::tx::script::at;
use support::tx::stories::{self, MAIN_HZ};
use tetra::app::board::{Board, Filter, Gain, Radio, Settings, Silence, Task, Trouble, What};
use tetra::app::live::Event;
use tetra::app::station::Order;
use tetra::store::settings::Chase;
use tetra::ui::model::advice::{ADVICE, State, advice};
use tetra::ui::model::carriers::ordered;
use tetra::ui::model::groups::{GroupPage, GroupsPage};
use tetra::ui::model::live::{ALL_ENCRYPTED, LivePage};
use tetra::ui::model::log::{EntryPage, LogPage};
use tetra::ui::model::settings::{BandsPage, ReceiverPage, SettingsPage, TunePage};
use tetra::ui::model::spectrum::SpectrumPage;
use tetra::ui::model::{BACK, Body, CLOSE, Key, PageView, Row};
use tetra::ui::nav::{Effect, Nav};

const KEYS: [Key; 11] = [
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Ok,
    Key::Back,
    Key::Escape,
    Key::View,
    Key::Power,
    Key::Edit,
    Key::Run,
];

/// Presses keys, and does what the station would do with settings.
fn press(nav: &mut Nav, board: &mut Board, keys: &[Key]) -> Vec<Effect> {
    let mut all = Vec::new();
    for key in keys {
        let _ = nav.view(board);
        for effect in nav.key(*key, false, 20, board) {
            if let Effect::Order(Order::Set(settings)) = &effect {
                board.settings.clone_from(settings);
            }
            all.push(effect);
        }
    }
    all
}

fn write(nav: &mut Nav, board: &mut Board, text: &str) -> Vec<Effect> {
    let effects = nav.typed(text, board);
    for effect in &effects {
        if let Effect::Order(Order::Set(settings)) = effect {
            board.settings.clone_from(settings);
        }
    }
    effects
}

/// All words on a page.
fn words(view: &PageView) -> String {
    let mut all = Vec::new();
    match &view.body {
        Body::Menu { title, items } => {
            all.push(title.clone());
            for item in items {
                all.push(format!("{} {} {}", item.label, item.tag, item.status));
            }
        }
        Body::Detail(rows) => {
            for row in rows {
                all.push(match row {
                    Row::Heading(text) | Row::Text(text) => text.clone(),
                    Row::Pair(name, value) => format!("{name}: {value}"),
                    Row::Rule => "--".to_owned(),
                });
            }
        }
        Body::Live(live) => {
            all.push(format!("{} {}", live.title, live.which));
            for slot in &live.slots {
                let mark = if slot.is_heard { "*" } else { "" };
                all.push(format!("{}{mark} | {}", slot.text, slot.status));
            }
            match &live.heard {
                Some(heard) => all.push(format!("{heard:?}")),
                None => all.push(live.note.clone()),
            }
        }
        Body::Spectrum(view) => {
            all.push(format!("{} {} {}", view.readout, view.scale, view.note));
        }
    }
    all.join("\n")
}

fn shown(nav: &mut Nav, board: &mut Board) -> String {
    words(&nav.view(board))
}

fn is_order(effects: &[Effect], order: &Order) -> bool {
    effects.contains(&Effect::Order(order.clone()))
}

#[test]
fn every_state_says_what_to_do() {
    let troubles = [
        Trouble::NoReceiver,
        Trouble::InUse,
        Trouble::Unsuitable,
        Trouble::NeedsSdrPlay,
        Trouble::DriverMissing,
        Trouble::Unplugged,
        Trouble::Failed,
    ];
    let others = [State::NothingFound, State::NothingYet, State::Resting];
    let states: Vec<State> = troubles
        .map(State::Trouble)
        .into_iter()
        .chain(others)
        .collect();
    assert_eq!(states.len(), ADVICE.len());
    for state in states {
        let found = advice(state);
        assert_eq!(found.state, state);
        let mut board = ready();
        match state {
            State::Trouble(trouble) => {
                board.radio = Radio::Trouble(trouble, "what the driver said".to_owned());
            }
            State::Resting => board.radio = Radio::Resting(10),
            State::NothingFound => board.was_scanned = true,
            State::NothingYet => {}
        }
        let mut nav = Nav::default();
        let view = nav.view(&mut board);
        assert!(words(&view).starts_with(found.message), "{state:?}");
        assert_eq!(view.keys[0], CLOSE);
        // Every key on offer does something, on this page and from here.
        for (label, _) in found.deeds {
            let slot = view.keys.iter().position(|key| key == label);
            let slot = slot.unwrap_or_else(|| panic!("{state:?} has no key {label}"));
            let key = [Key::Escape, Key::View, Key::Power, Key::Edit, Key::Run][slot];
            let mut nav = Nav::default();
            let effects = press(&mut nav, &mut board, &[key]);
            assert!(nav.depth() > 1 || !effects.is_empty(), "{state:?} {label}");
        }
    }
}

#[test]
fn every_label_does_something_and_nothing_else_does() {
    for scene in panel::all() {
        let labels = {
            let (mut nav, mut board) = (scene.nav, scene.board);
            nav.view(&mut board).keys
        };
        for (slot, label) in labels.iter().enumerate().skip(1) {
            let key = [Key::Escape, Key::View, Key::Power, Key::Edit, Key::Run][slot];
            let again = panel::all().into_iter().find(|s| s.name == scene.name);
            let mut again = again.expect("the same scene");
            let before = shown(&mut again.nav, &mut again.board);
            let depth = again.nav.depth();
            let effects = press(&mut again.nav, &mut again.board, &[key]);
            let after = shown(&mut again.nav, &mut again.board);
            let does = !effects.is_empty() || again.nav.depth() != depth || before != after;
            let name = scene.name;
            if label.is_empty() {
                assert!(!does, "{name}: key {slot} has no label and does something");
            } else {
                // These need something to work on.
                let may_not = match *label {
                    "Hold" | "Skip" => name.starts_with("live"),
                    "Clear" => name == "log_empty",
                    "Zoom" => name == "spectrum_empty",
                    "Edit" => name == "settings" || name == "receiver",
                    _ => false,
                };
                assert!(does || may_not, "{name}: {label} does nothing");
            }
        }
    }
}

#[test]
fn back_and_escape_do_what_flipper_asks() {
    for mut scene in panel::all() {
        let name = scene.name;
        let depth = {
            let _ = scene.nav.view(&mut scene.board);
            scene.nav.depth()
        };
        let label = scene.nav.view(&mut scene.board).keys[0];
        assert_eq!(label, if depth == 1 { CLOSE } else { BACK }, "{name}");
        for key in [Key::Back, Key::Escape] {
            let mut again = panel::all()
                .into_iter()
                .find(|s| s.name == name)
                .expect("again");
            let effects = press(&mut again.nav, &mut again.board, &[key]);
            let effects: Vec<_> = effects
                .into_iter()
                .filter(|effect| !matches!(effect, Effect::Order(Order::Watch(_))))
                .collect();
            if depth > 1 {
                assert_eq!((again.nav.depth(), effects), (depth - 1, vec![]), "{name}");
            } else if key == Key::Back {
                assert_eq!(effects, [Effect::Leave], "{name}");
            } else {
                assert_eq!(effects, [Effect::Close], "{name}");
            }
        }
    }
}

#[test]
fn a_held_key_opens_nothing_and_does_not_leave() {
    for scene in panel::all() {
        let (mut nav, mut board) = (scene.nav, scene.board);
        let _ = nav.view(&mut board);
        let depth = nav.depth();
        for key in KEYS {
            if matches!(key, Key::Left | Key::Right) {
                continue;
            }
            assert_eq!(nav.key(key, true, 20, &board), [], "{} {key:?}", scene.name);
            assert_eq!(nav.depth(), depth);
        }
    }
}

#[test]
fn no_order_of_keys_does_harm() {
    // Every page with every state behind it, and keys at random.
    let mut random = 1_u32;
    let mut next = |below: usize| {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (random >> 16) as usize % below
    };
    for _ in 0..20 {
        for mut scene in panel::all() {
            for _ in 0..40 {
                let key = KEYS[next(KEYS.len())];
                for effect in press(&mut scene.nav, &mut scene.board, &[key]) {
                    if let Effect::Type { .. } = effect {
                        let text = ["", "4711", "390.2", "380-385", "x\u{0}ü"][next(5)];
                        write(&mut scene.nav, &mut scene.board, text);
                    }
                }
            }
        }
    }
}

#[test]
fn the_best_cell_of_each_network_comes_first() {
    let stations = panel::found(12);
    let ordered = ordered(&stations);
    let networks: Vec<_> = ordered
        .iter()
        .map(|s| (s.identity.mcc, s.identity.mnc))
        .collect();
    let mut first = networks[..3].to_vec();
    first.sort_unstable();
    first.dedup();
    assert_eq!(first.len(), 3, "{networks:?}");
    assert!(ordered[..3].iter().all(|station| station.is_main));
    assert_eq!(ordered.len(), 12);
}

#[test]
fn the_cursor_stays_on_its_line_when_the_list_changes() {
    let mut board = ready();
    board.stations = panel::found(6);
    let mut nav = Nav::default();
    press(&mut nav, &mut board, &[Key::Down, Key::Down]);
    let label = |nav: &mut Nav, board: &mut Board| {
        let view = nav.view(board);
        match &view.body {
            Body::Menu { items, .. } => items[view.cursor].label.clone(),
            other => panic!("{other:?}"),
        }
    };
    let before = label(&mut nav, &mut board);
    let mut stronger = board.stations[5].clone();
    stronger.identity.mnc = 77;
    stronger.hz = 399_012_500.0;
    stronger.strength_db = 60.0;
    stronger.is_main = true;
    board.stations.push(stronger);
    assert_eq!(label(&mut nav, &mut board), before);
    // Fewer lines than before.
    board.stations.truncate(1);
    label(&mut nav, &mut board);
}

#[test]
fn nothing_is_received_before_the_notice_is_accepted() {
    let mut board = ready();
    board.settings = Settings::default();
    let mut nav = Nav::default();
    assert_eq!(press(&mut nav, &mut board, &[Key::View]), []);
    assert!(shown(&mut nav, &mut board).contains("forbidden in many countries"));
    // Ok is pressed too easily to count.
    assert_eq!(press(&mut nav, &mut board, &[Key::Ok]), []);
    let effects = press(&mut nav, &mut board, &[Key::Run]);
    assert!(is_order(&effects, &Order::Scan));
    assert!(board.settings.notice_read);
    // Only once.
    let effects = press(&mut nav, &mut board, &[Key::View]);
    assert_eq!(effects, [Effect::Order(Order::Scan)]);

    // Refusing receives nothing, whichever way one tries.
    board.settings = Settings::default();
    let mut nav = on(TunePage);
    press(&mut nav, &mut board, &[Key::Run]);
    assert_eq!(write(&mut nav, &mut board, "390.2125"), []);
    assert_eq!(press(&mut nav, &mut board, &[Key::Back]), []);
}

#[test]
fn what_needs_consent_asks_and_starts_switched_off() {
    let mut board = ready();
    board.settings = Settings::default();
    let record = |board: &Board| board.settings.record;
    let content = |board: &Board| board.settings.content;
    let power = |board: &Board| board.settings.radios.values().any(|radio| radio.bias_tee);
    let find = |nav: &mut Nav, board: &mut Board, label: &str| {
        let view = nav.view(board);
        let Body::Menu { items, .. } = &view.body else {
            panic!("no list")
        };
        let at = items.iter().position(|item| item.label == label);
        let downs = vec![Key::Down; at.expect("the line")];
        press(nav, board, &downs);
    };
    type Case<'a> = (&'a str, &'a dyn Fn(&Board) -> bool, fn() -> Nav);
    let cases: [Case<'_>; 3] = [
        ("Record calls", &record, || on(SettingsPage::default())),
        ("Keep messages", &content, || on(SettingsPage::default())),
        ("Antenna power", &power, || on(ReceiverPage::default())),
    ];
    for (label, is_on, page) in cases {
        assert!(!is_on(&board), "{label}");
        for key in [Key::Ok, Key::Run, Key::Right, Key::Left] {
            let mut nav = page();
            find(&mut nav, &mut board, label);
            press(&mut nav, &mut board, &[key]);
            assert!(!is_on(&board), "{label} did not ask");
            assert_eq!(nav.view(&mut board).keys[4], "Turn on", "{label}");
            press(&mut nav, &mut board, &[Key::Ok, Key::Back]);
            assert!(!is_on(&board), "{label} is on after a no");
        }
        let mut nav = page();
        find(&mut nav, &mut board, label);
        press(&mut nav, &mut board, &[Key::Ok, Key::Run]);
        assert!(is_on(&board), "{label}");
        // Off again at once.
        press(&mut nav, &mut board, &[Key::Ok]);
        assert!(!is_on(&board), "{label}");
    }
}

#[test]
fn a_call_is_shown_while_it_goes_on() {
    let story = stories::talkers();
    let mut board = during(&story, at(3, 1, 1), |_| {});
    let mut nav = on(LivePage::default());
    let text = shown(&mut nav, &mut board);
    assert!(text.contains("901/9999  390.2125"), "{text}");
    assert!(text.contains("4711* | "), "{text}");
    assert!(text.contains("control"), "{text}");
    assert!(text.contains("1234570 talks"), "{text}");
    assert!(text.contains("silence: \"\""), "{text}");
    let mut after = during(&story, story.slots, |_| {});
    assert!(shown(&mut nav, &mut after).contains("Waiting for a call"));
    let entry = after.log(Filter::Calls).next().expect("the call");
    let What::Call { talkers, ended, .. } = &entry.what else {
        panic!("{entry:?}")
    };
    let talkers: Vec<u32> = talkers.iter().map(|who| who.ssi).collect();
    assert_eq!(talkers, [1_234_567, 1_234_570, 1_234_571]);
    assert!(ended.is_some());
    assert_eq!(after.log(Filter::All).count(), 1);
}

#[test]
fn a_carrier_without_control_shows_four_calls() {
    let mut board = during(&stories::full(), at(4, 1, 1), |_| {});
    board.hearing = board.calls.keys().next().copied();
    let mut nav = on(LivePage::default());
    let text = shown(&mut nav, &mut board);
    assert!(
        text.contains("390.5125") && text.contains("Carrier 2/2"),
        "{text}"
    );
    for group in 4711..=4714 {
        assert!(text.contains(&group.to_string()), "{group}: {text}");
    }
    assert!(!text.contains("control"), "{text}");
    // The first timeslot is a call as every other.
    press(&mut nav, &mut board, &[Key::Ok]);
    let text = shown(&mut nav, &mut board);
    assert!(text.contains("4711"), "{text}");
    // On the main carrier it is for control, and says so.
    let mut nav = on(LivePage::default());
    press(&mut nav, &mut board, &[Key::Down]);
    assert!(shown(&mut nav, &mut board).contains("control"));
    press(&mut nav, &mut board, &[Key::Ok]);
    let text = shown(&mut nav, &mut board);
    assert!(text.contains("announces calls here"), "{text}");
}

#[test]
fn chasing_has_three_steps() {
    let mut board = ready();
    let mut nav = on(SettingsPage::default());
    press(&mut nav, &mut board, &[Key::Down; 8]);
    let view = nav.view(&mut board);
    let Body::Menu { items, .. } = &view.body else {
        panic!("{view:?}");
    };
    assert_eq!(items[8].hint, "Stay on the control channel");
    let mut at = |key, board: &mut Board| {
        press(&mut nav, board, &[key]);
        board.settings.chase
    };
    assert_eq!(at(Key::Left, &mut board), Chase::Off);
    assert_eq!(at(Key::Right, &mut board), Chase::Held);
    assert_eq!(at(Key::Right, &mut board), Chase::Any);
    assert_eq!(at(Key::Right, &mut board), Chase::Any);
    assert_eq!(board.policy().chase, Chase::Any);
    assert_eq!(at(Key::Ok, &mut board), Chase::Off);
}

#[test]
fn silence_is_explained() {
    let story = stories::talkers();
    let why = |change: fn(&mut Board)| {
        let board = during(&story, at(3, 1, 1), change);
        let call = board.calls.values().next().expect("a call");
        board.silence(call)
    };
    assert_eq!(why(|_| {}), None);
    assert_eq!(why(|b| b.settings.mute = true), Some(Silence::Muted));
    let skipped = why(|b| {
        b.settings.skipped.insert(4711);
    });
    assert_eq!(skipped, Some(Silence::Skipped));

    let mut board = during(&stories::encrypted(), at(2, 6, 1), |_| {});
    let mut nav = on(LivePage::default());
    let text = shown(&mut nav, &mut board);
    assert!(
        text.contains(ALL_ENCRYPTED) && text.contains("ENC"),
        "{text}"
    );
    // The number of an encrypted radio is not the real one.
    assert!(!text.contains(&0x12_3456.to_string()), "{text}");
    press(&mut nav, &mut board, &[Key::Run]);
    let text = shown(&mut nav, &mut board);
    assert!(text.contains("hidden") && text.contains("ENC"), "{text}");
}

#[test]
fn the_kind_of_encryption_is_named_as_far_as_it_was_told() {
    let page = |story: &stories::Story| {
        let mut board = during(story, at(2, 6, 1), |_| {});
        let entry = board.log(Filter::Calls).next().expect("a call").number;
        let live = shown(&mut on(LivePage::default()), &mut board);
        (live, shown(&mut on(EntryPage::new(entry)), &mut board))
    };
    for (ksg, name) in (0..7).zip(["TEA1", "TEA2", "TEA3", "TEA4", "TEA5", "TEA6", "TEA7"]) {
        let (live, entry) = page(&stories::named_cipher(ksg));
        assert!(live.contains(&format!("| {name}")), "{live}");
        assert!(
            entry.contains(&format!("Encryption: {name}, class 3")),
            "{entry}"
        );
    }
    // The network's own cipher has no name.
    let (live, entry) = page(&stories::named_cipher(9));
    assert!(live.contains("| ENC"), "{live}");
    assert!(entry.contains("proprietary (9), class 3"), "{entry}");
    // Nobody said which. It is not guessed.
    let (live, entry) = page(&stories::encrypted());
    assert!(live.contains("| ENC") && !live.contains("TEA"), "{live}");
    assert!(entry.contains("Encryption: type not sent"), "{entry}");
    let (live, entry) = page(&stories::end_to_end());
    assert!(live.contains("4711 | E2E"), "{live}");
    assert!(entry.contains("Encryption: end-to-end"), "{entry}");
    let (live, entry) = page(&stories::talkers());
    assert!(!live.contains("ENC") && !live.contains("E2E"), "{live}");
    assert!(entry.contains("Encryption: none"), "{entry}");
}

#[test]
fn encrypted_calls_are_played_and_stopped_with_a_key() {
    let mut board = during(&stories::encrypted(), at(2, 6, 1), |_| {});
    let mut nav = on(LivePage::default());
    assert!(!board.settings.play_encrypted && board.policy().clear_only);
    assert_eq!(nav.view(&mut board).keys[1], "Play");
    press(&mut nav, &mut board, &[Key::View]);
    assert!(board.settings.play_encrypted && !board.policy().clear_only);
    // The program answers that it is heard.
    board.hearing = board.calls.keys().next().copied();
    let text = shown(&mut nav, &mut board);
    assert!(text.contains("Noise only"), "{text}");
    assert_eq!(nav.view(&mut board).keys[1], "Stop");
    press(&mut nav, &mut board, &[Key::View]);
    assert!(!board.settings.play_encrypted);
    // Not on offer where there is something to understand.
    let mut board = during(&stories::talkers(), at(3, 1, 1), |_| {});
    assert_eq!(nav.view(&mut board).keys[1], "Hold");
}

#[test]
fn hold_and_skip_follow_the_call_that_is_heard() {
    let mut board = during(&stories::talkers(), at(3, 1, 1), |_| {});
    let mut nav = on(LivePage::default());
    press(&mut nav, &mut board, &[Key::View]);
    assert_eq!(board.settings.held, Some(4711));
    assert_eq!(nav.view(&mut board).keys[1], "Let go");
    press(&mut nav, &mut board, &[Key::View]);
    assert_eq!(board.settings.held, None);
    press(&mut nav, &mut board, &[Key::View, Key::Power]);
    assert_eq!(board.settings.held, None);
    assert!(board.settings.skipped.contains(&4711));
    press(&mut nav, &mut board, &[Key::Edit]);
    assert!(board.settings.mute);
}

#[test]
fn the_talk_key_holds_while_it_is_down() {
    let mut board = during(&stories::talkers(), at(3, 1, 1), |_| {});
    let mut nav = on(LivePage::default());
    let press = |group| Effect::Order(Order::Press(group));
    assert_eq!(nav.key(Key::Ptt, false, 0, &board), [press(Some(4711))]);
    // It repeats, and what is heard may change meanwhile.
    board.hearing = None;
    for _ in 0..20 {
        assert_eq!(nav.key(Key::Ptt, true, 0, &board), []);
        assert_eq!(nav.key(Key::Ptt, false, 0, &board), []);
    }
    assert_eq!(nav.key_up(Key::Run), []);
    assert_eq!(nav.key_up(Key::Ptt), [press(None)]);
    assert_eq!(nav.key_up(Key::Ptt), []);
    // With nothing to hold it does nothing.
    assert_eq!(nav.key(Key::Ptt, false, 0, &board), []);
    assert_eq!(nav.key_up(Key::Ptt), []);
}

#[test]
fn letting_go_returns_to_the_group_of_the_settings() {
    let mut board = ready();
    board.settings.held = Some(9);
    board.pressed = Some(4711);
    assert_eq!(board.policy().hold, Some(4711));
    board.pressed = None;
    assert_eq!(board.policy().hold, Some(9));
}

#[test]
fn another_carrier_is_a_key_away() {
    let mut board = during(&stories::moved(), at(4, 1, 1), |_| {});
    let mut nav = on(LivePage::default());
    // The call has moved to the second one, so that is shown.
    let text = shown(&mut nav, &mut board);
    assert!(text.contains("390.5125 Carrier 2/2"), "{text}");
    press(&mut nav, &mut board, &[Key::Down]);
    assert!(shown(&mut nav, &mut board).contains("390.2125 Carrier 1/2"));
    press(&mut nav, &mut board, &[Key::Up]);
    assert!(shown(&mut nav, &mut board).contains("390.5125 Carrier 2/2"));
}

#[test]
fn messages_are_shown_only_with_consent() {
    let story = stories::messages();
    let mut quiet = during(&story, story.slots, |_| {});
    let mut nav = on(LogPage::default());
    let text = shown(&mut nav, &mut quiet);
    assert!(text.contains("4711 < text"), "{text}");
    assert!(!text.contains("made up"), "{text}");
    let (lines, _) = quiet.journal();
    assert!(!lines.is_empty());
    assert!(
        lines
            .iter()
            .all(|line| !line.to_string().contains("made up"))
    );

    let mut told = during(&story, story.slots, |b| b.settings.content = true);
    let text = shown(&mut nav, &mut told);
    assert!(text.contains(stories::TEXT), "{text}");
    let (lines, _) = told.journal();
    assert!(
        lines
            .iter()
            .any(|line| line.to_string().contains(stories::TEXT))
    );

    // The filter.
    press(&mut nav, &mut told, &[Key::View]);
    assert!(shown(&mut nav, &mut told).starts_with("Calls: nothing yet"));
    press(&mut nav, &mut told, &[Key::View, Key::View]);
    assert!(shown(&mut nav, &mut told).contains("registered"));
}

#[test]
fn the_log_is_emptied_only_after_a_question() {
    let mut board = during(&stories::talkers(), at(3, 1, 1), |_| {});
    let mut nav = on(LogPage::default());
    assert_eq!(press(&mut nav, &mut board, &[Key::Edit]), []);
    let effects = press(&mut nav, &mut board, &[Key::Run]);
    assert_eq!(effects, [Effect::Order(Order::ClearLog)]);
    board.clear_log();
    assert_eq!(board.log(Filter::All).count(), 0);
    // The call that goes on gets a new entry with its next event.
    let story = stories::talkers();
    let call = board.calls.values().next().expect("a call").clone();
    let ended = tetra::decode::session::Event::CallEnded {
        call: Box::new(call),
        reason: tetra::app::board::EndReason::Released(13),
    };
    let at = support::follow::moment(story.slots);
    board.apply(&Event::Heard { at, event: ended });
    assert_eq!(board.log(Filter::All).count(), 1);
}

#[test]
fn groups_are_named_and_added() {
    let mut board = ready();
    let mut nav = on(GroupsPage);
    press(&mut nav, &mut board, &[Key::Run]);
    write(&mut nav, &mut board, "no number");
    assert!(shown(&mut nav, &mut board).contains("digits only"));
    press(&mut nav, &mut board, &[Key::Back, Key::Run]);
    write(&mut nav, &mut board, "4711");
    press(&mut nav, &mut board, &[Key::Down, Key::Down, Key::Ok]);
    write(&mut nav, &mut board, "Wächter");
    assert_eq!(board.settings.name(4711), Some("Wächter"));
    let mut nav = on(GroupsPage);
    assert!(shown(&mut nav, &mut board).contains("4711  Wächter"));
    let mut nav = on(GroupPage::new(4711));
    press(&mut nav, &mut board, &[Key::Ok]);
    assert_eq!(board.settings.held, Some(4711));
}

#[test]
fn bands_are_switched_added_and_deleted() {
    let mut board = ready();
    let mut nav = on(BandsPage);
    press(&mut nav, &mut board, &[Key::Ok]);
    assert!(!board.settings.bands[0].on);
    write(&mut nav, &mut board, "400-380");
    assert!(shown(&mut nav, &mut board).contains("Not a band"));
    press(&mut nav, &mut board, &[Key::Back]);
    write(&mut nav, &mut board, "806-825");
    assert_eq!(board.settings.bands.len(), 5);
    // Ours cannot be deleted.
    press(&mut nav, &mut board, &[Key::Edit, Key::Back]);
    assert_eq!(board.settings.bands.len(), 5);
    press(&mut nav, &mut board, &[Key::Up, Key::Edit]);
    assert_eq!(board.settings.bands.len(), 4);
}

#[test]
fn a_frequency_can_be_typed() {
    let mut board = ready();
    let mut nav = on(TunePage);
    let effects = press(&mut nav, &mut board, &[Key::Ok]);
    assert!(matches!(effects[..], [Effect::Type { .. }]));
    let effects = write(&mut nav, &mut board, "390.2125");
    assert_eq!(effects, [Effect::Order(Order::Listen(MAIN_HZ))]);
    // Back from there leads to where one came from, not to the question.
    press(&mut nav, &mut board, &[Key::Back]);
    assert_eq!(nav.depth(), 1);
}

#[test]
fn the_receiver_is_set_by_its_own_steps() {
    let mut board = ready();
    let gain = |board: &Board| board.settings.radios.get(&panel::device().key).copied();
    let mut nav = on(ReceiverPage::default());
    // Rate, automatic, gain, ppm, power.
    press(&mut nav, &mut board, &[Key::Down, Key::Down, Key::Right]);
    assert_eq!(gain(&board).and_then(|radio| radio.gain_db), Some(36.4));
    press(&mut nav, &mut board, &[Key::Up, Key::Ok]);
    assert!(gain(&board).expect("set").automatic_gain);
    // The bandwidth is a list, and choosing from it leads back.
    press(
        &mut nav,
        &mut board,
        &[Key::Up, Key::Ok, Key::Down, Key::Ok],
    );
    assert_eq!(nav.depth(), 2);
    let slowest = panel::device().rates[0];
    assert_eq!(
        gain(&board).and_then(|radio| radio.sample_rate),
        Some(slowest)
    );
    press(&mut nav, &mut board, &[Key::Ok, Key::Ok]);
    assert_eq!(gain(&board).and_then(|radio| radio.sample_rate), None);
    press(
        &mut nav,
        &mut board,
        &[Key::Down, Key::Down, Key::Down, Key::Ok],
    );
    write(&mut nav, &mut board, "-4");
    assert_eq!(gain(&board).map(|radio| radio.ppm), Some(-4));
    write(&mut nav, &mut board, "5000");
    assert_eq!(gain(&board).map(|radio| radio.ppm), Some(-4));
    // One that is not known can be chosen by hand.
    let mut nav = on(ReceiverPage::default());
    press(&mut nav, &mut board, &[Key::Up, Key::Up, Key::Ok]);
    assert_eq!(board.settings.receiver, Some(offers()[1].key.clone()));
}

#[test]
fn the_spectrum_finds_the_carrier() {
    let mut board = ready();
    board.task = Task::Listen(MAIN_HZ + 87_500);
    board.device.as_mut().expect("a device").gain = Gain::Db(28.0);
    board.apply(&Event::Spectrum(panel::spectrum()));
    let mut nav = on(SpectrumPage::at(MAIN_HZ as f64 + 1_000.0));
    let view = nav.view(&mut board);
    let Body::Spectrum(spectrum) = &view.body else {
        panic!("{view:?}")
    };
    assert_eq!(spectrum.trace.len(), 256);
    let loudest = (0..256).max_by(|a, b| spectrum.trace[*a].total_cmp(&spectrum.trace[*b]));
    assert!(loudest.expect("one").abs_diff(spectrum.cursor) <= 2);
    // Near the grid is on the grid.
    let effects = press(&mut nav, &mut board, &[Key::Ok]);
    assert!(is_order(&effects, &Order::Listen(MAIN_HZ)), "{effects:?}");
    // It is asked for only while somebody looks at it.
    assert!(is_order(&effects, &Order::Watch(false)) || !is_order(&effects, &Order::Watch(true)));
    for _ in 0..200 {
        press(&mut nav, &mut board, &[Key::Back]);
    }
}

#[test]
fn a_restarted_receiver_does_not_mix_up_the_log() {
    let mut board = during(&stories::talkers(), at(3, 1, 1), |_| {});
    board.halt();
    let entry = board.log(Filter::All).next().expect("the call").clone();
    let What::Call { ended, .. } = &entry.what else {
        panic!("{entry:?}")
    };
    assert!(ended.is_some_and(|(took, _)| took > Duration::from_secs(1)));
    assert!(board.calls.is_empty() && board.hearing.is_none());
    board.start(
        panel::device(),
        SystemTime::UNIX_EPOCH + Duration::from_secs(60),
    );
    assert_eq!(board.entry(entry.number), Some(&entry));
}

#[test]
fn what_the_user_must_know_comes_up_once() {
    let mut board = ready();
    board.settings = settings();
    let mut nav = Nav::default();
    board.tell("One");
    board.tell("One");
    assert!(shown(&mut nav, &mut board).contains("One"));
    press(&mut nav, &mut board, &[Key::Ok]);
    assert_eq!(nav.depth(), 1);
    // Not over a question.
    board.settings = Settings::default();
    press(&mut nav, &mut board, &[Key::View]);
    board.tell("Two");
    assert!(shown(&mut nav, &mut board).contains("Before you start"));
    press(&mut nav, &mut board, &[Key::Run]);
    assert!(shown(&mut nav, &mut board).contains("Two"));
}

#[cfg(feature = "voice")]
#[test]
fn a_missing_speech_decoder_is_offered_and_installed_with_a_key() {
    use tetra::app::board::Install;
    use tetra::app::live::Report;

    let lacking = Event::Speech(Report::Decoder(Some("it is not installed".to_owned())));
    let (mut nav, mut board) = (Nav::default(), ready());
    board.apply(&lacking);
    assert!(shown(&mut nav, &mut board).contains("No speech decoder"));
    assert!(press(&mut nav, &mut board, &[Key::Ok]).is_empty());
    let effects = press(&mut nav, &mut board, &[Key::Run]);
    assert!(is_order(&effects, &Order::InstallSpeech));
    board.install = Install::Running {
        seconds: 65,
        output: vec!["compiling".to_owned()],
    };
    let page = shown(&mut nav, &mut board);
    assert!(
        page.contains("1:05") && page.contains("compiling"),
        "{page}"
    );
    assert!(press(&mut nav, &mut board, &[Key::Run]).is_empty());
    // It is asked once. Later it is in the menu.
    press(&mut nav, &mut board, &[Key::Back]);
    board.apply(&lacking);
    assert_eq!(nav.depth(), 1);
    board.install = Install::Failed("no cable".to_owned());
    nav.open(Box::new(tetra::ui::model::settings::MorePage));
    assert!(shown(&mut nav, &mut board).contains("Speech decoder"));
    press(&mut nav, &mut board, &[Key::Up, Key::Ok]);
    assert!(shown(&mut nav, &mut board).contains("no cable"));
    let effects = press(&mut nav, &mut board, &[Key::Run]);
    assert!(is_order(&effects, &Order::InstallSpeech));
    // One that breaks after it was installed can be installed again.
    board.install = Install::Done;
    board.apply(&Event::Speech(Report::Decoder(None)));
    assert!(shown(&mut nav, &mut board).contains("installed"));
    board.apply(&lacking);
    assert_eq!(board.install, Install::Idle);
    assert!(board.offers_speech);
}
