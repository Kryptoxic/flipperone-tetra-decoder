//! Finding a receiver and getting it ready: lend it, open it, set it up safely.

use std::io;
use std::path::Path;

use super::pump::Receiver;
use crate::error::{Result, TetraEarError};
use crate::sdr::claim::Claim;
use crate::sdr::profiles::{Profile, profile};
use crate::sdr::usb::{self, Family, UsbDevice};
use crate::sdr::{self, Backend, DeviceInfo, SdrSource, matching};

/// A receiver on the bus, and whether we could open it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The device.
    pub device: UsbDevice,
    /// What is missing, if anything, in words for the user.
    pub missing: Option<String>,
}

/// List what is plugged in under `root` and could be a receiver. Opens and claims nothing.
///
/// # Errors
///
/// If the list of USB devices cannot be read.
pub fn list(root: &Path) -> io::Result<Vec<Found>> {
    let devices = usb::scan(root)?;
    Ok(devices
        .into_iter()
        .filter(UsbDevice::is_candidate)
        .map(|device| Found {
            missing: missing_driver(device.family),
            device,
        })
        .collect())
}

fn missing_driver(family: Family) -> Option<String> {
    let error = sdr::driver_available(profile(family).backend).err()?;
    Some(if family == Family::SdrPlay {
        format!(
            "SDRplay's own software is needed, and its licence does not let us include it. \
             Install it with tools/sdrplay/install.sh. ({error})"
        )
    } else {
        error.to_string()
    })
}

/// Lend, open and set up a receiver on the USB bus.
///
/// Blocks for seconds under flipctl. Never call it on the thread that draws.
///
/// # Errors
///
/// `DriverMissing`, `Refused` or `NotFound` say which step failed, `Unsupported` that this device cannot
/// receive TETRA.
pub fn open_usb(device: &UsbDevice) -> Result<Receiver> {
    let profile = profile(device.family);
    if let Some(missing) = missing_driver(device.family) {
        return Err(TetraEarError::driver_missing(missing));
    }
    let claim = if profile.needs_claim {
        Some(Claim::usb(&device.port)?)
    } else {
        None
    };
    let offered = sdr::enumerate_backend(profile.backend);
    let info = matching::find(device, &offered).ok_or_else(|| {
        TetraEarError::not_found(format!(
            "the {} driver does not find the {} at USB port {}",
            profile.backend,
            device.name(),
            device.port
        ))
    })?;
    // In this order, so that on any error the device is closed before it is given back.
    let mut receiver = Receiver::new(sdr::open(info)?, claim);
    prepare(receiver.source_mut(), &profile)?;
    Ok(receiver)
}

/// Open a recording or a receiver on the network. Only ever one the user has named.
///
/// # Errors
///
/// Whatever the driver says.
pub fn open_named(info: &DeviceInfo) -> Result<Receiver> {
    let mut receiver = Receiver::new(sdr::open(info)?, None);
    if info.backend == Backend::RtlTcp {
        // Its antenna power is the business of whoever runs the server.
        receiver
            .source_mut()
            .set_gain(profile(Family::RtlSdr).gain)?;
    }
    Ok(receiver)
}

/// Bring a freshly opened device into a known and harmless state.
///
/// Antenna power and the RF amplifier are switched off even though they should be off: a program that
/// crashed may have left them on, and both can destroy hardware.
///
/// # Errors
///
/// `Unsupported` if the device cannot receive TETRA. Anything a switch or a setting returns, except that a
/// device need not have them.
pub fn prepare(source: &mut dyn SdrSource, profile: &Profile) -> Result<()> {
    if source.capabilities().supports_bias_tee {
        source.set_bias_tee(false)?;
    }
    if profile.family == Family::HackRf {
        source.set_amplifier(false)?;
    }
    if let Some(reason) = profile.unsuitable(source.capabilities()) {
        return Err(TetraEarError::unsupported(format!(
            "{}: {reason}",
            source.device()
        )));
    }
    let rate = profile.choose_rate(&source.capabilities().sample_rates, 0)?;
    source.set_sample_rate(rate)?;
    if source.gain() != profile.gain
        && !matches!(source.capabilities().gain, sdr::GainSupport::None)
    {
        match profile.gain {
            // Unknown devices: as they come, if they have no automatic.
            sdr::Gain::Auto if !source.capabilities().supports_agc => {}
            gain => source.set_gain(gain)?,
        }
    }
    Ok(())
}

/// Read what the user typed for a source: `rtl_tcp://host:port`, `sdr://host:port`, or a file.
///
/// # Errors
///
/// `Invalid` if it is none of these.
pub fn parse_source(text: &str) -> Result<DeviceInfo> {
    let wrong = |why: &str| TetraEarError::invalid(format!("{text:?}: {why}"));
    if let Some(address) = text.strip_prefix("rtl_tcp://") {
        let (host, port) = address
            .rsplit_once(':')
            .ok_or_else(|| wrong("expected rtl_tcp://host:port"))?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.is_empty() || host.contains([',', '=', '/', ' ']) {
            return Err(wrong("this is no host name"));
        }
        let port: u16 = port.parse().map_err(|_| wrong("this is no port"))?;
        return Ok(DeviceInfo::new(Backend::RtlTcp, 0, address)
            .with_args(format!("host={host},port={port}")));
    }
    if let Some(address) = text.strip_prefix("sdr://") {
        return Ok(DeviceInfo::new(Backend::SpyServer, 0, address).with_args(text));
    }
    if text.contains("://") {
        return Err(wrong("only rtl_tcp:// and sdr:// are known"));
    }
    if text.is_empty() || text.contains(',') {
        return Err(wrong("this is no usable file name"));
    }
    Ok(DeviceInfo::new(Backend::File, 0, text).with_args(text))
}
