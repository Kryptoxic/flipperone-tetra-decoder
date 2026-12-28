// Ported from Rust-TETRA-Decoder 12780f6, src/sdr/mod.rs.
//! SDR device abstraction and backends.
//!
//! This module is the single seam between radio hardware and the rest of the
//! application. Everything above it ([`dsp`](crate::dsp), [`phy`](crate::phy),
//! …) sees only [`SdrSource`] and a stream of `Complex<f32>` normalized to
//! `[-1.0, 1.0]` — never a device handle, a vendor SDK type, an OS `#[cfg]`, or
//! a native sample format.
//!
//! Ports `tetraear/signal/capture.py` (RTL-SDR capture, bundled-DLL handling)
//! and `tetraear/signal/scanner.py`, and extends them with
//! the multi-device support that is a headline feature of this port.
//!
//! # Backends
//!
//! | Backend | Module | Feature | Notes |
//! |---------|--------|---------|-------|
//! | [`Backend::File`]   | [`mod@file`] | *always available* | IQ replay; hermetic dev/test source |
//! | [`Backend::RtlTcp`] | [`mod@rtl_tcp`] | *always available* | Network client for an Osmocom `rtl_tcp` server |
//! | [`Backend::SpyServer`] | [`mod@spyserver`] | *always available* | Network client for Airspy SpyServer |
//! | [`Backend::RtlSdr`] | `rtlsdr`  | `rtlsdr` (default)   | librtlsdr; parity with the Python original |
//! | [`Backend::Airspy`] | `airspy`  | `airspy` (default)   | Airspy R2 / Mini via libairspy |
//! | [`Backend::Soapy`]  | `soapy`   | `soapysdr` (default) | umbrella: HackRF, LimeSDR, PlutoSDR, … |
//! | [`Backend::SdrPlay`] | `sdrplay` | `sdrplay` (default)  | SDRplay RSP1/1A/1B/2/duo/dx/dxR2 via `sdrplay_api`; model-specific antenna, notch, bias tee, gain/AGC and HDR device arguments |
//!
//! (Feature-gated backend modules are named in plain text above because an
//! intra-doc link to a module that is compiled out would fail `cargo doc`
//! under a partial feature set.)
//!
//! # Runtime loading, not link-time
//!
//! **No backend adds a native link-time dependency.** Each hardware backend
//! opens its vendor library (`librtlsdr`, `libairspy`, `libSoapySDR`,
//! `sdrplay_api`) at *runtime* with [`libloading`], exactly as the Python
//! original prepends its
//! bundled `bin/` directory to the DLL search path before importing `rtlsdr`
//! (`capture.py`, lines 9–42). Consequences, all deliberate:
//!
//! * `cargo build --all-features` succeeds on a machine with **no** SDR SDK
//!   installed — including the local green-tree gate and every cross target.
//! * A missing or too-old vendor library is a normal, recoverable
//!   [`TetraEarError::Sdr`] raised at [`enumerate`](SdrBackend::enumerate) or
//!   [`open`](SdrBackend::open) time, carrying the library name and the loader
//!   message — never a link error, and never a panic.
//! * A user can install a driver *after* installing this application and have
//!   the backend start working, with no rebuild.
//! * Each backend resolves only the handful of symbols it needs, so an older
//!   vendor library missing an optional entry point (e.g. `rtlsdr_set_bias_tee`,
//!   which `capture.py` guards with `except AttributeError`) degrades to an
//!   "unsupported" capability rather than failing to load.
//!
//! The price is `unsafe`: every resolved symbol is a raw FFI signature that
//! must match the vendor header exactly. Backends confine that to a small,
//! audited shim with a `// SAFETY:` note per block.
//!
//! # Lifecycle
//!
//! ```text
//! Backend::enumerate() -> Vec<DeviceInfo>
//!         |
//!         v
//! open(&DeviceInfo) -> impl SdrSource        // or sdr::open(..) -> Box<dyn SdrSource>
//!         |
//!         v
//! set_sample_rate / set_center_freq / set_gain / set_freq_correction_ppm
//!         |
//!         v
//! start_stream() ; loop { read(&mut buf) } ; stop()
//! ```
//!
//! Retuning ([`set_center_freq`](SdrSource::set_center_freq)) while streaming
//! is supported by every backend and is what a scan relies on; changing
//! the sample rate while streaming is not, and returns an error.
//!
//! [`libloading`]: https://docs.rs/libloading

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use num_complex::Complex;

use crate::error::{Result, TetraEarError};

pub mod capture;
pub mod claim;
pub mod file;
mod gaps;
pub mod matching;
pub mod profiles;
pub mod rtl_tcp;
pub mod samples;
pub mod spyserver;
pub mod usb;

pub mod airspy;
pub mod rtlsdr;
#[cfg(feature = "sdrplay")]
pub mod sdrplay;
pub mod soapy;

// Shared `dlopen` helper for the hardware backends. Compiled whenever at least
// one of them is, which is exactly when `libloading` is in the dependency graph.
pub mod loader;

// ---------------------------------------------------------------------------
// Backend identity
// ---------------------------------------------------------------------------

/// Which driver family a device is reached through.
///
/// The [string ids](Backend::id) are the stable user-facing spelling used by
/// the `--device` CLI flag and the config file, so they are part of the
/// application's public contract: `rtlsdr`, `rtl_tcp`, `airspy`, `spyserver`, `soapy`,
/// `sdrplay`, `file`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Backend {
    /// Airspy SpyServer over TCP (`spyserver`), available without a local SDK.
    SpyServer,
    /// An Osmocom `rtl_tcp` server over TCP (`rtl_tcp`).
    ///
    /// This is always available: it uses only the Rust standard library and
    /// does not require a locally attached radio or native driver library.
    RtlTcp,
    /// RTL2832U-based dongles via librtlsdr (`rtlsdr`).
    RtlSdr,
    /// Airspy R2 / Airspy Mini via libairspy (`airspy`).
    Airspy,
    /// Any SoapySDR-supported radio — HackRF, LimeSDR, PlutoSDR, … (`soapy`).
    Soapy,
    /// SDRplay RSP series (`sdrplay`), through SDRplay's **own** API.
    ///
    /// A full native backend in its own right — see the `sdrplay` module — not
    /// a SoapySDR wrapper: it loads the vendor's `sdrplay_api` library at
    /// runtime and needs only SDRplay's API package (the library **plus** its
    /// background service) installed, never SoapySDR or the third-party
    /// SoapySDRPlay3 plugin. It therefore has its own `sdrplay` cargo feature.
    ///
    /// Anyone who does have the SoapySDR stack can still reach an RSP the
    /// generic way, with `--device soapy --device-args driver=sdrplay`.
    SdrPlay,
    /// Replay of a recorded IQ file (`file`).
    File,
}

impl Backend {
    /// Every backend id the CLI accepts, in a stable order for help text.
    ///
    /// Includes backends whose cargo feature is disabled in this build; use
    /// [`Backend::is_compiled_in`] to tell the two apart so the error message
    /// can distinguish "unknown device" from "not built with that feature".
    pub const ALL: &'static [Backend] = &[
        Backend::SpyServer,
        Backend::RtlTcp,
        Backend::RtlSdr,
        Backend::Airspy,
        Backend::Soapy,
        Backend::SdrPlay,
        Backend::File,
    ];

    /// The stable lowercase id used by `--device` and in [`DeviceInfo`].
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Backend::SpyServer => "spyserver",
            Backend::RtlTcp => "rtl_tcp",
            Backend::RtlSdr => "rtlsdr",
            Backend::Airspy => "airspy",
            Backend::Soapy => "soapy",
            Backend::SdrPlay => "sdrplay",
            Backend::File => "file",
        }
    }

    /// Whether this build was compiled with support for the backend.
    ///
    /// [`Backend::File`] is always `true`; the hardware backends follow their
    /// own cargo features (`rtlsdr`, `airspy`, `soapysdr`, `sdrplay`). This
    /// says nothing about whether the *vendor library* is installed — that is
    /// only discovered at enumerate/open time (see "Runtime loading, not
    /// link-time").
    #[must_use]
    pub const fn is_compiled_in(self) -> bool {
        match self {
            Backend::SpyServer | Backend::RtlTcp | Backend::File => true,
            Backend::RtlSdr => true,
            Backend::Airspy => true,
            Backend::Soapy => true,
            Backend::SdrPlay => cfg!(feature = "sdrplay"),
        }
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

impl FromStr for Backend {
    type Err = TetraEarError;

    /// Parse a `--device` id, case-insensitively.
    ///
    /// `rtl-tcp` is accepted as an alias of `rtl_tcp`. `soapysdr` is accepted
    /// as an alias of `soapy` because that is the cargo
    /// feature's name and users conflate the two. `sdr-play` and `rsp` are
    /// accepted as aliases of `sdrplay` (the latter is what SDRplay calls the
    /// hardware family). Note that `soapysdr` maps to the *generic* backend: an
    /// RSP reached through SoapySDR is `soapy` plus `driver=sdrplay`, never
    /// `sdrplay`, which is the native backend.
    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "spyserver" | "spy-server" => Ok(Backend::SpyServer),
            "rtl_tcp" | "rtl-tcp" => Ok(Backend::RtlTcp),
            "rtlsdr" | "rtl-sdr" | "rtl" => Ok(Backend::RtlSdr),
            "airspy" => Ok(Backend::Airspy),
            "soapy" | "soapysdr" => Ok(Backend::Soapy),
            "sdrplay" | "sdr-play" | "rsp" => Ok(Backend::SdrPlay),
            "file" | "iq" => Ok(Backend::File),
            other => Err(TetraEarError::invalid(format!(
                "unknown device backend {other:?} (expected one of: {})",
                Backend::ALL
                    .iter()
                    .map(|b| b.id())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }
}

// ---------------------------------------------------------------------------
// Device description
// ---------------------------------------------------------------------------

/// A device discovered by enumeration, or one the user named explicitly.
///
/// This is the handle-free description that [`SdrBackend::open`] turns into a
/// live source: it is cheap to clone, `Send`, and safe to show in a UI list.
///
/// `#[non_exhaustive]`: build one with [`DeviceInfo::new`] plus the `with_*`
/// setters rather than a struct literal, so later milestones can add fields
/// (antenna selection, USB bus path) without breaking callers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeviceInfo {
    /// Driver family this device is reached through.
    pub backend: Backend,
    /// Zero-based index **within that backend's** enumeration order.
    ///
    /// Matches librtlsdr's `rtlsdr_open(index)` and libairspy's device list
    /// position. Note it is *not* stable across replugs — prefer [`serial`] to
    /// identify a specific dongle across runs.
    ///
    /// [`serial`]: DeviceInfo::serial
    pub index: u32,
    /// Human-readable label for CLI and GUI device pickers, e.g.
    /// `"Realtek RTL2838UHIDIR"` or the replayed file's name.
    pub label: String,
    /// Device serial string where the driver exposes one.
    ///
    /// `None` when the backend cannot read it — the Python original tolerates
    /// exactly this (`capture.py` logs "serial read not available" and
    /// continues), so an unreadable serial is never fatal here either.
    pub serial: Option<String>,
    /// Backend-specific open arguments; see [`DeviceArgs`].
    ///
    /// * [`Backend::File`] — the capture path, optionally followed by
    ///   `format=`/`rate=`/`loop=` (see [`file::FileSource::open`]).
    /// * [`Backend::Soapy`] — a SoapySDR device-args string such as
    ///   `driver=hackrf,serial=0000…`.
    /// * [`Backend::SdrPlay`] — `serial=<SerNo>`, the serial the SDRplay API
    ///   itself reports (e.g. `serial=2404081160`), which is what enumeration
    ///   fills in, plus model-specific front-end controls such as
    ///   `antenna=A,lna_state=0,agc=50hz,rf_notch=on`. With no args at all
    ///   the first available RSP is opened.
    /// * [`Backend::RtlSdr`] / [`Backend::Airspy`] — normally `None`; the
    ///   device is selected by [`index`](DeviceInfo::index) or
    ///   [`serial`](DeviceInfo::serial).
    /// * [`Backend::RtlTcp`] — `host=<DNS name or IP>,port=<TCP port>`;
    ///   omitted keys use the standard `127.0.0.1:1234` endpoint. The
    ///   endpoint is opened only by [`SdrBackend::open`], never enumeration.
    /// * [`Backend::SpyServer`] — `sdr://HOST:PORT` or `host=HOST,port=PORT`;
    ///   defaults to `127.0.0.1:5555`. Key/value form also accepts optional
    ///   `gain_index=N` (a raw server index, not dB). Enumeration never connects.
    pub args: Option<String>,
}

impl DeviceInfo {
    /// Describe a device by backend, enumeration index, and display label.
    pub fn new(backend: Backend, index: u32, label: impl Into<String>) -> Self {
        Self {
            backend,
            index,
            label: label.into(),
            serial: None,
            args: None,
        }
    }

    /// Attach the device serial reported by the driver.
    #[must_use]
    pub fn with_serial(mut self, serial: impl Into<String>) -> Self {
        self.serial = Some(serial.into());
        self
    }

    /// Attach backend-specific open arguments (see [`DeviceInfo::args`]).
    #[must_use]
    pub fn with_args(mut self, args: impl Into<String>) -> Self {
        self.args = Some(args.into());
        self
    }

    /// Parse [`args`](DeviceInfo::args) as a key/value list, empty if absent.
    #[must_use]
    pub fn parsed_args(&self) -> DeviceArgs {
        DeviceArgs::parse(self.args.as_deref().unwrap_or_default())
    }
}

impl fmt::Display for DeviceInfo {
    /// Renders as `backend:index label [serial]`, the form used in log lines
    /// and the device picker.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{} {}", self.backend.id(), self.index, self.label)?;
        if let Some(serial) = &self.serial {
            write!(f, " [{serial}]")?;
        }
        Ok(())
    }
}

/// A parsed `key=value,key=value` backend argument string.
///
/// Deliberately the same shape as SoapySDR's device-args convention so a user
/// can paste a `SoapySDRUtil --find` string straight into `--device`. A bare
/// token with no `=` is kept with an empty value, which is how Soapy spells a
/// flag. Unknown keys are ignored by backends unless documented otherwise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceArgs {
    entries: BTreeMap<String, String>,
}

impl DeviceArgs {
    /// Parse a comma-separated argument string. Whitespace around keys and
    /// values is trimmed; empty tokens are skipped. Parsing never fails —
    /// validation is each backend's job, so it can report a useful message.
    #[must_use]
    pub fn parse(s: &str) -> Self {
        let mut entries = BTreeMap::new();
        for token in s.split(',') {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            let (key, value) = token.split_once('=').unwrap_or((token, ""));
            entries.insert(key.trim().to_owned(), value.trim().to_owned());
        }
        Self { entries }
    }

    /// Look up a raw value.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// Whether a key is present (with any value, including empty).
    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    /// Parse a value with any [`FromStr`] type, mapping failure to
    /// [`TetraEarError::Sdr`] with the offending key and text.
    ///
    /// Returns `Ok(None)` when the key is absent, so a backend can write
    /// `args.parse_value::<u32>("rate")?.unwrap_or(DEFAULT)`.
    pub fn parse_value<T>(&self, key: &str) -> Result<Option<T>>
    where
        T: FromStr,
        T::Err: fmt::Display,
    {
        match self.get(key) {
            None => Ok(None),
            Some(raw) => raw.parse::<T>().map(Some).map_err(|e| {
                TetraEarError::invalid(format!("device argument {key}={raw:?} is invalid: {e}"))
            }),
        }
    }

    /// Parse a boolean flag accepting `1/0`, `true/false`, `yes/no`, `on/off`,
    /// and a bare valueless key (`loop`) as `true`.
    pub fn parse_flag(&self, key: &str) -> Result<Option<bool>> {
        match self.get(key) {
            None => Ok(None),
            Some("") => Ok(Some(true)),
            Some(raw) => match raw.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Ok(Some(true)),
                "0" | "false" | "no" | "off" => Ok(Some(false)),
                other => Err(TetraEarError::invalid(format!(
                    "device argument {key}={other:?} is not a boolean"
                ))),
            },
        }
    }

    /// Iterate the parsed key/value pairs in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

// ---------------------------------------------------------------------------
// Sample format
// ---------------------------------------------------------------------------

/// Native IQ sample format delivered by a device or stored in a capture file.
///
/// All variants are interleaved `I, Q` and (for multi-byte forms)
/// little-endian. Conversion to the normalized `Complex<f32>` the rest of the
/// application consumes lives in [`samples`], which also documents the exact
/// scaling for each variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SampleFormat {
    /// Unsigned 8-bit IQ — RTL-SDR's native format. `(x - 127.5) / 127.5`.
    Cu8,
    /// Signed 8-bit IQ — Airspy `INT8`, HackRF. `x / 128.0`.
    Cs8,
    /// Signed 16-bit little-endian IQ — Airspy `INT16`, SoapySDR `CS16`.
    /// `x / 32768.0`.
    Cs16,
    /// 32-bit little-endian float IQ, already normalized — Airspy `FLOAT32`,
    /// SoapySDR `CF32`. Passed through unchanged.
    Cf32,
}

impl SampleFormat {
    /// All formats, in the order used for CLI help text.
    pub const ALL: &'static [SampleFormat] = &[
        SampleFormat::Cu8,
        SampleFormat::Cs8,
        SampleFormat::Cs16,
        SampleFormat::Cf32,
    ];

    /// Bytes occupied by one **complex** sample (both I and Q).
    #[must_use]
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            SampleFormat::Cu8 | SampleFormat::Cs8 => 2,
            SampleFormat::Cs16 => 4,
            SampleFormat::Cf32 => 8,
        }
    }

    /// The stable lowercase id used by `--format`, file extensions, and
    /// [`DeviceArgs`] (`cu8`, `cs8`, `cs16`, `cf32`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            SampleFormat::Cu8 => "cu8",
            SampleFormat::Cs8 => "cs8",
            SampleFormat::Cs16 => "cs16",
            SampleFormat::Cf32 => "cf32",
        }
    }

    /// Infer the format from a capture file's extension, e.g. `capture.cs16`.
    ///
    /// Recognizes the four ids plus the common `u8`/`s8`/`s16`/`f32` and
    /// `complex16`/`complex` spellings. Returns `None` for anything else —
    /// notably the bare `.iq` extension, which carries no format information
    /// and must be given explicitly.
    #[must_use]
    pub fn from_path(path: &std::path::Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Self::from_str(&ext).ok()
    }
}

impl fmt::Display for SampleFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

impl FromStr for SampleFormat {
    type Err = TetraEarError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cu8" | "u8" | "uint8" => Ok(SampleFormat::Cu8),
            "cs8" | "s8" | "int8" | "i8" => Ok(SampleFormat::Cs8),
            "cs16" | "s16" | "int16" | "i16" | "complex16" => Ok(SampleFormat::Cs16),
            "cf32" | "f32" | "float32" | "complex" | "complex64" => Ok(SampleFormat::Cf32),
            other => Err(TetraEarError::invalid(format!(
                "unknown IQ sample format {other:?} (expected one of: {})",
                SampleFormat::ALL
                    .iter()
                    .map(|f| f.id())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }
}

// ---------------------------------------------------------------------------
// Gain
// ---------------------------------------------------------------------------

/// Receiver gain setting.
///
/// Mirrors the Python original's `gain='auto' | <number>` (`capture.py`), which
/// is why [`FromStr`] accepts exactly those two spellings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gain {
    /// Let the device's automatic gain control choose (librtlsdr
    /// `rtlsdr_set_tuner_gain_mode(dev, 0)`, Airspy linearity/sensitivity AGC).
    Auto,
    /// Explicit tuner gain in dB. Backends snap this to the nearest value the
    /// hardware actually supports — see [`GainSupport::nearest_db`] — and
    /// report the applied value from [`SdrSource::gain`].
    Db(f32),
}

impl Gain {
    /// The gain in dB, or `None` when AGC is in charge.
    #[must_use]
    pub const fn as_db(self) -> Option<f32> {
        match self {
            Gain::Auto => None,
            Gain::Db(db) => Some(db),
        }
    }

    /// Whether this is [`Gain::Auto`].
    #[must_use]
    pub const fn is_auto(self) -> bool {
        matches!(self, Gain::Auto)
    }
}

impl fmt::Display for Gain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Gain::Auto => f.write_str("auto"),
            Gain::Db(db) => write!(f, "{db} dB"),
        }
    }
}

impl FromStr for Gain {
    type Err = TetraEarError;

    fn from_str(s: &str) -> Result<Self> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("auto") || s.eq_ignore_ascii_case("agc") {
            return Ok(Gain::Auto);
        }
        s.parse::<f32>().map(Gain::Db).map_err(|e| {
            TetraEarError::invalid(format!(
                "invalid gain {s:?}: {e} (expected 'auto' or a number in dB)"
            ))
        })
    }
}

// ---------------------------------------------------------------------------
// Capabilities
// ---------------------------------------------------------------------------

/// Tuning range of a device, in Hz, inclusive at both ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreqRange {
    /// Lowest tunable center frequency, in Hz.
    pub min_hz: u64,
    /// Highest tunable center frequency, in Hz.
    pub max_hz: u64,
}

impl FreqRange {
    /// Construct a range; `min_hz` must not exceed `max_hz`.
    #[must_use]
    pub const fn new(min_hz: u64, max_hz: u64) -> Self {
        Self { min_hz, max_hz }
    }

    /// Whether `hz` is tunable.
    #[must_use]
    pub const fn contains(&self, hz: u64) -> bool {
        hz >= self.min_hz && hz <= self.max_hz
    }
}

/// The sample rates a device accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SampleRateSupport {
    /// A fixed list of supported rates in Hz, ascending.
    ///
    /// RTL-SDR is the motivating case: the Python original keeps a hard-coded
    /// list of valid rates and snaps the request to the closest one, warning
    /// when the difference exceeds 100 kHz (`capture.py`). [`Self::nearest`]
    /// reproduces the snapping.
    Discrete(Vec<u32>),
    /// A continuous range in Hz with an optional quantization step
    /// (`step_hz == 1` means effectively continuous).
    ///
    /// Often built from driver-reported metadata, so consumers treat the
    /// bounds defensively: [`Self::nearest`] normalizes an inverted
    /// `min_hz > max_hz` pair to the interval between the two endpoints
    /// rather than panicking or rejecting the descriptor.
    Range {
        /// Lowest supported sample rate, in Hz.
        min_hz: u32,
        /// Highest supported sample rate, in Hz.
        max_hz: u32,
        /// Quantization step, in Hz; `1` for effectively continuous tuning.
        step_hz: u32,
    },
    /// The rate is fixed by the hardware and cannot be changed.
    ///
    /// Note the replay backend does *not* use this: an IQ file's rate is
    /// metadata about the recording rather than a hardware limit, so
    /// [`FileSource`](file::FileSource) accepts any rate the operator declares.
    Fixed(u32),
}

impl SampleRateSupport {
    /// The supported rate closest to `requested_hz`, or `None` if this
    /// descriptor lists no rates at all.
    ///
    /// Ties break toward the lower rate. Backends call this in
    /// [`SdrSource::set_sample_rate`] and log when the snap moves the rate
    /// appreciably, matching the Python original's behavior.
    ///
    /// [`Range`](SampleRateSupport::Range) descriptors are frequently built
    /// from values a driver reported (SoapySDR's `getSampleRateRange`), so this
    /// is total for *every* input rather than only well-formed ones: the grid
    /// arithmetic runs in `u64` so a wide range with a coarse step cannot
    /// overflow, and an inverted range (`min_hz > max_hz`) is normalized rather
    /// than panicking in `clamp`.
    #[must_use]
    pub fn nearest(&self, requested_hz: u32) -> Option<u32> {
        match self {
            SampleRateSupport::Fixed(hz) => Some(*hz),
            SampleRateSupport::Discrete(rates) => rates
                .iter()
                .copied()
                .min_by_key(|r| (r.abs_diff(requested_hz), *r)),
            SampleRateSupport::Range {
                min_hz,
                max_hz,
                step_hz,
            } => {
                // Widen before any arithmetic: `offset + step / 2` alone
                // overflows u32 for a range as ordinary as
                // `{ min: 1, max: u32::MAX, step: 1 MHz }` asked for u32::MAX.
                let step = u64::from((*step_hz).max(1));
                let lo = u64::from((*min_hz).min(*max_hz));
                let hi = u64::from((*min_hz).max(*max_hz));
                let clamped = u64::from(requested_hz).clamp(lo, hi);
                // Snap to the nearest grid point at or above `lo`, then pull
                // back inside the range if rounding overshot `hi`.
                let offset = clamped - lo;
                let snapped = (lo + ((offset + step / 2) / step) * step).min(hi);
                // INVARIANT: `snapped <= hi <= u32::MAX`, so this cannot fail;
                // the fallback keeps the function total without an `unwrap`.
                Some(u32::try_from(snapped).unwrap_or(*max_hz))
            }
        }
    }

    /// Whether `hz` is exactly supported (no snapping).
    #[must_use]
    pub fn accepts(&self, hz: u32) -> bool {
        self.nearest(hz) == Some(hz)
    }
}

/// The manual gain settings a device accepts, in dB.
#[derive(Debug, Clone, PartialEq)]
pub enum GainSupport {
    /// No manual gain control at all (IQ file replay; a device permanently in
    /// AGC). [`SdrSource::set_gain`] records the request but changes nothing.
    None,
    /// A fixed list of tuner gains in dB, ascending — librtlsdr's
    /// `rtlsdr_get_tuner_gains` reports exactly this.
    Steps(Vec<f32>),
    /// A continuous range in dB with a quantization step.
    Range {
        /// Minimum gain, in dB.
        min_db: f32,
        /// Maximum gain, in dB.
        max_db: f32,
        /// Quantization step, in dB.
        step_db: f32,
    },
}

impl GainSupport {
    /// The supported gain closest to `requested_db`, or `None` when the device
    /// has no manual gain control.
    #[must_use]
    pub fn nearest_db(&self, requested_db: f32) -> Option<f32> {
        match self {
            GainSupport::None => None,
            GainSupport::Steps(steps) => steps.iter().copied().min_by(|a, b| {
                (a - requested_db)
                    .abs()
                    .total_cmp(&(b - requested_db).abs())
            }),
            GainSupport::Range {
                min_db,
                max_db,
                step_db,
            } => {
                let clamped = requested_db.clamp(*min_db, *max_db);
                if *step_db <= 0.0 {
                    return Some(clamped);
                }
                let steps = ((clamped - min_db) / step_db).round();
                Some((min_db + steps * step_db).clamp(*min_db, *max_db))
            }
        }
    }
}

/// What a device can do, as reported by its backend after opening.
///
/// Callers consult this instead of matching on [`Backend`], which is what keeps
/// device quirks from leaking upward. The `supports_*` flags say whether the
/// corresponding optional [`SdrSource`] method will work; calling one that is
/// unsupported yields [`TetraEarError::Sdr`] rather than silently doing nothing.
///
/// `#[non_exhaustive]`: use [`Capabilities::new`] and the `with_*` setters.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Capabilities {
    /// Tunable center-frequency range.
    pub freq: FreqRange,
    /// Supported sample rates.
    pub sample_rates: SampleRateSupport,
    /// Supported manual gain settings.
    pub gain: GainSupport,
    /// Whether [`Gain::Auto`] (hardware AGC) is available.
    pub supports_agc: bool,
    /// The device's native sample format, before normalization. Informational:
    /// [`SdrSource::read`] always yields normalized `Complex<f32>`.
    pub native_format: SampleFormat,
    /// Whether [`SdrSource::set_freq_correction_ppm`] is implemented.
    pub supports_ppm_correction: bool,
    /// Whether [`SdrSource::set_bias_tee`] is implemented. `false` also covers
    /// "the vendor library is too old to expose it" — the Python original hits
    /// this case and ignores it (`capture.py`, `except AttributeError`).
    pub supports_bias_tee: bool,
}

impl Capabilities {
    /// Minimal capabilities: the three mandatory descriptors, every optional
    /// feature off. Turn features on with the `with_*` setters.
    #[must_use]
    pub const fn new(
        freq: FreqRange,
        sample_rates: SampleRateSupport,
        gain: GainSupport,
        native_format: SampleFormat,
    ) -> Self {
        Self {
            freq,
            sample_rates,
            gain,
            supports_agc: false,
            native_format,
            supports_ppm_correction: false,
            supports_bias_tee: false,
        }
    }

    /// Declare hardware AGC support.
    #[must_use]
    pub const fn with_agc(mut self, supported: bool) -> Self {
        self.supports_agc = supported;
        self
    }

    /// Declare crystal PPM-correction support.
    #[must_use]
    pub const fn with_ppm_correction(mut self, supported: bool) -> Self {
        self.supports_ppm_correction = supported;
        self
    }

    /// Declare bias-tee support.
    #[must_use]
    pub const fn with_bias_tee(mut self, supported: bool) -> Self {
        self.supports_bias_tee = supported;
        self
    }
}

// ---------------------------------------------------------------------------
// The seam
// ---------------------------------------------------------------------------

/// How a backend knows what it lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LossCount {
    /// The driver counts samples.
    Exact,
    /// The driver says little or nothing, and the count is worked out from the time that passed.
    /// Short losses can go unnoticed.
    Estimated,
}

/// A live, tunable source of normalized IQ samples.
///
/// **Object-safe on purpose**: the application holds a `Box<dyn SdrSource>`
/// chosen at runtime by `--device`, so nothing above this module is generic
/// over the radio. Backend construction (which is *not* object-safe, since it
/// returns `Self`) lives on the companion trait [`SdrBackend`]; use the
/// crate-level [`open`] to go from a [`DeviceInfo`] straight to a boxed source.
///
/// # Threading
///
/// Implementations are `Send` so the sample pump can own the source on a
/// dedicated real-time thread, but they are **not** `Sync`: all methods take
/// `&mut self` and a source is used from one thread at a time. Retuning from
/// another thread is done by sending a command to that thread, not by sharing
/// the source.
///
/// # Errors
///
/// Every fallible method returns [`TetraEarError::Sdr`] carrying the backend
/// id, the operation, and the driver's own message.
pub trait SdrSource: fmt::Debug + Send {
    /// Which driver family this source came from.
    fn backend(&self) -> Backend;

    /// The device this source was opened from.
    fn device(&self) -> &DeviceInfo;

    /// What this device can do; see [`Capabilities`].
    fn capabilities(&self) -> &Capabilities;

    /// Tune the center frequency, in Hz.
    ///
    /// Safe to call while streaming — this is how a scan sweeps. The
    /// value actually applied (after the tuner's own PLL quantization) is
    /// reported by [`center_freq`](SdrSource::center_freq). A transport with
    /// no remote control acknowledgement, such as [`rtl_tcp`], instead
    /// reports the most recently accepted local request; its module documents
    /// that limitation.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if `hz` is outside
    /// [`Capabilities::freq`] or the driver rejects the tune.
    fn set_center_freq(&mut self, hz: u64) -> Result<()>;

    /// The center frequency currently applied, in Hz. For a backend whose
    /// protocol provides no readback, this is the latest accepted local
    /// request rather than verified hardware state.
    fn center_freq(&self) -> u64;

    /// Set the sample rate, in Hz.
    ///
    /// The request is snapped to the nearest rate the device supports (see
    /// [`SampleRateSupport::nearest`]); read back the applied value with
    /// [`sample_rate`](SdrSource::sample_rate). Backends log at `warn` when the
    /// snap moves the rate by more than 100 kHz, matching the Python original.
    /// A backend with no remote acknowledgement reports its locally selected
    /// request as the applied value.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if the stream is running (stop it first), if the
    /// source's rate is [`SampleRateSupport::Fixed`] at a different value, or
    /// if the driver rejects the rate.
    fn set_sample_rate(&mut self, hz: u32) -> Result<()>;

    /// The sample rate currently applied, in Hz, or the locally selected
    /// request when a transport cannot read the remote state back.
    fn sample_rate(&self) -> u32;

    /// Set the receiver gain, or hand control to the device's AGC.
    ///
    /// A [`Gain::Db`] request is snapped to the nearest supported step (see
    /// [`GainSupport::nearest_db`]); read back the applied value with
    /// [`gain`](SdrSource::gain). On a backend whose transport has no control
    /// acknowledgement, that value is a local request and not proof the remote
    /// tuner accepted it.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if [`Gain::Auto`] is requested but
    /// [`Capabilities::supports_agc`] is `false`, or if the driver rejects it.
    fn set_gain(&mut self, gain: Gain) -> Result<()>;

    /// Samples lost since the source was opened. Never decreases.
    ///
    /// The count says where the loss was: when it is higher after a [`read`](SdrSource::read) than
    /// after the read before, the difference is missing directly before the first sample of that
    /// read. There is never a loss known to the backend in the middle of a read.
    fn lost_samples(&self) -> u64 {
        0
    }

    /// How far [`lost_samples`](SdrSource::lost_samples) can be trusted.
    fn loss_count(&self) -> LossCount {
        LossCount::Exact
    }

    /// After a change of frequency while streaming, samples from the old one may still come for
    /// this long.
    fn stale_after_retune(&self) -> Duration {
        Duration::ZERO
    }

    /// Width of the spectrum around the center frequency that is received
    /// cleanly, in Hz: free of the anti-alias filter's roll-off and of aliases.
    /// Carriers inside it can be decoded side by side without retuning.
    ///
    /// The default is 80 % of the sample rate, which suits the usual
    /// oversampling front end. `0` means the center frequency has no effect on
    /// what is received (a recording).
    fn usable_bandwidth_hz(&self) -> u32 {
        self.sample_rate() / 5 * 4
    }

    /// The gain currently applied, or the latest locally accepted request for
    /// a backend whose transport cannot read remote state back.
    fn gain(&self) -> Gain;

    /// Apply crystal frequency correction, in parts per million.
    ///
    /// RTL-SDR dongles ship with cheap oscillators that are routinely tens of
    /// ppm off; without correction a 392 MHz TETRA carrier can land several
    /// kHz away from where it was tuned. Backends that expose the driver call
    /// (librtlsdr `rtlsdr_set_freq_correction`) override this.
    ///
    /// # Errors
    ///
    /// The default implementation returns [`TetraEarError::Sdr`]; check
    /// [`Capabilities::supports_ppm_correction`] first.
    fn set_freq_correction_ppm(&mut self, ppm: i32) -> Result<()> {
        let _ = ppm;
        Err(unsupported(self.backend(), "frequency correction (ppm)"))
    }

    /// The frequency correction currently applied, in ppm (`0` when the device
    /// has no such control).
    fn freq_correction_ppm(&self) -> i32 {
        0
    }

    /// Switch the bias tee (DC power on the antenna port) on or off.
    ///
    /// The Python original explicitly disables it at open time and tolerates an
    /// older `librtlsdr.dll` that lacks the entry point (`capture.py`,
    /// `except AttributeError`). This port does the same: a backend whose
    /// runtime-loaded library is missing the symbol reports
    /// [`Capabilities::supports_bias_tee`] as `false` rather than failing.
    ///
    /// # Errors
    ///
    /// The default implementation returns [`TetraEarError::Sdr`]; check
    /// [`Capabilities::supports_bias_tee`] first.
    fn set_bias_tee(&mut self, enabled: bool) -> Result<()> {
        let _ = enabled;
        Err(unsupported(self.backend(), "bias tee"))
    }

    /// Switch an RF amplifier in front of the receiver, where there is one that a strong signal can
    /// destroy. It is off after opening, and [`set_gain`](SdrSource::set_gain) never touches it.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] with `Unsupported` if there is none.
    fn set_amplifier(&mut self, enabled: bool) -> Result<()> {
        let _ = enabled;
        Err(unsupported(self.backend(), "RF amplifier"))
    }

    /// Begin streaming.
    ///
    /// Allocates the driver's transfer buffers and starts the device. Calling
    /// it on an already-running source is a no-op, not an error, so a supervisor
    /// can call it idempotently after a retune.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if the driver refuses to start (device unplugged,
    /// insufficient USB bandwidth for the configured sample rate, …).
    fn start_stream(&mut self) -> Result<()>;

    /// Fill `out` with normalized IQ samples, returning how many were written.
    ///
    /// Contract:
    ///
    /// * Samples are `Complex<f32>` in `[-1.0, 1.0]`; see [`samples`] for the
    ///   per-format scaling.
    /// * The call **blocks** until at least one sample is available.
    /// * A **short read is normal**: the return value may be less than
    ///   `out.len()`; only `out[..n]` is written and the rest is untouched.
    /// * An **empty `out` yields `Ok(0)` and does not mean end of stream**.
    ///   Every backend returns immediately without touching the device, so a
    ///   zero-length request is a no-op, never a termination signal — check
    ///   `out.is_empty()` before treating `Ok(0)` as the end.
    /// * `Ok(0)` on a **non-empty** `out` means **end of stream** — a
    ///   non-looping file ran out. A hardware source never returns `Ok(0)`;
    ///   it blocks or errors.
    /// * Samples are contiguous in time. If the device overran and the backend
    ///   had to drop samples, it logs a warning and the discontinuity appears
    ///   as a gap; it is not signalled in the return value.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if the stream was never started, or if the driver
    /// failed (device removed, USB error). An error is terminal for the stream:
    /// call [`stop`](SdrSource::stop) and reopen.
    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize>;

    /// Stop streaming and release the driver's transfer buffers.
    ///
    /// Idempotent; the source can be reconfigured and restarted afterwards.
    /// Implementations also call this from `Drop`, so an abandoned source never
    /// leaves the device wedged.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if the driver reported a failure while stopping.
    fn stop(&mut self) -> Result<()>;

    /// Whether the source is currently streaming.
    fn is_streaming(&self) -> bool;
}

/// Construction half of the SDR seam: enumeration and opening.
///
/// Split out from [`SdrSource`] because both methods are inherently
/// non-object-safe (one is static, the other returns `Self`) and folding them
/// into the streaming trait would make `Box<dyn SdrSource>` impossible. Each
/// backend implements both traits on its source type; the crate-level
/// [`enumerate_all`] and [`open`] fan out across whichever backends this build
/// includes, so callers never need the `#[cfg]`s.
pub trait SdrBackend: SdrSource + Sized {
    /// The backend this type implements.
    const BACKEND: Backend;

    /// List devices this backend can see, right now.
    ///
    /// Infallible by design: a backend whose vendor library is not installed,
    /// or whose devices are all in use, returns an empty list and logs the
    /// reason at `debug`. Enumeration is called on every startup and by the
    /// GUI's device picker, and an unplugged radio is not an error.
    fn enumerate() -> Vec<DeviceInfo>;

    /// Open `info` and return a configured but **not yet streaming** source.
    ///
    /// The source comes up with the backend's default frequency, sample rate,
    /// and gain; configure it, then call [`SdrSource::start_stream`].
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if the vendor library is missing, the device is
    /// gone or already claimed, the USB permissions are wrong (on Windows this
    /// is the classic "install WinUSB with Zadig" case the Python original
    /// prints a whole banner for), or [`DeviceInfo::args`] is malformed.
    fn open(info: &DeviceInfo) -> Result<Self>;
}

// ---------------------------------------------------------------------------
// Cross-backend dispatch
// ---------------------------------------------------------------------------

/// Build the [`TetraEarError::Sdr`] used for an operation a device cannot do.
///
/// Shared by the [`SdrSource`] default methods and by backends that need to
/// refuse an operation their particular hardware or vendor-library version
/// does not expose, so the wording stays consistent.
#[must_use]
pub fn unsupported(backend: Backend, operation: &str) -> TetraEarError {
    TetraEarError::unsupported(format!("{backend} backend does not support {operation}"))
}

/// Enumerate every device visible to every backend compiled into this build.
///
/// Backends are queried in [`Backend::ALL`] order and their results
/// concatenated. Never fails: a backend whose vendor library is absent simply
/// contributes nothing (see "Runtime loading, not link-time").
///
/// [`Backend::File`] and [`Backend::RtlTcp`] contribute nothing here either:
/// a capture or network endpoint is named explicitly. Build one with
/// [`file::FileSource::open`] or by passing a matching [`DeviceInfo`] to
/// [`open`]. In particular, enumeration never probes a network endpoint.
#[must_use]
pub fn enumerate_all() -> Vec<DeviceInfo> {
    let mut devices = Vec::new();
    for backend in Backend::ALL {
        devices.extend(enumerate_backend(*backend));
    }
    matching::unique(devices)
}

/// Whether the library behind `backend` is there and can be used. Loads it, opens no device.
///
/// # Errors
///
/// [`TetraEarError::Sdr`] with `DriverMissing`, or `Unsupported` if this build has no such backend.
pub fn driver_available(backend: Backend) -> Result<()> {
    match backend {
        Backend::RtlSdr => rtlsdr::available(),
        Backend::Airspy => airspy::available(),
        Backend::Soapy => soapy::available(),
        #[cfg(feature = "sdrplay")]
        Backend::SdrPlay => sdrplay::available(),
        #[cfg(not(feature = "sdrplay"))]
        Backend::SdrPlay => Err(TetraEarError::unsupported(
            "this build has no support for SDRplay receivers",
        )),
        Backend::RtlTcp | Backend::SpyServer | Backend::File => Ok(()),
    }
}

/// Enumerate one backend's devices, dispatching on [`Backend`].
///
/// Yields an empty list — never an error — when the backend is not compiled
/// into this build, when its vendor library is not installed, or when nothing
/// is plugged in; [`Backend::is_compiled_in`] distinguishes the first case if a
/// caller needs to explain the emptiness.
///
/// [`Backend::File`] and [`Backend::RtlTcp`] always yield nothing: a capture
/// or endpoint is named, never discovered. The latter must not attempt a
/// network connection merely to populate a device picker.
#[must_use]
pub fn enumerate_backend(backend: Backend) -> Vec<DeviceInfo> {
    match backend {
        Backend::SpyServer => <spyserver::SpyServerSource as SdrBackend>::enumerate(),
        Backend::RtlTcp => <rtl_tcp::RtlTcpSource as SdrBackend>::enumerate(),
        Backend::RtlSdr => <rtlsdr::RtlSdrSource as SdrBackend>::enumerate(),
        Backend::Airspy => <airspy::AirspySource as SdrBackend>::enumerate(),
        Backend::Soapy => <soapy::SoapySource as SdrBackend>::enumerate(),
        #[cfg(feature = "sdrplay")]
        Backend::SdrPlay => <sdrplay::SdrplaySource as SdrBackend>::enumerate(),
        // `Backend::File`, plus any backend this build left out.
        _ => Vec::new(),
    }
}

/// Open any device, dispatching on [`DeviceInfo::backend`].
///
/// This is the one place the backend `#[cfg]`s appear for consumers: above
/// this function the application only ever handles `Box<dyn SdrSource>`.
///
/// # Errors
///
/// [`TetraEarError::Sdr`] if the requested backend was not compiled into this
/// build (the message names the cargo feature to enable), or whatever
/// [`SdrBackend::open`] reports.
pub fn open(info: &DeviceInfo) -> Result<Box<dyn SdrSource>> {
    match info.backend {
        Backend::SpyServer => Ok(Box::new(spyserver::SpyServerSource::open(info)?)),
        Backend::File => Ok(Box::new(file::FileSource::open(info)?)),
        Backend::RtlTcp => Ok(Box::new(rtl_tcp::RtlTcpSource::open(info)?)),
        Backend::RtlSdr => Ok(Box::new(rtlsdr::RtlSdrSource::open(info)?)),
        Backend::Airspy => Ok(Box::new(airspy::AirspySource::open(info)?)),
        Backend::Soapy => Ok(Box::new(soapy::SoapySource::open(info)?)),
        #[cfg(feature = "sdrplay")]
        Backend::SdrPlay => Ok(Box::new(sdrplay::SdrplaySource::open(info)?)),
        #[cfg(not(feature = "sdrplay"))]
        other => Err(TetraEarError::unsupported(format!(
            "the {other} backend is not compiled into this build \
             (rebuild with `--features {}`)",
            feature_name(other)
        ))),
    }
}

/// The cargo feature that enables a backend, for "not compiled in" messages.
#[cfg(not(feature = "sdrplay"))]
const fn feature_name(backend: Backend) -> &'static str {
    match backend {
        Backend::SpyServer => "spyserver (always available)",
        Backend::RtlTcp => "rtl_tcp (always available)",
        Backend::RtlSdr => "rtlsdr",
        Backend::Airspy => "airspy",
        // The cargo feature is `soapysdr`, while the device id is `soapy`.
        Backend::Soapy => "soapysdr",
        Backend::SdrPlay => "sdrplay",
        Backend::File => "file (always available)",
    }
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/mod/tests.rs"]
mod tests;
