//! Recognising one receiver under the names that the USB bus and the drivers give it.

use super::usb::{Family, UsbDevice};
use super::{Backend, DeviceInfo};

/// The kind of receiver a driver offers.
#[must_use]
pub fn family_of(info: &DeviceInfo) -> Family {
    match info.backend {
        Backend::RtlSdr => Family::RtlSdr,
        Backend::Airspy => Family::Airspy,
        Backend::SdrPlay => Family::SdrPlay,
        Backend::Soapy => match info.parsed_args().get("driver") {
            Some("rtlsdr") => Family::RtlSdr,
            Some("airspy") => Family::Airspy,
            Some("hackrf") => Family::HackRf,
            Some("sdrplay") => Family::SdrPlay,
            _ => Family::Unknown,
        },
        Backend::RtlTcp | Backend::SpyServer | Backend::File => Family::Unknown,
    }
}

/// The serial number without the decoration that every driver chooses for itself: `AIRSPY SN:62CC…`,
/// `0x62cc…`, `000000000000000062cc…`.
fn plain(serial: &str) -> String {
    let bare = serial.rsplit(':').next().unwrap_or(serial).trim();
    let bare = bare.to_ascii_lowercase();
    let bare = bare.strip_prefix("0x").unwrap_or(&bare);
    let short = bare.trim_start_matches('0');
    // `00000000` is what many RTL-SDRs have. It is a number like any other.
    if short.is_empty() { "0" } else { short }.to_owned()
}

fn serial_of(info: &DeviceInfo) -> Option<String> {
    let text = info
        .serial
        .clone()
        .or_else(|| info.parsed_args().get("serial").map(ToOwned::to_owned))?;
    (!text.trim().is_empty()).then(|| plain(&text))
}

/// Which of the devices a driver offers is the one on the bus: the one with its serial number, or the
/// only one of its kind.
#[must_use]
pub fn find<'a>(device: &UsbDevice, offered: &'a [DeviceInfo]) -> Option<&'a DeviceInfo> {
    let kin: Vec<&DeviceInfo> = offered
        .iter()
        .filter(|info| family_of(info) == device.family)
        .collect();
    let serial = device.serial.as_deref().map(plain);
    let same: Vec<&&DeviceInfo> = kin
        .iter()
        .filter(|info| serial.is_some() && serial_of(info) == serial)
        .collect();
    match (same.as_slice(), kin.as_slice()) {
        ([one, ..], _) => Some(**one),
        ([], [only]) => Some(*only),
        _ => None,
    }
}

/// Leave out what SoapySDR offers when a driver of our own offers the same receiver, and what it
/// offers twice. The order stays, with SoapySDR at the end.
#[must_use]
pub fn unique(offered: Vec<DeviceInfo>) -> Vec<DeviceInfo> {
    let (soapy, mut kept): (Vec<_>, Vec<_>) = offered
        .into_iter()
        .partition(|info| info.backend == Backend::Soapy);
    for info in soapy {
        let family = family_of(&info);
        let serial = serial_of(&info);
        let known = kept.iter().any(|other| {
            if other.backend == Backend::Soapy {
                return other.args == info.args
                    || (family != Family::Unknown
                        && family_of(other) == family
                        && serial.is_some()
                        && serial_of(other) == serial);
            }
            // Our own driver sees every receiver of its kind. One without a serial number is among
            // them, whichever it is.
            family_of(other) == family
                && family != Family::Unknown
                && (serial.is_none() || serial_of(other).is_none() || serial_of(other) == serial)
        });
        if !known {
            kept.push(info);
        }
    }
    kept
}
