//! From a device on the bus to a receiver that is ready and harmless.

mod support;

use support::scratch::Scratch;
use support::source::Scripted;
use tetra::app::receivers::{list, parse_source, prepare};
use tetra::error::SdrError;
use tetra::sdr::matching::{find, unique};
use tetra::sdr::profiles::profile;
use tetra::sdr::usb::{Family, UsbDevice};
use tetra::sdr::{Backend, DeviceInfo, FreqRange, GainSupport};

fn info(backend: Backend, serial: &str) -> DeviceInfo {
    let info = DeviceInfo::new(backend, 0, "x");
    if serial.is_empty() {
        info
    } else {
        info.with_serial(serial)
    }
}

fn soapy(args: &str) -> DeviceInfo {
    DeviceInfo::new(Backend::Soapy, 0, "x").with_args(args)
}

fn on_bus(family: Family, serial: Option<&str>) -> UsbDevice {
    UsbDevice {
        port: "1-1".to_owned(),
        ids: (0, 0),
        family,
        product: None,
        serial: serial.map(ToOwned::to_owned),
        class: 0,
        hardwired: false,
    }
}

#[test]
fn a_receiver_offered_by_two_drivers_is_listed_once() {
    let listed = unique(vec![
        info(Backend::RtlSdr, "00000001"),
        soapy("driver=rtlsdr,serial=00000001"),
        soapy("driver=hackrf,serial=0000000000000000457863c82f1c5c1f"),
        soapy("driver=hackrf,serial=457863C82F1C5C1F,version=2"),
        info(Backend::Airspy, "0x62cc68ff21317a17"),
        soapy("driver=airspy,serial=62cc68ff21317a17"),
        soapy("driver=plutosdr"),
        soapy("driver=plutosdr"),
    ]);
    let kept: Vec<_> = listed
        .iter()
        .map(|i| (i.backend, i.args.as_deref()))
        .collect();
    assert_eq!(
        kept,
        [
            (Backend::RtlSdr, None),
            (Backend::Airspy, None),
            (
                Backend::Soapy,
                Some("driver=hackrf,serial=0000000000000000457863c82f1c5c1f")
            ),
            (Backend::Soapy, Some("driver=plutosdr")),
        ]
    );
}

#[test]
fn a_receiver_only_soapysdr_sees_is_kept() {
    // Two dongles, of which our own driver lists one, or none because its library is missing.
    let two = unique(vec![
        info(Backend::RtlSdr, "1"),
        soapy("driver=rtlsdr,serial=2"),
    ]);
    assert_eq!(two.len(), 2);
    assert_eq!(unique(vec![soapy("driver=rtlsdr,serial=2")]).len(), 1);
    // Without a serial number it is taken to be the one we have.
    assert_eq!(
        unique(vec![
            info(Backend::RtlSdr, ""),
            soapy("driver=rtlsdr,serial=2")
        ])
        .len(),
        1
    );
}

#[test]
fn the_device_on_the_bus_is_found_among_what_the_driver_offers() {
    let airspy = [
        info(Backend::Airspy, "0x1111"),
        info(Backend::Airspy, "0x62CC68FF21317A17"),
    ];
    let device = on_bus(Family::Airspy, Some("AIRSPY SN:62CC68FF21317A17"));
    assert_eq!(find(&device, &airspy), Some(&airspy[1]));
    // One of its kind: the serial number does not matter.
    assert_eq!(
        find(&on_bus(Family::Airspy, None), &airspy[..1]),
        Some(&airspy[0])
    );
    // Two, and nothing to tell them apart: better none than the wrong one.
    assert_eq!(find(&on_bus(Family::Airspy, None), &airspy), None);
    assert_eq!(find(&on_bus(Family::HackRf, None), &airspy[..1]), None);
}

#[test]
fn antenna_power_and_amplifier_are_switched_off_before_anything_else() {
    for family in [
        Family::RtlSdr,
        Family::Airspy,
        Family::HackRf,
        Family::Unknown,
    ] {
        let mut source = Scripted::new([]);
        prepare(&mut source, &profile(family)).expect("ready");
        let journal = source.journal.lock().expect("journal").clone();
        assert_eq!(journal[0], "bias tee false", "{family:?}");
        assert_eq!(
            journal.contains(&"amplifier false".to_owned()),
            family == Family::HackRf
        );
        assert!(
            !journal.iter().any(|line| line.ends_with("true")),
            "{journal:?}"
        );
    }
}

#[test]
fn a_receiver_for_other_bands_is_refused_with_the_reason() {
    let mut source = Scripted::new([]);
    source.caps.freq = FreqRange::new(2_400_000_000, 5_900_000_000);
    let error = prepare(&mut source, &profile(Family::Unknown)).expect_err("useless");
    assert!(
        matches!(error.sdr(), Some(SdrError::Unsupported(_))),
        "{error}"
    );
}

#[test]
fn a_device_without_gain_control_is_no_problem() {
    let mut source = Scripted::new([]);
    source.caps.gain = GainSupport::None;
    prepare(&mut source, &profile(Family::RtlSdr)).expect("ready");
}

#[test]
fn network_sources_are_read_as_typed() {
    let info = parse_source("rtl_tcp://radio.example:1234").expect("source");
    assert_eq!(
        (info.backend, info.args.as_deref()),
        (Backend::RtlTcp, Some("host=radio.example,port=1234"))
    );
    let info = parse_source("rtl_tcp://[::1]:1234").expect("source");
    assert_eq!(info.args.as_deref(), Some("host=::1,port=1234"));
    assert_eq!(
        parse_source("sdr://10.0.0.1:5555").expect("source").backend,
        Backend::SpyServer
    );
    for text in [
        "",
        "rtl_tcp://",
        "rtl_tcp://host",
        "rtl_tcp://:1",
        "rtl_tcp://a,port=2:1",
        "rtl_tcp://a:99999",
        "http://a:1",
        "a,loop",
    ] {
        assert!(parse_source(text).is_err(), "{text:?}");
    }
}

#[test]
fn the_list_says_what_is_missing_without_opening_anything() {
    let scratch = Scratch::new("list");
    for (port, ids, class) in [
        ("1-1", "1df7 3020", "00"),
        ("1-2", "05e3 0610", "09"),
        ("1-3", "0bda 2838", "00"),
    ] {
        let dir = scratch.path().join(port);
        std::fs::create_dir(&dir).expect("create");
        let (vendor, product) = ids.split_once(' ').expect("two");
        for (name, text) in [
            ("idVendor", vendor),
            ("idProduct", product),
            ("bDeviceClass", class),
        ] {
            std::fs::write(dir.join(name), text).expect("write");
        }
    }
    let found = list(scratch.path()).expect("list");
    let ports: Vec<_> = found.iter().map(|one| one.device.port.as_str()).collect();
    assert_eq!(ports, ["1-1", "1-3"], "without the hub");
    // Whether the libraries are here depends on the machine. What is said must agree with it.
    for (one, backend, hint) in [
        (&found[0], Backend::SdrPlay, "tools/sdrplay/install.sh"),
        (&found[1], Backend::RtlSdr, "librtlsdr"),
    ] {
        match tetra::sdr::driver_available(backend) {
            Ok(()) => assert_eq!(one.missing, None),
            Err(_) => {
                let missing = one.missing.as_deref().expect("missing");
                assert!(missing.contains(hint), "{missing}");
            }
        }
    }
}
