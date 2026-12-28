// Ported from Rust-TETRA-Decoder 12780f6, src/sdr/rtlsdr.rs.
//! RTL-SDR backend (feature `rtlsdr`) — librtlsdr, loaded at runtime.
//!
//! Ports `tetraear/signal/capture.py` (`RTLCapture`), which drives RTL2832U
//! dongles through `pyrtlsdr`. Behavioral parity targets, all visible in the
//! Python source:
//!
//! * **Sample-rate snapping.** librtlsdr only accepts a fixed set of rates;
//!   `capture.py` picks the closest and warns when the request was more than
//!   100 kHz away. Reproduced by [`snap_sample_rate`] over [`SAMPLE_RATES`],
//!   with [`RATE_SNAP_WARN_HZ`] as the warning threshold.
//! * **`gain='auto'` or a number.** [`Gain::Auto`] takes the tuner's own AGC
//!   (`rtlsdr_set_tuner_gain_mode(dev, 0)`); [`Gain::Db`] switches to manual
//!   mode and applies the nearest step from `rtlsdr_get_tuner_gains`.
//! * **Bias tee off at open**, tolerating a vendor library too old to expose
//!   `rtlsdr_set_bias_tee` (`except AttributeError` upstream → an optional
//!   symbol and [`Capabilities::supports_bias_tee`] `= false` here).
//! * **Serial is best-effort.** `capture.py` logs "serial read not available"
//!   and carries on; [`DeviceInfo::serial`] is `None` in that case and opening
//!   still succeeds.
//! * **Actionable USB errors.** A permission/claim failure at open is where
//!   almost every first-run problem lands, so the error string carries the fix
//!   for the host OS — the same advice the Python original prints as a
//!   fifteen-line banner, condensed to a sentence (see [`open_failure_hint`]).
//!
//! # Deviations from `capture.py`
//!
//! 1. **PPM correction is offered** (`rtlsdr_set_freq_correction`), which the
//!    Python original never sets. An uncorrected dongle's crystal can be tens
//!    of ppm off, putting a 392 MHz carrier several kHz away — outside a 25 kHz
//!    TETRA channel. librtlsdr answers `-2` when the value is already applied;
//!    that is treated as success, not failure.
//! 2. **The RTL2832 digital AGC is left alone.** `rtlsdr_set_agc_mode` is
//!    deliberately not bound: `pyrtlsdr` does not touch it either, and enabling
//!    it on top of tuner AGC costs dynamic range on a constant-envelope signal
//!    like π/4-DQPSK. Only the *tuner* gain mode is driven.
//! 3. **Buffers are flushed on retune.** [`set_center_freq`](SdrSource::set_center_freq)
//!    discards queued samples and calls `rtlsdr_reset_buffer` while streaming,
//!    so a scan never scores pre-retune samples against the new
//!    frequency. The Python scanner instead sleeps 50 ms and hopes.
//! 4. **Capabilities are read from the hardware.** The gain table comes from
//!    `rtlsdr_get_tuner_gains` and the tuning range from
//!    `rtlsdr_get_tuner_type`, rather than assuming an R820T.
//!
//! # Native library
//!
//! Opened via [`NativeLibrary`] at enumerate/open time; **not linked**. Symbols
//! actually bound (optional ones degrade to a reduced capability, never an
//! error):
//!
//! * discovery — `rtlsdr_get_device_count`, `rtlsdr_get_device_name`,
//!   `rtlsdr_get_device_usb_strings`, *(optional)* `rtlsdr_get_index_by_serial`
//! * lifecycle — `rtlsdr_open`, `rtlsdr_close`, `rtlsdr_reset_buffer`
//! * tuning — `rtlsdr_set_center_freq`, `rtlsdr_get_center_freq`,
//!   `rtlsdr_set_sample_rate`, `rtlsdr_get_sample_rate`,
//!   `rtlsdr_set_freq_correction`, *(optional)* `rtlsdr_get_freq_correction`
//! * gain — `rtlsdr_set_tuner_gain_mode`, `rtlsdr_set_tuner_gain`,
//!   `rtlsdr_get_tuner_gain`, `rtlsdr_get_tuner_gains`,
//!   *(optional)* `rtlsdr_get_tuner_type`
//! * streaming — `rtlsdr_read_sync`
//! * optional — `rtlsdr_set_bias_tee`
//!
//! # Streaming shape
//!
//! `rtlsdr_read_sync` on the caller's thread, into a [`READ_BUFFER_BYTES`]
//! staging buffer that is then drained into the caller's slice. Chosen over
//! `rtlsdr_read_async` because the async path hands samples to a C callback on
//! librtlsdr's own thread, which would need a bounded lock-free ring and a
//! non-unwinding `extern "C"` shim for jitter this application
//! does not yet need — the app already owns a dedicated sample-pump thread, so
//! blocking there is free. The staging buffer decouples librtlsdr's 512-byte
//! bulk granularity from the caller's arbitrary slice length, so
//! [`read`](SdrSource::read) honours a one-sample request as happily as a
//! 64 Ki one.
//!
//! Conversion is [`super::samples::cu8_slice_to_complex`]: the
//! dongle's native format is [`SampleFormat::Cu8`] and the `(x - 127.5) / 127.5`
//! scaling matches `pyrtlsdr` exactly, keeping golden vectors valid.
//!
//! # `unsafe`
//!
//! Every FFI signature in the internal `RtlApi` is transcribed from
//! `librtlsdr.h`, and the
//! [`NativeLibrary`] the pointers came from is stored in the same struct as the
//! pointers so it cannot be dropped out from under them (the invariant
//! [`NativeLibrary::symbol`] requires). The device handle is only ever touched
//! through `&mut self`, which is what makes the [`Send`] impl sound.
//!
//! # Manual hardware test
//!
//! Automated coverage cannot reach a real dongle, so the hardware suite lives
//! in `tests/sdr_hw.rs` behind `#[ignore]` plus `TETRA_HW_TESTS=1`:
//!
//! ```text
//! # Linux: ensure the kernel DVB driver is not holding the device
//! sudo modprobe -r dvb_usb_rtl28xxu
//! TETRA_HW_TESTS=1 cargo test --no-default-features --features sdrplay -- --ignored rtlsdr
//! ```
//!
//! Expected: enumeration lists the dongle with a name and (usually) a serial;
//! tuning to a local TETRA downlink and streaming 1 s at 2.048 Msps yields a
//! power well above the noise floor and no short reads.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;
use std::time::Duration;

use num_complex::Complex;

use super::{
    Backend, Capabilities, DeviceInfo, FreqRange, Gain, GainSupport, LossCount, SampleFormat,
    SampleRateSupport, SdrBackend, SdrSource,
    gaps::{self, Clock, DirectReads},
    loader::NativeLibrary,
    samples,
};
use crate::error::{Result, TetraEarError};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Candidate file names for librtlsdr, most specific soname first.
///
/// All platforms' names are listed unconditionally: the loader simply tries
/// each and keeps the first that opens, which avoids an OS `#[cfg]` here (see
/// the rule "no platform `#[cfg]` sprinkled through logic"). On Windows,
/// `rtlsdr.dll` is what the osmocom builds ship as, next to the executable —
/// the same bundled-DLL arrangement `capture.py` sets up its search path for.
pub const LIBRARY_CANDIDATES: &[&str] = &[
    "librtlsdr.so.2",
    "librtlsdr.so.0",
    "librtlsdr.so",
    "librtlsdr.2.dylib",
    "librtlsdr.0.dylib",
    "librtlsdr.dylib",
    "rtlsdr.dll",
    "librtlsdr.dll",
];

/// Sample rates librtlsdr accepts, in Hz, ascending.
///
/// The list `capture.py` snaps to. Rates between 300 kHz and 900 kHz are
/// omitted because the RTL2832U cannot deliver them without sample loss.
pub const SAMPLE_RATES: &[u32] = &[
    225_000, 900_000, 1_024_000, 1_536_000, 1_800_000, 1_920_000, 2_048_000, 2_400_000, 2_560_000,
    2_880_000, 3_200_000,
];

/// Snap distance beyond which the sample-rate change is logged as a warning,
/// in Hz. `capture.py` uses the same 100 kHz threshold.
pub const RATE_SNAP_WARN_HZ: u32 = 100_000;

/// Tuning range of the common R820T/R860 tuners, in Hz.
///
/// Used until `rtlsdr_get_tuner_type` reports which front end is fitted (see
/// [`tuner_freq_range`]). TETRA's 380–430 MHz band is comfortably inside every
/// variant's range.
pub const FREQ_RANGE: FreqRange = FreqRange::new(24_000_000, 1_766_000_000);

/// Sample rate applied at open, in Hz, so the device is never left at an
/// undefined rate. Matches the original program's default.
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 2_048_000;

/// Size of the staging buffer `rtlsdr_read_sync` fills, in bytes.
///
/// 128 KiB is 64 Ki complex samples — about 32 ms at 2.048 Msps, which keeps
/// per-call USB overhead negligible without adding meaningful latency. Must be
/// a multiple of [`BULK_GRANULARITY_BYTES`].
pub const READ_BUFFER_BYTES: usize = 128 * 1024;

/// USB bulk-transfer granularity librtlsdr expects read lengths to be a
/// multiple of.
pub const BULK_GRANULARITY_BYTES: usize = 512;

/// How many consecutive zero-length `rtlsdr_read_sync` returns are tolerated
/// before [`read`](SdrSource::read) gives up.
///
/// A sync read normally blocks until the transfer completes; a run of empty
/// returns means the device stopped producing (unplugged, or the USB stack
/// wedged), and the stream contract forbids reporting that as `Ok(0)`.
const ZERO_READ_RETRIES: u32 = 8;

/// Buffer size `rtlsdr_get_device_usb_strings` requires for each string.
const USB_STRING_LEN: usize = 256;

/// `librtlsdr` answers this when a setting already holds the requested value.
/// Notably `rtlsdr_set_freq_correction` returns it for a no-op ppm change.
const ERR_ALREADY_APPLIED: c_int = -2;

/// `LIBUSB_ERROR_ACCESS` — the device is claimed by another driver, or the
/// process lacks permission to claim it.
const LIBUSB_ERROR_ACCESS: c_int = -3;

/// `LIBUSB_ERROR_BUSY` — the interface is already claimed.
const LIBUSB_ERROR_BUSY: c_int = -6;

/// libusb's code for a device that is no longer there.
const LIBUSB_ERROR_NO_DEVICE: c_int = -4;

/// librtlsdr's generic "could not open the device", which is what a permission
/// problem surfaces as on builds that do not propagate the libusb code.
const RTLSDR_OPEN_FAILED: c_int = -1;

// ---------------------------------------------------------------------------
// FFI
// ---------------------------------------------------------------------------

/// Opaque `rtlsdr_dev_t *`.
type RtlDev = *mut c_void;

// Signatures transcribed verbatim from `librtlsdr.h`. Any divergence here is
// undefined behaviour on the first call, which is why `RtlApi::load` carries a
// `// SAFETY:` note per symbol group.
type FnGetDeviceCount = unsafe extern "C" fn() -> u32;
type FnGetDeviceName = unsafe extern "C" fn(u32) -> *const c_char;
type FnGetDeviceUsbStrings =
    unsafe extern "C" fn(u32, *mut c_char, *mut c_char, *mut c_char) -> c_int;
type FnGetIndexBySerial = unsafe extern "C" fn(*const c_char) -> c_int;
type FnOpen = unsafe extern "C" fn(*mut RtlDev, u32) -> c_int;
type FnClose = unsafe extern "C" fn(RtlDev) -> c_int;
type FnSetCenterFreq = unsafe extern "C" fn(RtlDev, u32) -> c_int;
type FnGetCenterFreq = unsafe extern "C" fn(RtlDev) -> u32;
type FnSetFreqCorrection = unsafe extern "C" fn(RtlDev, c_int) -> c_int;
type FnGetFreqCorrection = unsafe extern "C" fn(RtlDev) -> c_int;
type FnSetSampleRate = unsafe extern "C" fn(RtlDev, u32) -> c_int;
type FnGetSampleRate = unsafe extern "C" fn(RtlDev) -> u32;
type FnSetTunerGainMode = unsafe extern "C" fn(RtlDev, c_int) -> c_int;
type FnSetTunerGain = unsafe extern "C" fn(RtlDev, c_int) -> c_int;
type FnGetTunerGain = unsafe extern "C" fn(RtlDev) -> c_int;
type FnGetTunerGains = unsafe extern "C" fn(RtlDev, *mut c_int) -> c_int;
type FnGetTunerType = unsafe extern "C" fn(RtlDev) -> c_int;
type FnSetBiasTee = unsafe extern "C" fn(RtlDev, c_int) -> c_int;
type FnResetBuffer = unsafe extern "C" fn(RtlDev) -> c_int;
type FnReadSync = unsafe extern "C" fn(RtlDev, *mut c_void, c_int, *mut c_int) -> c_int;

/// The librtlsdr entry points this backend uses, plus the library they came
/// from.
///
/// The [`NativeLibrary`] is held **here**, in the same struct as the function
/// pointers, because those pointers are only valid while it stays mapped —
/// that is the invariant [`NativeLibrary::symbol`] delegates to its callers.
#[derive(Debug)]
struct RtlApi {
    library: NativeLibrary,
    get_device_count: FnGetDeviceCount,
    get_device_name: FnGetDeviceName,
    get_device_usb_strings: FnGetDeviceUsbStrings,
    open: FnOpen,
    close: FnClose,
    set_center_freq: FnSetCenterFreq,
    get_center_freq: FnGetCenterFreq,
    set_freq_correction: FnSetFreqCorrection,
    set_sample_rate: FnSetSampleRate,
    get_sample_rate: FnGetSampleRate,
    set_tuner_gain_mode: FnSetTunerGainMode,
    set_tuner_gain: FnSetTunerGain,
    get_tuner_gain: FnGetTunerGain,
    get_tuner_gains: FnGetTunerGains,
    reset_buffer: FnResetBuffer,
    read_sync: FnReadSync,
    // Entry points missing from older vendor builds. `None` degrades a
    // capability; it is never an error (the `except AttributeError` case in
    // `capture.py`).
    get_index_by_serial: Option<FnGetIndexBySerial>,
    get_freq_correction: Option<FnGetFreqCorrection>,
    get_tuner_type: Option<FnGetTunerType>,
    set_bias_tee: Option<FnSetBiasTee>,
}

impl RtlApi {
    /// Load librtlsdr and resolve every entry point.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if no candidate library loads, or if a *required*
    /// symbol is missing (which means the file found is not librtlsdr, or is
    /// far older than anything this decade).
    fn load() -> Result<Self> {
        let library = NativeLibrary::open("librtlsdr", LIBRARY_CANDIDATES)?;

        // SAFETY: every type below is the exact declaration from `librtlsdr.h`
        // — same `extern "C"` ABI, same parameter and return types, with
        // `rtlsdr_dev_t *` modelled as an opaque `*mut c_void`. The raw
        // pointers are stored alongside the `NativeLibrary` they came from (the
        // `library` field), so they cannot outlive the mapping.
        let api = unsafe {
            Self {
                get_device_count: library.symbol("rtlsdr_get_device_count")?,
                get_device_name: library.symbol("rtlsdr_get_device_name")?,
                get_device_usb_strings: library.symbol("rtlsdr_get_device_usb_strings")?,
                open: library.symbol("rtlsdr_open")?,
                close: library.symbol("rtlsdr_close")?,
                set_center_freq: library.symbol("rtlsdr_set_center_freq")?,
                get_center_freq: library.symbol("rtlsdr_get_center_freq")?,
                set_freq_correction: library.symbol("rtlsdr_set_freq_correction")?,
                set_sample_rate: library.symbol("rtlsdr_set_sample_rate")?,
                get_sample_rate: library.symbol("rtlsdr_get_sample_rate")?,
                set_tuner_gain_mode: library.symbol("rtlsdr_set_tuner_gain_mode")?,
                set_tuner_gain: library.symbol("rtlsdr_set_tuner_gain")?,
                get_tuner_gain: library.symbol("rtlsdr_get_tuner_gain")?,
                get_tuner_gains: library.symbol("rtlsdr_get_tuner_gains")?,
                reset_buffer: library.symbol("rtlsdr_reset_buffer")?,
                read_sync: library.symbol("rtlsdr_read_sync")?,
                get_index_by_serial: library.optional_symbol("rtlsdr_get_index_by_serial"),
                get_freq_correction: library.optional_symbol("rtlsdr_get_freq_correction"),
                get_tuner_type: library.optional_symbol("rtlsdr_get_tuner_type"),
                set_bias_tee: library.optional_symbol("rtlsdr_set_bias_tee"),
                library,
            }
        };
        Ok(api)
    }

    /// Describe device `index` as far as the driver will say.
    ///
    /// Both the name and the USB strings are best-effort: `capture.py` logs
    /// "serial read not available" and carries on, and so does this.
    fn describe(&self, index: u32) -> DeviceInfo {
        // SAFETY: `rtlsdr_get_device_name` takes a device index and returns a
        // pointer to a static, NUL-terminated string owned by librtlsdr (or an
        // empty string for an unknown device); it is valid for the process
        // lifetime and must not be freed, which is exactly what `c_string`
        // requires. `index` is bounded by the caller's
        // `rtlsdr_get_device_count` loop.
        let name = unsafe { c_string((self.get_device_name)(index)) };

        let mut serial_buf: [c_char; USB_STRING_LEN] = [0; USB_STRING_LEN];
        let mut manufact_buf: [c_char; USB_STRING_LEN] = [0; USB_STRING_LEN];
        let mut product_buf: [c_char; USB_STRING_LEN] = [0; USB_STRING_LEN];
        // SAFETY: `librtlsdr.h` documents each of the three out-parameters as a
        // caller-owned buffer of at least 256 bytes, which is exactly what is
        // passed. librtlsdr writes a NUL-terminated string into each on
        // success and leaves them untouched on failure — the buffers are
        // zero-initialised, so an untouched buffer reads back as empty rather
        // than as uninitialised memory.
        let code = unsafe {
            (self.get_device_usb_strings)(
                index,
                manufact_buf.as_mut_ptr(),
                product_buf.as_mut_ptr(),
                serial_buf.as_mut_ptr(),
            )
        };

        let (manufact, product, serial) = if code == 0 {
            // SAFETY: on success librtlsdr NUL-terminated each buffer within
            // its 256-byte bound, and the buffers outlive the borrow.
            unsafe {
                (
                    c_string(manufact_buf.as_ptr()),
                    c_string(product_buf.as_ptr()),
                    c_string(serial_buf.as_ptr()),
                )
            }
        } else {
            tracing::debug!(index, code, "RTL-SDR USB strings unavailable");
            (None, None, None)
        };

        // Prefer the driver's own device name (what `rtl_test -t` prints);
        // fall back to the USB descriptor strings, then to a bare index.
        let label = name
            .or_else(|| match (&manufact, &product) {
                (Some(m), Some(p)) => Some(format!("{m} {p}")),
                (Some(s), None) | (None, Some(s)) => Some(s.clone()),
                (None, None) => None,
            })
            .unwrap_or_else(|| format!("RTL-SDR #{index}"));

        let info = DeviceInfo::new(Backend::RtlSdr, index, label);
        match serial {
            Some(serial) => info.with_serial(serial),
            None => info,
        }
    }
}

/// Copy a NUL-terminated C string into an owned `String`, mapping both a null
/// pointer and an empty string to `None`.
///
/// # Safety
///
/// `ptr` must be null, or point to a NUL-terminated string that stays valid and
/// unmodified for the duration of the call.
unsafe fn c_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: delegated to this function's own contract — the caller has
    // guaranteed `ptr` is a live NUL-terminated string. `to_string_lossy`
    // copies, so nothing borrows the C memory after this statement.
    let text = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    let text = text.trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested without hardware)
// ---------------------------------------------------------------------------

/// Convert librtlsdr's tenths-of-a-dB gain integers to dB.
///
/// librtlsdr expresses every tuner gain as an integer number of tenths of a dB
/// (`rtlsdr_get_tuner_gains` fills `int[]`, `rtlsdr_set_tuner_gain` takes one),
/// so `407` means 40.7 dB. Both the table and the applied value go through
/// here, and [`db_to_tenths`] is its inverse.
#[must_use]
pub fn tenths_to_db(tenths: i32) -> f32 {
    tenths as f32 / 10.0
}

/// Convert dB to librtlsdr's tenths-of-a-dB integers, rounding to nearest.
///
/// Inverse of [`tenths_to_db`]. Rounding (rather than truncation) matters
/// because a gain snapped from the device's own table can arrive as e.g.
/// `40.699999` after the `f32` round trip and must map back to `407`, not
/// `406`.
#[must_use]
pub fn db_to_tenths(db: f32) -> i32 {
    (db * 10.0).round() as i32
}

/// Snap `requested_hz` to the nearest rate librtlsdr accepts.
///
/// Returns the applied rate and whether the snap moved it further than
/// [`RATE_SNAP_WARN_HZ`] — the condition `capture.py` warns on. Ties break
/// toward the lower rate (see [`SampleRateSupport::nearest`]).
///
/// # Panics
///
/// Never; [`SAMPLE_RATES`] is a non-empty constant, so a nearest rate always
/// exists.
#[must_use]
pub fn snap_sample_rate(requested_hz: u32) -> (u32, bool) {
    let snapped = SampleRateSupport::Discrete(SAMPLE_RATES.to_vec())
        .nearest(requested_hz)
        // INVARIANT: `SAMPLE_RATES` is a non-empty const slice, so
        // `Discrete::nearest` always yields a value.
        .unwrap_or(DEFAULT_SAMPLE_RATE_HZ);
    (snapped, snapped.abs_diff(requested_hz) > RATE_SNAP_WARN_HZ)
}

/// Tuning range of a tuner reported by `rtlsdr_get_tuner_type`.
///
/// The enum values are `enum rtlsdr_tuner` from `librtlsdr.h`: `0` unknown,
/// `1` E4000, `2` FC0012, `3` FC0013, `4` FC2580, `5` R820T, `6` R828D. An
/// unrecognised value falls back to [`FREQ_RANGE`], which is the R820T range
/// every modern dongle has.
///
/// The E4000's 1100–1250 MHz gap is not modelled: [`FreqRange`] is a single
/// interval, and no TETRA allocation is anywhere near it.
#[must_use]
pub fn tuner_freq_range(tuner_type: i32) -> FreqRange {
    match tuner_type {
        1 => FreqRange::new(52_000_000, 2_200_000_000), // E4000
        2 => FreqRange::new(22_000_000, 948_600_000),   // FC0012
        3 => FreqRange::new(22_000_000, 1_100_000_000), // FC0013
        4 => FreqRange::new(146_000_000, 924_000_000),  // FC2580
        _ => FREQ_RANGE,                                // R820T / R828D / unknown
    }
}

/// Actionable advice for an `rtlsdr_open` failure, or `""` when the code is not
/// one of the permission/claim failures.
///
/// Condenses the fifteen-line Zadig banner `capture.py` logs into one sentence,
/// picked for the host OS. This is the one place an OS difference is allowed to
/// show, and it is confined to building a message — no behaviour branches on it
///.
#[must_use]
pub fn open_failure_hint(code: i32) -> &'static str {
    if !matches!(
        code,
        LIBUSB_ERROR_ACCESS | LIBUSB_ERROR_BUSY | RTLSDR_OPEN_FAILED
    ) {
        return "";
    }
    if cfg!(target_os = "windows") {
        " The dongle most likely still has its DVB driver bound: install WinUSB with \
         Zadig (Options -> List All Devices, select the RTL-SDR, pick WinUSB, Replace \
         Driver), then unplug and replug it."
    } else if cfg!(target_os = "linux") {
        " Unload the kernel DVB driver (`sudo modprobe -r dvb_usb_rtl28xxu`, blacklist \
         it to persist) and install the rtl-sdr udev rules so your user may claim the \
         device."
    } else {
        " Check that no other application (SDR software, a DVB helper) currently holds \
         the dongle."
    }
}

// ---------------------------------------------------------------------------
// The source
// ---------------------------------------------------------------------------

/// An open RTL-SDR dongle.
#[derive(Debug)]
pub struct RtlSdrSource {
    /// Entry points plus the [`NativeLibrary`] keeping them valid.
    api: RtlApi,
    /// `rtlsdr_dev_t *`. Non-null for the whole life of the value; [`Drop`]
    /// closes it and nulls it.
    dev: RtlDev,
    info: DeviceInfo,
    caps: Capabilities,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    gain: Gain,
    freq_correction_ppm: i32,
    streaming: bool,
    /// Staging buffer `rtlsdr_read_sync` fills; drained into the caller's slice
    /// so an arbitrary read length never has to match USB bulk granularity.
    scratch: Vec<u8>,
    /// Bytes of `scratch[..scratch_len]` already converted.
    scratch_pos: usize,
    /// Bytes of `scratch` holding device data.
    scratch_len: usize,
    /// librtlsdr's synchronous reads leave nothing waiting between two calls, and it does not say
    /// when that was too long. The clock has to.
    arrivals: DirectReads,
    clock: Clock,
    lost: u64,
}

// SAFETY: the only non-`Send` field is `dev`, a `rtlsdr_dev_t *`. librtlsdr
// permits a device handle to be used from a different thread than the one that
// opened it; what it forbids is concurrent use from two threads at once. Every
// method that touches `dev` takes `&mut self`, and `RtlSdrSource` is
// deliberately not `Sync`, so the borrow checker already guarantees exclusive
// access — moving the handle to the sample-pump thread is therefore sound.
unsafe impl Send for RtlSdrSource {}

impl RtlSdrSource {
    /// Capabilities of a generic RTL-SDR dongle, before the tuner is queried.
    ///
    /// [`SdrBackend::open`] replaces the gain table with the device's own
    /// (`rtlsdr_get_tuner_gains`) and narrows the frequency range to the fitted
    /// tuner; this is the fallback when either query is unavailable.
    ///
    /// `supports_bias_tee` starts `false` and is raised to `true` only when
    /// `rtlsdr_set_bias_tee` actually resolves in the loaded library.
    #[must_use]
    pub fn default_capabilities() -> Capabilities {
        Capabilities::new(
            FREQ_RANGE,
            SampleRateSupport::Discrete(SAMPLE_RATES.to_vec()),
            // The stock R820T table, in dB; replaced by the real one at open.
            GainSupport::Steps(vec![
                0.0, 0.9, 1.4, 2.7, 3.7, 7.7, 8.7, 12.5, 14.4, 15.7, 16.6, 19.7, 20.7, 22.9, 25.4,
                28.0, 29.7, 32.8, 33.8, 36.4, 37.2, 38.6, 40.2, 42.1, 43.4, 43.9, 44.5, 48.0, 49.6,
            ]),
            SampleFormat::Cu8,
        )
        .with_agc(true)
        .with_ppm_correction(true)
    }

    /// The vendor library this source was opened against.
    #[must_use]
    pub fn library(&self) -> &NativeLibrary {
        &self.api.library
    }

    /// Wrap a librtlsdr status code, adding the operation name on failure.
    fn check(&self, code: c_int, operation: &str) -> Result<()> {
        if code == 0 {
            Ok(())
        } else {
            let kind = match code {
                LIBUSB_ERROR_NO_DEVICE => TetraEarError::unplugged,
                LIBUSB_ERROR_ACCESS | LIBUSB_ERROR_BUSY => TetraEarError::refused,
                _ => TetraEarError::device,
            };
            Err(kind(format!(
                "{}: {operation} failed with code {code}",
                self.info
            )))
        }
    }

    /// Bring a freshly-opened handle into a defined state.
    ///
    /// Any error here propagates out of [`SdrBackend::open`], which drops the
    /// half-configured source — and [`Drop`] closes the device, so a failure
    /// midway never leaks the handle.
    fn finish_open(&mut self) -> Result<()> {
        self.refresh_capabilities();

        // `capture.py` disables the bias tee at open and swallows the
        // `AttributeError` from an older DLL. Same policy: best-effort.
        if self.caps.supports_bias_tee
            && let Err(e) = self.set_bias_tee(false)
        {
            tracing::debug!(error = %e, "could not disable the RTL-SDR bias tee at open");
        }

        // `capture.py`'s default is `gain='auto'`; start there so the device is
        // never left in whatever mode the last application chose.
        self.set_gain(Gain::Auto)?;
        self.set_sample_rate(DEFAULT_SAMPLE_RATE_HZ)?;

        // SAFETY: `dev` is a live handle from `rtlsdr_open` and these getters
        // only read device state. Both are infallible in librtlsdr (they return
        // the value, with 0 standing for "not set").
        self.center_freq_hz = u64::from(unsafe { (self.api.get_center_freq)(self.dev) });

        tracing::info!(
            device = %self.info,
            library = self.api.library.resolved_name(),
            freq_hz = self.center_freq_hz,
            rate_hz = self.sample_rate_hz,
            gain = %self.gain,
            bias_tee = self.caps.supports_bias_tee,
            "RTL-SDR opened"
        );
        Ok(())
    }

    /// Replace the placeholder capabilities with what the hardware reports.
    ///
    /// Best-effort throughout: a driver that will not answer leaves the
    /// corresponding [`default_capabilities`](Self::default_capabilities) entry
    /// in place rather than failing the open.
    fn refresh_capabilities(&mut self) {
        if let Some(gains) = self.read_tuner_gains() {
            self.caps.gain = if gains.is_empty() {
                // A tuner with no gain table has no manual control at all.
                GainSupport::None
            } else {
                GainSupport::Steps(gains)
            };
        }

        if let Some(get_tuner_type) = self.api.get_tuner_type {
            // SAFETY: `dev` is a live handle from `rtlsdr_open`; the call only
            // reads the tuner type librtlsdr detected at open and cannot fail.
            let tuner = unsafe { get_tuner_type(self.dev) };
            self.caps.freq = tuner_freq_range(tuner);
            tracing::debug!(tuner, range = ?self.caps.freq, "RTL-SDR tuner identified");
        }

        self.caps.supports_bias_tee = self.api.set_bias_tee.is_some();
    }

    /// Read the tuner's gain table, in dB, ascending; `None` if unavailable.
    fn read_tuner_gains(&self) -> Option<Vec<f32>> {
        // librtlsdr's two-call protocol: a NULL buffer asks for the count.
        // SAFETY: `dev` is a live handle from `rtlsdr_open`. `librtlsdr.h`
        // documents a NULL `gains` argument as the "how many?" query, in which
        // case nothing is written; the return is the entry count, or a negative
        // error code.
        let count = unsafe { (self.api.get_tuner_gains)(self.dev, ptr::null_mut()) };
        let count = usize::try_from(count).ok()?;
        if count == 0 {
            return Some(Vec::new());
        }

        let mut tenths: Vec<c_int> = vec![0; count];
        // SAFETY: `dev` is live, and `tenths` is a caller-owned buffer of
        // exactly the `count` entries the query above asked for — the size
        // librtlsdr is about to write. It cannot write more, because `count`
        // came from librtlsdr itself moments earlier and the tuner's table is
        // fixed for the life of the handle.
        let written = unsafe { (self.api.get_tuner_gains)(self.dev, tenths.as_mut_ptr()) };
        let written = usize::try_from(written).ok()?.min(count);

        let mut gains: Vec<f32> = tenths[..written]
            .iter()
            .copied()
            .map(tenths_to_db)
            .collect();
        gains.sort_by(f32::total_cmp);
        Some(gains)
    }

    /// Discard staged samples and flush librtlsdr's own buffers.
    ///
    /// Called on retune so the caller never receives pre-retune samples labelled
    /// with the new frequency — see deviation 3 in the module docs.
    fn flush(&mut self) -> Result<()> {
        if self.streaming {
            self.lost += ((self.scratch_len - self.scratch_pos) / 2) as u64;
        }
        self.scratch_pos = 0;
        self.scratch_len = 0;
        if !self.streaming {
            return Ok(());
        }
        // SAFETY: `dev` is a live handle from `rtlsdr_open`; `rtlsdr_reset_buffer`
        // takes only that handle and re-arms the USB bulk endpoint.
        let code = unsafe { (self.api.reset_buffer)(self.dev) };
        self.check(code, "rtlsdr_reset_buffer")
    }

    /// Convert as many staged samples as fit into `out`, returning the count.
    ///
    /// Zero means nothing whole is staged — either the buffer is empty, or all
    /// that remains is a sub-sample tail waiting for the next
    /// [`refill`](Self::refill). A short return is explicitly allowed by the
    /// [`SdrSource::read`] contract.
    fn take_staged(&mut self, out: &mut [Complex<f32>]) -> usize {
        let bytes_per_sample = SampleFormat::Cu8.bytes_per_sample();
        if self.scratch_len - self.scratch_pos < bytes_per_sample {
            return 0;
        }
        let staged = &self.scratch[self.scratch_pos..self.scratch_len];
        let n = samples::cu8_slice_to_complex(staged, out);
        self.scratch_pos += n * bytes_per_sample;
        n
    }

    /// Whether the dongle has left the USB bus. A transfer that was under way when it was pulled
    /// out may fail with a general error, so the code alone does not tell.
    fn is_gone(&self) -> bool {
        let serial = self
            .info
            .serial
            .as_deref()
            .filter(|serial| !serial.is_empty());
        if let Some(by_serial) = self.api.get_index_by_serial
            && let Some(serial) = serial.and_then(|s| std::ffi::CString::new(s).ok())
        {
            // SAFETY: a live, NUL-terminated string that outlives the call.
            return unsafe { by_serial(serial.as_ptr()) } < 0;
        }
        // SAFETY: takes no arguments and only reads the USB bus.
        unsafe { (self.api.get_device_count)() == 0 }
    }

    /// Refill the staging buffer from the device.
    ///
    /// Returns the number of bytes newly staged, which is zero when the sync
    /// read timed out without producing anything.
    fn refill(&mut self) -> Result<usize> {
        // Carry over the (at most one byte) tail that did not form a whole
        // sample. `rtlsdr_read_sync` returns whole 512-byte transfers, so this
        // is defensive rather than expected — but it keeps I/Q alignment
        // guaranteed rather than merely likely.
        let leftover = self.scratch_len - self.scratch_pos;
        if self.scratch_pos > 0 && leftover > 0 {
            self.scratch
                .copy_within(self.scratch_pos..self.scratch_len, 0);
        }
        self.scratch_len = leftover;
        self.scratch_pos = 0;

        let room = self.scratch.len() - self.scratch_len;
        let want = room / BULK_GRANULARITY_BYTES * BULK_GRANULARITY_BYTES;
        let want_c = c_int::try_from(want).map_err(|_| {
            TetraEarError::device(format!("{}: read length {want} exceeds c_int", self.info))
        })?;
        if want_c == 0 {
            return Err(TetraEarError::device(format!(
                "{}: staging buffer too small for a USB bulk transfer",
                self.info
            )));
        }

        let mut n_read: c_int = 0;
        // SAFETY: `dev` is a live handle from `rtlsdr_open`. The buffer pointer
        // addresses `want` writable bytes inside `scratch` (`want <= room`, and
        // `room` is measured from `scratch_len` to the vector's length), which
        // is exactly the length passed as the third argument. `n_read` is a
        // live local `c_int` that librtlsdr writes the transferred byte count
        // into. Nothing aliases `scratch` for the duration of the call.
        let code = unsafe {
            (self.api.read_sync)(
                self.dev,
                self.scratch[self.scratch_len..]
                    .as_mut_ptr()
                    .cast::<c_void>(),
                want_c,
                &raw mut n_read,
            )
        };
        if code != 0 && self.is_gone() {
            return Err(TetraEarError::unplugged(format!(
                "{}: the dongle is gone (rtlsdr_read_sync failed with code {code})",
                self.info
            )));
        }
        self.check(code, "rtlsdr_read_sync")?;

        let staged = usize::try_from(n_read).unwrap_or(0).min(want);
        if staged != want {
            tracing::trace!(staged, want, "short RTL-SDR sync read");
        }
        self.scratch_len += staged;
        if staged > 0 {
            let now = (self.clock)();
            self.lost += self.arrivals.arrived(now, staged / 2, self.sample_rate_hz);
        }
        Ok(staged)
    }
}

impl Drop for RtlSdrSource {
    fn drop(&mut self) {
        if self.dev.is_null() {
            return;
        }
        // SAFETY: `dev` is a live handle from `rtlsdr_open` that has not been
        // closed — the null check above plus the immediate null-out below make
        // the close exactly-once. No other thread can hold the handle: the type
        // is `Send` but not `Sync`, and `drop` has unique ownership.
        let code = unsafe { (self.api.close)(self.dev) };
        self.dev = ptr::null_mut();
        if code == 0 {
            tracing::debug!(device = %self.info, "RTL-SDR closed");
        } else {
            tracing::warn!(device = %self.info, code, "rtlsdr_close reported an error");
        }
    }
}

impl SdrSource for RtlSdrSource {
    fn backend(&self) -> Backend {
        Backend::RtlSdr
    }

    fn device(&self) -> &DeviceInfo {
        &self.info
    }

    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// Tune the dongle, then read back what the PLL actually landed on.
    ///
    /// Safe to call while streaming; queued samples from the old frequency are
    /// discarded first (module docs, deviation 3).
    fn set_center_freq(&mut self, hz: u64) -> Result<()> {
        if !self.caps.freq.contains(hz) {
            return Err(TetraEarError::unsupported(format!(
                "{}: {hz} Hz is outside the tuner's {}-{} Hz range",
                self.info, self.caps.freq.min_hz, self.caps.freq.max_hz
            )));
        }
        let hz_u32 = u32::try_from(hz).map_err(|_| {
            TetraEarError::unsupported(format!("{}: {hz} Hz exceeds librtlsdr's u32 Hz", self.info))
        })?;

        // SAFETY: `dev` is a live handle from `rtlsdr_open`; the frequency is a
        // plain `uint32_t` with no validity requirement beyond the range check
        // above.
        let code = unsafe { (self.api.set_center_freq)(self.dev, hz_u32) };
        self.check(code, "rtlsdr_set_center_freq")?;

        // SAFETY: as above; this getter only reads device state.
        self.center_freq_hz = u64::from(unsafe { (self.api.get_center_freq)(self.dev) });
        self.flush()?;
        tracing::debug!(
            device = %self.info,
            requested_hz = hz,
            applied_hz = self.center_freq_hz,
            "RTL-SDR retuned"
        );
        Ok(())
    }

    fn center_freq(&self) -> u64 {
        self.center_freq_hz
    }

    /// Snap to the nearest rate librtlsdr accepts and apply it.
    ///
    /// Warns when the snap moved the request by more than
    /// [`RATE_SNAP_WARN_HZ`], exactly as `capture.py` does.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if the stream is running, or if the driver
    /// rejects the rate.
    fn set_sample_rate(&mut self, hz: u32) -> Result<()> {
        if self.streaming {
            return Err(TetraEarError::invalid(format!(
                "{}: stop the stream before changing the sample rate",
                self.info
            )));
        }

        let (snapped, far) = snap_sample_rate(hz);
        if far {
            tracing::warn!(
                device = %self.info,
                requested_hz = hz,
                applied_hz = snapped,
                "sample rate is not valid for RTL-SDR; using the nearest supported rate"
            );
        }

        // SAFETY: `dev` is a live handle from `rtlsdr_open`; the rate is a plain
        // `uint32_t` drawn from librtlsdr's own supported list.
        let code = unsafe { (self.api.set_sample_rate)(self.dev, snapped) };
        self.check(code, "rtlsdr_set_sample_rate")?;

        // SAFETY: as above; this getter only reads device state. librtlsdr
        // reports the rate the RTL2832's divider actually realised, which can
        // differ from the request by a few Hz.
        self.sample_rate_hz = unsafe { (self.api.get_sample_rate)(self.dev) };
        if self.sample_rate_hz == 0 {
            self.sample_rate_hz = snapped;
        }
        Ok(())
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate_hz
    }

    /// Apply AGC or a manual gain.
    ///
    /// [`Gain::Auto`] hands the tuner its own AGC
    /// (`rtlsdr_set_tuner_gain_mode(dev, 0)`); [`Gain::Db`] switches to manual
    /// mode and applies the nearest entry from the device's gain table,
    /// converted to librtlsdr's tenths-of-a-dB integers by [`db_to_tenths`].
    /// The applied value is read back, so [`gain`](SdrSource::gain) reports
    /// what the tuner did rather than what was asked for.
    fn set_gain(&mut self, gain: Gain) -> Result<()> {
        match gain {
            Gain::Auto => {
                // `rtlsdr_set_tuner_gain_mode(dev, 0)` = automatic. This is
                // what `pyrtlsdr` does for `sdr.gain = 'auto'`.
                // SAFETY: `dev` is a live handle from `rtlsdr_open`; the mode is
                // a plain `int` flag.
                let code = unsafe { (self.api.set_tuner_gain_mode)(self.dev, 0) };
                self.check(code, "rtlsdr_set_tuner_gain_mode(auto)")?;
                self.gain = Gain::Auto;
            }
            Gain::Db(requested_db) => {
                let Some(target_db) = self.caps.gain.nearest_db(requested_db) else {
                    return Err(TetraEarError::unsupported(format!(
                        "{}: this tuner exposes no manual gain steps; use auto gain",
                        self.info
                    )));
                };

                // SAFETY: `dev` is live; mode 1 selects manual gain.
                let code = unsafe { (self.api.set_tuner_gain_mode)(self.dev, 1) };
                self.check(code, "rtlsdr_set_tuner_gain_mode(manual)")?;

                let tenths = db_to_tenths(target_db);
                // SAFETY: `dev` is live; the gain is a plain `int` in tenths of
                // a dB, taken from the table librtlsdr itself reported.
                let code = unsafe { (self.api.set_tuner_gain)(self.dev, tenths) };
                self.check(code, "rtlsdr_set_tuner_gain")?;

                // SAFETY: as above; this getter only reads device state and
                // returns the applied gain in tenths of a dB.
                let applied = unsafe { (self.api.get_tuner_gain)(self.dev) };
                self.gain = Gain::Db(tenths_to_db(applied));

                if (target_db - requested_db).abs() > f32::EPSILON {
                    tracing::debug!(
                        device = %self.info,
                        requested_db,
                        applied_db = tenths_to_db(applied),
                        "gain snapped to the nearest tuner step"
                    );
                }
            }
        }
        Ok(())
    }

    fn gain(&self) -> Gain {
        self.gain
    }

    /// Trim the dongle's crystal error, in parts per million.
    ///
    /// librtlsdr answers `-2` when the requested value is
    /// the one already in force; that is success, not a failure, so a caller
    /// re-applying its configured ppm never sees a spurious error.
    fn set_freq_correction_ppm(&mut self, ppm: i32) -> Result<()> {
        // SAFETY: `dev` is a live handle from `rtlsdr_open`; the correction is
        // a plain `int` in ppm.
        let code = unsafe { (self.api.set_freq_correction)(self.dev, ppm) };
        if code != 0 {
            let already_applied = code == ERR_ALREADY_APPLIED || {
                // SAFETY: `dev` is live; this getter only reads device state.
                self.api
                    .get_freq_correction
                    .is_some_and(|get| unsafe { get(self.dev) } == ppm)
            };
            if !already_applied {
                return self.check(code, "rtlsdr_set_freq_correction");
            }
        }
        self.freq_correction_ppm = ppm;

        // The correction shifts the synthesiser, so re-read where the PLL now
        // sits and drop samples taken at the old offset.
        // SAFETY: `dev` is live; this getter only reads device state.
        self.center_freq_hz = u64::from(unsafe { (self.api.get_center_freq)(self.dev) });
        self.flush()?;
        Ok(())
    }

    fn freq_correction_ppm(&self) -> i32 {
        self.freq_correction_ppm
    }

    /// Switch the antenna-port bias tee.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] when the loaded librtlsdr predates
    /// `rtlsdr_set_bias_tee` — the case `capture.py` catches as an
    /// `AttributeError`. Check [`Capabilities::supports_bias_tee`] first.
    fn set_bias_tee(&mut self, enabled: bool) -> Result<()> {
        let Some(set_bias_tee) = self.api.set_bias_tee else {
            return Err(super::unsupported(Backend::RtlSdr, "bias tee"));
        };
        // SAFETY: `dev` is a live handle from `rtlsdr_open`; the flag is a plain
        // `int`. The symbol was resolved from the same library as `dev`'s
        // owner, which the `RtlApi` keeps mapped.
        let code = unsafe { set_bias_tee(self.dev, c_int::from(enabled)) };
        self.check(code, "rtlsdr_set_bias_tee")
    }

    /// Arm the USB endpoint and begin streaming.
    ///
    /// Idempotent: calling it on a running source is a no-op, so a supervisor
    /// can call it after every retune without special-casing.
    fn start_stream(&mut self) -> Result<()> {
        if self.streaming {
            return Ok(());
        }
        if self.scratch.len() != READ_BUFFER_BYTES {
            self.scratch = vec![0u8; READ_BUFFER_BYTES];
        }
        self.scratch_pos = 0;
        self.scratch_len = 0;

        // SAFETY: `dev` is a live handle from `rtlsdr_open`; `rtlsdr_reset_buffer`
        // takes only that handle and must precede the first sync read.
        let code = unsafe { (self.api.reset_buffer)(self.dev) };
        self.check(code, "rtlsdr_reset_buffer")?;
        self.arrivals.restart();
        self.streaming = true;
        tracing::debug!(
            device = %self.info,
            rate_hz = self.sample_rate_hz,
            freq_hz = self.center_freq_hz,
            "RTL-SDR streaming"
        );
        Ok(())
    }

    fn lost_samples(&self) -> u64 {
        self.lost
    }

    fn loss_count(&self) -> LossCount {
        LossCount::Estimated
    }

    fn stale_after_retune(&self) -> Duration {
        // Staged samples are discarded; the dongle itself holds a few milliseconds at most.
        Duration::from_millis(50)
    }

    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize> {
        if !self.streaming {
            return Err(TetraEarError::invalid(format!(
                "{}: read() called before start_stream()",
                self.info
            )));
        }
        if out.is_empty() {
            return Ok(0);
        }

        // Serve whatever the previous call left staged before touching USB.
        let n = self.take_staged(out);
        if n > 0 {
            return Ok(n);
        }

        // Then refill, checking after *every* attempt including the last — a
        // sync read that finally produced samples must not be thrown away by
        // falling out of the loop.
        for _ in 0..ZERO_READ_RETRIES {
            if self.refill()? == 0 {
                continue;
            }
            let n = self.take_staged(out);
            if n > 0 {
                return Ok(n);
            }
        }

        // A hardware source must never report `Ok(0)`: that means end of
        // stream, which a radio does not have.
        Err(TetraEarError::unplugged(format!(
            "{}: no samples after {ZERO_READ_RETRIES} sync reads (device removed?)",
            self.info
        )))
    }

    /// Stop streaming. Idempotent; the device stays open and can be
    /// reconfigured and restarted.
    fn stop(&mut self) -> Result<()> {
        if self.streaming {
            self.streaming = false;
            self.scratch_pos = 0;
            self.scratch_len = 0;
            tracing::debug!(device = %self.info, "RTL-SDR stopped");
        }
        Ok(())
    }

    fn is_streaming(&self) -> bool {
        self.streaming
    }
}

impl SdrBackend for RtlSdrSource {
    const BACKEND: Backend = Backend::RtlSdr;

    /// List attached dongles.
    ///
    /// Returns an empty list — never an error — when librtlsdr is not
    /// installed or nothing is plugged in, matching the trait contract. Device
    /// names and serials are best-effort, as in `capture.py`.
    fn enumerate() -> Vec<DeviceInfo> {
        let api = match RtlApi::load() {
            Ok(api) => api,
            Err(e) => {
                tracing::debug!(error = %e, "RTL-SDR enumeration skipped");
                return Vec::new();
            }
        };

        // SAFETY: `rtlsdr_get_device_count` takes no arguments and only reads
        // the USB bus; the function pointer was resolved from the library the
        // `api` keeps mapped.
        let count = unsafe { (api.get_device_count)() };
        (0..count).map(|index| api.describe(index)).collect()
    }

    /// Open a dongle by serial (preferred) or enumeration index.
    ///
    /// [`DeviceInfo::serial`], when present and `rtlsdr_get_index_by_serial` is
    /// available, wins over [`DeviceInfo::index`] because the index is not
    /// stable across replugs. A serial lookup that fails falls back to the
    /// index with a warning rather than failing the open.
    ///
    /// The returned source is configured but **not** streaming: bias tee off,
    /// automatic gain, [`DEFAULT_SAMPLE_RATE_HZ`], and capabilities refreshed
    /// from the hardware.
    fn open(info: &DeviceInfo) -> Result<Self> {
        let api = RtlApi::load()?;
        let index = resolve_index(&api, info);

        let mut dev: RtlDev = ptr::null_mut();
        // SAFETY: `rtlsdr_open` writes the new handle through its first
        // argument, which points at a live local; `index` is a plain
        // `uint32_t`. On failure librtlsdr leaves `dev` untouched, which is why
        // it is null-initialised and the null case is checked below.
        let code = unsafe { (api.open)(&raw mut dev, index) };
        if code != 0 || dev.is_null() {
            // SAFETY: takes no arguments and only reads the USB bus.
            let attached = unsafe { (api.get_device_count)() };
            let kind = match code {
                // librtlsdr has no code of its own for an index past the end.
                _ if index >= attached => TetraEarError::not_found,
                LIBUSB_ERROR_ACCESS | LIBUSB_ERROR_BUSY => TetraEarError::refused,
                LIBUSB_ERROR_NO_DEVICE => TetraEarError::not_found,
                _ => TetraEarError::device,
            };
            return Err(kind(format!(
                "could not open RTL-SDR device {index} (code {code}).{}",
                open_failure_hint(code)
            )));
        }

        // Built before any further configuration so that an error below drops
        // the value and `Drop` closes the handle.
        let mut source = Self {
            api,
            dev,
            info: source_label(info, index),
            caps: Self::default_capabilities(),
            center_freq_hz: 0,
            sample_rate_hz: 0,
            gain: Gain::Auto,
            freq_correction_ppm: 0,
            streaming: false,
            scratch: Vec::new(),
            scratch_pos: 0,
            scratch_len: 0,
            arrivals: DirectReads::default(),
            clock: gaps::now,
            lost: 0,
        };
        source.finish_open()?;
        Ok(source)
    }
}

/// See [`driver_available`](super::driver_available).
pub(super) fn available() -> Result<()> {
    RtlApi::load().map(drop)
}

/// Pick the enumeration index to open, preferring a serial-number lookup.
fn resolve_index(api: &RtlApi, info: &DeviceInfo) -> u32 {
    let (Some(serial), Some(get_index_by_serial)) =
        (info.serial.as_deref(), api.get_index_by_serial)
    else {
        return info.index;
    };
    let Ok(serial_c) = std::ffi::CString::new(serial) else {
        tracing::debug!(
            serial,
            "serial contains a NUL; falling back to the device index"
        );
        return info.index;
    };

    // SAFETY: `serial_c` is a live, NUL-terminated C string that outlives the
    // call, which is exactly what `rtlsdr_get_index_by_serial` reads. It
    // returns the index, or a negative code when no device matches.
    let found = unsafe { get_index_by_serial(serial_c.as_ptr()) };
    match u32::try_from(found) {
        Ok(index) => index,
        Err(_) => {
            tracing::warn!(
                serial,
                code = found,
                fallback = info.index,
                "no RTL-SDR with that serial; falling back to the device index"
            );
            info.index
        }
    }
}

/// Build the [`DeviceInfo`] an opened source reports.
///
/// Keeps the caller's label and serial when they supplied them (a device chosen
/// from an enumeration list), and fills in a placeholder otherwise (a device
/// named by bare index on the command line). Re-querying the USB strings here
/// would need a second `rtlsdr_get_device_usb_strings` call, which some drivers
/// dislike while a handle is open.
fn source_label(info: &DeviceInfo, index: u32) -> DeviceInfo {
    let label = if info.label.is_empty() {
        format!("RTL-SDR #{index}")
    } else {
        info.label.clone()
    };
    let described = DeviceInfo::new(Backend::RtlSdr, index, label);
    match info.serial.as_deref() {
        Some(serial) => described.with_serial(serial),
        None => described,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/rtlsdr/tests.rs"]
mod tests;
