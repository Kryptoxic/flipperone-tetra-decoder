//! `tetra-cli` from the outside, as a user runs it.

mod support;

use std::io::Write;
use std::net::TcpListener;
use std::process::{Command, Output};
use std::thread;

use support::rng;
use support::scratch::Scratch;
use support::tx::coding::{Cell, MainCarrier};
use support::tx::stories;
use support::tx::{Carrier, Downlink, Modulator, Scene, Site};
use tetra::sdr::SampleFormat;
use tetra::sdr::capture::{FileSink, Gap, Sidecar};

fn run(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tetra-cli"))
        .env_remove("FLIPCTL_SOCKET")
        .env_remove("RUST_LOG")
        .args(arguments)
        .output()
        .expect("run tetra-cli")
}

#[test]
fn help_names_every_command() {
    let output = run(&["--help"]);
    let help = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(output.status.success());
    for command in ["devices", "scan", "listen", "decode", "record"] {
        assert!(help.contains(command), "{command} is missing from:\n{help}");
    }
}

#[test]
fn version_is_the_package_version() {
    let output = run(&["--version"]);
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        concat!("tetra-cli ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn devices_works_whether_or_not_there_are_any() {
    let output = run(&["devices"]);
    assert!(output.status.success(), "{output:?}");
    assert!(!output.stdout.is_empty());
}

#[test]
fn recording_a_recording_keeps_samples_and_gaps() {
    let scratch = Scratch::new("record");
    let (from, to) = (
        scratch.path().join("from.cs16"),
        scratch.path().join("to.cs16"),
    );
    let mut sink =
        FileSink::create(&from, SampleFormat::Cs16, 1_000_000, 390_000_000).expect("create");
    let samples: Vec<_> = (0..700_000)
        .map(|n| num_complex::Complex::new((n % 1_000) as f32 / 32_768.0, 0.0))
        .collect();
    sink.write(&samples, 0).expect("write");
    sink.write(&samples, 123).expect("write");
    sink.finish().expect("finish");

    let (from, to_text) = (from.to_str().expect("UTF-8"), to.to_str().expect("UTF-8"));
    let output = run(&[
        "record",
        "--freq",
        "390",
        "--seconds",
        "1",
        "--source",
        from,
        to_text,
    ]);
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert!(
        said.contains("1000000 samples") && said.contains("1 gaps, 123 samples lost\n"),
        "{said}"
    );
    let sidecar = Sidecar::read(&to).expect("sidecar").expect("there");
    assert_eq!(
        sidecar.gaps,
        [Gap {
            before: 700_000,
            lost: 123
        }]
    );
    assert_eq!(std::fs::metadata(&to).expect("file").len(), 4_000_000);
}

#[test]
fn recording_from_rtl_tcp_ends_with_the_server_and_says_so() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("address").port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        // The header: an R820T with 29 gains.
        stream
            .write_all(b"RTL0\0\0\0\x05\0\0\0\x1d")
            .expect("header");
        stream.write_all(&vec![200; 400_000]).expect("samples");
        // Take the commands, so that closing does not reset the connection.
        stream
            .shutdown(std::net::Shutdown::Write)
            .expect("shutdown");
        let _ = std::io::copy(&mut stream, &mut std::io::sink());
    });
    let scratch = Scratch::new("network");
    let to = scratch.path().join("net.cu8");
    let source = format!("rtl_tcp://127.0.0.1:{port}");
    let output = run(&[
        "record",
        "--freq",
        "392.5",
        "--rate",
        "1.024",
        "--seconds",
        "5",
        "--source",
        &source,
        to.to_str().expect("UTF-8"),
    ]);
    server.join().expect("server");
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{said}");
    assert!(
        said.contains("disconnected") && said.contains("392.500000 MHz, 1.024 Msps"),
        "{said}"
    );
    // What had arrived by then is kept, in whole blocks of 10 ms.
    assert_eq!(
        std::fs::metadata(&to).expect("file").len(),
        200_000 / 10_240 * 10_240 * 2
    );
}

/// Two and a half seconds of two carriers of one cell and one of another.
fn write_capture(path: &std::path::Path) {
    const RATE: u32 = 500_000;
    let cell = |colour| Cell {
        mcc: 901,
        mnc: 9999,
        colour,
    };
    let mut random = rng(1);
    let mut scene = Scene::new(f64::from(RATE)).noise(15.0);
    for (colour, main, hz) in [
        (12, 390_212_500, -37_500.0),
        (12, 390_212_500, 62_500.0),
        (13, 390_350_000, 100_000.0),
    ] {
        let site = Site {
            cell: cell(colour),
            main: MainCarrier::at(main),
            location_area: 1042,
            first: 4320,
            traffic: [0, 0, 9, 0],
            encrypts: false,
            security: None,
        };
        let bits = Downlink::of_site(&site, 180, &mut random).bits;
        scene = scene.carrier(Carrier::new(Modulator::new(&bits)).offset(hz));
    }
    let samples: Vec<_> = scene.take(2.5).iter().map(|s| s * 0.05).collect();
    let mut sink = FileSink::create(path, SampleFormat::Cs16, RATE, 390_250_000).expect("create");
    let (one, two) = samples.split_at(1_100_000);
    sink.write(one, 0).expect("write");
    sink.write(&two[1_000..], 1_000).expect("write");
    sink.finish().expect("finish");
}

#[test]
fn scan_and_decode_read_a_recording() {
    let scratch = Scratch::new("networks");
    let path = scratch.path().join("band.cs16");
    write_capture(&path);
    let path = path.to_str().expect("UTF-8");

    let output = run(&["scan", "--band", "390-391", "--source", path]);
    let (said, errors) = (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    );
    assert!(output.status.success(), "{errors}");
    println!("{said}{errors}");
    let lines: Vec<_> = said.lines().collect();
    assert_eq!(lines.len(), 4, "{said}");
    assert!(lines[0].starts_with("FREQUENCY      MCC  MNC   CC  LA     dB  BLOCKS OK  NOTE"));
    assert!(
        lines[1].starts_with("390.212500 MHz 901  9999  12  1042 "),
        "{said}"
    );
    assert!(lines[1].ends_with("100%       main carrier"), "{said}");
    assert!(
        lines[2].ends_with("main carrier is 390.212500 MHz"),
        "{said}"
    );
    assert!(
        lines[3].starts_with("390.350000 MHz 901  9999  13  1042 "),
        "{said}"
    );
    assert!(errors.contains("corrected"), "{errors}");

    let output = run(&["decode", "--blocks", path]);
    let (said, errors) = (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    );
    assert!(output.status.success(), "{errors}");
    println!(
        "{}\n{errors}",
        said.lines().take(40).collect::<Vec<_>>().join("\n")
    );
    for expected in [
        "BSCH    ok  MCC 901 MNC 9999 CC 12",
        "BNCH    ok  LA 1042, main carrier 390.350000 MHz",
        "AACH    ok  traffic, marker 9",
        "TCH     -",
        " 1/01/18/",
    ] {
        assert!(said.contains(expected), "{expected} is missing");
    }
    assert_eq!(errors.lines().count(), 3, "{errors}");
    assert!(errors.contains("MCC 901 MNC 9999 CC 13"), "{errors}");
}

/// A story as a recording.
fn write_story(path: &std::path::Path, story: &stories::Story) {
    const RATE: u32 = 1_000_000;
    let mut scene = Scene::new(f64::from(RATE)).noise(15.0);
    for script in &story.carriers {
        let bits = script.downlink(story.slots, &mut rng(1)).bits;
        let offset = script.hz as f64 - 390_450_000.0;
        scene = scene.carrier(Carrier::new(Modulator::new(&bits)).offset(offset));
    }
    let seconds = story.slots as f64 * 0.085 / 6.0;
    let samples: Vec<_> = scene.take(seconds).iter().map(|s| s * 0.05).collect();
    let mut sink = FileSink::create(path, SampleFormat::Cs16, RATE, 390_450_000).expect("create");
    sink.write(&samples, 0).expect("write");
    sink.finish().expect("finish");
}

fn lines(output: &Output) -> Vec<String> {
    assert!(output.status.success(), "{output:?}");
    let said = String::from_utf8_lossy(&output.stdout);
    said.lines().map(str::to_owned).collect()
}

#[test]
fn decode_tells_what_happens() {
    let scratch = Scratch::new("calls");
    let path = scratch.path().join("talkers.cs16");
    write_story(&path, &stories::talkers());
    let path = path.to_str().expect("UTF-8");
    let told = lines(&run(&["decode", path]));
    let expected = [
        "00:00:01  390.2125 s3  CALL   group 4711  from 1234567  speech clear  id 212",
        "00:00:02  390.2125 s3  TALK   group 4711  nobody",
        "00:00:02  390.2125 s3  TALK   group 4711  from 1234570",
        "00:00:03  390.2125 s3  TALK   group 4711  nobody",
        "00:00:03  390.2125 s3  TALK   group 4711  from 1234571",
        "00:00:05  390.2125 s3  END    group 4711  4 s  (released)",
    ];
    assert_eq!(told[2..], expected, "{told:#?}");
    // Another network is not of interest.
    let other = lines(&run(&["listen", "--cell", "901/1", "--source", path]));
    assert!(other.is_empty(), "{other:?}");
    let same = lines(&run(&["listen", "--cell", "901/9999/1", "--source", path]));
    assert_eq!(same, told);
}

#[test]
fn contents_are_shown_only_if_asked_for() {
    let scratch = Scratch::new("contents");
    let path = scratch.path().join("messages.cs16");
    write_story(&path, &stories::messages());
    let path = path.to_str().expect("UTF-8");
    // What nobody may see: the text, the status, the place.
    let secrets = ["made up", "32770", "52.5", "13.4999", "13.5"];
    let told = |arguments: &[&str]| {
        let output = run(&[&["decode", path], arguments].concat());
        let notice = String::from_utf8_lossy(&output.stderr).contains("your own network");
        assert_eq!(notice, arguments.contains(&"--content"));
        lines(&output)
    };
    for arguments in [&[][..], &["--json"][..]] {
        let told = told(arguments).join("\n");
        for word in ["status", "text", "location", "1234570"] {
            assert!(told.contains(word), "{word} is activity:\n{told}");
        }
        for secret in secrets {
            assert!(!told.contains(secret), "{secret} is told:\n{told}");
        }
    }
    let plain = told(&["--content"]).join("\n");
    assert!(plain.contains(stories::TEXT) && plain.contains("status  32770"));
    assert!(
        plain.contains("location  52.50000 13.50000 12 km/h"),
        "{plain}"
    );

    let json: Vec<serde_json::Value> = told(&["--json", "--content"])
        .iter()
        .map(|line| serde_json::from_str(line).expect("JSON"))
        .collect();
    assert_eq!(json[0]["event"], "log");
    assert_eq!(json[0]["schema"], 1);
    assert_eq!(json[0]["level"], "content");
    let messages: Vec<_> = json.iter().filter(|e| e["event"] == "message").collect();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["content"]["text"], stories::TEXT);
    assert_eq!(messages[1]["content"]["status"], 32_770);
    assert_eq!(messages[2]["to"], "1234570");
}

#[test]
fn scanning_nothing_says_so() {
    let scratch = Scratch::new("nothing");
    let path = scratch.path().join("empty.cs16");
    let mut sink =
        FileSink::create(&path, SampleFormat::Cs16, 500_000, 390_250_000).expect("create");
    sink.write(&vec![num_complex::Complex::default(); 100_000], 0)
        .expect("write");
    sink.finish().expect("finish");
    let path = path.to_str().expect("UTF-8");
    let output = run(&["scan", "--band", "390-391", "--source", path]);
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "No network found.\n"
    );
    let output = run(&["decode", path]);
    assert!(output.status.success() && output.stdout.is_empty());
}

#[test]
fn wrong_arguments_are_explained() {
    for (arguments, word) in [
        (
            &["record", "--freq", "x", "--seconds", "1", "a.cs16"][..],
            "number",
        ),
        (
            &["record", "--freq", "390", "--seconds", "1", "a.wav"][..],
            ".cs16",
        ),
        (
            &[
                "record",
                "--freq",
                "390",
                "--seconds",
                "1",
                "--source",
                "ftp://a",
                "a.cs16",
            ][..],
            "rtl_tcp://",
        ),
        (
            &[
                "record",
                "--freq",
                "390",
                "--seconds",
                "1",
                "--port",
                "9-9",
                "a.cs16",
            ][..],
            "plugged in",
        ),
        (&["scan", "--band", "400-380"][..], "above the lower"),
        (&["scan", "--band", "390"][..], "380-400"),
        (&["decode", "rtl_tcp://127.0.0.1:1"][..], "recordings only"),
        (&["listen", "--cell", "901"][..], "901/9999"),
        (
            &["listen", "--cell", "901/9999", "--chase", "all"][..],
            "held or any",
        ),
        (&["listen", "--cell", "901/9999/64"][..], "up to 63"),
        (
            &["listen", "--cell", "901/9999", "--chase", "held"][..],
            "--hold",
        ),
    ] {
        let output = run(arguments);
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && said.contains(word),
            "{arguments:?}: {said}"
        );
    }
}
