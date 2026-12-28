//! Finding receivers in a sysfs tree made up for the purpose.

mod support;

use std::fs;
use std::path::Path;

use support::scratch::Scratch;
use tetra::sdr::usb::{Family, scan};

fn device(root: &Path, port: &str, ids: (&str, &str), class: &str, texts: &[(&str, &str)]) {
    let dir = root.join(port);
    fs::create_dir_all(&dir).expect("create");
    let base = [
        ("idVendor", ids.0),
        ("idProduct", ids.1),
        ("bDeviceClass", class),
    ];
    for (name, text) in base.iter().chain(texts) {
        fs::write(dir.join(name), format!("{text}\n")).expect("write");
    }
}

fn socket(root: &Path, path: &str, kind: &str) {
    fs::create_dir_all(root.join(path)).expect("create");
    fs::write(root.join(path).join("connect_type"), format!("{kind}\n")).expect("write");
}

#[test]
fn finds_receivers_behind_hubs_and_knows_what_is_none() {
    let scratch = Scratch::new("tree");
    let root = scratch.path();
    device(root, "usb1", ("1d6b", "0002"), "09", &[]);
    device(
        root,
        "1-1",
        ("05e3", "0610"),
        "09",
        &[("product", "USB2.0 Hub")],
    );
    device(
        root,
        "1-1.1",
        ("0bda", "2838"),
        "00",
        &[("product", "RTL2838UHIDIR"), ("serial", "00000001")],
    );
    device(
        root,
        "1-1.2",
        ("0e8d", "7961"),
        "ef",
        &[("product", "Wireless_Device")],
    );
    device(
        root,
        "1-1.3.2",
        ("1d50", "60a1"),
        "00",
        &[
            ("product", "AIRSPY"),
            ("serial", "AIRSPY SN:62CC68FF21317A17"),
        ],
    );
    device(
        root,
        "2-1",
        ("1d50", "6089"),
        "00",
        &[("product", "HackRF One")],
    );
    device(root, "2-2", ("1df7", "3020"), "00", &[]);
    device(
        root,
        "2-3",
        ("1234", "abcd"),
        "ff",
        &[("product", "Some\u{7}thing")],
    );
    socket(root, "1-1/1-1:1.0/1-1-port1", "hotplug");
    socket(root, "1-1/1-1:1.0/1-1-port2", "hardwired");
    socket(root, "usb2/2-0:1.0/usb2-port3", "hotplug");
    // An interface, and a device that vanished half-way.
    fs::create_dir_all(root.join("1-1.1:1.0")).expect("create");
    fs::create_dir_all(root.join("1-9")).expect("create");

    let found = scan(root).expect("scan");
    let seen: Vec<_> = found
        .iter()
        .map(|d| (d.port.as_str(), d.family, d.is_candidate()))
        .collect();
    assert_eq!(
        seen,
        [
            ("1-1", Family::Unknown, false),
            ("1-1.1", Family::RtlSdr, true),
            ("1-1.2", Family::Unknown, false),
            ("1-1.3.2", Family::Airspy, true),
            ("2-1", Family::HackRf, true),
            ("2-2", Family::SdrPlay, true),
            ("2-3", Family::Unknown, true),
        ]
    );
    assert!(found[0].is_hub() && found[2].hardwired);
    assert_eq!(found[1].serial.as_deref(), Some("00000001"));
    assert_eq!(
        found[5].name(),
        "SDRplay RSP",
        "it says nothing about itself"
    );
    assert_eq!(
        found[6].name(),
        "Something",
        "without the control character"
    );
}

#[test]
fn a_device_wired_to_the_root_hub_is_no_candidate() {
    let scratch = Scratch::new("root");
    device(scratch.path(), "3-4", ("0bda", "2838"), "00", &[]);
    socket(scratch.path(), "usb3/3-0:1.0/usb3-port4", "hardwired");
    assert!(!scan(scratch.path()).expect("scan")[0].is_candidate());
}

#[test]
fn every_known_number_has_its_family() {
    for (vendor, product, family) in [
        (0x0bda, 0x2832, Family::RtlSdr),
        (0x0bda, 0x2838, Family::RtlSdr),
        (0x1f4d, 0xd803, Family::RtlSdr),
        (0x1d50, 0x604b, Family::HackRf),
        (0x1d50, 0xcc15, Family::HackRf),
        (0x1df7, 0xffff, Family::SdrPlay),
        (0x1d50, 0x0000, Family::Unknown),
        (0x0bda, 0x8153, Family::Unknown),
    ] {
        assert_eq!(
            Family::from_ids(vendor, product),
            family,
            "{vendor:04x}:{product:04x}"
        );
    }
}

#[test]
fn a_missing_tree_is_an_error_not_an_empty_list() {
    let scratch = Scratch::new("missing");
    assert!(scan(&scratch.path().join("nowhere")).is_err());
}
