//! Receivers on the USB ports, found without opening them.
//!
//! The drivers' own enumeration opens devices to read their serial numbers. Under flipctl that
//! fails until the device is claimed, and the receiver looks absent rather than forbidden. The
//! kernel shows the same facts to everybody in sysfs. This list decides what to claim; what can be
//! opened is for the driver to say, afterwards.

use std::fs;
use std::io;
use std::path::Path;

/// Where the kernel lists USB devices.
pub const SYSFS: &str = "/sys/bus/usb/devices";

/// The class of a hub, from the USB specification.
const CLASS_HUB: u8 = 0x09;

/// A kind of receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// Anything with an RTL2832U.
    RtlSdr,
    /// Airspy R2 and Mini.
    Airspy,
    /// HackRF One and its relatives.
    HackRf,
    /// SDRplay RSP.
    SdrPlay,
    /// Something else, which may still be a receiver.
    Unknown,
}

impl Family {
    /// The family of a USB device.
    #[must_use]
    pub fn from_ids(vendor: u16, product: u16) -> Self {
        match (vendor, product) {
            // From Debian's libairspy0 1.0.10-3+b3.
            (0x1d50, 0x60a1) => Self::Airspy,
            // HackRF One, Jawbreaker, rad1o. From libhackrf0 2024.02.1-3.
            (0x1d50, 0x6089 | 0x604b | 0xcc15) => Self::HackRf,
            (0x1df7, _) => Self::SdrPlay,
            ids if RTL_SDR.contains(&ids) => Self::RtlSdr,
            _ => Self::Unknown,
        }
    }

    /// What to call it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::RtlSdr => "RTL-SDR",
            Self::Airspy => "Airspy",
            Self::HackRf => "HackRF",
            Self::SdrPlay => "SDRplay RSP",
            Self::Unknown => "USB device",
        }
    }
}

/// `60-librtlsdr0.rules` of Debian's librtlsdr0 2.0.2-2+b1, all 42 entries.
#[rustfmt::skip]
const RTL_SDR: [(u16, u16); 42] = [
    (0x0413, 0x6680),
    (0x0413, 0x6f0f),
    (0x0458, 0x707f),
    (0x0bda, 0x2832),
    (0x0bda, 0x2838),
    (0x0ccd, 0x00a9),
    (0x0ccd, 0x00b3),
    (0x0ccd, 0x00b4),
    (0x0ccd, 0x00b5),
    (0x0ccd, 0x00b7),
    (0x0ccd, 0x00b8),
    (0x0ccd, 0x00b9),
    (0x0ccd, 0x00c0),
    (0x0ccd, 0x00c6),
    (0x0ccd, 0x00d3),
    (0x0ccd, 0x00d7),
    (0x0ccd, 0x00e0),
    (0x1554, 0x5020),
    (0x15f4, 0x0131),
    (0x15f4, 0x0133),
    (0x185b, 0x0620),
    (0x185b, 0x0650),
    (0x185b, 0x0680),
    (0x1b80, 0xd393),
    (0x1b80, 0xd394),
    (0x1b80, 0xd395),
    (0x1b80, 0xd397),
    (0x1b80, 0xd398),
    (0x1b80, 0xd39d),
    (0x1b80, 0xd3a4),
    (0x1b80, 0xd3a8),
    (0x1b80, 0xd3af),
    (0x1b80, 0xd3b0),
    (0x1d19, 0x1101),
    (0x1d19, 0x1102),
    (0x1d19, 0x1103),
    (0x1d19, 0x1104),
    (0x1f4d, 0xa803),
    (0x1f4d, 0xb803),
    (0x1f4d, 0xc803),
    (0x1f4d, 0xd286),
    (0x1f4d, 0xd803),
];

/// One device on the bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbDevice {
    /// Where it is plugged in, as the kernel names it: `1-1.2`. This is what flipctl lends.
    pub port: String,
    /// Vendor and product number.
    pub ids: (u16, u16),
    /// The kind of receiver, from the numbers.
    pub family: Family,
    /// What the device calls itself.
    pub product: Option<String>,
    /// Its serial number, as the device writes it.
    pub serial: Option<String>,
    /// USB device class.
    pub class: u8,
    /// Wired inside the case. flipctl does not lend these.
    pub hardwired: bool,
}

impl UsbDevice {
    /// Whether it is a hub.
    #[must_use]
    pub const fn is_hub(&self) -> bool {
        self.class == CLASS_HUB
    }

    /// Whether it can be a receiver somebody plugged in.
    #[must_use]
    pub const fn is_candidate(&self) -> bool {
        !self.is_hub() && !self.hardwired
    }

    /// The product name, or that of the family.
    #[must_use]
    pub fn name(&self) -> &str {
        self.product.as_deref().unwrap_or(self.family.name())
    }
}

/// List the devices under `root`, which is [`SYSFS`] except in tests, sorted by port.
///
/// # Errors
///
/// If the directory cannot be read. A device that vanishes meanwhile is left out.
pub fn scan(root: &Path) -> io::Result<Vec<UsbDevice>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root)? {
        let Ok(name) = entry?.file_name().into_string() else {
            continue;
        };
        // `usb1` is a root hub, `1-1:1.0` an interface.
        if is_port(&name)
            && let Some(device) = read(root, name)
        {
            found.push(device);
        }
    }
    found.sort_by(|a, b| a.port.cmp(&b.port));
    Ok(found)
}

/// `<bus>-<port>[.<port>]...`, the only form flipctl accepts.
pub(super) fn is_port(name: &str) -> bool {
    let number = |s: &str| (1..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    name.split_once('-').is_some_and(|(bus, path)| {
        number(bus) && path.split('.').count() <= 7 && path.split('.').all(number)
    })
}

fn read(root: &Path, port: String) -> Option<UsbDevice> {
    let dir = root.join(&port);
    let text = |name: &str| {
        let raw = fs::read(dir.join(name)).ok()?;
        // Strings come from the device, so they may hold anything.
        let clean: String = String::from_utf8_lossy(&raw)
            .chars()
            .filter(|c| !c.is_control())
            .take(128)
            .collect();
        let clean = clean.trim();
        (!clean.is_empty()).then(|| clean.to_owned())
    };
    let hex = |name: &str| u16::from_str_radix(&text(name)?, 16).ok();
    let ids = (hex("idVendor")?, hex("idProduct")?);
    Some(UsbDevice {
        family: Family::from_ids(ids.0, ids.1),
        ids,
        product: text("product"),
        serial: text("serial"),
        class: hex("bDeviceClass").and_then(|c| u8::try_from(c).ok())?,
        hardwired: is_hardwired(root, &port),
        port,
    })
}

/// The socket belongs to the hub the device hangs on. Looked up the way flipctl does.
fn is_hardwired(root: &Path, port: &str) -> bool {
    let socket = if let Some((hub, number)) = port.rsplit_once('.') {
        root.join(hub).join(format!("{hub}:1.0/{hub}-port{number}"))
    } else if let Some((bus, number)) = port.split_once('-') {
        root.join(format!("usb{bus}/{bus}-0:1.0/usb{bus}-port{number}"))
    } else {
        return false;
    };
    fs::read_to_string(socket.join("connect_type")).is_ok_and(|kind| kind.trim() == "hardwired")
}
