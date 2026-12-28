//! Playing, against a made-up sound server.

mod support;

use std::io::{BufReader, Cursor, Read};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use pulseaudio::protocol::{self, Command};
use support::scratch::Scratch;
use tetra::audio::play::{Player, Settings, State};

/// What the server saw.
#[derive(Debug, PartialEq)]
enum Seen {
    Stream {
        rate: u32,
        channels: u8,
        percent: u32,
    },
    Volume(u32),
    Sound(Vec<i16>),
    Gone,
}

fn percent(volume: &protocol::ChannelVolume) -> u32 {
    let raw = u64::from(volume.channels()[0].as_u32());
    (raw * 100).div_ceil(u64::from(protocol::Volume::NORM.as_u32())) as u32
}

/// Takes one client, and asks it for 10 ms of sound every 2 ms, `rounds` times. Then it is gone.
fn serve(listener: &UnixListener, rounds: usize, seen: &std::sync::mpsc::Sender<Seen>) {
    let (socket, _) = listener.accept().unwrap();
    let mut out = socket.try_clone().unwrap();
    let mut input = BufReader::new(socket);
    let version = protocol::MAX_VERSION;
    let mut rate = 0;
    let mut left = rounds;
    let ask = |out: &mut UnixStream, rate: u32| {
        thread::sleep(Duration::from_millis(2));
        let length = rate / 100 * 2;
        let request = Command::Request(protocol::Request { channel: 5, length });
        protocol::write_command_message(out, u32::MAX, &request, version).is_ok()
    };
    while let Ok(head) = protocol::read_descriptor(&mut input) {
        let mut body = vec![0; head.length as usize];
        if input.read_exact(&mut body).is_err() {
            break;
        }
        if head.channel != u32::MAX {
            assert_eq!(head.channel, 5);
            let (samples, _) = body.as_chunks::<2>();
            let samples = samples.iter().map(|b| i16::from_le_bytes(*b)).collect();
            seen.send(Seen::Sound(samples)).unwrap();
            left -= 1;
            if left == 0 || !ask(&mut out, rate) {
                break;
            }
            continue;
        }
        let mut body = Cursor::new(&body[..]);
        let (number, command) = Command::read_tag_prefixed(&mut body, version).unwrap();
        match command {
            Command::Auth(_) => {
                let reply = protocol::AuthReply {
                    version,
                    ..Default::default()
                };
                protocol::write_reply_message(&mut out, number, &reply, version).unwrap();
            }
            Command::SetClientName(_) => {
                let reply = protocol::SetClientNameReply { client_id: 1 };
                protocol::write_reply_message(&mut out, number, &reply, version).unwrap();
            }
            Command::CreatePlaybackStream(params) => {
                rate = params.sample_spec.sample_rate;
                let stream = Seen::Stream {
                    rate,
                    channels: params.sample_spec.channels,
                    percent: percent(&params.cvolume.unwrap()),
                };
                seen.send(stream).unwrap();
                let reply = protocol::CreatePlaybackStreamReply {
                    channel: 5,
                    stream_index: 77,
                    requested_bytes: rate / 100 * 2,
                    ..Default::default()
                };
                protocol::write_reply_message(&mut out, number, &reply, version).unwrap();
            }
            Command::SetSinkInputVolume(params) => {
                assert_eq!(params.index, 77);
                seen.send(Seen::Volume(percent(&params.volume))).unwrap();
                // The client may be gone by now: the test goes on as soon as it knows the volume.
                if protocol::write_ack_message(&mut out, number).is_err() {
                    break;
                }
            }
            other => panic!("{other:?}"),
        }
    }
    let _ = seen.send(Seen::Gone);
}

fn server(path: PathBuf, rounds: &'static [usize]) -> Receiver<Seen> {
    let listener = UnixListener::bind(path).unwrap();
    let (sender, seen) = channel();
    thread::spawn(move || {
        for rounds in rounds {
            serve(&listener, *rounds, &sender);
        }
    });
    seen
}

fn next(seen: &Receiver<Seen>) -> Seen {
    seen.recv_timeout(Duration::from_secs(20))
        .expect("the server saw nothing")
}

/// The next sound that is not silence.
fn sound(seen: &Receiver<Seen>) -> Vec<i16> {
    loop {
        match next(seen) {
            Seen::Sound(samples) if samples.iter().any(|s| *s != 0) => return samples,
            Seen::Sound(_) => {}
            other => panic!("{other:?}"),
        }
    }
}

fn settings(path: PathBuf, clean_up: bool) -> Settings {
    Settings {
        volume: 40,
        clean_up,
        server: Some(path),
    }
}

#[test]
fn speech_reaches_the_server_and_the_volume_too() {
    let scratch = Scratch::new("speech");
    let path = scratch.path().join("native");
    let seen = server(path.clone(), &[usize::MAX]);
    let mut player = Player::start(settings(path, false)).unwrap();
    for _ in 0..8 {
        player.push(&[5_000; 480]);
    }
    let stream = Seen::Stream {
        rate: 8_000,
        channels: 1,
        percent: 40,
    };
    assert_eq!(next(&seen), stream);
    assert!(sound(&seen).iter().all(|s| (0..=5_000).contains(s)));
    assert_eq!(player.state(), State::Playing);
    player.set_volume(70);
    let volume = (0..500).find_map(|_| match next(&seen) {
        Seen::Volume(percent) => Some(percent),
        _ => None,
    });
    assert_eq!(volume, Some(70));
    drop(player);
    while next(&seen) != Seen::Gone {}
}

#[test]
fn cleaned_up_speech_has_twice_the_rate() {
    let scratch = Scratch::new("clean");
    let path = scratch.path().join("native");
    let seen = server(path.clone(), &[usize::MAX]);
    let player = Player::start(settings(path, true)).unwrap();
    let tone: Vec<i16> = (0..2_400)
        .map(|i| if i % 20 < 10 { 4_000 } else { -4_000 })
        .collect();
    player.push(&tone);
    player.end();
    let stream = Seen::Stream {
        rate: 16_000,
        channels: 1,
        percent: 40,
    };
    assert_eq!(next(&seen), stream);
    sound(&seen);
    player.finish();
}

#[test]
fn a_server_that_goes_away_is_found_again() {
    let scratch = Scratch::new("again");
    let path = scratch.path().join("native");
    let seen = server(path.clone(), &[5, usize::MAX]);
    let player = Player::start(settings(path, false)).unwrap();
    // The decoder goes on all the time.
    let end = Instant::now() + Duration::from_secs(4);
    let mut streams = 0;
    while Instant::now() < end {
        player.push(&[5_000; 480]);
        thread::sleep(Duration::from_millis(50));
        streams += seen
            .try_iter()
            .filter(|seen| matches!(seen, Seen::Stream { .. }))
            .count();
    }
    assert_eq!(streams, 2);
    assert_eq!(player.state(), State::Playing);
}

#[test]
fn without_a_server_nothing_waits() {
    let scratch = Scratch::new("none");
    let begin = Instant::now();
    let player = Player::start(settings(scratch.path().join("nobody"), true)).unwrap();
    player.push(&[5_000; 480]);
    while player.state() == State::Idle {
        assert!(begin.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(player.state(), State::Unavailable(_)));
    let begin = Instant::now();
    for _ in 0..200 {
        player.push(&[5_000; 480]);
        player.wait_for_room();
    }
    player.finish();
    drop(player);
    assert!(
        begin.elapsed() < Duration::from_secs(1),
        "{:?}",
        begin.elapsed()
    );
}
