// Ported from Rust-TETRA-Decoder 12780f6, src/sdr/soapy.rs.
//! SoapySDR umbrella backend (feature `soapysdr`) — libSoapySDR at runtime.
//!
//! One backend for every radio SoapySDR has a driver module for: HackRF One,
//! LimeSDR, PlutoSDR, USRP, BladeRF, and more (SDRplay RSPs have their own
//! native backend — see below). Rather than
//! write an FFI shim per device, this backend delegates device discovery and
//! control to SoapySDR's C API and lets its plugin modules do the rest — which
//! is what makes "more SDR devices than RTL-SDR" open-ended instead of a fixed
//! list.
//!
//! It deliberately does **not** replace the dedicated [`rtlsdr`](super::rtlsdr)
//! and [`airspy`](super::airspy) backends, nor the native SDRplay one. Those
//! are the primary supported radios and are worth talking to directly: fewer
//! moving parts, no plugin installation, and exact parity with the Python
//! original's RTL-SDR behavior. SoapySDR is the escape hatch for everything
//! else.
//!
//! # Device selection
//!
//! [`DeviceInfo::args`] carries a SoapySDR device-args string —
//! `driver=hackrf`, `driver=sdrplay,serial=1809…` — parsed by
//! [`DeviceArgs`](super::DeviceArgs), whose syntax was chosen to match
//! SoapySDR's so a `SoapySDRUtil --find` line can be pasted straight into
//! `--device`. Enumeration fills `args` in from `SoapySDRDevice_enumerate`
//! *verbatim and in full* — every key the driver reported, not just the three
//! this module displays — so a listed device is always reopenable by handing
//! the same string back to `SoapySDRDevice_makeStrArgs`.
//!
//! # Capabilities
//!
//! Everything is queried, nothing assumed — the whole point is not knowing what
//! is on the other end:
//!
//! * frequency — `SoapySDRDevice_getFrequencyRange`
//! * sample rate — `SoapySDRDevice_getSampleRateRange` (a range, unlike
//!   RTL-SDR's fixed list, so [`SampleRateSupport::Range`] is the usual answer),
//!   falling back to the deprecated `SoapySDRDevice_listSampleRates`
//! * gain — `SoapySDRDevice_getGainRange`, plus
//!   `SoapySDRDevice_hasGainMode` for whether [`Gain::Auto`] is real
//! * bias tee — driver-specific, exposed as a *setting*
//!   (`SoapySDRDevice_writeSetting("biastee", …)`), not a first-class call.
//!   Support is probed by *reading* the setting back
//!   (`SoapySDRDevice_readSetting`): a driver that knows the key answers with a
//!   non-empty string, one that does not answers with `""`. This is used in
//!   preference to `SoapySDRDevice_getSettingInfo` because the latter returns an
//!   array of `SoapySDRArgInfo`, a ten-field struct whose layout this module
//!   would have to mirror exactly — a much larger ABI surface to get wrong for
//!   a boolean answer.
//! * ppm — `SoapySDRDevice_setFrequencyCorrection` guarded by
//!   `SoapySDRDevice_hasFrequencyCorrection`; both are optional symbols, so a
//!   driver (or a library) without them simply reports unsupported.
//!
//! # Native library
//!
//! Opened via [`NativeLibrary`]; **not linked**. Symbols resolved as
//! *required* (absent ⇒ the library will not load at all):
//!
//! * discovery — `SoapySDRDevice_enumerate`, `SoapySDRKwargsList_clear`
//! * lifecycle — `SoapySDRDevice_makeStrArgs`, `SoapySDRDevice_unmake`
//! * control — `SoapySDRDevice_setFrequency`, `SoapySDRDevice_getFrequency`,
//!   `SoapySDRDevice_getFrequencyRange`, `SoapySDRDevice_setSampleRate`,
//!   `SoapySDRDevice_getSampleRate`, `SoapySDRDevice_setGain`,
//!   `SoapySDRDevice_getGain`, `SoapySDRDevice_getGainRange`,
//!   `SoapySDRDevice_hasGainMode`, `SoapySDRDevice_setGainMode`,
//!   `SoapySDRDevice_writeSetting`
//! * streaming — `SoapySDRDevice_setupStream`, `SoapySDRDevice_activateStream`,
//!   `SoapySDRDevice_readStream`, `SoapySDRDevice_deactivateStream`,
//!   `SoapySDRDevice_closeStream`
//! * versioning — `SoapySDR_getABIVersion`
//! * errors — `SoapySDRDevice_lastError`
//!
//! and as *optional* (absent ⇒ the matching capability is quietly reported as
//! unsupported, never an error): `SoapySDR_free`, `SoapySDR_errToStr`,
//! `SoapySDRDevice_getStreamMTU`,
//! `SoapySDRDevice_getSampleRateRange`, `SoapySDRDevice_listSampleRates`,
//! `SoapySDRDevice_hasFrequencyCorrection`,
//! `SoapySDRDevice_setFrequencyCorrection`, `SoapySDRDevice_getGainMode`,
//! `SoapySDRDevice_readSetting`, `SoapySDRDevice_getStreamFormats`,
//! `SoapySDRStrings_clear`.
//!
//! ## ABI gate: SoapySDR 0.7 or 0.8, decided at load time
//!
//! The C ABI is **not** stable across SoapySDR minor releases, and exactly one
//! call in the set above changed shape between the two versions in the wild:
//!
//! ```text
//! 0.7: int             SoapySDRDevice_setupStream(dev, SoapySDRStream **out, dir, fmt, chans, n, args)
//! 0.8: SoapySDRStream *SoapySDRDevice_setupStream(dev,                       dir, fmt, chans, n, args)
//! ```
//!
//! Guessing wrong here is undefined behaviour on the first stream, and the
//! soname a user actually has is not knowable at build time — the
//! [`LIBRARY_CANDIDATES`] list ends in a bare `libSoapySDR.so`/`.dylib`/`.dll`
//! that could be either. So the version is *asked for*: `SoapySDR_getABIVersion`
//! (unchanged since 0.4) is the first symbol resolved and returns exactly
//! `"0.7"` or `"0.8"` for a release, with a `-extra` suffix on development
//! branches. That is mapped to the right `setupStream`
//! declaration, and anything else — 0.6 and older, or a future 0.9 whose
//! breakage cannot be predicted from here — is refused with a clean
//! [`TetraEarError::Sdr`] before a single mismatched call is made.
//!
//! ## Freeing what the C library allocates
//!
//! Every buffer SoapySDR hands back is heap-allocated inside the library and
//! must be released through the library, never with Rust's allocator:
//!
//! | Returned by | Released with |
//! |-------------|---------------|
//! | `SoapySDRDevice_enumerate` | `SoapySDRKwargsList_clear(list, len)` (frees the strings *and* the array) |
//! | `SoapySDRDevice_getFrequencyRange` / `getSampleRateRange` / `listSampleRates` | `SoapySDR_free` |
//! | `SoapySDRDevice_readSetting` | `SoapySDR_free` |
//! | `SoapySDRDevice_getStreamFormats` | `SoapySDRStrings_clear(&list, len)` |
//! | `SoapySDRDevice_lastError` / `SoapySDR_errToStr` | *nothing* — static/thread-local storage |
//!
//! Leaking them is the easiest mistake in this backend, so each one is wrapped
//! in an owning guard (`OwnedKwargsList` and friends) whose `Drop` does the
//! release. Nothing here frees by hand at an early return.
//!
//! `SoapySDR_free` was only added in **0.8**; 0.7 expected callers to use the C
//! runtime's `free`, which is not something this crate can do correctly (on
//! Windows the library's heap is not the application's). Rather than leak, a 0.7
//! library simply **does not make the calls that allocate**: frequency and
//! sample-rate ranges fall back to the permissive
//! [`unknown_capabilities`](SoapySource::unknown_capabilities) descriptors and
//! bias tee is reported unsupported. Everything on the sample path — enumerate,
//! open, tune, gain, stream — is unaffected, because none of it allocates
//! through `SoapySDR_free`.
//!
//! # Streaming shape
//!
//! `SoapySDRDevice_readStream` is a **polling** API with an explicit timeout,
//! so unlike Airspy there is no C callback and no unwinding hazard — but it
//! does return negative status codes that must be mapped:
//! `SOAPY_SDR_TIMEOUT` (-1) is normal and means "retry", `SOAPY_SDR_OVERFLOW`
//! (-4) means samples were dropped and should be logged at `warn`, and anything
//! else is a terminal [`TetraEarError::Sdr`]. See `classify_read_status`.
//!
//! The `CF32` stream format is requested when the driver offers it (checked
//! with `SoapySDRDevice_getStreamFormats`, not assumed) and converted with
//! [`samples::cf32_slice_to_complex`];
//! `CS16` with
//! [`samples::cs16_slice_to_complex`] is
//! the fallback for drivers that do not offer float.
//!
//! # SDRplay (RSP) — use the native backend
//!
//! SDRplay RSPs have their **own** backend in this crate (`--device sdrplay`,
//! the `sdrplay` cargo feature), talking to SDRplay's `sdrplay_api` directly.
//! Prefer it: it needs only SDRplay's own API package, whereas reaching an RSP
//! through here additionally requires a SoapySDR installation *and* the
//! third-party `SoapySDRPlay3` plugin, which is frequently absent on Windows
//! and lags the current SDRplay API.
//!
//! This backend still reaches an RSP the generic way for anyone who does have
//! that stack — `--device soapy --device-args driver=sdrplay` — with no
//! SDRplay-specific code here at all: discovery, tuning, gain and streaming
//! all go through the same driver-agnostic path as every other Soapy device.
//! Note that `--gain <dB>` is then whatever normal-sense overall gain
//! SoapySDRPlay3 reports through `getGainRange`, **not** SDRplay's internal
//! gain reduction, and `--gain auto` engages the RSP's AGC through the
//! standard `hasGainMode`/`setGainMode`.
//!
//! # Manual hardware test
//!
//! ```text
//! SoapySDRUtil --find              # confirm a driver module sees the device
//! SoapySDRUtil --probe=driver=hackrf
//! TETRA_HW_TESTS=1 cargo test --no-default-features --features sdrplay -- --ignored soapy
//! ```
//!
//! Manual smoke sequence on real hardware (HackRF One):
//!
//! 1. `enumerate()` lists the device with a `driver=…` args string.
//! 2. `open()` on that [`DeviceInfo`] succeeds and reports a plausible
//!    [`Capabilities::freq`] (e.g. 1 MHz – 6 GHz for HackRF).
//! 3. `set_sample_rate(2_048_000)`, `set_center_freq(392_000_000)`,
//!    `set_gain(Gain::Db(30.0))` all return `Ok` and read back close values.
//! 4. `start_stream()` then `read()` returns non-zero counts with non-constant
//!    samples; `stop()` and a second `start_stream()` work.

use std::ffi::{CStr, CString, c_char, c_double, c_int, c_long, c_longlong, c_void};
use std::ptr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use num_complex::Complex;

use super::{
    Backend, Capabilities, DeviceInfo, FreqRange, Gain, GainSupport, LossCount, SampleFormat,
    SampleRateSupport, SdrBackend, SdrSource,
    gaps::{self, Clock, Overflows},
    loader::NativeLibrary,
    samples,
};
use crate::error::{Result, TetraEarError};

/// Candidate file names for libSoapySDR, most specific soname first.
///
/// Every platform's spelling is listed unconditionally; the loader keeps the
/// first that opens, which avoids an OS `#[cfg]` here.
pub const LIBRARY_CANDIDATES: &[&str] = &[
    "libSoapySDR.so.0.8",
    "libSoapySDR.so.0.7",
    "libSoapySDR.so",
    "libSoapySDR.0.8.dylib",
    "libSoapySDR.dylib",
    "SoapySDR.dll",
    "libSoapySDR.dll",
];

/// `SOAPY_SDR_RX` — the receive direction argument used by every call here.
pub const SOAPY_SDR_RX: i32 = 1;

/// `SOAPY_SDR_TIMEOUT`: `readStream` produced nothing before the deadline.
/// Normal under light traffic; retry rather than failing the stream.
pub const SOAPY_SDR_TIMEOUT: i32 = -1;

/// `SOAPY_SDR_STREAM_ERROR`: the stream is broken and must be torn down.
pub const SOAPY_SDR_STREAM_ERROR: i32 = -2;

/// `SOAPY_SDR_CORRUPTION`: the driver detected corrupt data on the link.
pub const SOAPY_SDR_CORRUPTION: i32 = -3;

/// `SOAPY_SDR_OVERFLOW`: the driver dropped samples. Log at `warn` and carry
/// on — the discontinuity shows up as a gap, per [`SdrSource::read`]'s contract.
pub const SOAPY_SDR_OVERFLOW: i32 = -4;

/// `SOAPY_SDR_HAS_TIME`: `readStream` filled in the time of its first sample.
const SOAPY_SDR_HAS_TIME: c_int = 1 << 2;

/// `SOAPY_SDR_NOT_SUPPORTED`: the driver does not implement the call.
pub const SOAPY_SDR_NOT_SUPPORTED: i32 = -5;

/// `SOAPY_SDR_TIME_ERROR`: a timestamped operation could not be honoured.
pub const SOAPY_SDR_TIME_ERROR: i32 = -6;

/// `SOAPY_SDR_UNDERFLOW`: a transmit stream ran dry (never seen on RX).
pub const SOAPY_SDR_UNDERFLOW: i32 = -7;

/// Default `readStream` timeout, in microseconds.
pub const READ_TIMEOUT_US: i64 = 500_000;

/// How many `readStream` timeouts one [`SdrSource::read`] call tolerates before
/// it gives up.
///
/// [`SdrSource::read`] is specified to block until at least one sample is
/// available, and a healthy radio always produces *something* (thermal noise if
/// nothing else), so a long run of empty reads means the device is wedged or
/// unplugged rather than merely idle. `20 × `[`READ_TIMEOUT_US`]` = 10 s` of
/// silence is turned into a terminal error instead of hanging the sample pump
/// forever. Counted per call, not cumulatively: a read that
/// returns samples starts the next one with a full allowance.
pub const MAX_CONSECUTIVE_TIMEOUTS: u32 = 20;

/// How many `SOAPY_SDR_OVERFLOW` results in one [`SdrSource::read`] call are
/// tolerated before it gives up.
///
/// An overflow is normally rare and self-correcting, so it is logged and
/// retried — but unlike a timeout it returns *immediately*, with no delay to
/// throttle the retry. A driver stuck reporting nothing but overflows would
/// therefore spin a core forever, so the retries are bounded too. The limit is
/// generous because a genuine burst of overflows during a slow consumer must
/// not fail the stream.
pub const MAX_CONSECUTIVE_OVERFLOWS: u32 = 64;

/// The driver setting key used for bias-tee control across SoapySDR modules
/// (SoapyRTLSDR, SoapyHackRF, SoapyAirspy all spell it this way).
const BIAS_TEE_SETTING: &str = "biastee";
/// SoapyHackRF's name for it. It powers the antenna port, whatever the name says about transmitting.
const HACKRF_BIAS_TEE_SETTING: &str = "bias_tx";

// ---------------------------------------------------------------------------
// FFI declarations — transcribed from the SoapySDR 0.7/0.8 C headers
// ---------------------------------------------------------------------------

/// The SoapySDR C ABI versions this backend knows how to call.
///
/// Deliberately closed: an unrecognised version is refused at load rather than
/// guessed at, because guessing wrong is undefined behaviour on the first
/// `setupStream`. See the module docs' "ABI gate".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SoapyAbi {
    /// SoapySDR 0.7.x.
    V07,
    /// SoapySDR 0.8.x.
    V08,
}

/// Parse what `SoapySDR_getABIVersion` returned.
///
/// The string is documented as `version[-extra]`, where `version` is the
/// library's `major.minor` (`"0.8"`) and `extra` is empty for releases but set
/// on development branches (`"0.8-3"`). Anything outside 0.7/0.8 yields `None`,
/// which the caller turns into a clean load error.
fn parse_abi_version(text: &str) -> Option<SoapyAbi> {
    match text.trim().split('-').next()?.trim() {
        "0.7" => Some(SoapyAbi::V07),
        "0.8" => Some(SoapyAbi::V08),
        _ => None,
    }
}

/// Opaque `SoapySDRDevice` handle (`SoapySDR/Device.h`).
type SoapySdrDevice = c_void;

/// Opaque `SoapySDRStream` handle (`SoapySDR/Device.h`).
type SoapySdrStream = c_void;

/// `SoapySDRKwargs` from `SoapySDR/Types.h`.
///
/// Layout is stable across SoapySDR 0.6–0.8. The two `char **` arrays each hold
/// `size` NUL-terminated strings, owned by the library.
#[repr(C)]
struct SoapySdrKwargs {
    size: usize,
    keys: *mut *mut c_char,
    vals: *mut *mut c_char,
}

/// `SoapySDRRange` from `SoapySDR/Types.h`.
///
/// The `step` field only exists from 0.7 onwards; see the module docs' "ABI
/// gate" note for how a 0.6 library is kept out.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct SoapySdrRange {
    minimum: c_double,
    maximum: c_double,
    step: c_double,
}

// Booleans crossing this boundary are typed `u8`, not `bool`. C's `_Bool` is
// one byte and ABI-compatible with `u8`, but a Rust `bool` holding anything
// other than 0 or 1 is instant undefined behaviour — and nothing stops a
// third-party driver module from returning 2. Taking the byte and comparing it
// keeps a misbehaving plugin to a wrong answer instead of UB.

type FnGetAbiVersion = unsafe extern "C" fn() -> *const c_char;
type FnEnumerate = unsafe extern "C" fn(*const SoapySdrKwargs, *mut usize) -> *mut SoapySdrKwargs;
type FnKwargsListClear = unsafe extern "C" fn(*mut SoapySdrKwargs, usize);
type FnStringsClear = unsafe extern "C" fn(*mut *mut *mut c_char, usize);
type FnFree = unsafe extern "C" fn(*mut c_void);

type FnMakeStrArgs = unsafe extern "C" fn(*const c_char) -> *mut SoapySdrDevice;
type FnUnmake = unsafe extern "C" fn(*mut SoapySdrDevice) -> c_int;
type FnLastError = unsafe extern "C" fn() -> *const c_char;
type FnErrToStr = unsafe extern "C" fn(c_int) -> *const c_char;

type FnSetFrequency = unsafe extern "C" fn(
    *mut SoapySdrDevice,
    c_int,
    usize,
    c_double,
    *const SoapySdrKwargs,
) -> c_int;
type FnGetFrequency = unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize) -> c_double;
type FnGetFrequencyRange =
    unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize, *mut usize) -> *mut SoapySdrRange;
type FnHasFrequencyCorrection = unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize) -> u8;
type FnSetFrequencyCorrection =
    unsafe extern "C" fn(*mut SoapySdrDevice, c_int, usize, c_double) -> c_int;

type FnSetSampleRate = unsafe extern "C" fn(*mut SoapySdrDevice, c_int, usize, c_double) -> c_int;
type FnGetSampleRate = unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize) -> c_double;
type FnGetSampleRateRange =
    unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize, *mut usize) -> *mut SoapySdrRange;
type FnListSampleRates =
    unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize, *mut usize) -> *mut c_double;

type FnHasGainMode = unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize) -> u8;
type FnGetGainMode = unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize) -> u8;
type FnSetGainMode = unsafe extern "C" fn(*mut SoapySdrDevice, c_int, usize, u8) -> c_int;
type FnSetGainElement =
    unsafe extern "C" fn(*mut SoapySdrDevice, c_int, usize, *const c_char, c_double) -> c_int;
type FnSetGain = unsafe extern "C" fn(*mut SoapySdrDevice, c_int, usize, c_double) -> c_int;
type FnGetGain = unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize) -> c_double;
type FnGetGainRange = unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize) -> SoapySdrRange;

type FnWriteSetting =
    unsafe extern "C" fn(*mut SoapySdrDevice, *const c_char, *const c_char) -> c_int;
type FnReadSetting = unsafe extern "C" fn(*const SoapySdrDevice, *const c_char) -> *mut c_char;

type FnGetStreamFormats =
    unsafe extern "C" fn(*const SoapySdrDevice, c_int, usize, *mut usize) -> *mut *mut c_char;

/// `SoapySDRDevice_setupStream` as declared by **SoapySDR 0.7**: the stream
/// comes back through an out-parameter and the return value is a status code.
type FnSetupStreamV07 = unsafe extern "C" fn(
    *mut SoapySdrDevice,
    *mut *mut SoapySdrStream,
    c_int,
    *const c_char,
    *const usize,
    usize,
    *const SoapySdrKwargs,
) -> c_int;

/// `SoapySDRDevice_setupStream` as declared by **SoapySDR 0.8**: the stream is
/// the return value and NULL means failure.
type FnSetupStreamV08 = unsafe extern "C" fn(
    *mut SoapySdrDevice,
    c_int,
    *const c_char,
    *const usize,
    usize,
    *const SoapySdrKwargs,
) -> *mut SoapySdrStream;

/// The `setupStream` declaration matching the loaded library's ABI.
///
/// This is the *only* call in this backend's symbol set whose signature differs
/// between 0.7 and 0.8; see the module docs' "ABI gate".
#[derive(Debug, Clone, Copy)]
enum SetupStream {
    /// SoapySDR 0.7 spelling.
    V07(FnSetupStreamV07),
    /// SoapySDR 0.8 spelling.
    V08(FnSetupStreamV08),
}
type FnActivateStream = unsafe extern "C" fn(
    *mut SoapySdrDevice,
    *mut SoapySdrStream,
    c_int,
    c_longlong,
    usize,
) -> c_int;
type FnDeactivateStream =
    unsafe extern "C" fn(*mut SoapySdrDevice, *mut SoapySdrStream, c_int, c_longlong) -> c_int;
type FnCloseStream = unsafe extern "C" fn(*mut SoapySdrDevice, *mut SoapySdrStream) -> c_int;
type FnReadStream = unsafe extern "C" fn(
    *mut SoapySdrDevice,
    *mut SoapySdrStream,
    *const *mut c_void,
    usize,
    *mut c_int,
    *mut c_longlong,
    c_long,
) -> c_int;
type FnGetStreamMtu = unsafe extern "C" fn(*const SoapySdrDevice, *mut SoapySdrStream) -> usize;

/// Every libSoapySDR entry point this backend uses, resolved once at load.
///
/// The [`NativeLibrary`] is held in the same struct as the pointers derived
/// from it, which is [`loader`](super::loader)'s soundness requirement: the
/// library stays mapped for at least as long as any pointer into it. One `Api`
/// is built per process and cached in [`API`] forever.
#[derive(Debug)]
struct Api {
    library: NativeLibrary,
    /// Which of the two supported C ABIs the loaded library speaks.
    abi: SoapyAbi,
    enumerate: FnEnumerate,
    kwargs_list_clear: FnKwargsListClear,
    /// `SoapySDR_free`, absent before 0.8 — see the module docs. `None` makes
    /// this backend skip every call that would allocate through it.
    free: Option<FnFree>,
    make_str_args: FnMakeStrArgs,
    unmake: FnUnmake,
    last_error: FnLastError,
    err_to_str: Option<FnErrToStr>,
    set_frequency: FnSetFrequency,
    get_frequency: FnGetFrequency,
    get_frequency_range: FnGetFrequencyRange,
    has_frequency_correction: Option<FnHasFrequencyCorrection>,
    set_frequency_correction: Option<FnSetFrequencyCorrection>,
    set_sample_rate: FnSetSampleRate,
    get_sample_rate: FnGetSampleRate,
    get_sample_rate_range: Option<FnGetSampleRateRange>,
    list_sample_rates: Option<FnListSampleRates>,
    has_gain_mode: FnHasGainMode,
    get_gain_mode: Option<FnGetGainMode>,
    set_gain_mode: FnSetGainMode,
    set_gain: FnSetGain,
    set_gain_element: Option<FnSetGainElement>,
    get_gain: FnGetGain,
    get_gain_range: FnGetGainRange,
    write_setting: FnWriteSetting,
    read_setting: Option<FnReadSetting>,
    get_stream_formats: Option<FnGetStreamFormats>,
    strings_clear: Option<FnStringsClear>,
    setup_stream: SetupStream,
    activate_stream: FnActivateStream,
    read_stream: FnReadStream,
    deactivate_stream: FnDeactivateStream,
    close_stream: FnCloseStream,
    get_stream_mtu: Option<FnGetStreamMtu>,
}

impl Api {
    /// Load libSoapySDR, establish its ABI version, and resolve every entry
    /// point that version declares.
    ///
    /// A missing *required* symbol, or an ABI this module does not know how to
    /// call, is a clean [`TetraEarError::Sdr`]; a missing *optional* symbol only
    /// narrows [`Capabilities`].
    fn load() -> Result<Self> {
        let library = NativeLibrary::open("libSoapySDR", LIBRARY_CANDIDATES)?;

        // The ABI version must be established *before* any other symbol is
        // called, because it decides which `setupStream` declaration is
        // correct. `const char *SoapySDR_getABIVersion(void)` is the one
        // signature that has been stable across every SoapySDR release, so it
        // is safe to call without knowing the version yet.
        // SAFETY: `FnGetAbiVersion` is exactly `SoapySDR/Version.h`'s
        // `const char *SoapySDR_getABIVersion(void)`; the pointer it returns is
        // a static string owned by the library (never freed) and is copied out
        // before the borrow of `library` ends.
        let get_abi_version: FnGetAbiVersion = unsafe { library.symbol("SoapySDR_getABIVersion") }?;
        // SAFETY: as above — a no-argument call returning a static C string.
        let abi_text = unsafe { cstr_to_string(get_abi_version()) }.unwrap_or_default();
        let abi = parse_abi_version(&abi_text).ok_or_else(|| {
            soapy_error(
                TetraEarError::driver_missing,
                format!(
                    "{} reports ABI version {abi_text:?}, which this build does not know how \
                 to call safely (supported: 0.7, 0.8) — install a SoapySDR 0.7 or 0.8 runtime",
                    library.resolved_name()
                ),
            )
        })?;
        tracing::debug!(
            library = library.resolved_name(),
            abi = %abi_text,
            "loaded libSoapySDR"
        );

        // SAFETY: every signature below is transcribed from the SoapySDR public
        // headers (`SoapySDR/Device.h`, `Types.h`, `Errors.h`, `Version.h`) with
        // the C types spelled as the matching `std::ffi` aliases, so each `T` is
        // exactly what the vendor declares — `NativeLibrary::symbol`'s contract.
        // The signatures are identical in 0.7 and 0.8 for every symbol here
        // *except* `setupStream`, which is resolved through the `abi` match
        // below into the matching declaration, and the whole set is unreachable
        // for any other version because `parse_abi_version` already refused it.
        // The resolved pointers are stored alongside the `NativeLibrary` clone
        // below, so they never outlive the mapping.
        unsafe {
            Ok(Self {
                abi,
                // 0.8 only; `None` on 0.7 disables the queries that allocate.
                free: library.optional_symbol("SoapySDR_free"),
                enumerate: library.symbol("SoapySDRDevice_enumerate")?,
                kwargs_list_clear: library.symbol("SoapySDRKwargsList_clear")?,
                make_str_args: library.symbol("SoapySDRDevice_makeStrArgs")?,
                unmake: library.symbol("SoapySDRDevice_unmake")?,
                last_error: library.symbol("SoapySDRDevice_lastError")?,
                err_to_str: library.optional_symbol("SoapySDR_errToStr"),
                set_frequency: library.symbol("SoapySDRDevice_setFrequency")?,
                get_frequency: library.symbol("SoapySDRDevice_getFrequency")?,
                get_frequency_range: library.symbol("SoapySDRDevice_getFrequencyRange")?,
                has_frequency_correction: library
                    .optional_symbol("SoapySDRDevice_hasFrequencyCorrection"),
                set_frequency_correction: library
                    .optional_symbol("SoapySDRDevice_setFrequencyCorrection"),
                set_sample_rate: library.symbol("SoapySDRDevice_setSampleRate")?,
                get_sample_rate: library.symbol("SoapySDRDevice_getSampleRate")?,
                get_sample_rate_range: library.optional_symbol("SoapySDRDevice_getSampleRateRange"),
                list_sample_rates: library.optional_symbol("SoapySDRDevice_listSampleRates"),
                has_gain_mode: library.symbol("SoapySDRDevice_hasGainMode")?,
                get_gain_mode: library.optional_symbol("SoapySDRDevice_getGainMode"),
                set_gain_mode: library.symbol("SoapySDRDevice_setGainMode")?,
                set_gain: library.symbol("SoapySDRDevice_setGain")?,
                set_gain_element: library.optional_symbol("SoapySDRDevice_setGainElement"),
                get_gain: library.symbol("SoapySDRDevice_getGain")?,
                get_gain_range: library.symbol("SoapySDRDevice_getGainRange")?,
                write_setting: library.symbol("SoapySDRDevice_writeSetting")?,
                read_setting: library.optional_symbol("SoapySDRDevice_readSetting"),
                get_stream_formats: library.optional_symbol("SoapySDRDevice_getStreamFormats"),
                strings_clear: library.optional_symbol("SoapySDRStrings_clear"),
                setup_stream: match abi {
                    SoapyAbi::V07 => {
                        SetupStream::V07(library.symbol("SoapySDRDevice_setupStream")?)
                    }
                    SoapyAbi::V08 => {
                        SetupStream::V08(library.symbol("SoapySDRDevice_setupStream")?)
                    }
                },
                activate_stream: library.symbol("SoapySDRDevice_activateStream")?,
                read_stream: library.symbol("SoapySDRDevice_readStream")?,
                deactivate_stream: library.symbol("SoapySDRDevice_deactivateStream")?,
                close_stream: library.symbol("SoapySDRDevice_closeStream")?,
                get_stream_mtu: library.optional_symbol("SoapySDRDevice_getStreamMTU"),
                library: library.clone(),
            })
        }
    }

    /// The ABI version, for log lines.
    const fn abi_name(&self) -> &'static str {
        match self.abi {
            SoapyAbi::V07 => "0.7",
            SoapyAbi::V08 => "0.8",
        }
    }

    /// The driver's most recent error text, or a placeholder when it has none.
    ///
    /// `SoapySDRDevice_lastError` returns thread-local static storage owned by
    /// the library — it must **not** be freed, and it is only meaningful on the
    /// thread that made the failing call.
    fn last_error_text(&self) -> String {
        // SAFETY: the call takes no arguments and returns a pointer to a
        // NUL-terminated, library-owned buffer (or NULL when no error has been
        // recorded). `cstr_to_string` copies it out before any further call can
        // overwrite the buffer, and never frees it.
        let text = unsafe { cstr_to_string((self.last_error)()) };
        match text {
            Some(t) if !t.trim().is_empty() => t,
            _ => "no further detail from the driver".to_owned(),
        }
    }

    /// Human text for a SoapySDR status code.
    fn code_text(&self, code: c_int) -> String {
        if let Some(err_to_str) = self.err_to_str {
            // SAFETY: `SoapySDR_errToStr` takes an int and returns a pointer to
            // a static string literal inside the library; it is never freed and
            // is valid for as long as the library is mapped (which it is — the
            // `NativeLibrary` is held in this struct).
            if let Some(text) = unsafe { cstr_to_string(err_to_str(code)) } {
                return format!("{text} ({code})");
            }
        }
        format!("{} ({code})", soapy_error_name(code))
    }

    /// Turn a SoapySDR status code into a `Result`; zero means success.
    fn check(&self, code: c_int, operation: &str) -> Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(sdr_err(format!(
                "{operation} failed: {} — {}",
                self.code_text(code),
                self.last_error_text()
            )))
        }
    }

    /// List every device SoapySDR's installed driver modules can see.
    fn enumerate_devices(&self) -> Vec<DeviceInfo> {
        let mut len: usize = 0;
        // SAFETY: a NULL filter is the documented "match everything" argument,
        // and `len` is a live, writable `size_t`. The returned array is owned by
        // the library; it is handed straight to `OwnedKwargsList`, whose `Drop`
        // releases it with the matching `SoapySDRKwargsList_clear`.
        let ptr = unsafe { (self.enumerate)(ptr::null(), &raw mut len) };
        if ptr.is_null() {
            tracing::debug!("SoapySDRDevice_enumerate found no devices");
            return Vec::new();
        }
        let list = OwnedKwargsList {
            clear: self.kwargs_list_clear,
            ptr,
            len,
        };

        let mut devices = Vec::with_capacity(len);
        for index in 0..list.len {
            // SAFETY: `index < list.len`, and the library guarantees the array
            // it returned holds `len` initialised `SoapySDRKwargs`. The borrow
            // lives only for the `kwargs_pairs` call, which copies the strings
            // out; `list` outlives it and owns the storage throughout.
            let pairs = unsafe { kwargs_pairs(&*list.ptr.add(index)) };
            devices.push(device_info_from_kwargs(index, &pairs));
        }
        devices
    }
}

// ---------------------------------------------------------------------------
// Process-wide library handle
// ---------------------------------------------------------------------------

/// The one [`Api`] this process ever builds.
///
/// Cached rather than reloaded per call, matching the sibling
/// [`airspy`](super::airspy) backend. The argument is soundness before it is
/// speed: `Api::load` is what maps the library, and every raw function pointer
/// it hands out is only valid while that mapping lives (see
/// [`NativeLibrary::symbol`]). Keeping one `Arc<Api>` for the process means
/// there is exactly one mapping and it outlives every source derived from it.
/// The saved work is real too — `SoapySDRDevice_enumerate` makes libSoapySDR
/// scan and `dlopen` every installed driver module, and both
/// [`enumerate`](SdrBackend::enumerate) (called on startup and by the GUI
/// device picker) and [`open`](SdrBackend::open) went through a fresh load
/// before this.
///
/// A failure is deliberately **not** cached, so a user who installs SoapySDR
/// after starting the application — then reopens the device picker — picks it
/// up without a restart.
static API: Mutex<Option<Arc<Api>>> = Mutex::new(None);

/// Get (loading on first use) the process-wide libSoapySDR binding.
fn api() -> Result<Arc<Api>> {
    let mut slot = lock(&API);
    if let Some(api) = slot.as_ref() {
        return Ok(Arc::clone(api));
    }
    let api = Arc::new(Api::load()?);
    *slot = Some(Arc::clone(&api));
    Ok(api)
}

/// See [`driver_available`](super::driver_available).
pub(super) fn available() -> Result<()> {
    api().map(drop)
}

/// Lock a mutex, treating poisoning as "the data is still usable".
///
/// The only thing behind this lock is a cached `Arc<Api>`; a panic elsewhere
/// while it was held cannot leave it half-written, so refusing to look at it
/// afterwards would disable the backend for no reason.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------
// Owning guards for library-allocated memory
// ---------------------------------------------------------------------------

/// Owns the `SoapySDRKwargs` array returned by `SoapySDRDevice_enumerate`.
///
/// `SoapySDRKwargsList_clear` releases both the per-entry key/value strings and
/// the array itself, so nothing else must free `ptr`.
struct OwnedKwargsList {
    clear: FnKwargsListClear,
    ptr: *mut SoapySdrKwargs,
    len: usize,
}

impl Drop for OwnedKwargsList {
    fn drop(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        // SAFETY: `ptr`/`len` are exactly the pair the library returned from
        // `SoapySDRDevice_enumerate` and have not been freed before — this type
        // is the only owner and `Drop` runs once.
        unsafe { (self.clear)(self.ptr, self.len) }
    }
}

/// Owns a `SoapySDRRange` array (`getFrequencyRange`, `getSampleRateRange`).
struct OwnedRanges {
    free: FnFree,
    ptr: *mut SoapySdrRange,
    len: usize,
}

impl OwnedRanges {
    /// Copy the ranges out into owned Rust values.
    fn to_vec(&self) -> Vec<SoapySdrRange> {
        if self.ptr.is_null() {
            return Vec::new();
        }
        // SAFETY: the library returned `len` initialised, contiguous, aligned
        // `SoapySDRRange` values at `ptr`; the slice borrow ends inside this
        // function, well before `Drop` frees the allocation.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }.to_vec()
    }
}

impl Drop for OwnedRanges {
    fn drop(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        // SAFETY: `SoapySDR_free` is the documented deallocator for arrays the
        // library returns; `ptr` came from such a call and is freed once.
        unsafe { (self.free)(self.ptr.cast::<c_void>()) }
    }
}

/// Owns a `double` array (`listSampleRates`).
struct OwnedDoubles {
    free: FnFree,
    ptr: *mut c_double,
    len: usize,
}

impl OwnedDoubles {
    fn to_vec(&self) -> Vec<c_double> {
        if self.ptr.is_null() {
            return Vec::new();
        }
        // SAFETY: as for `OwnedRanges::to_vec` — `len` initialised, contiguous,
        // aligned `double`s owned by the library until this guard drops.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }.to_vec()
    }
}

impl Drop for OwnedDoubles {
    fn drop(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        // SAFETY: see `OwnedRanges::drop`.
        unsafe { (self.free)(self.ptr.cast::<c_void>()) }
    }
}

/// Owns a single `char *` the library allocated (`readSetting`).
struct OwnedCString {
    free: FnFree,
    ptr: *mut c_char,
}

impl OwnedCString {
    fn to_string_lossy(&self) -> Option<String> {
        // SAFETY: `ptr` is NULL or a NUL-terminated string the library
        // allocated and this guard still owns.
        unsafe { cstr_to_string(self.ptr) }
    }
}

impl Drop for OwnedCString {
    fn drop(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        // SAFETY: see `OwnedRanges::drop`.
        unsafe { (self.free)(self.ptr.cast::<c_void>()) }
    }
}

/// Owns a `char **` array (`getStreamFormats`).
struct OwnedStringList {
    clear: FnStringsClear,
    ptr: *mut *mut c_char,
    len: usize,
}

impl OwnedStringList {
    fn to_vec(&self) -> Vec<String> {
        if self.ptr.is_null() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.len);
        for i in 0..self.len {
            // SAFETY: `i < len` and the library guarantees `len` initialised
            // `char *` entries, each NUL-terminated. The strings are copied;
            // the originals stay owned by this guard.
            if let Some(text) = unsafe { cstr_to_string(*self.ptr.add(i)) } {
                out.push(text);
            }
        }
        out
    }
}

impl Drop for OwnedStringList {
    fn drop(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        // SAFETY: `SoapySDRStrings_clear` takes the address of the array
        // pointer and its length, frees each string and the array, and NULLs
        // the caller's pointer. `ptr`/`len` are the pair `getStreamFormats`
        // returned and are released exactly once.
        unsafe { (self.clear)(&raw mut self.ptr, self.len) }
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested without a library present)
// ---------------------------------------------------------------------------

/// Build a [`TetraEarError::Sdr`] tagged with this backend.
fn sdr_err(message: impl AsRef<str>) -> TetraEarError {
    soapy_error(TetraEarError::device, message)
}

/// An error of the given kind, with the backend's name in front of its text.
fn soapy_error(kind: fn(String) -> TetraEarError, message: impl AsRef<str>) -> TetraEarError {
    kind(format!("soapy backend: {}", message.as_ref()))
}

/// Convert a Rust string into a `CString`, rejecting interior NULs.
fn cstring(value: &str, what: &str) -> Result<CString> {
    CString::new(value).map_err(|e| {
        soapy_error(
            TetraEarError::invalid,
            format!("{what} {value:?} is not valid C text: {e}"),
        )
    })
}

/// Copy a NUL-terminated C string out of library-owned memory.
///
/// # Safety
///
/// `ptr` must be NULL or point at a NUL-terminated string that stays valid and
/// unmodified for the duration of the call.
unsafe fn cstr_to_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: delegated to this function's own contract — the caller guarantees
    // `ptr` is a live, NUL-terminated string. `to_string_lossy().into_owned()`
    // copies before returning, so the result does not borrow library memory.
    Some(
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// Copy every key/value pair out of a `SoapySDRKwargs`.
///
/// Used instead of `SoapySDRKwargs_get` because enumeration needs *all* the
/// keys anyway (to rebuild a reopenable args string), and one pass over the
/// arrays is both cheaper and one fewer symbol to bind.
///
/// # Safety
///
/// `kwargs` must be a valid `SoapySDRKwargs` whose `keys`/`vals` arrays each
/// hold `size` NUL-terminated strings, all still owned by the library.
unsafe fn kwargs_pairs(kwargs: &SoapySdrKwargs) -> Vec<(String, String)> {
    if kwargs.keys.is_null() || kwargs.vals.is_null() {
        return Vec::new();
    }
    let mut pairs = Vec::with_capacity(kwargs.size);
    for i in 0..kwargs.size {
        // SAFETY: `i < size`, and the caller guarantees both arrays hold that
        // many valid string pointers. Each string is copied immediately.
        let key = unsafe { cstr_to_string(*kwargs.keys.add(i)) };
        // SAFETY: as above, for the parallel value array.
        let value = unsafe { cstr_to_string(*kwargs.vals.add(i)) };
        if let Some(key) = key {
            pairs.push((key, value.unwrap_or_default()));
        }
    }
    pairs
}

/// Render kwargs as a `key=value,key=value` string [`DeviceArgs`] round-trips.
///
/// A valueless key is emitted bare, which is how both SoapySDR and
/// [`DeviceArgs`](super::DeviceArgs) spell a flag. Empty keys are dropped.
///
/// [`DeviceArgs`]: super::DeviceArgs
fn format_device_args(pairs: &[(String, String)]) -> String {
    let mut out = String::new();
    for (key, value) in pairs {
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(key);
        let value = value.trim();
        if !value.is_empty() {
            out.push('=');
            out.push_str(value);
        }
    }
    out
}

/// Turn one enumeration entry into a [`DeviceInfo`].
///
/// The display label prefers the driver's own `label`, then `driver`, then a
/// generic fallback; the full kwargs are preserved in
/// [`DeviceInfo::args`] so [`SdrBackend::open`] can hand them straight back.
fn device_info_from_kwargs(index: usize, pairs: &[(String, String)]) -> DeviceInfo {
    let lookup = |name: &str| {
        pairs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
    };
    let label = lookup("label")
        .or_else(|| lookup("driver"))
        .unwrap_or("SoapySDR device")
        .to_owned();
    let mut info = DeviceInfo::new(
        Backend::Soapy,
        u32::try_from(index).unwrap_or(u32::MAX),
        label,
    )
    .with_args(format_device_args(pairs));
    if let Some(serial) = lookup("serial") {
        info = info.with_serial(serial);
    }
    info
}

/// The device-args string to open `info` with, or `None` when enumeration is
/// needed to resolve it.
///
/// * explicit [`DeviceInfo::args`] win, verbatim — they are what enumeration
///   produced, and re-serializing them could reorder or lose driver keys;
/// * otherwise a known serial is the most stable selector SoapySDR has;
/// * otherwise index `0` means "the first device SoapySDR finds", spelled as
///   the empty args string;
/// * a non-zero index with nothing else to go on has no SoapySDR equivalent —
///   `None` asks the caller to enumerate and pick that entry.
fn open_args(info: &DeviceInfo) -> Option<String> {
    if let Some(args) = info
        .args
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
    {
        return Some(args.to_owned());
    }
    if let Some(serial) = info
        .serial
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(format!("serial={serial}"));
    }
    if info.index == 0 {
        return Some(String::new());
    }
    None
}

/// What a `SoapySDRDevice_readStream` status code means for [`SdrSource::read`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadOutcome {
    /// This many complex samples were written to the buffer.
    Samples(usize),
    /// Nothing arrived (timeout, or a zero-element read); poll again.
    Retry,
    /// The driver's ring buffer overran and samples were lost; poll again.
    Dropped,
    /// Terminal failure carrying the original status code.
    Fatal(c_int),
}

/// Map a `readStream` status code, per the module docs' "Streaming shape".
const fn classify_read_status(code: c_int) -> ReadOutcome {
    if code > 0 {
        // A positive status is the element count, which cannot be negative and
        // therefore always fits a `usize` on every supported target.
        ReadOutcome::Samples(code as usize)
    } else if code == 0 || code == SOAPY_SDR_TIMEOUT {
        ReadOutcome::Retry
    } else if code == SOAPY_SDR_OVERFLOW {
        ReadOutcome::Dropped
    } else {
        ReadOutcome::Fatal(code)
    }
}

/// Splits a total gain between the HackRF's two adjustable stages: LNA in steps of 8 dB up to 40, VGA in
/// steps of 2 dB up to 62.
///
/// Asked for a total, SoapyHackRF switches its RF amplifier on above 51 dB, and a strong signal can
/// destroy that. So we never ask for a total.
fn hackrf_stages(total_db: f32) -> (f32, f32) {
    let total = total_db.clamp(0.0, 102.0);
    // Gain early in the chain costs less noise, but the first stage overloads first.
    let lna = (total * 0.4 / 8.0).round() * 8.0;
    let vga = ((total - lna) / 2.0).round() * 2.0;
    (lna.min(40.0), vga.clamp(0.0, 62.0))
}

/// The retry allowance one [`SdrSource::read`] call gets before it fails.
///
/// [`SdrSource::read`] blocks until samples arrive, which means an unbounded
/// poll loop — and an unbounded loop against a misbehaving driver is a hang, or
/// worse a spinning core when the failing status returns without delay. This
/// type makes termination a property of the code rather than of the hardware:
/// both counters only ever *increase* within a call, so the loop runs at most
/// [`MAX_CONSECUTIVE_TIMEOUTS`] + [`MAX_CONSECUTIVE_OVERFLOWS`] times no matter
/// how the driver interleaves the two. A productive read returns from the loop
/// and discards the budget, so the limits are per-call, not cumulative.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ReadBudget {
    timeouts: u32,
    overflows: u32,
}

impl ReadBudget {
    /// Charge one unproductive poll, returning `Err` once the budget is spent.
    ///
    /// [`ReadOutcome::Samples`] and [`ReadOutcome::Fatal`] cost nothing: both
    /// end the loop at the call site before this is reached.
    fn charge(&mut self, outcome: ReadOutcome) -> Result<()> {
        match outcome {
            ReadOutcome::Retry => {
                self.timeouts += 1;
                if self.timeouts >= MAX_CONSECUTIVE_TIMEOUTS {
                    return Err(soapy_error(
                        TetraEarError::unplugged,
                        format!(
                            "no samples in {MAX_CONSECUTIVE_TIMEOUTS} polls of \
                         {READ_TIMEOUT_US} µs — the device appears to have stopped \
                         or been removed"
                        ),
                    ));
                }
            }
            ReadOutcome::Dropped => {
                self.overflows += 1;
                if self.overflows >= MAX_CONSECUTIVE_OVERFLOWS {
                    return Err(sdr_err(format!(
                        "{MAX_CONSECUTIVE_OVERFLOWS} overflows without a single sample — \
                         the driver is dropping everything it receives"
                    )));
                }
            }
            ReadOutcome::Samples(_) | ReadOutcome::Fatal(_) => {}
        }
        Ok(())
    }
}

/// The `SOAPY_SDR_*` spelling of a status code, for messages when
/// `SoapySDR_errToStr` is unavailable.
const fn soapy_error_name(code: c_int) -> &'static str {
    match code {
        SOAPY_SDR_TIMEOUT => "SOAPY_SDR_TIMEOUT",
        SOAPY_SDR_STREAM_ERROR => "SOAPY_SDR_STREAM_ERROR",
        SOAPY_SDR_CORRUPTION => "SOAPY_SDR_CORRUPTION",
        SOAPY_SDR_OVERFLOW => "SOAPY_SDR_OVERFLOW",
        SOAPY_SDR_NOT_SUPPORTED => "SOAPY_SDR_NOT_SUPPORTED",
        SOAPY_SDR_TIME_ERROR => "SOAPY_SDR_TIME_ERROR",
        SOAPY_SDR_UNDERFLOW => "SOAPY_SDR_UNDERFLOW",
        _ => "unknown SoapySDR error",
    }
}

/// Round a driver-reported frequency in Hz to `u32`, saturating.
fn hz_u32(value: c_double) -> u32 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    let rounded = value.round();
    if rounded >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        rounded as u32
    }
}

/// Round a driver-reported frequency in Hz to `u64`, saturating.
fn hz_u64(value: c_double) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    let rounded = value.round();
    // 2^64 exactly; the first `f64` that does not fit a `u64`.
    if rounded >= 18_446_744_073_709_551_616.0 {
        u64::MAX
    } else {
        rounded as u64
    }
}

/// Fold the ranges `getFrequencyRange` reported into one [`FreqRange`].
///
/// Drivers report tuning in several disjoint segments (SDRplay does); the seam
/// carries a single span, so the union's extremes are used and the gaps are
/// left for the driver to reject at tune time.
fn freq_range_from_ranges(ranges: &[SoapySdrRange]) -> Option<FreqRange> {
    let mut min = u64::MAX;
    let mut max = 0u64;
    let mut seen = false;
    for range in ranges {
        if !range.minimum.is_finite() || !range.maximum.is_finite() || range.maximum <= 0.0 {
            continue;
        }
        seen = true;
        min = min.min(hz_u64(range.minimum));
        max = max.max(hz_u64(range.maximum));
    }
    if seen && min <= max {
        Some(FreqRange::new(min, max))
    } else {
        None
    }
}

/// Translate `getSampleRateRange` output into a [`SampleRateSupport`].
///
/// Drivers express a discrete rate table as a list of degenerate ranges
/// (`minimum == maximum`), and a continuous one as a single wide range; both
/// shapes are recognised so [`SampleRateSupport::nearest`] snaps the way the
/// hardware actually behaves.
fn sample_rate_support_from_ranges(ranges: &[SoapySdrRange]) -> Option<SampleRateSupport> {
    let usable: Vec<&SoapySdrRange> = ranges
        .iter()
        .filter(|r| r.minimum.is_finite() && r.maximum.is_finite() && r.maximum > 0.0)
        .collect();
    if usable.is_empty() {
        return None;
    }

    if usable.iter().all(|r| r.minimum >= r.maximum) {
        let mut rates: Vec<u32> = usable.iter().map(|r| hz_u32(r.maximum)).collect();
        rates.sort_unstable();
        rates.dedup();
        return Some(SampleRateSupport::Discrete(rates));
    }

    let min_hz = usable.iter().map(|r| hz_u32(r.minimum)).min().unwrap_or(1);
    let max_hz = usable.iter().map(|r| hz_u32(r.maximum)).max().unwrap_or(1);
    // A zero or absent step means "continuous" in SoapySDR; `1 Hz` is the
    // finest grid `SampleRateSupport::Range` can express and snaps to identity.
    let step_hz = usable
        .iter()
        .find(|r| r.step.is_finite() && r.step > 0.0)
        .map_or(1, |r| hz_u32(r.step).max(1));
    Some(SampleRateSupport::Range {
        min_hz: min_hz.max(1),
        max_hz: max_hz.max(min_hz.max(1)),
        step_hz,
    })
}

/// Translate `listSampleRates` output into a [`SampleRateSupport`].
fn sample_rate_support_from_list(rates: &[c_double]) -> Option<SampleRateSupport> {
    let mut hz: Vec<u32> = rates
        .iter()
        .filter(|r| r.is_finite() && **r > 0.0)
        .map(|r| hz_u32(*r))
        .collect();
    if hz.is_empty() {
        return None;
    }
    hz.sort_unstable();
    hz.dedup();
    Some(SampleRateSupport::Discrete(hz))
}

/// Translate `getGainRange` into a [`GainSupport`].
///
/// A degenerate range (`maximum <= minimum`, which is how a driver with no
/// manual gain answers) becomes [`GainSupport::None`], so
/// [`GainSupport::nearest_db`] correctly reports "nothing to set".
fn gain_support_from_range(range: SoapySdrRange) -> GainSupport {
    if !range.minimum.is_finite() || !range.maximum.is_finite() || range.maximum <= range.minimum {
        return GainSupport::None;
    }
    let step_db = if range.step.is_finite() && range.step > 0.0 {
        range.step as f32
    } else {
        // Continuous gain control: `GainSupport::nearest_db` treats a
        // non-positive step as "clamp only", which is exactly right here.
        0.0
    };
    GainSupport::Range {
        min_db: range.minimum as f32,
        max_db: range.maximum as f32,
        step_db,
    }
}

// ---------------------------------------------------------------------------
// Stream format and scratch buffer
// ---------------------------------------------------------------------------

/// The SoapySDR stream format this source negotiated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamFormat {
    /// `SOAPY_SDR_CF32` — interleaved `f32`, already normalized.
    Cf32,
    /// `SOAPY_SDR_CS16` — interleaved host-endian `i16`, Q15.
    Cs16,
}

impl StreamFormat {
    /// The format id string `setupStream` expects.
    const fn soapy_name(self) -> &'static str {
        match self {
            StreamFormat::Cf32 => "CF32",
            StreamFormat::Cs16 => "CS16",
        }
    }

    /// The equivalent [`SampleFormat`] for [`Capabilities::native_format`].
    const fn sample_format(self) -> SampleFormat {
        match self {
            StreamFormat::Cf32 => SampleFormat::Cf32,
            StreamFormat::Cs16 => SampleFormat::Cs16,
        }
    }

    /// Pick the best format the driver advertises, preferring float.
    ///
    /// An empty or unrecognised list falls back to `CF32`: SoapySDR's converter
    /// registry makes it universally available in 0.7+, and a driver that truly
    /// rejects it fails loudly at `setupStream` rather than silently mangling
    /// samples.
    fn choose(advertised: &[String]) -> Self {
        let has = |name: &str| advertised.iter().any(|f| f.eq_ignore_ascii_case(name));
        if advertised.is_empty() || has("CF32") {
            StreamFormat::Cf32
        } else if has("CS16") {
            StreamFormat::Cs16
        } else {
            StreamFormat::Cf32
        }
    }
}

/// The interleaved native buffer `readStream` fills, before normalization.
#[derive(Debug)]
enum Scratch {
    Cf32(Vec<f32>),
    Cs16(Vec<i16>),
}

impl Scratch {
    fn new(format: StreamFormat) -> Self {
        match format {
            StreamFormat::Cf32 => Scratch::Cf32(Vec::new()),
            StreamFormat::Cs16 => Scratch::Cs16(Vec::new()),
        }
    }

    /// Grow to at least `scalars` interleaved values (two per complex sample).
    fn ensure(&mut self, scalars: usize) {
        match self {
            Scratch::Cf32(buf) => {
                if buf.len() < scalars {
                    buf.resize(scalars, 0.0);
                }
            }
            Scratch::Cs16(buf) => {
                if buf.len() < scalars {
                    buf.resize(scalars, 0);
                }
            }
        }
    }

    /// The buffer address handed to `readStream`.
    fn as_mut_ptr(&mut self) -> *mut c_void {
        match self {
            Scratch::Cf32(buf) => buf.as_mut_ptr().cast::<c_void>(),
            Scratch::Cs16(buf) => buf.as_mut_ptr().cast::<c_void>(),
        }
    }

    /// Normalize the first `samples` complex samples into `out`.
    fn to_complex(&self, samples: usize, out: &mut [Complex<f32>]) -> usize {
        let scalars = samples.saturating_mul(2);
        match self {
            Scratch::Cf32(buf) => {
                samples::cf32_slice_to_complex(&buf[..scalars.min(buf.len())], out)
            }
            Scratch::Cs16(buf) => {
                samples::cs16_slice_to_complex(&buf[..scalars.min(buf.len())], out)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The source
// ---------------------------------------------------------------------------

/// A radio reached through a SoapySDR driver module.
#[derive(Debug)]
pub struct SoapySource {
    /// libSoapySDR plus every entry point resolved from it, shared with every
    /// other source in the process (see [`API`]). Holding it here is what keeps
    /// the raw function pointers valid: the `Arc` keeps the [`NativeLibrary`],
    /// and therefore the mapping they point into, alive for at least as long as
    /// this source (see [`NativeLibrary::symbol`]'s safety contract).
    api: Arc<Api>,
    info: DeviceInfo,
    caps: Capabilities,
    /// Owned `SoapySDRDevice *`; released by `SoapySDRDevice_unmake` in `Drop`.
    device: *mut SoapySdrDevice,
    /// Owned `SoapySDRStream *` while streaming, NULL otherwise.
    stream: *mut SoapySdrStream,
    stream_format: StreamFormat,
    scratch: Scratch,
    /// Largest element count one `readStream` call should ask for, from
    /// `getStreamMTU`; `0` means "no limit reported".
    mtu: usize,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    gain: Gain,
    freq_correction_ppm: i32,
    streaming: bool,
    overflows: Overflows,
    clock: Clock,
    lost: u64,
}

// SAFETY: the two raw pointers are exclusively owned handles — they are created
// in `open`, never copied out, and released in `Drop` — so no other thread can
// observe them. SoapySDR device and stream handles carry no thread affinity
// (the C API is documented as safe to use from a single thread at a time, and
// `SdrSource` guarantees exactly that via `&mut self`), and `Arc<Api>` is
// `Send + Sync` because `Api` holds only a `NativeLibrary` (an `Arc<Library>`)
// and function pointers, all of which are plain shareable data — which is also
// what makes the process-wide `API` cache sound across threads.
// Moving the whole source onto the sample-pump thread is therefore
// sound; note only that `SoapySDRDevice_lastError` is thread-local, so an error
// recorded before the move is not readable after it — which only ever costs
// detail in a message, never correctness.
unsafe impl Send for SoapySource {}

impl SoapySource {
    /// Placeholder capabilities used before the device is interrogated.
    ///
    /// Every field here is meant to be replaced by a real query in
    /// [`SdrBackend::open`] (see the module docs); the wide-open frequency and
    /// sample-rate descriptors exist only so a partially-initialised source is
    /// never *narrower* than the hardware and cannot reject a legitimate tune.
    ///
    /// Gain is the exception and is [`GainSupport::None`]: unlike a frequency,
    /// a gain request cannot be passed through unexamined. A placeholder
    /// `Range { 0, 0, 0 }` would make [`GainSupport::nearest_db`] answer
    /// `Some(0.0)` for *every* request, so `set_gain(Gain::Db(30.0))` on a
    /// source whose gain range had not been read yet would quietly apply 0 dB
    /// and report success. Refusing outright is the honest answer, and it is
    /// never seen in practice because [`SdrBackend::open`] probes the real range
    /// before returning the source.
    #[must_use]
    pub fn unknown_capabilities() -> Capabilities {
        Capabilities::new(
            FreqRange::new(0, u64::MAX),
            SampleRateSupport::Range {
                min_hz: 1,
                max_hz: u32::MAX,
                step_hz: 1,
            },
            GainSupport::None,
            SampleFormat::Cf32,
        )
    }

    /// The vendor library this source was opened against.
    #[must_use]
    pub fn library(&self) -> &NativeLibrary {
        &self.api.library
    }

    // -- capability probing --------------------------------------------------

    /// Interrogate the freshly-opened device and replace
    /// [`unknown_capabilities`](Self::unknown_capabilities) with the truth.
    fn probe(&mut self) {
        let freq = self.query_freq_range();
        let sample_rates = self.query_sample_rates();
        let gain = self.query_gain_support();
        let agc = self.query_has_gain_mode();
        let ppm = self.query_supports_ppm();
        let format = self.query_stream_format();
        // Bias tee is probed last: it is the only query that writes nothing but
        // may make a driver log, and it needs the device fully settled.
        let bias_tee = self.query_supports_bias_tee();

        self.stream_format = format;
        self.scratch = Scratch::new(format);
        self.caps = Capabilities::new(freq, sample_rates, gain, format.sample_format())
            .with_agc(agc)
            .with_ppm_correction(ppm)
            .with_bias_tee(bias_tee);

        // SAFETY: `device` is a live handle from `SoapySDRDevice_makeStrArgs`;
        // both getters are pure reads on RX channel 0 and cannot fail.
        let (freq_hz, rate_hz) = unsafe {
            (
                (self.api.get_frequency)(self.device, SOAPY_SDR_RX, 0),
                (self.api.get_sample_rate)(self.device, SOAPY_SDR_RX, 0),
            )
        };
        self.center_freq_hz = hz_u64(freq_hz);
        self.sample_rate_hz = hz_u32(rate_hz);

        // Report `Gain::Auto` when the device came up with its AGC engaged, so
        // the first `gain()` reading matches reality rather than the (unused)
        // manual value the driver happens to hold.
        self.gain = if agc && self.query_gain_mode() {
            Gain::Auto
        } else {
            // SAFETY: as above — `getGain` reads the overall RX channel 0 gain.
            let gain_db = unsafe { (self.api.get_gain)(self.device, SOAPY_SDR_RX, 0) };
            Gain::Db(gain_db as f32)
        };

        tracing::debug!(
            device = %self.info,
            format = format.soapy_name(),
            freq_hz = self.center_freq_hz,
            sample_rate_hz = self.sample_rate_hz,
            agc,
            ppm,
            bias_tee,
            "probed SoapySDR device"
        );
    }

    /// The device's tuning range, or a permissive one when it cannot be asked.
    ///
    /// `getFrequencyRange` allocates, so on a 0.7 library — which has no
    /// `SoapySDR_free` — the call is skipped entirely rather than leaked (see
    /// the module docs). A permissive range never *rejects* a legitimate tune;
    /// it only means the driver, not this layer, refuses an impossible one.
    fn query_freq_range(&self) -> FreqRange {
        let Some(free) = self.api.free else {
            tracing::debug!(
                "SoapySDR {} has no SoapySDR_free; skipping the frequency-range query",
                self.api.abi_name()
            );
            return FreqRange::new(0, u64::MAX);
        };
        let mut len: usize = 0;
        // SAFETY: `device` is live, RX channel 0 exists on any device SoapySDR
        // opened for receive, and `len` is a writable `size_t`. The returned
        // array is immediately owned by `OwnedRanges`, which frees it.
        let ptr =
            unsafe { (self.api.get_frequency_range)(self.device, SOAPY_SDR_RX, 0, &raw mut len) };
        let ranges = OwnedRanges { free, ptr, len };
        freq_range_from_ranges(&ranges.to_vec()).unwrap_or(FreqRange::new(0, u64::MAX))
    }

    /// The device's sample rates, or a permissive descriptor.
    ///
    /// Both queries allocate, so both are skipped when `SoapySDR_free` is
    /// absent — see [`query_freq_range`](Self::query_freq_range).
    fn query_sample_rates(&self) -> SampleRateSupport {
        if let Some(free) = self.api.free {
            if let Some(get_range) = self.api.get_sample_rate_range {
                let mut len: usize = 0;
                // SAFETY: same argument shape as `query_freq_range`; the result
                // is owned by `OwnedRanges` and freed with `SoapySDR_free`.
                let ptr = unsafe { get_range(self.device, SOAPY_SDR_RX, 0, &raw mut len) };
                let ranges = OwnedRanges { free, ptr, len };
                if let Some(support) = sample_rate_support_from_ranges(&ranges.to_vec()) {
                    return support;
                }
            }
            if let Some(list) = self.api.list_sample_rates {
                let mut len: usize = 0;
                // SAFETY: `listSampleRates` returns a library-allocated `double`
                // array of `len` entries, owned here by `OwnedDoubles`.
                let ptr = unsafe { list(self.device, SOAPY_SDR_RX, 0, &raw mut len) };
                let rates = OwnedDoubles { free, ptr, len };
                if let Some(support) = sample_rate_support_from_list(&rates.to_vec()) {
                    return support;
                }
            }
        }
        tracing::debug!("SoapySDR device reported no sample rates; accepting any");
        SampleRateSupport::Range {
            min_hz: 1,
            max_hz: u32::MAX,
            step_hz: 1,
        }
    }

    fn query_gain_support(&self) -> GainSupport {
        if self.is_hackrf() {
            // Without the amplifier, which has a switch of its own.
            return GainSupport::Range {
                min_db: 0.0,
                max_db: 102.0,
                step_db: 2.0,
            };
        }
        // SAFETY: `device` is live; `getGainRange` returns a `SoapySDRRange` by
        // value (no allocation to free) for the overall RX channel 0 gain.
        let range = unsafe { (self.api.get_gain_range)(self.device, SOAPY_SDR_RX, 0) };
        gain_support_from_range(range)
    }

    fn query_has_gain_mode(&self) -> bool {
        // SAFETY: `device` is live; `hasGainMode` is a pure query. The result is
        // taken as a byte rather than a `bool` — see the note on the FFI type
        // aliases.
        unsafe { (self.api.has_gain_mode)(self.device, SOAPY_SDR_RX, 0) != 0 }
    }

    /// Whether the device's AGC is currently engaged.
    ///
    /// `false` when `getGainMode` is unavailable, which only means the initial
    /// [`SdrSource::gain`] reading is the manual value rather than
    /// [`Gain::Auto`]; every later reading comes from `set_gain`.
    fn query_gain_mode(&self) -> bool {
        let Some(get_gain_mode) = self.api.get_gain_mode else {
            return false;
        };
        // SAFETY: `device` is live; `getGainMode` is a pure query on RX channel
        // 0, returning a `_Bool` read here as a byte.
        unsafe { get_gain_mode(self.device, SOAPY_SDR_RX, 0) != 0 }
    }

    fn query_supports_ppm(&self) -> bool {
        let (Some(has), Some(_set)) = (
            self.api.has_frequency_correction,
            self.api.set_frequency_correction,
        ) else {
            return false;
        };
        // SAFETY: `device` is live; `hasFrequencyCorrection` is a pure query on
        // RX channel 0, returning a `_Bool` read here as a byte.
        unsafe { has(self.device, SOAPY_SDR_RX, 0) != 0 }
    }

    /// Read a driver setting, or `None` when it cannot be read safely.
    ///
    /// `readSetting` allocates a `char *` the caller must release with
    /// `SoapySDR_free`, so on a 0.7 library the call is not made at all.
    fn read_setting(&self, key: &CStr) -> Option<String> {
        let read_setting = self.api.read_setting?;
        let free = self.api.free?;
        // SAFETY: `device` is live and `key` is a NUL-terminated string that
        // outlives the call. The returned `char *` is library-allocated and is
        // handed straight to `OwnedCString`, which frees it with `SoapySDR_free`.
        let ptr = unsafe { read_setting(self.device, key.as_ptr()) };
        OwnedCString { free, ptr }.to_string_lossy()
    }

    /// Ask the driver whether it knows the `biastee` setting.
    ///
    /// A driver that implements it answers with its current value; one that does
    /// not returns the empty string (SoapySDR's `Device::readSetting` default).
    fn query_supports_bias_tee(&self) -> bool {
        let Ok(key) = cstring(self.bias_tee_setting(), "setting key") else {
            return false;
        };
        self.read_setting(&key)
            .is_some_and(|value| !value.trim().is_empty())
    }

    fn query_stream_format(&self) -> StreamFormat {
        let (Some(get_formats), Some(strings_clear)) =
            (self.api.get_stream_formats, self.api.strings_clear)
        else {
            return StreamFormat::Cf32;
        };
        let mut len: usize = 0;
        // SAFETY: `device` is live and `len` is writable. The returned `char **`
        // is owned by `OwnedStringList`, which releases it (and every string in
        // it) with `SoapySDRStrings_clear`.
        let ptr = unsafe { get_formats(self.device, SOAPY_SDR_RX, 0, &raw mut len) };
        let list = OwnedStringList {
            clear: strings_clear,
            ptr,
            len,
        };
        StreamFormat::choose(&list.to_vec())
    }

    // -- teardown ------------------------------------------------------------

    /// Deactivate and close the stream if one is open. Errors are returned, but
    /// the handle is always released so a failure cannot wedge the device.
    fn teardown_stream(&mut self) -> Result<()> {
        self.streaming = false;
        let stream = std::mem::replace(&mut self.stream, ptr::null_mut());
        if stream.is_null() {
            return Ok(());
        }
        // Deactivate strictly before closing, and close even if deactivation
        // complained — an un-closed stream handle would leak inside the driver.
        // SAFETY: `device` and `stream` are the live handles this source owns;
        // `stream` was taken out of `self` above, so neither call can run twice
        // on it. Flags `0` / time `0` are the documented "no special handling"
        // arguments.
        let deactivate = unsafe { (self.api.deactivate_stream)(self.device, stream, 0, 0) };
        // SAFETY: as above — `stream` is still valid; `closeStream` consumes it
        // and it is never used again.
        let close = unsafe { (self.api.close_stream)(self.device, stream) };
        self.api
            .check(deactivate, "SoapySDRDevice_deactivateStream")?;
        self.api.check(close, "SoapySDRDevice_closeStream")
    }
}

impl Drop for SoapySource {
    fn drop(&mut self) {
        if let Err(e) = self.teardown_stream() {
            tracing::warn!(error = %e, "SoapySDR stream teardown failed");
        }
        if self.device.is_null() {
            return;
        }
        let device = std::mem::replace(&mut self.device, ptr::null_mut());
        // SAFETY: `device` was returned by `SoapySDRDevice_makeStrArgs`, is
        // taken out of `self` so it cannot be unmade twice, and its stream has
        // already been closed above.
        let status = unsafe { (self.api.unmake)(device) };
        if status != 0 {
            tracing::warn!(
                status,
                error = %self.api.last_error_text(),
                "SoapySDRDevice_unmake reported a failure"
            );
        }
    }
}

impl SdrSource for SoapySource {
    fn backend(&self) -> Backend {
        // Read back from the stored `DeviceInfo` rather than hard-coded:
        // it is always `Backend::Soapy`, whichever driver module SoapySDR
        // loaded underneath, because this one implementation serves them all.
        self.info.backend
    }

    fn device(&self) -> &DeviceInfo {
        &self.info
    }

    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn set_center_freq(&mut self, hz: u64) -> Result<()> {
        if !self.caps.freq.contains(hz) {
            return Err(soapy_error(
                TetraEarError::unsupported,
                format!(
                    "{hz} Hz is outside the device's tuning range \
                 ({} – {} Hz)",
                    self.caps.freq.min_hz, self.caps.freq.max_hz
                ),
            ));
        }
        // SAFETY: `device` is live; a NULL kwargs pointer is the documented
        // "no tuning hints" argument, and RX channel 0 is the only channel this
        // backend ever configures.
        let status = unsafe {
            (self.api.set_frequency)(self.device, SOAPY_SDR_RX, 0, hz as c_double, ptr::null())
        };
        self.api.check(status, "SoapySDRDevice_setFrequency")?;
        // SAFETY: as above — a pure read of the value the tuner actually landed
        // on after its own PLL quantization.
        let applied = unsafe { (self.api.get_frequency)(self.device, SOAPY_SDR_RX, 0) };
        self.center_freq_hz = hz_u64(applied);
        Ok(())
    }

    fn center_freq(&self) -> u64 {
        self.center_freq_hz
    }

    fn set_sample_rate(&mut self, hz: u32) -> Result<()> {
        if self.streaming {
            return Err(soapy_error(
                TetraEarError::invalid,
                "the sample rate cannot be changed while streaming — call stop() first",
            ));
        }
        let requested = self.caps.sample_rates.nearest(hz).unwrap_or(hz);
        if requested.abs_diff(hz) > 100_000 {
            tracing::warn!(
                requested_hz = hz,
                applied_hz = requested,
                "SoapySDR device does not support the requested sample rate; snapped"
            );
        }
        // SAFETY: `device` is live and `setSampleRate` takes the rate by value
        // for RX channel 0.
        let status = unsafe {
            (self.api.set_sample_rate)(self.device, SOAPY_SDR_RX, 0, c_double::from(requested))
        };
        self.api.check(status, "SoapySDRDevice_setSampleRate")?;
        // SAFETY: as above — read back what the driver actually programmed.
        let applied = unsafe { (self.api.get_sample_rate)(self.device, SOAPY_SDR_RX, 0) };
        self.sample_rate_hz = hz_u32(applied);
        Ok(())
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate_hz
    }

    fn set_gain(&mut self, gain: Gain) -> Result<()> {
        match gain {
            Gain::Auto => {
                if !self.caps.supports_agc {
                    return Err(super::unsupported(Backend::Soapy, "automatic gain control"));
                }
                // SAFETY: `device` is live; `setGainMode` takes a `_Bool`, passed
                // here as the byte `1`.
                let status = unsafe { (self.api.set_gain_mode)(self.device, SOAPY_SDR_RX, 0, 1u8) };
                self.api.check(status, "SoapySDRDevice_setGainMode")?;
                self.gain = Gain::Auto;
                Ok(())
            }
            Gain::Db(requested_db) => {
                let applied_db = self
                    .caps
                    .gain
                    .nearest_db(requested_db)
                    .ok_or_else(|| super::unsupported(Backend::Soapy, "manual gain control"))?;
                if self.caps.supports_agc {
                    // SAFETY: `device` is live; hand control back from the AGC
                    // before programming a value, passing `_Bool` false as `0`.
                    let status =
                        unsafe { (self.api.set_gain_mode)(self.device, SOAPY_SDR_RX, 0, 0u8) };
                    self.api.check(status, "SoapySDRDevice_setGainMode")?;
                }
                if self.is_hackrf() {
                    let (lna_db, vga_db) = hackrf_stages(applied_db);
                    self.set_stage("LNA", lna_db)?;
                    self.set_stage("VGA", vga_db)?;
                    self.gain = Gain::Db(lna_db + vga_db);
                    return Ok(());
                }
                // SAFETY: `device` is live; `setGain` programs the driver's
                // overall gain distribution for RX channel 0.
                let status = unsafe {
                    (self.api.set_gain)(self.device, SOAPY_SDR_RX, 0, c_double::from(applied_db))
                };
                self.api.check(status, "SoapySDRDevice_setGain")?;
                // SAFETY: as above — read back the value the driver settled on.
                let read_back = unsafe { (self.api.get_gain)(self.device, SOAPY_SDR_RX, 0) };
                self.gain = Gain::Db(read_back as f32);
                Ok(())
            }
        }
    }

    fn gain(&self) -> Gain {
        self.gain
    }

    fn set_freq_correction_ppm(&mut self, ppm: i32) -> Result<()> {
        let Some(set_correction) = self.api.set_frequency_correction else {
            return Err(super::unsupported(
                Backend::Soapy,
                "frequency correction (ppm)",
            ));
        };
        if !self.caps.supports_ppm_correction {
            return Err(super::unsupported(
                Backend::Soapy,
                "frequency correction (ppm)",
            ));
        }
        // SAFETY: `device` is live; `setFrequencyCorrection` takes the value in
        // ppm by value for RX channel 0.
        let status = unsafe { set_correction(self.device, SOAPY_SDR_RX, 0, c_double::from(ppm)) };
        self.api
            .check(status, "SoapySDRDevice_setFrequencyCorrection")?;
        self.freq_correction_ppm = ppm;
        Ok(())
    }

    fn freq_correction_ppm(&self) -> i32 {
        self.freq_correction_ppm
    }

    fn set_amplifier(&mut self, enabled: bool) -> Result<()> {
        if !self.is_hackrf() {
            return Err(super::unsupported(Backend::Soapy, "RF amplifier"));
        }
        // SoapyHackRF knows on and off; any positive value is on.
        self.set_stage("AMP", if enabled { 14.0 } else { 0.0 })
    }

    fn set_bias_tee(&mut self, enabled: bool) -> Result<()> {
        if !self.caps.supports_bias_tee {
            return Err(super::unsupported(Backend::Soapy, "bias tee"));
        }
        let key = cstring(self.bias_tee_setting(), "setting key")?;
        let value = cstring(if enabled { "true" } else { "false" }, "setting value")?;
        // SAFETY: `device` is live and both strings are NUL-terminated and
        // outlive the call. `writeSetting` returns a status code in both 0.7 and
        // 0.8, so the return value is meaningful under either ABI.
        let status = unsafe { (self.api.write_setting)(self.device, key.as_ptr(), value.as_ptr()) };
        self.api
            .check(status, "SoapySDRDevice_writeSetting(biastee)")?;

        if let Some(applied) = self.read_setting(&key) {
            tracing::debug!(applied = %applied, requested = enabled, "bias tee setting");
        }
        Ok(())
    }

    fn start_stream(&mut self) -> Result<()> {
        if self.streaming {
            return Ok(());
        }
        // A previous failed start could have left a stream handle behind.
        self.teardown_stream()?;

        let format = cstring(self.stream_format.soapy_name(), "stream format")?;
        let channels: [usize; 1] = [0];
        let setup_failed = |detail: String| {
            sdr_err(format!(
                "SoapySDRDevice_setupStream({}) failed: {detail}",
                self.stream_format.soapy_name()
            ))
        };

        // The one call whose signature differs between the two supported ABIs;
        // `Api::load` resolved the variant matching what the library reported.
        let stream = match self.api.setup_stream {
            SetupStream::V08(setup) => {
                // SAFETY: `device` is live; `channels` is a live array of one
                // `size_t` matching the `1` passed as `numChans`; a NULL kwargs
                // pointer means "no stream arguments". The 0.8 declaration
                // returns the stream, NULL on failure.
                unsafe {
                    setup(
                        self.device,
                        SOAPY_SDR_RX,
                        format.as_ptr(),
                        channels.as_ptr(),
                        1,
                        ptr::null(),
                    )
                }
            }
            SetupStream::V07(setup) => {
                let mut stream: *mut SoapySdrStream = ptr::null_mut();
                // SAFETY: arguments as for the 0.8 arm, with the 0.7 out-parameter
                // form: `&raw mut stream` is a live, writable `SoapySDRStream *`
                // slot the callee fills in, and the status code is checked below
                // before the value is used.
                let status = unsafe {
                    setup(
                        self.device,
                        &raw mut stream,
                        SOAPY_SDR_RX,
                        format.as_ptr(),
                        channels.as_ptr(),
                        1,
                        ptr::null(),
                    )
                };
                if status != 0 {
                    return Err(setup_failed(format!(
                        "{} — {}",
                        self.api.code_text(status),
                        self.api.last_error_text()
                    )));
                }
                stream
            }
        };
        if stream.is_null() {
            return Err(setup_failed(self.api.last_error_text()));
        }
        self.stream = stream;

        // SAFETY: both handles are live and owned here; flags `0`, time `0`, and
        // `numElems` `0` are the documented "stream continuously" arguments.
        let status = unsafe { (self.api.activate_stream)(self.device, stream, 0, 0, 0) };
        if let Err(e) = self.api.check(status, "SoapySDRDevice_activateStream") {
            // Release the stream we just set up rather than leaking it.
            let _ = self.teardown_stream();
            return Err(e);
        }

        self.mtu = match self.api.get_stream_mtu {
            // SAFETY: both handles are live; `getStreamMTU` is a pure query.
            Some(get_mtu) => unsafe { get_mtu(self.device, stream) },
            None => 0,
        };
        self.overflows.restart();
        self.streaming = true;
        tracing::debug!(
            device = %self.info,
            format = self.stream_format.soapy_name(),
            mtu = self.mtu,
            "SoapySDR stream started"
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
        // Whatever the driver has buffered. SoapyHackRF keeps up to half a second at 4 Msps.
        Duration::from_millis(500)
    }

    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize> {
        if !self.streaming || self.stream.is_null() {
            return Err(soapy_error(
                TetraEarError::invalid,
                "read() called before start_stream()",
            ));
        }
        if out.is_empty() {
            return Ok(0);
        }

        // Asking for more than the driver's MTU in one call is pointless: it
        // returns at most one transfer's worth anyway.
        let want = if self.mtu == 0 {
            out.len()
        } else {
            out.len().min(self.mtu)
        };
        self.scratch.ensure(want.saturating_mul(2));

        let read_stream = self.api.read_stream;
        let device = self.device;
        let stream = self.stream;
        let timeout_us = c_long::try_from(READ_TIMEOUT_US).unwrap_or(c_long::MAX);
        let mut budget = ReadBudget::default();

        loop {
            let mut flags: c_int = 0;
            let mut time_ns: c_longlong = 0;
            let buffs: [*mut c_void; 1] = [self.scratch.as_mut_ptr()];
            // SAFETY: `device` and `stream` are the live handles this source
            // owns. `buffs` is a one-element array of pointers matching the one
            // channel the stream was set up with, and the buffer it points at
            // holds at least `want * 2` native scalars (`ensure` above), which
            // is `want` complex samples — exactly the element count passed.
            // `flags` and `time_ns` are live, writable out-parameters.
            let status = unsafe {
                read_stream(
                    device,
                    stream,
                    buffs.as_ptr(),
                    want,
                    &raw mut flags,
                    &raw mut time_ns,
                    timeout_us,
                )
            };

            let outcome = classify_read_status(status);
            match outcome {
                ReadOutcome::Samples(n) => {
                    let count = self.scratch.to_complex(n.min(want), out);
                    let hardware = (flags & SOAPY_SDR_HAS_TIME != 0).then_some(time_ns);
                    self.lost += self.overflows.arrived(
                        (self.clock)(),
                        hardware,
                        count,
                        self.sample_rate_hz,
                    );
                    return Ok(count);
                }
                ReadOutcome::Fatal(code) => {
                    // The codes do not tell a fault from a device that was pulled out.
                    let kind = if self.is_gone() {
                        TetraEarError::unplugged
                    } else {
                        TetraEarError::device
                    };
                    return Err(soapy_error(
                        kind,
                        format!(
                            "SoapySDRDevice_readStream failed: {} — {}",
                            self.api.code_text(code),
                            self.api.last_error_text()
                        ),
                    ));
                }
                ReadOutcome::Dropped => {
                    self.overflows.overflowed();
                    tracing::warn!(
                        device = %self.info,
                        "SoapySDR overflow: samples were dropped (gap in the stream)"
                    );
                }
                ReadOutcome::Retry => {}
            }
            // Charging every empty poll against a budget that only ever grows
            // is what guarantees this loop terminates: neither counter is reset
            // here, so no interleaving of timeouts and overflows can keep it
            // spinning. A productive read returns above and takes the whole
            // budget with it.
            budget.charge(outcome)?;
        }
    }

    fn stop(&mut self) -> Result<()> {
        self.mtu = 0;
        self.teardown_stream()
    }

    fn is_streaming(&self) -> bool {
        self.streaming
    }
}

impl SdrBackend for SoapySource {
    const BACKEND: Backend = Backend::Soapy;

    /// List every device SoapySDR's installed driver modules can see.
    ///
    /// Returns an empty list — never an error — when libSoapySDR is not
    /// installed, matching the trait contract.
    ///
    /// Devices that a dedicated backend also handles (an RTL-SDR reached
    /// through `driver=rtlsdr`) are still listed: the operator may deliberately
    /// want the Soapy path, and [`DeviceInfo::backend`] makes which one is in
    /// use unambiguous.
    fn enumerate() -> Vec<DeviceInfo> {
        match api() {
            Ok(api) => api.enumerate_devices(),
            Err(e) => {
                tracing::debug!(error = %e, "SoapySDR enumeration skipped");
                Vec::new()
            }
        }
    }

    fn open(info: &DeviceInfo) -> Result<Self> {
        let args = match open_args(info) {
            Some(args) => args,
            None => api()?
                .enumerate_devices()
                .into_iter()
                .find(|d| d.index == info.index)
                .and_then(|d| d.args)
                .ok_or_else(|| {
                    soapy_error(
                        TetraEarError::not_found,
                        format!(
                            "no SoapySDR device at index {} — pass explicit device \
                         arguments (e.g. driver=hackrf) instead",
                            info.index
                        ),
                    )
                })?,
        };
        Self::open_with_args(info, &args)
    }
}

impl SoapySource {
    fn bias_tee_setting(&self) -> &'static str {
        if self.is_hackrf() {
            HACKRF_BIAS_TEE_SETTING
        } else {
            BIAS_TEE_SETTING
        }
    }

    fn is_hackrf(&self) -> bool {
        self.info.parsed_args().get("driver") == Some("hackrf")
    }

    /// Set one gain stage of the device.
    fn set_stage(&mut self, name: &str, db: f32) -> Result<()> {
        let set = self
            .api
            .set_gain_element
            .ok_or_else(|| super::unsupported(Backend::Soapy, "separate gain stages"))?;
        let name = cstring(name, "gain stage")?;
        // SAFETY: `device` is live and the name is NUL-terminated and outlives the call.
        let status = unsafe {
            set(
                self.device,
                SOAPY_SDR_RX,
                0,
                name.as_ptr(),
                c_double::from(db),
            )
        };
        self.api.check(status, "SoapySDRDevice_setGainElement")
    }

    /// Whether SoapySDR no longer lists this device. Without a serial number nobody can say.
    fn is_gone(&self) -> bool {
        let args = self.info.parsed_args();
        let serial = self.info.serial.as_deref().or_else(|| args.get("serial"));
        serial.is_some_and(|serial| {
            !self
                .api
                .enumerate_devices()
                .iter()
                .any(|device| device.serial.as_deref() == Some(serial))
        })
    }

    /// Open the SoapySDR device named by `args`, storing `info` verbatim.
    ///
    /// The shared tail of [`SdrBackend::open`]: it makes the device, builds
    /// the source (so an early return still unmakes it via `Drop`), and probes
    /// real capabilities. `info` is stored as-is, so a caller that resolved a
    /// device by some other route keeps whatever label and args it chose.
    fn open_with_args(info: &DeviceInfo, args: &str) -> Result<Self> {
        let api = api()?;
        let c_args = cstring(args, "device arguments")?;
        // SAFETY: `c_args` is a NUL-terminated string that outlives the call.
        // `makeStrArgs` returns an owned `SoapySDRDevice *`, or NULL on failure;
        // the handle is moved into `SoapySource` below, whose `Drop` unmakes it.
        let device = unsafe { (api.make_str_args)(c_args.as_ptr()) };
        if device.is_null() {
            let reason = api.last_error_text();
            // A device that is still listed is there, and somebody else has it or we may not.
            let kind = if api
                .enumerate_devices()
                .iter()
                .any(|d| d.args.as_deref() == Some(args))
            {
                TetraEarError::refused
            } else {
                TetraEarError::not_found
            };
            return Err(soapy_error(
                kind,
                format!("could not open SoapySDR device {args:?}: {reason}"),
            ));
        }

        // Built before probing so that an early return from here on still runs
        // `Drop` and unmakes the device.
        let mut source = Self {
            api,
            info: DeviceInfo {
                args: Some(args.to_owned()),
                ..info.clone()
            },
            caps: Self::unknown_capabilities(),
            device,
            stream: ptr::null_mut(),
            stream_format: StreamFormat::Cf32,
            scratch: Scratch::new(StreamFormat::Cf32),
            mtu: 0,
            center_freq_hz: 0,
            sample_rate_hz: 0,
            gain: Gain::Db(0.0),
            freq_correction_ppm: 0,
            streaming: false,
            overflows: Overflows::default(),
            clock: gaps::now,
            lost: 0,
        };
        source.probe();
        Ok(source)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/soapy/tests.rs"]
mod tests;
