//! Borrowing a USB device, against a flipctl that exists only here.

mod support;

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use support::scratch::Scratch;
use tetra::error::SdrError;
use tetra::sdr::claim::Claim;

/// Answers one connection after the other with the given pieces, flushed one by one, and returns the
/// requests and whether the last connection was closed by the client.
fn flipctl(
    scratch: &Scratch,
    answers: Vec<Vec<&'static str>>,
) -> (PathBuf, JoinHandle<Vec<String>>) {
    let socket = scratch.path().join("flipctl.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    let thread = thread::spawn(move || {
        answers
            .into_iter()
            .map(|pieces| {
                let (mut connection, _) = listener.accept().expect("accept");
                let request = request(&mut connection);
                for piece in pieces {
                    // The client may have hung up already, having read enough.
                    let _ = connection.write_all(piece.as_bytes());
                    let _ = connection.flush();
                    thread::yield_now();
                }
                if request.is_empty() {
                    "nothing".to_owned()
                } else {
                    request
                }
            })
            .collect()
    });
    (socket, thread)
}

fn request(connection: &mut UnixStream) -> String {
    let mut text = Vec::new();
    let mut byte = [0];
    while !text.ends_with(b"\r\n\r\n") {
        if connection.read(&mut byte).expect("read") == 0 {
            break;
        }
        text.push(byte[0]);
    }
    String::from_utf8(text).expect("UTF-8")
}

fn ask(name: &str, answers: Vec<Vec<&'static str>>) -> (Result<Claim, SdrError>, Vec<String>) {
    let scratch = Scratch::new(name);
    let (socket, thread) = flipctl(&scratch, answers);
    let claim = Claim::usb_from(&socket, "1-1.2", Duration::ZERO)
        .map_err(|error| error.sdr().expect("a receiver error").clone());
    (claim, thread.join().expect("flipctl"))
}

const BUSY: &str = "HTTP/1.1 409 Conflict\r\n\r\n{\"error\":\"that USB device is in use\"}\n";

#[test]
fn a_grant_is_held_until_the_claim_is_dropped() {
    let scratch = Scratch::new("grant");
    let socket = scratch.path().join("flipctl.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    let flipctl = thread::spawn(move || {
        let (mut connection, _) = listener.accept().expect("accept");
        let request = request(&mut connection);
        connection
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"claimed\":\"usb/1-1.2\"}\n")
            .expect("answer");
        // Still open: nothing to read, and no end either.
        connection.set_nonblocking(true).expect("nonblocking");
        let early = connection.read(&mut [0]).expect_err("open").kind();
        connection.set_nonblocking(false).expect("blocking");
        (request, early, connection)
    });
    let claim = Claim::usb_from(&socket, "1-1.2", Duration::ZERO).expect("granted");
    assert!(claim.is_held());
    let (request, early, mut connection) = flipctl.join().expect("flipctl");
    assert_eq!(
        request,
        "POST /claim/usb/1-1.2 HTTP/1.1\r\nHost: flipctl\r\nContent-Length: 0\r\n\r\n"
    );
    assert_eq!(early, std::io::ErrorKind::WouldBlock);
    drop(claim);
    assert_eq!(connection.read(&mut [0]).expect("end"), 0, "given back");
}

#[test]
fn each_refusal_keeps_its_reason() {
    let (claim, _) = ask(
        "404",
        vec![vec![
            "HTTP/1.1 404 Not Found\r\n\r\n{\"error\":\"no such thing\"}",
        ]],
    );
    assert_eq!(
        claim.unwrap_err(),
        SdrError::NotFound("no such thing".to_owned())
    );

    let (claim, _) = ask(
        "500",
        vec![vec![
            "HTTP/1.1 500 Oops\r\nX: y\r\n\r\n{ \"error\" : \"1-1 is a \\\"hub\\\"\" }\n",
        ]],
    );
    assert_eq!(
        claim.unwrap_err(),
        SdrError::Refused("1-1 is a \"hub\"".to_owned())
    );

    let (claim, _) = ask(
        "500 without a reason",
        vec![vec!["HTTP/1.1 500 Oops\r\n\r\n"]],
    );
    assert_eq!(
        claim.unwrap_err(),
        SdrError::Refused("flipctl: HTTP/1.1 500 Oops".to_owned())
    );
}

#[test]
fn a_reply_in_pieces_is_put_together() {
    let (claim, _) = ask(
        "pieces",
        vec![vec![
            "HT",
            "TP/1.1 5",
            "00 Oops\r",
            "\n\r\n{\"err",
            "or\":\"later\"",
            "}\n",
        ]],
    );
    assert_eq!(claim.unwrap_err(), SdrError::Refused("later".to_owned()));
}

#[test]
fn a_server_that_hangs_up_or_talks_nonsense_is_a_refusal() {
    for (name, answer) in [
        ("silence", ""),
        ("nonsense", "hello\r\n"),
        ("half", "HTTP/1.1 "),
    ] {
        let (claim, _) = ask(name, vec![vec![answer]]);
        assert!(matches!(claim, Err(SdrError::Refused(_))), "{name}");
    }
}

#[test]
fn a_busy_device_is_asked_for_again() {
    let (claim, requests) = ask(
        "busy",
        vec![vec![BUSY], vec![BUSY], vec!["HTTP/1.1 200 OK\r\n\r\n{}\n"]],
    );
    assert!(claim.expect("in the end").is_held());
    assert_eq!(requests.len(), 3);
}

#[test]
fn a_device_that_stays_busy_is_refused_in_the_end() {
    let (claim, requests) = ask("always busy", vec![vec![BUSY]; 17]);
    assert_eq!(
        claim.unwrap_err(),
        SdrError::Refused("that USB device is in use".to_owned())
    );
    // 16 pauses of half a second are the 8 seconds Flipper's own framework waits.
    assert_eq!(requests.len(), 17);
}

#[test]
fn without_flipctl_nothing_is_asked_and_nothing_held() {
    assert!(
        std::env::var_os("FLIPCTL_SOCKET").is_none(),
        "run the tests outside flipctl"
    );
    assert!(!Claim::usb("1-1.2").expect("free").is_held());
}

#[test]
fn only_a_port_can_be_asked_for() {
    for port in [
        "",
        "1",
        "usb1",
        "1-1:1.0",
        "1-1/../mt7921",
        "1-1\r\nX: y",
        "1-",
        "1-1..2",
    ] {
        let error = Claim::usb_from(std::path::Path::new("/nowhere"), port, Duration::ZERO)
            .expect_err(port);
        assert!(matches!(error.sdr(), Some(SdrError::Invalid(_))), "{port}");
    }
}
