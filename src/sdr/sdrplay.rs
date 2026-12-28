// Ported from Rust-TETRA-Decoder 12780f6, src/sdr/sdrplay.rs.
//! SDRplay RSP backend (feature `sdrplay`) — the native SDRplay API, loaded at
//! runtime.
//!
//! **New in this port**, and *not* a SoapySDR wrapper: this talks to SDRplay's
//! own `sdrplay_api` library (v3.15) directly, the same way
//! [`airspy`](super::airspy) talks to libairspy. The SDRplay RSP1B, RSP1A,
//! RSPduo and RSPdx are 14-bit receivers with good front ends and are a strong
//! match for TETRA's 380–430 MHz band; reaching them previously required a
//! SoapySDR installation *plus* the third-party `SoapySDRPlay3` plugin, which
//! is frequently missing on Windows and lags the current SDRplay API.
//!
//! The generic SoapySDR route still exists for anyone who has that stack:
//! `--device soapy --device-args driver=sdrplay`. `--device sdrplay` is this
//! module and needs **only** SDRplay's own API package.
//!
//! # Prerequisites
//!
//! The SDRplay API is a closed-source library plus a **background service** it
//! talks to; both come from SDRplay's own installer and neither is bundled:
//!
//! | OS | Install | Service |
//! |----|---------|---------|
//! | Windows | `SDRplay_RSP_API-Windows-3.15.x.exe` | *SDRplay API Service* (auto-started) |
//! | Linux | `SDRplay_RSP_API-Linux-3.15.x.run` | `sdrplay_apiService` (systemd unit or `/usr/local/bin`) |
//! | macOS | `SDRplay_RSP_API-MacOSX-3.15.x.pkg` | `sdrplay_apiService` (launchd) |
//!
//! If the service is not running, every entry point returns
//! `sdrplay_api_ServiceNotResponding` and this backend reports it as a clean
//! [`TetraEarError::Sdr`] naming the service.
//!
//! # Finding the library
//!
//! On Linux and macOS the installer puts `libsdrplay_api.so.3` /
//! `libsdrplay_api.dylib` in `/usr/local/lib`. **Windows is different**: the
//! installer puts `sdrplay_api.dll` in `<Install_Dir>\x64\` and does *not*
//! add it to `PATH`. [`library_search_paths`] therefore reproduces the
//! vendor's own documented lookup (SDRplay API Specification v3.15 §6
//! "Finding the API"), and [`Api::load`] tries, in order:
//!
//! 1. `$SDRPLAY_API_DIR` if the operator set it, e.g.
//!    `SDRPLAY_API_DIR="E:\Program Files\SDRplay\API"`;
//! 2. Windows only: `Install_Dir` read from
//!    `HKLM\SOFTWARE\SDRplay\Service\API` (and the `WOW6432Node` mirror),
//!    which is where the installer records a non-default install location;
//! 3. Windows only: the default `C:\Program Files\SDRplay\API`;
//! 4. the bare names in [`LIBRARY_CANDIDATES`] — `PATH`, the application
//!    directory, `/usr/local/lib`.
//!
//! The installer's own copy is tried **before** anything on `PATH`, which is
//! the opposite of the other backends and is deliberate: the library and the
//! background service are a matched pair ("if the dll half is a different
//! version from the service half, the API will not function correctly", §6),
//! and a bare `sdrplay_api.dll` on `PATH` is very often a copy bundled by some
//! *other* SDR application — on the machine this was developed against, the
//! bare name resolves to SatDump's bundled copy. A candidate that loads but
//! fails the version check does not end the search; the next one is tried.
//!
//! Only (4) is a hard-coded soname; (1) and (2) are the documented exception
//! to the [loader](super::loader)'s "never a user-supplied path" rule, which
//! that module spells out. Nothing here is reachable from the config file, the
//! CLI, or a device-args string.
//!
//! # API version policy
//!
//! The vendor header says, in as many words, *"Application code should check
//! that it is compiled against the same API version"*. It has to: the
//! `#[repr(C)]` structs below were transcribed by hand from the 3.15 headers,
//! and 3.x has grown fields more than once (RSPdx params in 3.07, RSP1B in
//! 3.12, RSPdxR2 in 3.14). A layout that has silently shifted would corrupt
//! memory rather than fail, so [`Api::load`] calls `sdrplay_api_ApiVersion`
//! and **refuses** anything not in [`SUPPORTED_API_VERSIONS`], closing the API
//! again before returning the error.
//!
//! **When a new SDRplay API is released**, do this and nothing less:
//!
//! 1. diff the new `inc/*.h` against the transcription in this file, field by
//!    field, including `char SerNo[64]`, `unsigned char` vs `int`, and enum
//!    values;
//! 2. re-derive the `const _: () = assert!(size_of::<..>() == ..)` numbers (the
//!    arithmetic is written out in a comment above each one);
//! 3. only then add the version to [`SUPPORTED_API_VERSIONS`].
//!
//! The list is a slice precisely so that step 3 is a one-line change that
//! cannot be made *without* steps 1 and 2 having been considered.
//!
//! # Sample rate, IF and bandwidth
//!
//! The RSP is normally driven in **zero-IF** (`sdrplay_api_IF_Zero`), the only
//! mode in which the API delivers complex baseband without its own
//! down-conversion chain. HDR at an API-defined LF/MF centre is the exception:
//! it uses the documented 6 MS/s, 1.620 MHz IF, 600 kHz LIF combination. The
//! API down-converts that path internally by three, so the seam still delivers
//! its requested 2 MS/s complex rate. The ADC rate `fsHz` is continuous over
//! roughly **2.0–10.66 MS/s**
//! (SDRplay's published range for the RSP family; the headers state no
//! bounds), so [`Capabilities::sample_rates`] is a
//! [`SampleRateSupport::Range`]. The default is [`DEFAULT_SAMPLE_RATE_HZ`] —
//! 2 MS/s, the API's own default and the lightest option on the USB bus, since
//! a 25 kHz TETRA channel needs nothing wider and [`dsp`](crate::dsp) does the
//! decimation.
//!
//! The analog bandwidth is the largest standard `sdrplay_api_Bw_MHzT` that
//! fits inside the sample rate ([`bandwidth_for_sample_rate`]); at 2 MS/s that
//! is 1.536 MHz.
//!
//! The API's own **decimator** (`ctrlParams.decimation`) is deliberately left
//! disabled, so no rate below 2 MS/s is advertised. Enabling it would mean
//! also constraining `bwType` to match each decimated rate — the API rejects
//! inconsistent combinations with `sdrplay_api_OutOfRange` — for no benefit
//! this application can use: `dsp` already decimates 2 MS/s down to the
//! channel, and doing it there keeps one filter chain instead of two.
//!
//! # Front-end device arguments
//!
//! `--device sdrplay --device-args` accepts `antenna=A|B|C|hiz`,
//! `rf_notch=on|off`, `dab_notch=on|off`, `bias_t=on|off`,
//! `lna_state=N`, `if_gr=N`, `agc=off|5hz|50hz|100hz`, and
//! `agc_setpoint=N`. Controls are model-gated before API-owned memory is
//! changed. `lna_state` pins the RF gain stage while leaving AGC available;
//! `if_gr` pins IF reduction and therefore requires AGC off. An explicit AGC
//! selection overrides `--gain`'s automatic/manual mode. `hdr=on|off` and
//! `hdr_bw=200|500|1200|1700` are RSPdx-family-only and HDR is valid solely at
//! the API-defined LF/MF fixed centres. A request outside that range is left
//! disabled with one warning; an in-range non-centre request is rejected.
//! HDR currently supports only this backend's 2 MS/s output rate: it selects
//! the API's documented 6 MS/s / 1.620 MHz IF / 600 kHz LIF delivery plan.
//! `decimation` is explicitly unsupported until its effective-rate and
//! bandwidth semantics can be represented correctly.
//!
//! # Gain
//!
//! SDRplay does not expose "gain". It exposes **gain *reduction***, in two
//! parts: a continuous IF gain reduction `gRdB` over `20..=59` dB, and a
//! discrete RF/LNA state whose dB value depends on the model **and the band**
//! (SDRplay API Specification v3.15 §5 "Gain Reduction Tables", transcribed in
//! [`lna_gr_table`]). There is no single calibrated dB number to report, so —
//! exactly as [`airspy`](super::airspy) does with its uncalibrated linearity
//! curve — this backend does **not** invent one.
//!
//! Instead [`gain_ladder`] precomputes, for the current model and band, one
//! rung per achievable **1 dB of total gain reduction**, each rung an
//! `(LNAstate, gRdB)` pair. Rung 0 is the *least* gain (most reduction) and
//! the last rung the *most*, so the ladder index is monotonic in gain and is
//! what the seam carries:
//!
//! * [`Gain::Db`]`(x)` — `x` is the **ladder index**: clamped to
//!   `0..=len-1`, rounded to a whole rung, and reported back verbatim by
//!   [`SdrSource::gain`]. For every table the spec publishes, consecutive
//!   rungs differ by exactly 1 dB of total gain reduction, so the index also
//!   reads as "dB of gain above this device's minimum in this band" — a
//!   *relative* figure, never an absolute calibrated one. (The ladder stays
//!   strictly monotonic regardless: a table with an LNA step wider than the
//!   39 dB `gRdB` spans would leave totals no pair can reach, and those are
//!   omitted rather than faked. No published table has one.)
//!   [`Capabilities::gain`] advertises the same
//!   `0..=len-1`-in-steps-of-1 range, so
//!   [`GainSupport::nearest_db`] and what the hardware is actually set to
//!   never disagree.
//! * [`Gain::Auto`] — the API's own AGC (`sdrplay_api_AGC_50HZ`, set point
//!   [`AGC_SETPOINT_DBFS`]). The AGC drives `gRdB` only; the LNA state stays
//!   under this backend's control, so the current rung's LNA state is kept.
//!   **This is the default at open**, at the middle rung of the ladder — some
//!   RF attenuation, which is the right starting point in a band as busy as
//!   380–430 MHz.
//!
//! Within a rung, the *lowest* LNA state that still lets `gRdB` stay in
//! `20..=59` is chosen, i.e. IF gain is given up before RF gain. That favours
//! noise figure; a front end that is being overloaded instead reports a
//! `sdrplay_api_PowerOverloadChange` event, which this backend logs with the
//! advice to lower `--gain`.
//!
//! The ladder is **band-dependent**, so [`set_center_freq`](SdrSource::set_center_freq)
//! rebuilds it when a tune crosses a band edge, clamps the current index into
//! the new ladder, and re-applies it. [`Capabilities::gain`] is updated to
//! match, so a UI that re-reads capabilities after tuning sees the truth.
//!
//! # Native library
//!
//! Opened via [`NativeLibrary`]; **not linked**. Symbols bound (each with a
//! `// SAFETY:` note in [`Api::load`] citing the header declaration):
//!
//! * API lifecycle — `sdrplay_api_Open`, `sdrplay_api_Close`,
//!   `sdrplay_api_ApiVersion`
//! * device list — `sdrplay_api_LockDeviceApi`, `sdrplay_api_UnlockDeviceApi`,
//!   `sdrplay_api_GetDevices`, `sdrplay_api_SelectDevice`,
//!   `sdrplay_api_ReleaseDevice`
//! * diagnostics — `sdrplay_api_GetErrorString`, and optionally
//!   `sdrplay_api_GetLastError` / `sdrplay_api_DebugEnable`
//! * control — `sdrplay_api_GetDeviceParams`, `sdrplay_api_Init`,
//!   `sdrplay_api_Uninit`, `sdrplay_api_Update`
//!
//! The RSPduo swap functions (`sdrplay_api_SwapRspDuo*`) are deliberately not
//! bound: this backend drives an RSPduo in single-tuner mode only, and
//! master/slave mode has a whole lifecycle of its own (`StartPending` /
//! `StopPending` handshakes) that are not needed here.
//!
//! `sdrplay_api_Open` runs **exactly once per process**, on the cached library
//! handle, like `airspy_init`. `sdrplay_api_Close` is called only on the one
//! path where it is unambiguously right — a version check that rejected the
//! library, where leaving this process registered as a client of the service
//! would be rude and pointless. It is otherwise never called, because there is
//! no correct moment to: enumeration happens with no source open, so a
//! refcount over live sources would `Close` between `--list-devices` and
//! `open`, and after `Close` "it is no longer possible to access other API
//! functions" (spec §3.2) — including through the function pointers already
//! handed out. The service drops this client when the process exits.
//!
//! # Streaming shape and `unsafe`
//!
//! `sdrplay_api_Init` is **callback-driven**: the API spawns its own thread
//! and calls `StreamACbFn(short *xi, short *xq, ...)`. That is the sharpest
//! `unsafe` boundary here and it is handled exactly as
//! [`airspy`](super::airspy) handles libairspy's:
//!
//! * [`stream_a_callback`] is `extern "C"` and **cannot unwind**: its body runs
//!   inside `std::panic::catch_unwind` and a caught payload is
//!   `mem::forget`ten rather than dropped (dropping a payload can itself
//!   panic). A panic sets a flag that makes the next
//!   [`read`](SdrSource::read) terminal. This containment is belt-and-braces
//!   rather than load-bearing: the release profile is `panic = "abort"`, and
//!   since Rust 1.71 an unwind reaching an `extern "C"` boundary aborts
//!   anyway. What it buys is a *diagnosable* failure in a debug build — a
//!   stream that reports why it died — instead of the process dying
//!   mid-capture.
//! * `cbContext` is a `*const RxContext` from `Arc::into_raw` — a stable heap
//!   allocation the source co-owns. The extra strong reference is reclaimed
//!   **only** after a `sdrplay_api_Uninit` that returned success, which is
//!   what joins the API's streaming thread. On doubt the reference is kept,
//!   not dropped: a bounded leak is sound, a premature free is not.
//! * The body does **no allocation, no logging and no I/O**. It takes one
//!   uncontended mutex, copies into a bounded FIFO and signals a condvar.
//!
//! Note `xi` and `xq` are **separate** arrays, not interleaved, which is why
//! the conversion cannot reuse `samples::cs16_slice_to_complex` (see
//! [`super::samples`]) and lives in [`deinterleaved_to_complex`] instead. The scaling is identical — Q15,
//! `x / 32768.0`, matching [`SampleFormat::Cs16`] — even though the RSP1B's
//! ADC is 14-bit, because the API left-justifies into the 16-bit field.
//!
//! ## Dropped samples
//!
//! Two independent sources are counted, both reported by the *consumer* with
//! `tracing::warn!`, never from the callback:
//!
//! * **Upstream loss**, detected from `sdrplay_api_StreamCbParamsT`'s
//!   `firstSampleNum` running ahead of where the previous block ended — see
//!   [`dropped_between`]. This is the API telling us it lost USB packets.
//!   The gap is always *measured*; only which of three counters it lands in
//!   depends on context, so nothing is discarded silently:
//!
//!   * inside the first [`STARTUP_GRACE_DIVISOR`]th of a second — logged at
//!     `debug`, because `sdrplay_api_Init` reproducibly discards ~20 ms while
//!     the front end calibrates and no operator action follows from it;
//!   * across a block the API flagged `grChanged` / `rfChanged` / `fsChanged`
//!     — logged at `debug`, because the counter legitimately skips when the
//!     front end recalibrates, and with `AGC_50HZ` running that can happen
//!     several times a second;
//!   * otherwise — logged at `warn`, which is the case an operator can act
//!     on.
//!
//!   Filing the expected cases separately rather than skipping the check is
//!   deliberate: treating a flagged block as "not a discontinuity at all"
//!   would let real USB loss hide behind every AGC step.
//! * **Local overrun**, when the consumer is slower than the radio and the
//!   bounded FIFO is full. The tail of the incoming block is discarded and the
//!   stream continues, as [`SdrSource::read`]'s contract requires.
//!
//! ## Events
//!
//! [`event_callback`] only stores flags. The consumer then:
//!
//! * logs `sdrplay_api_GainChange` at `debug` with the API's own `gRdB` /
//!   `lnaGRdB` / system gain;
//! * logs `sdrplay_api_PowerOverloadChange` at `warn` **and acknowledges it**
//!   with `sdrplay_api_Update(.., Update_Ctrl_OverloadMsgAck, ..)`. The
//!   vendor's sample application issues that acknowledgement inline from the
//!   event callback; this backend defers it to the consumer thread instead, so
//!   the callback keeps its no-I/O guarantee and the API is never re-entered
//!   from its own callback thread while the control thread may be inside
//!   `Uninit`. The acknowledgement is a notification, not a handshake the
//!   stream waits on, so a few milliseconds of delay is immaterial.
//! * turns `sdrplay_api_DeviceRemoved` / `sdrplay_api_DeviceFailure` into a
//!   terminal [`read`](SdrSource::read) error;
//! * ignores `sdrplay_api_RspDuoModeChange`, which only matters in the
//!   master/slave mode this backend does not enter.
//!
//! # Manual hardware test
//!
//! ```text
//! # Windows: the SDRplay API Service must be running (services.msc).
//! # Linux/macOS: sudo systemctl status sdrplay_apiService / launchctl list.
//! TETRA_HW_TESTS=1 cargo test --no-default-features --features sdrplay --test sdr_hw -- --ignored sdrplay
//!
//! # If the DLL is not on PATH and not in the default directory:
//! SDRPLAY_API_DIR="E:\Program Files\SDRplay\API" cargo run -- --device sdrplay --list-devices
//! ```
//!
//! Expected: enumeration reports the board serial and model (e.g.
//! `SDRplay RSP1B [2404081160]`); tuning to a local TETRA downlink and
//! streaming 1 s at 2 MS/s yields no dropped samples and a power well above
//! the noise floor.

use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::fmt;
use std::mem;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use num_complex::Complex;

use super::{
    Backend, Capabilities, DeviceArgs, DeviceInfo, FreqRange, Gain, GainSupport, SampleFormat,
    SampleRateSupport, SdrBackend, SdrSource, gaps::Gaps, loader::NativeLibrary,
};
use crate::error::{Result, TetraEarError};

// ---------------------------------------------------------------------------
// Library discovery
// ---------------------------------------------------------------------------

/// Candidate file names for the SDRplay API library, most specific first.
///
/// Every platform's spelling is listed unconditionally; the loader keeps the
/// first that opens, which avoids an OS `#[cfg]` here. The
/// `/usr/local/lib` entries are the documented default install location on
/// Linux and macOS and are absolute only because a macOS `.pkg` install is not
/// always on `DYLD_FALLBACK_LIBRARY_PATH`.
pub const LIBRARY_CANDIDATES: &[&str] = &[
    "sdrplay_api.dll",
    "libsdrplay_api.so.3",
    "libsdrplay_api.so",
    "libsdrplay_api.dylib",
    "/usr/local/lib/libsdrplay_api.so.3",
    "/usr/local/lib/libsdrplay_api.so",
    "/usr/local/lib/libsdrplay_api.dylib",
];

/// Environment variable an operator can set to point at a non-default SDRplay
/// API installation directory (the directory that *contains* `x64/` on
/// Windows, or the library itself elsewhere).
pub const INSTALL_DIR_ENV: &str = "SDRPLAY_API_DIR";

/// Default Windows installation directory, used when the registry key is
/// missing (spec v3.15 §6).
#[cfg(windows)]
const WINDOWS_DEFAULT_INSTALL_DIR: &str = r"C:\Program Files\SDRplay\API";

/// Registry subkey the Windows installer records `Install_Dir` under, in both
/// the native and the 32-bit-redirected view (spec v3.15 §6).
#[cfg(windows)]
const REGISTRY_SUBKEYS: &[&str] = &[
    r"SOFTWARE\SDRplay\Service\API",
    r"SOFTWARE\WOW6432Node\SDRplay\Service\API",
];

/// Library file names to try *inside* an SDRplay installation directory, for
/// the platform this build targets.
///
/// Windows keeps per-architecture subdirectories (`x64`, `x86`, `arm64`); the
/// other platforms install the library directly.
#[must_use]
pub fn installation_relative_names() -> Vec<String> {
    if cfg!(windows) {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else if cfg!(target_pointer_width = "32") {
            "x86"
        } else {
            "x64"
        };
        vec![
            format!("{arch}\\sdrplay_api.dll"),
            "sdrplay_api.dll".to_owned(),
        ]
    } else {
        vec![
            "libsdrplay_api.so.3".to_owned(),
            "libsdrplay_api.so".to_owned(),
            "libsdrplay_api.dylib".to_owned(),
        ]
    }
}

/// Absolute paths to try after [`LIBRARY_CANDIDATES`], derived from the
/// operator's `SDRPLAY_API_DIR` and from the vendor installer's own records.
///
/// See the module docs, "Finding the library", for the ordering and
/// [`super::loader`] for why these two sources — and only these two — are an
/// acceptable exception to the loader's hard-coded-candidates rule.
#[must_use]
pub fn library_search_paths() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os(INSTALL_DIR_ENV)
        && !dir.is_empty()
    {
        roots.push(PathBuf::from(dir));
    }
    roots.extend(installer_recorded_dirs());

    let names = installation_relative_names();
    let mut paths = Vec::with_capacity(roots.len() * names.len());
    for root in roots {
        for name in &names {
            let candidate = root.join(name);
            if !paths.contains(&candidate) {
                paths.push(candidate);
            }
        }
    }
    paths
}

/// Installation directories the vendor installer recorded for itself.
///
/// Windows: `Install_Dir` from the SDRplay service's registry key, plus the
/// documented default. Elsewhere: nothing — the Unix installers put the
/// library on the default search path, which [`LIBRARY_CANDIDATES`] already
/// covers.
#[cfg(windows)]
fn installer_recorded_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = REGISTRY_SUBKEYS
        .iter()
        .filter_map(|subkey| registry_string(subkey, "Install_Dir"))
        .map(PathBuf::from)
        .collect();
    dirs.push(PathBuf::from(WINDOWS_DEFAULT_INSTALL_DIR));
    dirs.dedup();
    dirs
}

/// Non-Windows counterpart: the `.run`/`.pkg` installers use `/usr/local/lib`,
/// which is already in [`LIBRARY_CANDIDATES`].
#[cfg(not(windows))]
fn installer_recorded_dirs() -> Vec<PathBuf> {
    Vec::new()
}

/// Read a `REG_SZ` value from `HKEY_LOCAL_MACHINE`.
///
/// Deliberately minimal: one `RegGetValueW` call against a fixed-size buffer,
/// with `advapi32.dll` itself resolved through the same [`NativeLibrary`]
/// loader every other native dependency uses. That keeps the registry read
/// free of any new crate *and* of a link-time dependency, and it means the
/// whole Windows-only surface of this module is these ~40 lines.
#[cfg(windows)]
fn registry_string(subkey: &str, value: &str) -> Option<String> {
    /// `HKEY`, an opaque handle; the predefined keys are sentinel values.
    type Hkey = *mut c_void;
    /// `HKEY_LOCAL_MACHINE` — `(HKEY)(ULONG_PTR)0x80000002` in `winreg.h`.
    const HKEY_LOCAL_MACHINE: usize = 0x8000_0002;
    /// `RRF_RT_REG_SZ` — restrict the read to string values.
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    /// `ERROR_SUCCESS`.
    const ERROR_SUCCESS: i32 = 0;
    /// `LSTATUS RegGetValueW(HKEY, LPCWSTR, LPCWSTR, DWORD, LPDWORD, PVOID,
    /// LPDWORD)` from `winreg.h`; `extern "system"` is `stdcall` on 32-bit
    /// Windows and the C ABI everywhere else.
    type RegGetValueW = unsafe extern "system" fn(
        Hkey,
        *const u16,
        *const u16,
        u32,
        *mut u32,
        *mut c_void,
        *mut u32,
    ) -> i32;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    // `advapi32.dll` is a hard-coded OS library name, so this stays inside the
    // loader's "never a user-supplied path" contract.
    let advapi32 = NativeLibrary::open("advapi32", &["advapi32.dll"]).ok()?;
    // SAFETY: `RegGetValueW` is declared above exactly as `winreg.h` declares
    // it — seven parameters, `LSTATUS` (an `i32`) return, `extern "system"` —
    // and `advapi32` is kept alive for the whole of this function, which is
    // what keeps the resolved pointer valid (loader contract, point 3).
    let reg_get_value: RegGetValueW = unsafe { advapi32.symbol("RegGetValueW") }.ok()?;

    let subkey_w = wide(subkey);
    let value_w = wide(value);
    // Generous for a path, and fixed so the call cannot be talked into an
    // allocation: `Install_Dir` is a directory, bounded by MAX_PATH in
    // practice.
    let mut buffer = [0u16; 1024];
    let mut size_bytes = u32::try_from(size_of_val(&buffer)).unwrap_or(u32::from(u16::MAX));

    // SAFETY: `subkey_w` and `value_w` are NUL-terminated UTF-16 strings that
    // outlive the call. `buffer` has room for exactly `size_bytes` bytes,
    // which is what is declared, and `RRF_RT_REG_SZ` restricts the result to a
    // string, so `RegGetValueW` writes at most that many bytes and
    // NUL-terminates. The type out-parameter is not needed, so it is null,
    // which the API documents as permitted.
    let status = unsafe {
        reg_get_value(
            HKEY_LOCAL_MACHINE as Hkey,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buffer.as_mut_ptr().cast::<c_void>(),
            &raw mut size_bytes,
        )
    };
    if status != ERROR_SUCCESS {
        tracing::debug!(
            subkey,
            value,
            status,
            "SDRplay installation directory not found in the registry"
        );
        return None;
    }

    let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..len]);
    if text.is_empty() { None } else { Some(text) }
}

// ---------------------------------------------------------------------------
// Vendor constants (`sdrplay_api*.h`, v3.15)
// ---------------------------------------------------------------------------

/// API versions whose struct layout this transcription matches.
///
/// See the module docs, "API version policy", for what must be done before
/// adding to this list.
pub const SUPPORTED_API_VERSIONS: &[f32] = &[3.15];

/// How far a reported version may drift from a supported one and still count
/// as the same release. `float` cannot hold `3.15` exactly, and the API
/// returns a `float`, so an exact `==` would be a coin toss.
const API_VERSION_EPSILON: f32 = 0.001;

/// `SDRPLAY_MAX_DEVICES` — the array size `sdrplay_api_GetDevices` is given.
pub const MAX_DEVICES: usize = 16;

/// `sdrplay_api_Success`.
const SUCCESS: c_int = 0;
/// `sdrplay_api_Fail`.
const FAIL: c_int = 1;
/// `sdrplay_api_OutOfRange`.
const OUT_OF_RANGE: c_int = 3;
/// `sdrplay_api_HwVerError`.
const HW_VER_ERROR: c_int = 12;
/// `sdrplay_api_ServiceNotResponding`.
const SERVICE_NOT_RESPONDING: c_int = 14;
/// `sdrplay_api_InvalidServiceVersion`.
const INVALID_SERVICE_VERSION: c_int = 24;

/// `SDRPLAY_RSP1_ID`.
pub const HW_VER_RSP1: u8 = 1;
/// `SDRPLAY_RSP2_ID`.
pub const HW_VER_RSP2: u8 = 2;
/// `SDRPLAY_RSPduo_ID`.
pub const HW_VER_RSPDUO: u8 = 3;
/// `SDRPLAY_RSPdx_ID`.
pub const HW_VER_RSPDX: u8 = 4;
/// `SDRPLAY_RSP1B_ID`.
pub const HW_VER_RSP1B: u8 = 6;
/// `SDRPLAY_RSPdxR2_ID`.
pub const HW_VER_RSPDX_R2: u8 = 7;
/// `SDRPLAY_RSP1A_ID` — out of sequence in the header, and deliberately so.
pub const HW_VER_RSP1A: u8 = 255;

/// `sdrplay_api_Tuner_A`.
const TUNER_A: c_int = 1;
/// `sdrplay_api_Tuner_B` — only an RSPduo ever reports it.
const TUNER_B: c_int = 2;
/// `sdrplay_api_Tuner_Neither`.
const TUNER_NEITHER: c_int = 0;
/// `sdrplay_api_Tuner_Both`.
const TUNER_BOTH: c_int = 3;

/// `sdrplay_api_RspDuoMode_Single_Tuner`.
const RSPDUO_MODE_SINGLE_TUNER: c_int = 1;

/// `sdrplay_api_IF_Zero`.
const IF_ZERO: c_int = 0;
/// `sdrplay_api_IF_1_620`.
const IF_1_620: c_int = 1620;

/// `sdrplay_api_NORMAL_MIN_GR` — the floor on `gRdB`.
const MIN_GAIN_REDUCTION_DB: i32 = 20;
/// `MAX_BB_GR` — the ceiling on `gRdB`.
const MAX_GAIN_REDUCTION_DB: i32 = 59;
/// `sdrplay_api_NORMAL_MIN_GR`, as the `minGr` field's enum value.
const NORMAL_MIN_GR: c_int = 20;

/// `sdrplay_api_AGC_DISABLE`.
const AGC_DISABLE: c_int = 0;
const AGC_100HZ: c_int = 1;
/// `sdrplay_api_AGC_50HZ` — the API's own default AGC loop bandwidth.
const AGC_50HZ: c_int = 2;
const AGC_5HZ: c_int = 3;

/// AGC set point, in dBfs.
///
/// The API's default is −60 dBfs, which leaves a lot of headroom unused; −30
/// keeps a 14-bit ADC comfortably busy without courting the overload the
/// front end reports as `sdrplay_api_PowerOverloadChange`.
///
/// Spec v3.15 §2.5.3 makes the *lower* bound rate-dependent — `-72` below
/// 8.064 MS/s, `-60` from there to 9.216 MS/s, `-48` above — while the upper
/// bound is `-20` throughout. −30 therefore sits inside the permitted window
/// at **every** rate this backend advertises, so it needs no rate-dependent
/// adjustment.
pub const AGC_SETPOINT_DBFS: i32 = -30;

/// `sdrplay_api_DbgLvl_Disable` / `_Verbose`.
const DBG_LVL_DISABLE: c_int = 0;
const DBG_LVL_VERBOSE: c_int = 1;

/// Update reasons used by this backend (`sdrplay_api_ReasonForUpdateT`).
const UPDATE_NONE: u32 = 0x0000_0000;
const UPDATE_DEV_PPM: u32 = 0x0000_0002;
const UPDATE_RSP1A_BIAS_T: u32 = 0x0000_0010;
const UPDATE_RSP1A_RF_NOTCH: u32 = 0x0000_0020;
const UPDATE_RSP1A_DAB_NOTCH: u32 = 0x0000_0040;
const UPDATE_RSP2_BIAS_T: u32 = 0x0000_0080;
const UPDATE_RSP2_AM_PORT: u32 = 0x0000_0100;
const UPDATE_RSP2_ANTENNA: u32 = 0x0000_0200;
const UPDATE_RSP2_RF_NOTCH: u32 = 0x0000_0400;
const UPDATE_TUNER_GR: u32 = 0x0000_8000;
const UPDATE_TUNER_FRF: u32 = 0x0002_0000;
const UPDATE_CTRL_AGC: u32 = 0x0100_0000;
const UPDATE_CTRL_OVERLOAD_MSG_ACK: u32 = 0x0400_0000;
const UPDATE_RSPDUO_BIAS_T: u32 = 0x0800_0000;
const UPDATE_RSPDUO_RF_NOTCH: u32 = 0x4000_0000;
const UPDATE_RSPDUO_DAB_NOTCH: u32 = 0x8000_0000;

/// `sdrplay_api_Update_Ext1_None`.
const UPDATE_EXT1_NONE: u32 = 0x0000_0000;
/// `sdrplay_api_Update_RspDx_BiasTControl`.
const UPDATE_EXT1_RSPDX_BIAS_T: u32 = 0x0000_0002;
const UPDATE_EXT1_RSPDX_HDR_ENABLE: u32 = 0x0000_0001;
const UPDATE_EXT1_RSPDX_ANTENNA: u32 = 0x0000_0004;
const UPDATE_EXT1_RSPDX_RF_NOTCH: u32 = 0x0000_0008;
const UPDATE_EXT1_RSPDX_DAB_NOTCH: u32 = 0x0000_0010;
const UPDATE_EXT1_RSPDX_HDR_BW: u32 = 0x0000_0020;

/// Event ids (`sdrplay_api_EventT`).
const EVENT_GAIN_CHANGE: c_int = 0;
const EVENT_POWER_OVERLOAD_CHANGE: c_int = 1;
const EVENT_DEVICE_REMOVED: c_int = 2;
const EVENT_RSPDUO_MODE_CHANGE: c_int = 3;
const EVENT_DEVICE_FAILURE: c_int = 4;

/// `sdrplay_api_Overload_Detected`.
const OVERLOAD_DETECTED: c_int = 0;

/// Standard analog bandwidths, in kHz, as `sdrplay_api_Bw_MHzT` spells them.
pub const BANDWIDTHS_KHZ: &[u32] = &[200, 300, 600, 1536, 5000, 6000, 7000, 8000];

/// Tuning range advertised for every RSP, in Hz (1 kHz – 2 GHz).
///
/// The widest of the family, not a per-model figure: the original RSP1 starts
/// at 10 kHz rather than 1 kHz. Deliberately not narrowed per `hwVer`, because
/// the only consequence of over-advertising is that a tune the hardware cannot
/// do is refused by the API — a clean [`TetraEarError::Sdr`] from
/// [`set_center_freq`](SdrSource::set_center_freq) naming the real reason —
/// whereas narrowing it wrongly would refuse a tune the radio *can* do, with a
/// message this backend invented. Every model covers the whole TETRA band
/// either way.
pub const FREQ_RANGE: FreqRange = FreqRange::new(1_000, 2_000_000_000);

/// Lowest ADC sample rate the RSP family accepts, in Hz.
pub const MIN_SAMPLE_RATE_HZ: u32 = 2_000_000;
/// Highest ADC sample rate the RSP family accepts, in Hz.
pub const MAX_SAMPLE_RATE_HZ: u32 = 10_660_000;

/// Sample rate a freshly opened source comes up at, in Hz.
///
/// The API's own default, the lightest setting on the USB bus, and ~80× a
/// 25 kHz TETRA channel — [`dsp`](crate::dsp) does the decimation.
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 2_000_000;

/// ADC rate required by the documented HDR low-IF delivery plan.
const HDR_ADC_SAMPLE_RATE_HZ: u32 = 6_000_000;
/// Analog bandwidth of the documented HDR low-IF delivery plan.
const HDR_ANALOG_BANDWIDTH_KHZ: u32 = 600;

/// Default center frequency for an unrestricted antenna input, in Hz.
///
/// 400 MHz sits in the TETRA band and is the Python original's own default
/// (`capture.py`, `TetraCapture.__init__(frequency=400e6)`), so a user who
/// forgets `--freq` lands in the same place on every backend. Restricted
/// RSPdx antenna C and RSP2 Hi-Z inputs use a valid lower initial frequency.
pub const DEFAULT_CENTER_FREQ_HZ: u64 = 400_000_000;

/// Q15 scale applied to the API's 16-bit samples, matching
/// [`SampleFormat::Cs16`].
const SAMPLE_SCALE: f32 = 1.0 / 32_768.0;

// ---------------------------------------------------------------------------
// Tuning knobs for the RX queue
// ---------------------------------------------------------------------------

/// How much signal the RX queue buffers, in milliseconds.
///
/// After a system-wide stall the API delivers its backlog within a few
/// milliseconds. On an RSP1B at 2.048 MS/s that overflowed a 100 ms queue by
/// another ~85 ms although the consumer had already recovered. 500 ms matches
/// the runner's own sample ring at that rate, and adds no latency while the
/// consumer keeps up.
pub const QUEUE_DEPTH_MS: u32 = 500;

/// Minimum spacing between sample-loss reports. One stall produces dozens of
/// separate gaps; they are summed into the next report instead of being logged
/// one line each.
const DROP_REPORT_INTERVAL: Duration = Duration::from_secs(1);

/// Floor on the RX queue depth, in complex samples (512 KiB of `Complex<f32>`).
pub const MIN_QUEUE_SAMPLES: usize = 1 << 16;

/// Cap on the RX queue depth, in complex samples (32 MiB of `Complex<f32>`).
pub const MAX_QUEUE_SAMPLES: usize = 1 << 22;

/// Staging buffer the stream callback converts through, in complex samples.
const RX_SCRATCH_SAMPLES: usize = 8_192;

/// Sanity bound on a callback's `numSamples`.
///
/// Real blocks are a few thousand samples. Anything past 16 Mi means the
/// callback signature is not what this build thinks it is, so the block is
/// refused rather than turned into a wild slice.
const MAX_CALLBACK_SAMPLES: usize = 1 << 24;

/// How much of a freshly started stream counts as "still settling", as a
/// fraction of one second.
///
/// `sdrplay_api_Init` reproducibly loses ~20 ms of samples in its first ~80 ms
/// while the front end calibrates — measured on an RSP1B at 2.048 MS/s, where
/// it is the same ~40 k samples on every run and then nothing at all for the
/// rest of the capture. It is not something an operator can act on, so it is
/// reported once at `debug` instead of as a burst of warnings; loss after this
/// window is a real problem and still warns. A quarter of a second is three
/// times the observed transient.
const STARTUP_GRACE_DIVISOR: u64 = 4;

/// How long [`read`](SdrSource::read) waits on the condvar before re-checking
/// the stream's health.
const READ_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// How long a started stream may deliver nothing before it is declared dead.
///
/// The SDRplay API has no "is streaming" predicate, so silence is the only
/// evidence available. At 2 MS/s a healthy stream calls back every few
/// milliseconds; five seconds of nothing means the radio or the service is
/// gone, and the trait forbids blocking forever.
const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// FFI types — transcribed from `inc/sdrplay_api*.h` (v3.15)
// ---------------------------------------------------------------------------
//
// Every struct below carries a `const` size assertion with the layout
// arithmetic written out, so a transcription slip fails the build instead of
// corrupting memory. The rules are the same on all four supported targets
// (x86_64 Windows/Linux/macOS and aarch64 macOS): natural alignment, no
// packing, `enum` is 4 bytes, `char` is 1, `double` and pointers are 8 with
// 8-byte alignment.

/// `sdrplay_api_ErrT`, an `enum` with only small non-negative values.
type SdrplayErr = c_int;

/// `HANDLE` — `void *` on Windows, and `typedef void *HANDLE` on GCC targets.
type Handle = *mut c_void;

/// `sdrplay_api_FsFreqT`.
///
/// Layout: `double fsHz` @0..8, `unsigned char syncUpdate` @8, `reCal` @9;
/// align 8 ⇒ 16.
#[repr(C)]
#[derive(Clone, Copy)]
struct FsFreqT {
    fs_hz: f64,
    sync_update: u8,
    re_cal: u8,
}
const _: () = assert!(size_of::<FsFreqT>() == 16 && align_of::<FsFreqT>() == 8);

/// `sdrplay_api_SyncUpdateT`: two `unsigned int` ⇒ 8.
#[repr(C)]
#[derive(Clone, Copy)]
struct SyncUpdateT {
    sample_num: c_uint,
    period: c_uint,
}
const _: () = assert!(size_of::<SyncUpdateT>() == 8);

/// `sdrplay_api_ResetFlagsT`: three `unsigned char` ⇒ 3.
#[repr(C)]
#[derive(Clone, Copy)]
struct ResetFlagsT {
    reset_gain_update: u8,
    reset_rf_update: u8,
    reset_fs_update: u8,
}
const _: () = assert!(size_of::<ResetFlagsT>() == 3);

/// `sdrplay_api_Rsp1aParamsT`: two `unsigned char` ⇒ 2.
#[repr(C)]
#[derive(Clone, Copy)]
struct Rsp1aParamsT {
    rf_notch_enable: u8,
    rf_dab_notch_enable: u8,
}
const _: () = assert!(size_of::<Rsp1aParamsT>() == 2);

/// `sdrplay_api_Rsp2ParamsT`: one `unsigned char` ⇒ 1.
#[repr(C)]
#[derive(Clone, Copy)]
struct Rsp2ParamsT {
    ext_ref_output_en: u8,
}
const _: () = assert!(size_of::<Rsp2ParamsT>() == 1);

/// `sdrplay_api_RspDuoParamsT`: one `int` ⇒ 4.
#[repr(C)]
#[derive(Clone, Copy)]
struct RspDuoParamsT {
    ext_ref_output_en: c_int,
}
const _: () = assert!(size_of::<RspDuoParamsT>() == 4);

/// `sdrplay_api_RspDxParamsT`.
///
/// Layout: `hdrEnable` @0, `biasTEnable` @1, pad to 4, `enum antennaSel`
/// @4..8, `rfNotchEnable` @8, `rfDabNotchEnable` @9; align 4 ⇒ 12.
#[repr(C)]
#[derive(Clone, Copy)]
struct RspDxParamsT {
    hdr_enable: u8,
    bias_t_enable: u8,
    antenna_sel: c_int,
    rf_notch_enable: u8,
    rf_dab_notch_enable: u8,
}
const _: () = assert!(size_of::<RspDxParamsT>() == 12);

/// `sdrplay_api_DevParamsT`.
///
/// Layout: `double ppm` @0..8, `fsFreq` (16) @8..24, `syncUpdate` (8) @24..32,
/// `resetFlags` (3) @32..35, pad to 36, `enum mode` @36..40,
/// `unsigned int samplesPerPkt` @40..44, `rsp1aParams` (2) @44..46,
/// `rsp2Params` (1) @46..47, pad to 48, `rspDuoParams` (4) @48..52,
/// `rspDxParams` (12) @52..64; align 8 ⇒ 64.
#[repr(C)]
#[derive(Clone, Copy)]
struct DevParamsT {
    ppm: f64,
    fs_freq: FsFreqT,
    sync_update: SyncUpdateT,
    reset_flags: ResetFlagsT,
    mode: c_int,
    samples_per_pkt: c_uint,
    rsp1a_params: Rsp1aParamsT,
    rsp2_params: Rsp2ParamsT,
    rsp_duo_params: RspDuoParamsT,
    rsp_dx_params: RspDxParamsT,
}
const _: () = assert!(size_of::<DevParamsT>() == 64 && align_of::<DevParamsT>() == 8);

/// `sdrplay_api_GainValuesT`: three `float` ⇒ 12.
#[repr(C)]
#[derive(Clone, Copy)]
struct GainValuesT {
    curr: f32,
    max: f32,
    min: f32,
}
const _: () = assert!(size_of::<GainValuesT>() == 12);

/// `sdrplay_api_GainT`.
///
/// Layout: `int gRdB` @0..4, `LNAstate` @4, `syncUpdate` @5, pad to 8,
/// `enum minGr` @8..12, `gainVals` (12) @12..24; align 4 ⇒ 24.
#[repr(C)]
#[derive(Clone, Copy)]
struct GainT {
    g_rdb: c_int,
    lna_state: u8,
    sync_update: u8,
    min_gr: c_int,
    gain_vals: GainValuesT,
}
const _: () = assert!(size_of::<GainT>() == 24 && align_of::<GainT>() == 4);

/// `sdrplay_api_RfFreqT`.
///
/// Layout: `double rfHz` @0..8, `unsigned char syncUpdate` @8; align 8 ⇒ 16.
#[repr(C)]
#[derive(Clone, Copy)]
struct RfFreqT {
    rf_hz: f64,
    sync_update: u8,
}
const _: () = assert!(size_of::<RfFreqT>() == 16 && align_of::<RfFreqT>() == 8);

/// `sdrplay_api_DcOffsetTunerT`.
///
/// Layout: `dcCal` @0, `speedUp` @1, pad to 4, `int trackTime` @4..8,
/// `int refreshRateTime` @8..12; align 4 ⇒ 12.
#[repr(C)]
#[derive(Clone, Copy)]
struct DcOffsetTunerT {
    dc_cal: u8,
    speed_up: u8,
    track_time: c_int,
    refresh_rate_time: c_int,
}
const _: () = assert!(size_of::<DcOffsetTunerT>() == 12);

/// `sdrplay_api_TunerParamsT`.
///
/// Layout: `enum bwType` @0..4, `enum ifType` @4..8, `enum loMode` @8..12,
/// `gain` (24, align 4) @12..36, pad to 40, `rfFreq` (16, align 8) @40..56,
/// `dcOffsetTuner` (12) @56..68, pad; align 8 ⇒ 72.
#[repr(C)]
#[derive(Clone, Copy)]
struct TunerParamsT {
    bw_type: c_int,
    if_type: c_int,
    lo_mode: c_int,
    gain: GainT,
    rf_freq: RfFreqT,
    dc_offset_tuner: DcOffsetTunerT,
}
const _: () = assert!(size_of::<TunerParamsT>() == 72 && align_of::<TunerParamsT>() == 8);

/// `sdrplay_api_DcOffsetT`: two `unsigned char` ⇒ 2.
#[repr(C)]
#[derive(Clone, Copy)]
struct DcOffsetT {
    dc_enable: u8,
    iq_enable: u8,
}
const _: () = assert!(size_of::<DcOffsetT>() == 2);

/// `sdrplay_api_DecimationT`: three `unsigned char` ⇒ 3.
#[repr(C)]
#[derive(Clone, Copy)]
struct DecimationT {
    enable: u8,
    decimation_factor: u8,
    wide_band_signal: u8,
}
const _: () = assert!(size_of::<DecimationT>() == 3);

/// `sdrplay_api_AgcT`.
///
/// Layout: `enum enable` @0..4, `int setPoint_dBfs` @4..8, four
/// `unsigned short` @8..16, `int syncUpdate` @16..20; align 4 ⇒ 20.
#[repr(C)]
#[derive(Clone, Copy)]
struct AgcT {
    enable: c_int,
    set_point_dbfs: c_int,
    attack_ms: u16,
    decay_ms: u16,
    decay_delay_ms: u16,
    decay_threshold_db: u16,
    sync_update: c_int,
}
const _: () = assert!(size_of::<AgcT>() == 20);

/// `sdrplay_api_ControlParamsT`.
///
/// Layout: `dcOffset` (2) @0..2, `decimation` (3) @2..5, pad to 8, `agc` (20)
/// @8..28, `enum adsbMode` @28..32; align 4 ⇒ 32.
#[repr(C)]
#[derive(Clone, Copy)]
struct ControlParamsT {
    dc_offset: DcOffsetT,
    decimation: DecimationT,
    agc: AgcT,
    adsb_mode: c_int,
}
const _: () = assert!(size_of::<ControlParamsT>() == 32);

/// `sdrplay_api_Rsp1aTunerParamsT`: one `unsigned char` ⇒ 1.
#[repr(C)]
#[derive(Clone, Copy)]
struct Rsp1aTunerParamsT {
    bias_t_enable: u8,
}
const _: () = assert!(size_of::<Rsp1aTunerParamsT>() == 1);

/// `sdrplay_api_Rsp2TunerParamsT`.
///
/// Layout: `biasTEnable` @0, pad to 4, `enum amPortSel` @4..8,
/// `enum antennaSel` @8..12, `rfNotchEnable` @12; align 4 ⇒ 16.
#[repr(C)]
#[derive(Clone, Copy)]
struct Rsp2TunerParamsT {
    bias_t_enable: u8,
    am_port_sel: c_int,
    antenna_sel: c_int,
    rf_notch_enable: u8,
}
const _: () = assert!(size_of::<Rsp2TunerParamsT>() == 16);

/// `sdrplay_api_RspDuo_ResetSlaveFlagsT`: two `unsigned char` ⇒ 2.
#[repr(C)]
#[derive(Clone, Copy)]
struct RspDuoResetSlaveFlagsT {
    reset_gain_update: u8,
    reset_rf_update: u8,
}
const _: () = assert!(size_of::<RspDuoResetSlaveFlagsT>() == 2);

/// `sdrplay_api_RspDuoTunerParamsT`.
///
/// Layout: `biasTEnable` @0, pad to 4, `enum tuner1AmPortSel` @4..8,
/// `tuner1AmNotchEnable` @8, `rfNotchEnable` @9, `rfDabNotchEnable` @10,
/// `resetSlaveFlags` (2, align 1) @11..13, pad; align 4 ⇒ 16.
#[repr(C)]
#[derive(Clone, Copy)]
struct RspDuoTunerParamsT {
    bias_t_enable: u8,
    tuner1_am_port_sel: c_int,
    tuner1_am_notch_enable: u8,
    rf_notch_enable: u8,
    rf_dab_notch_enable: u8,
    reset_slave_flags: RspDuoResetSlaveFlagsT,
}
const _: () = assert!(size_of::<RspDuoTunerParamsT>() == 16);

/// `sdrplay_api_RspDxTunerParamsT`: one `enum hdrBw` ⇒ 4.
#[repr(C)]
#[derive(Clone, Copy)]
struct RspDxTunerParamsT {
    hdr_bw: c_int,
}
const _: () = assert!(size_of::<RspDxTunerParamsT>() == 4);

/// `sdrplay_api_RxChannelParamsT`.
///
/// Layout: `tunerParams` (72, align 8) @0..72, `ctrlParams` (32) @72..104,
/// `rsp1aTunerParams` (1) @104..105, pad to 108, `rsp2TunerParams` (16)
/// @108..124, `rspDuoTunerParams` (16) @124..140, `rspDxTunerParams` (4)
/// @140..144; align 8 ⇒ 144.
#[repr(C)]
#[derive(Clone, Copy)]
struct RxChannelParamsT {
    tuner_params: TunerParamsT,
    ctrl_params: ControlParamsT,
    rsp1a_tuner_params: Rsp1aTunerParamsT,
    rsp2_tuner_params: Rsp2TunerParamsT,
    rsp_duo_tuner_params: RspDuoTunerParamsT,
    rsp_dx_tuner_params: RspDxTunerParamsT,
}
const _: () = assert!(size_of::<RxChannelParamsT>() == 144 && align_of::<RxChannelParamsT>() == 8);

/// `sdrplay_api_DeviceT`.
///
/// Layout: `char SerNo[64]` @0..64, `unsigned char hwVer` @64, pad to 68,
/// `enum tuner` @68..72, `enum rspDuoMode` @72..76, `unsigned char valid` @76,
/// pad to 80, `double rspDuoSampleFreq` @80..88, `HANDLE dev` @88..96;
/// align 8 ⇒ 96.
#[repr(C)]
#[derive(Clone, Copy)]
struct DeviceT {
    ser_no: [c_char; 64],
    hw_ver: u8,
    tuner: c_int,
    rsp_duo_mode: c_int,
    valid: u8,
    rsp_duo_sample_freq: f64,
    dev: Handle,
}
const _: () = assert!(size_of::<DeviceT>() == 96 && align_of::<DeviceT>() == 8);

impl DeviceT {
    /// An all-zero device slot, for the array `sdrplay_api_GetDevices` fills.
    ///
    /// Written as a literal rather than `mem::zeroed` so no `unsafe` is needed
    /// and so a field added by a future header cannot be silently left out.
    const fn zeroed() -> Self {
        Self {
            ser_no: [0; 64],
            hw_ver: 0,
            tuner: TUNER_NEITHER,
            rsp_duo_mode: 0,
            valid: 0,
            rsp_duo_sample_freq: 0.0,
            dev: ptr::null_mut(),
        }
    }

    /// The device serial as the API spells it, up to the first NUL.
    fn serial(&self) -> String {
        let bytes: Vec<u8> = self
            .ser_no
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| *c as u8)
            .collect();
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }
}

/// `sdrplay_api_DeviceParamsT`: three pointers ⇒ 24.
#[repr(C)]
#[derive(Clone, Copy)]
struct DeviceParamsT {
    dev_params: *mut DevParamsT,
    rx_channel_a: *mut RxChannelParamsT,
    rx_channel_b: *mut RxChannelParamsT,
}
const _: () = assert!(size_of::<DeviceParamsT>() == 24);

/// `sdrplay_api_ErrorInfoT`.
///
/// Layout: `char file[256]` @0..256, `char function[256]` @256..512,
/// `int line` @512..516, `char message[1024]` @516..1540; align 4 ⇒ 1540.
#[repr(C)]
#[derive(Clone, Copy)]
struct ErrorInfoT {
    file: [c_char; 256],
    function: [c_char; 256],
    line: c_int,
    message: [c_char; 1024],
}
const _: () = assert!(size_of::<ErrorInfoT>() == 1540);

/// `sdrplay_api_StreamCbParamsT`: five 4-byte integers ⇒ 20.
#[repr(C)]
#[derive(Clone, Copy)]
struct StreamCbParamsT {
    first_sample_num: c_uint,
    gr_changed: c_int,
    rf_changed: c_int,
    fs_changed: c_int,
    num_samples: c_uint,
}
const _: () = assert!(size_of::<StreamCbParamsT>() == 20);

/// `sdrplay_api_GainCbParamT`.
///
/// Layout: `unsigned int gRdB` @0..4, `unsigned int lnaGRdB` @4..8,
/// `double currGain` @8..16; align 8 ⇒ 16.
#[repr(C)]
#[derive(Clone, Copy)]
struct GainCbParamT {
    g_rdb: c_uint,
    lna_g_rdb: c_uint,
    curr_gain: f64,
}
const _: () = assert!(size_of::<GainCbParamT>() == 16);

/// `sdrplay_api_PowerOverloadCbParamT`: one `enum` ⇒ 4.
#[repr(C)]
#[derive(Clone, Copy)]
struct PowerOverloadCbParamT {
    power_overload_change_type: c_int,
}
const _: () = assert!(size_of::<PowerOverloadCbParamT>() == 4);

/// `sdrplay_api_EventParamsT`, the union the event callback receives.
///
/// The vendor union has a third member, `sdrplay_api_RspDuoModeCbParamT` (one
/// `enum` ⇒ 4 bytes), which is omitted here: this backend never enters the
/// RSPduo master/slave mode that raises it, and a 4-byte member cannot change
/// a union whose size and alignment are already fixed at 16/8 by
/// `GainCbParamT` — which is what the assertion below pins.
#[repr(C)]
#[derive(Clone, Copy)]
union EventParamsT {
    gain: GainCbParamT,
    power_overload: PowerOverloadCbParamT,
}
const _: () = assert!(size_of::<EventParamsT>() == 16 && align_of::<EventParamsT>() == 8);

/// `sdrplay_api_StreamCallback_t`.
type StreamCallback =
    unsafe extern "C" fn(*mut i16, *mut i16, *mut StreamCbParamsT, c_uint, c_uint, *mut c_void);

/// `sdrplay_api_EventCallback_t`.
type EventCallback = unsafe extern "C" fn(c_int, c_int, *mut EventParamsT, *mut c_void);

/// `sdrplay_api_CallbackFnsT`: three function pointers ⇒ 24.
///
/// `Option<fn>` is null-pointer-optimized, so each field is exactly one
/// pointer wide and `None` is the NULL the API expects for an unused stream.
#[repr(C)]
#[derive(Clone, Copy)]
struct CallbackFnsT {
    stream_a: Option<StreamCallback>,
    stream_b: Option<StreamCallback>,
    event: Option<EventCallback>,
}
const _: () = assert!(size_of::<CallbackFnsT>() == 24);

// ---------------------------------------------------------------------------
// The resolved API
// ---------------------------------------------------------------------------

/// The resolved SDRplay entry points, plus the handle they came from.
///
/// The [`NativeLibrary`] lives in this same struct, which is what keeps the
/// function pointers valid (see the [loader contract](super::loader), point 3).
/// One `Api` is built per process and cached in [`API`] forever.
struct Api {
    library: NativeLibrary,
    /// The version `sdrplay_api_ApiVersion` reported, for diagnostics.
    version: f32,
    close: unsafe extern "C" fn() -> SdrplayErr,
    lock_device_api: unsafe extern "C" fn() -> SdrplayErr,
    unlock_device_api: unsafe extern "C" fn() -> SdrplayErr,
    get_devices: unsafe extern "C" fn(*mut DeviceT, *mut c_uint, c_uint) -> SdrplayErr,
    select_device: unsafe extern "C" fn(*mut DeviceT) -> SdrplayErr,
    release_device: unsafe extern "C" fn(*mut DeviceT) -> SdrplayErr,
    get_error_string: unsafe extern "C" fn(SdrplayErr) -> *const c_char,
    /// Absent on some builds; only ever used to enrich an error message.
    get_last_error: Option<unsafe extern "C" fn(*mut DeviceT) -> *mut ErrorInfoT>,
    get_device_params: unsafe extern "C" fn(Handle, *mut *mut DeviceParamsT) -> SdrplayErr,
    init: unsafe extern "C" fn(Handle, *mut CallbackFnsT, *mut c_void) -> SdrplayErr,
    uninit: unsafe extern "C" fn(Handle) -> SdrplayErr,
    update: unsafe extern "C" fn(Handle, c_int, u32, u32) -> SdrplayErr,
    /// Absent on some builds; used to raise the service's log level when this
    /// crate is itself running at `TRACE`.
    debug_enable: Option<unsafe extern "C" fn(Handle, c_int) -> SdrplayErr>,
}

impl fmt::Debug for Api {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Api")
            .field("library", &self.library.resolved_name())
            .field("version", &self.version)
            .finish()
    }
}

impl Api {
    /// Find a usable SDRplay API: the installer's own copy first, then
    /// whatever the library search path turns up.
    ///
    /// The order matters and is the opposite of every other backend's. The
    /// SDRplay library and its background service are a **matched pair** —
    /// "if the dll half is a different version from the service half, the API
    /// will not function correctly" (spec v3.15 §6) — and a bare
    /// `sdrplay_api.dll` on `PATH` is very often a copy *bundled by some other
    /// SDR application*, which may be older than the service that is actually
    /// running. The vendor's own documented lookup is registry-first for
    /// exactly this reason, so this is:
    ///
    /// 1. `$SDRPLAY_API_DIR`, if the operator set it;
    /// 2. the directory the installer recorded for itself (Windows registry),
    ///    then the documented default;
    /// 3. the bare sonames in [`LIBRARY_CANDIDATES`].
    ///
    /// A copy that loads but fails the version check does **not** end the
    /// search: the next candidate is tried, and only if all of them fail is a
    /// single error raised listing every attempt. That is what stops a stale
    /// bundled DLL from masking the correct one.
    fn load() -> Result<Self> {
        let installed = library_search_paths();
        let mut failures = Vec::new();

        if !installed.is_empty() {
            match NativeLibrary::open_with_paths("sdrplay_api", &[], &installed)
                .and_then(Self::from_library)
            {
                Ok(api) => return Ok(api),
                Err(e) => failures.push(e.to_string()),
            }
        }
        match NativeLibrary::open("sdrplay_api", LIBRARY_CANDIDATES).and_then(Self::from_library) {
            Ok(api) => Ok(api),
            Err(e) => {
                failures.push(e.to_string());
                Err(TetraEarError::driver_missing(format!(
                    "sdrplay: no usable SDRplay API was found. Tried, in order: {}",
                    failures.join(" | ")
                )))
            }
        }
    }

    /// Resolve every entry point out of `library`, open the API once, and
    /// check the version against [`SUPPORTED_API_VERSIONS`].
    ///
    /// On any failure the API is closed again (when it had been opened) and
    /// `library` is dropped, which unmaps it — so a rejected candidate leaves
    /// nothing behind for the next one to trip over.
    fn from_library(library: NativeLibrary) -> Result<Self> {
        // SAFETY: every signature below is transcribed from the SDRplay API
        // v3.15 headers — `sdrplay_api.h` lines 206–229 for the declarations
        // and the `*_t` typedefs immediately above them. All are `extern "C"`
        // (`_SDRPLAY_DLL_QUALIFIER` expands to `__declspec(dllimport)` or
        // nothing and never changes the calling convention), return
        // `sdrplay_api_ErrT` (a 4-byte enum, hence `c_int`) except
        // `GetErrorString`/`GetLastError`, and take `HANDLE` (a `void *`),
        // `sdrplay_api_DeviceT *`, `unsigned int`, and the 4-byte
        // `ReasonForUpdate` enums declared here as `u32`. The `NativeLibrary`
        // is moved into the struct being built (it is the last field, so every
        // `symbol` call happens first), which keeps these pointers valid for
        // as long as they are reachable.
        let (open, api_version, api) = unsafe {
            let open =
                library.symbol::<unsafe extern "C" fn() -> SdrplayErr>("sdrplay_api_Open")?;
            let api_version = library
                .symbol::<unsafe extern "C" fn(*mut f32) -> SdrplayErr>("sdrplay_api_ApiVersion")?;
            let api = Self {
                version: 0.0,
                close: library.symbol("sdrplay_api_Close")?,
                lock_device_api: library.symbol("sdrplay_api_LockDeviceApi")?,
                unlock_device_api: library.symbol("sdrplay_api_UnlockDeviceApi")?,
                get_devices: library.symbol("sdrplay_api_GetDevices")?,
                select_device: library.symbol("sdrplay_api_SelectDevice")?,
                release_device: library.symbol("sdrplay_api_ReleaseDevice")?,
                get_error_string: library.symbol("sdrplay_api_GetErrorString")?,
                get_last_error: library.optional_symbol("sdrplay_api_GetLastError"),
                get_device_params: library.symbol("sdrplay_api_GetDeviceParams")?,
                init: library.symbol("sdrplay_api_Init")?,
                uninit: library.symbol("sdrplay_api_Uninit")?,
                update: library.symbol("sdrplay_api_Update")?,
                debug_enable: library.optional_symbol("sdrplay_api_DebugEnable"),
                library,
            };
            (open, api_version, api)
        };

        // SAFETY: `sdrplay_api_Open` takes no arguments and registers this
        // process with the SDRplay service. It runs exactly once per *accepted*
        // library: `API` caches the successful `Api` and never unloads it, and
        // a rejected candidate is closed again below before its library is
        // unmapped.
        let code = unsafe { open() };
        if code != SUCCESS {
            return Err(api.error("sdrplay_api_Open", code));
        }
        let resolved = api.library.resolved_name().to_owned();

        let mut version: f32 = 0.0;
        // SAFETY: `sdrplay_api_ApiVersion` writes exactly one `float` through
        // the out-pointer; a single local is the right destination.
        let code = unsafe { api_version(&raw mut version) };
        if code != SUCCESS {
            let err = api.error("sdrplay_api_ApiVersion", code);
            api.close_quietly();
            return Err(err);
        }
        if !is_supported_api_version(version) {
            api.close_quietly();
            return Err(TetraEarError::driver_missing(format!(
                "sdrplay: {resolved} reports API version {version:.2}, but this build \
                 transcribed the {} struct layout — refusing to use it rather than risk \
                 misreading the device parameter structures. Install SDRplay API {} (or see \
                 src/sdr/sdrplay.rs, \"API version policy\", for what to update).",
                supported_versions_text(),
                supported_versions_text(),
            )));
        }

        Ok(Self { version, ..api })
    }

    /// Unregister from the SDRplay service, ignoring the result.
    ///
    /// Only used on the `load` failure paths, where this process has called
    /// `sdrplay_api_Open` but is about to refuse to use the library — see the
    /// module docs for why `Close` is never called anywhere else.
    fn close_quietly(&self) {
        // SAFETY: `sdrplay_api_Close` takes no arguments and is the documented
        // counterpart of the `sdrplay_api_Open` this path already made. No
        // device has been selected and no function pointer from this library
        // is used afterwards, because `load` is returning an error.
        let code = unsafe { (self.close)() };
        if code != SUCCESS {
            tracing::debug!(code, "sdrplay_api_Close reported a failure");
        }
    }

    /// Map an SDRplay return code onto the crate error type.
    fn status(&self, operation: &str, code: SdrplayErr) -> Result<()> {
        if code == SUCCESS {
            return Ok(());
        }
        Err(self.error(operation, code))
    }

    /// Build the [`TetraEarError::Sdr`] for a failed SDRplay call.
    fn error(&self, operation: &str, code: SdrplayErr) -> TetraEarError {
        let mut message = format!(
            "sdrplay: {operation} failed: {} ({code})",
            self.error_text(code)
        );
        message.push_str(service_hint(code));
        error_of(code, message)
    }

    /// The API's own text for an error code.
    fn error_text(&self, code: SdrplayErr) -> String {
        // SAFETY: `sdrplay_api_GetErrorString` returns a pointer into a static
        // table that the API documents as neither owned by nor freeable by the
        // caller (spec v3.15 §3.9), so the borrow below cannot dangle while it
        // is copied into an owned `String`. A null return is tolerated.
        let text = unsafe {
            let raw = (self.get_error_string)(code);
            if raw.is_null() {
                None
            } else {
                Some(CStr::from_ptr(raw).to_string_lossy().into_owned())
            }
        };
        text.unwrap_or_else(|| format!("unknown sdrplay error {code}"))
    }

    /// The API's extended "last error" text for `device`, if available.
    fn last_error_text(&self, device: &mut DeviceT) -> Option<String> {
        let get_last_error = self.get_last_error?;
        // SAFETY: `device` is a live, selected device this source owns.
        // `sdrplay_api_GetLastError` returns a pointer to a static structure
        // the caller must not free (spec v3.15 §3.10); only its NUL-terminated
        // `message` field is read, and it is copied into an owned `String`
        // before this borrow ends.
        unsafe {
            let info = get_last_error(&raw mut *device);
            let info = info.as_ref()?;
            let message = CStr::from_ptr(info.message.as_ptr())
                .to_string_lossy()
                .into_owned();
            if message.trim().is_empty() {
                None
            } else {
                Some(message.trim().to_owned())
            }
        }
    }
}

/// Appended to the errors that in practice mean "the SDRplay service is not
/// there", which is by far the most common first-run failure.
const SERVICE_HINT: &str = " — the SDRplay API service is not responding. Install SDRplay's API \
     package and make sure its background service is running (Windows: the \
     \"SDRplay API Service\" in services.msc; Linux/macOS: sdrplay_apiService). \
     The service version must match the installed library.";

/// The error for a code of the SDRplay API. Without its background service the API is of no use,
/// which for the user is the same as not having installed it.
fn error_of(code: SdrplayErr, message: String) -> TetraEarError {
    match code {
        SERVICE_NOT_RESPONDING | INVALID_SERVICE_VERSION => TetraEarError::driver_missing(message),
        _ => TetraEarError::device(message),
    }
}

/// [`SERVICE_HINT`] for the codes that in practice mean "the service is not
/// there", and an empty string otherwise.
///
/// A free function rather than a method so it can be unit-tested without a
/// loaded `sdrplay_api` — [`Api::error`] needs the library, this does not.
#[must_use]
pub fn service_hint(code: c_int) -> &'static str {
    if matches!(code, SERVICE_NOT_RESPONDING | INVALID_SERVICE_VERSION) {
        SERVICE_HINT
    } else {
        ""
    }
}

/// Whether `version` is one this transcription was checked against.
#[must_use]
pub fn is_supported_api_version(version: f32) -> bool {
    SUPPORTED_API_VERSIONS
        .iter()
        .any(|want| (version - want).abs() < API_VERSION_EPSILON)
}

/// The supported versions, for error messages.
fn supported_versions_text() -> String {
    SUPPORTED_API_VERSIONS
        .iter()
        .map(|v| format!("{v:.2}"))
        .collect::<Vec<_>>()
        .join(" / ")
}

// ---------------------------------------------------------------------------
// Process-wide API handle
// ---------------------------------------------------------------------------

/// The one [`Api`] this process ever builds.
///
/// Cached rather than reloaded per call for the same soundness reason the
/// Airspy backend caches its own: `sdrplay_api_Open` must run exactly once
/// against a given mapping of the library, and the function pointers handed
/// out must not outlive that mapping. A failure is *not* cached, so an
/// operator who starts the service and retries enumeration picks it up.
static API: Mutex<Option<Arc<Api>>> = Mutex::new(None);

/// Serializes this process's use of `sdrplay_api_LockDeviceApi`.
///
/// That lock is *cross-process* and not reentrant, so two threads of this
/// process racing into it would at best serialize badly and at worst wedge.
/// The device-list/select sequence is short and rare, so a plain mutex around
/// the whole of it is the right shape.
static DEVICE_API_LOCK: Mutex<()> = Mutex::new(());

/// Get (loading on first use) the process-wide SDRplay API binding.
fn api() -> Result<Arc<Api>> {
    let mut slot = lock(&API);
    if let Some(api) = slot.as_ref() {
        return Ok(Arc::clone(api));
    }
    let api = Arc::new(Api::load()?);
    *slot = Some(Arc::clone(&api));
    tracing::debug!(
        library = api.library.resolved_name(),
        version = api.version,
        "SDRplay API ready"
    );
    Ok(api)
}

/// See [`driver_available`](super::driver_available).
pub(super) fn available() -> Result<()> {
    api().map(drop)
}

/// Lock a mutex, treating poisoning as "the data is still usable".
///
/// A panic in the stream callback can poison the queue lock; the queue is a
/// plain FIFO of samples with no invariant a partial push could break, so
/// refusing to look at it afterwards would turn a recoverable overrun into a
/// wedged radio. The panic itself is reported through [`RxContext::panicked`].
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Run `body` with the cross-process device API locked.
///
/// `sdrplay_api_UnlockDeviceApi` is always issued, including when `body`
/// fails, because leaving the API locked would block every SDRplay
/// application on the machine.
fn with_device_api_lock<T>(api: &Api, body: impl FnOnce() -> Result<T>) -> Result<T> {
    let _process_guard = lock(&DEVICE_API_LOCK);
    // SAFETY: `sdrplay_api_LockDeviceApi` takes no arguments; it is the
    // documented way to make GetDevices/SelectDevice atomic across processes
    // (spec v3.15 §3.4).
    let code = unsafe { (api.lock_device_api)() };
    api.status("sdrplay_api_LockDeviceApi", code)?;
    // From here the unlock is owned by a guard rather than by the code path:
    // this lock is held *across processes*, so leaking it — which an unwind
    // out of `body` would do — would wedge every SDRplay application on the
    // machine until this process exited.
    let _api_guard = DeviceApiGuard { api };

    body()
}

/// Releases `sdrplay_api_LockDeviceApi` on every exit from
/// [`with_device_api_lock`], including an unwind.
struct DeviceApiGuard<'a> {
    api: &'a Api,
}

impl Drop for DeviceApiGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: paired with the successful `sdrplay_api_LockDeviceApi` in
        // `with_device_api_lock`, which is the only place that constructs this
        // guard, and reached exactly once because `Drop` runs once.
        let code = unsafe { (self.api.unlock_device_api)() };
        if code != SUCCESS {
            tracing::warn!(code, "sdrplay_api_UnlockDeviceApi reported a failure");
        }
    }
}

/// Snapshot the device list.
fn get_devices(api: &Api) -> Result<Vec<DeviceT>> {
    let mut devices = [DeviceT::zeroed(); MAX_DEVICES];
    let mut count: c_uint = 0;
    // SAFETY: `devices` is an array of exactly `MAX_DEVICES` initialized
    // `sdrplay_api_DeviceT`, which is the maximum being declared, and `count`
    // is a single `unsigned int` out-parameter. `sdrplay_api_GetDevices`
    // writes at most `maxDevs` entries and the count of those it wrote.
    let code = unsafe {
        (api.get_devices)(
            devices.as_mut_ptr(),
            &raw mut count,
            c_uint::try_from(MAX_DEVICES).unwrap_or(c_uint::MAX),
        )
    };
    api.status("sdrplay_api_GetDevices", code)?;

    let found = usize::try_from(count).unwrap_or(0).min(MAX_DEVICES);
    Ok(devices[..found].to_vec())
}

// ---------------------------------------------------------------------------
// Pure helpers: model names, bandwidth, gain ladder, sample conversion
// ---------------------------------------------------------------------------

/// Human-readable model name for an `sdrplay_api_DeviceT::hwVer`.
///
/// The ids are the `SDRPLAY_RSP*_ID` defines in `sdrplay_api.h` lines 33–39;
/// note RSP1A is 255, not 5.
#[must_use]
pub fn model_name(hw_ver: u8) -> &'static str {
    match hw_ver {
        HW_VER_RSP1 => "SDRplay RSP1",
        HW_VER_RSP2 => "SDRplay RSP2",
        HW_VER_RSPDUO => "SDRplay RSPduo",
        HW_VER_RSPDX => "SDRplay RSPdx",
        HW_VER_RSP1B => "SDRplay RSP1B",
        HW_VER_RSPDX_R2 => "SDRplay RSPdx-R2",
        HW_VER_RSP1A => "SDRplay RSP1A",
        _ => "SDRplay RSP",
    }
}

/// Whether this model has a bias tee this backend can switch.
///
/// The API exposes `biasTEnable` for the RSP1A/RSP1B family, the RSP2, the
/// RSPduo, and the RSPdx. The original RSP1 has no bias tee and no API field.
#[must_use]
pub fn has_bias_tee(hw_ver: u8) -> bool {
    matches!(
        hw_ver,
        HW_VER_RSP1A | HW_VER_RSP1B | HW_VER_RSP2 | HW_VER_RSPDUO | HW_VER_RSPDX | HW_VER_RSPDX_R2
    )
}

/// An SDRplay antenna input selected through `--device-args antenna=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Antenna {
    /// The primary 50-ohm antenna input.
    A,
    /// The secondary 50-ohm antenna input.
    B,
    /// The RSPdx third 50-ohm antenna input.
    C,
    /// The RSP2 high-impedance AM input.
    Hiz,
}

/// SDRplay IF automatic-gain-control loop bandwidth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgcMode {
    /// Hold IF gain reduction at the selected value.
    Off,
    /// A 5 Hz loop for slowly changing signals.
    Hz5,
    /// The API default, a 50 Hz loop.
    Hz50,
    /// A 100 Hz loop for rapidly changing signals.
    Hz100,
}

impl AgcMode {
    const fn api_value(self) -> c_int {
        match self {
            Self::Off => AGC_DISABLE,
            Self::Hz100 => AGC_100HZ,
            Self::Hz50 => AGC_50HZ,
            Self::Hz5 => AGC_5HZ,
        }
    }

    const fn enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Parsed SDRplay-specific front-end controls.
///
/// This is deliberately separate from [`DeviceArgs`]: the latter is a generic
/// transport container, while these options have model, band, and interaction
/// rules that must be checked before the selected device is mutated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct FrontEndOptions {
    antenna: Option<Antenna>,
    hdr: Option<bool>,
    hdr_bw: Option<c_int>,
    rf_notch: Option<bool>,
    dab_notch: Option<bool>,
    bias_t: Option<bool>,
    lna_state: Option<u8>,
    if_gr: Option<i32>,
    agc: Option<AgcMode>,
    agc_setpoint_dbfs: Option<i32>,
}

impl FrontEndOptions {
    /// Parse the SDRplay subset of a `--device-args` list.
    fn parse(args: &DeviceArgs) -> Result<Self> {
        for (key, _) in args.iter() {
            if !matches!(
                key,
                "serial"
                    | "antenna"
                    | "hdr"
                    | "hdr_bw"
                    | "rf_notch"
                    | "dab_notch"
                    | "bias_t"
                    | "lna_state"
                    | "if_gr"
                    | "agc"
                    | "agc_setpoint"
                    | "decimation"
            ) {
                return Err(TetraEarError::invalid(format!(
                    "sdrplay: unknown device argument {key:?}"
                )));
            }
        }
        if args.contains("decimation") {
            return Err(TetraEarError::unsupported(
                "sdrplay: decimation is not supported; its effective rate and analog-bandwidth rules are not yet modelled"
                    .to_owned(),
            ));
        }
        let antenna = match args.get("antenna") {
            None => None,
            Some(value) => Some(match value.to_ascii_lowercase().as_str() {
                "a" => Antenna::A,
                "b" => Antenna::B,
                "c" => Antenna::C,
                "hiz" | "hi-z" => Antenna::Hiz,
                _ => {
                    return Err(TetraEarError::invalid(format!(
                        "sdrplay: antenna={value:?} must be A, B, C, or hiz"
                    )));
                }
            }),
        };
        let hdr_bw = match args.get("hdr_bw") {
            None => None,
            Some("200") => Some(0),
            Some("500") => Some(1),
            Some("1200") => Some(2),
            Some("1700") => Some(3),
            Some(value) => {
                return Err(TetraEarError::invalid(format!(
                    "sdrplay: hdr_bw={value:?} must be 200, 500, 1200, or 1700 kHz"
                )));
            }
        };
        let agc = match args.get("agc") {
            None => None,
            Some(value) => Some(match value.to_ascii_lowercase().as_str() {
                "off" => AgcMode::Off,
                "5hz" => AgcMode::Hz5,
                "50hz" => AgcMode::Hz50,
                "100hz" => AgcMode::Hz100,
                _ => {
                    return Err(TetraEarError::invalid(format!(
                        "sdrplay: agc={value:?} must be off, 5hz, 50hz, or 100hz"
                    )));
                }
            }),
        };
        let options = Self {
            antenna,
            hdr: args.parse_flag("hdr")?,
            hdr_bw,
            rf_notch: args.parse_flag("rf_notch")?,
            dab_notch: args.parse_flag("dab_notch")?,
            bias_t: args.parse_flag("bias_t")?,
            lna_state: args.parse_value("lna_state")?,
            if_gr: args.parse_value("if_gr")?,
            agc,
            agc_setpoint_dbfs: args.parse_value("agc_setpoint")?,
        };
        if options
            .if_gr
            .is_some_and(|value| !(MIN_GAIN_REDUCTION_DB..=MAX_GAIN_REDUCTION_DB).contains(&value))
        {
            return Err(TetraEarError::invalid(format!(
                "sdrplay: if_gr must be {MIN_GAIN_REDUCTION_DB}..={MAX_GAIN_REDUCTION_DB} dB"
            )));
        }
        if options.if_gr.is_some() && options.agc.is_some_and(AgcMode::enabled) {
            return Err(TetraEarError::invalid(
                "sdrplay: if_gr requires agc=off (IF gain cannot be manual while AGC is enabled)"
                    .to_owned(),
            ));
        }
        if options.agc == Some(AgcMode::Off) && options.agc_setpoint_dbfs.is_some() {
            return Err(TetraEarError::invalid(
                "sdrplay: agc_setpoint requires an enabled AGC mode",
            ));
        }
        Ok(options)
    }

    fn agc_for_gain(self, requested_auto: bool) -> AgcMode {
        if self.if_gr.is_some() {
            AgcMode::Off
        } else {
            self.agc.unwrap_or(if requested_auto {
                AgcMode::Hz50
            } else {
                AgcMode::Off
            })
        }
    }

    const fn hdr_active_at(self, rf_hz: u64) -> bool {
        matches!(self.hdr, Some(true)) && is_hdr_center_frequency(rf_hz)
    }

    /// Validate model-, band-, and rate-dependent controls without a device.
    fn validate(self, hw_ver: u8, rf_hz: u64, rate_hz: u32) -> Result<()> {
        if let Some(lna_state) = self.lna_state {
            let count = front_end_lna_gr_table(hw_ver, rf_hz, self).len();
            if usize::from(lna_state) >= count {
                return Err(TetraEarError::invalid(format!(
                    "sdrplay: lna_state={lna_state} is invalid for {} at {rf_hz} Hz (valid states: 0..{})",
                    model_name(hw_ver),
                    count.saturating_sub(1)
                )));
            }
        }
        match self.antenna {
            Some(Antenna::A | Antenna::B) if matches!(hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2) => {}
            Some(Antenna::C)
                if matches!(hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2) && rf_hz <= 200_000_000 => {}
            Some(Antenna::C) if matches!(hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2) => {
                return Err(TetraEarError::unsupported(
                    "sdrplay: antenna=C is limited to 200 MHz on the RSPdx family",
                ));
            }
            Some(Antenna::A | Antenna::B) if hw_ver == HW_VER_RSP2 => {}
            Some(Antenna::Hiz) if hw_ver == HW_VER_RSP2 && rf_hz < 30_000_000 => {}
            Some(Antenna::Hiz) if hw_ver == HW_VER_RSP2 => {
                return Err(TetraEarError::unsupported(
                    "sdrplay: antenna=hiz is only valid below 30 MHz on the RSP2",
                ));
            }
            Some(antenna) => {
                return Err(TetraEarError::unsupported(format!(
                    "sdrplay: antenna={antenna:?} is not supported by {}",
                    model_name(hw_ver)
                )));
            }
            None => {}
        }
        if self.hdr.is_some() || self.hdr_bw.is_some() {
            if !matches!(hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2) {
                return Err(super::unsupported(
                    Backend::SdrPlay,
                    &format!("HDR mode on {}", model_name(hw_ver)),
                ));
            }
            if self.hdr == Some(true) && rf_hz < 2_000_000 && !is_hdr_center_frequency(rf_hz) {
                return Err(TetraEarError::unsupported(format!(
                    "sdrplay: HDR requires one of the fixed centres 135, 175, 220, 250, 340, 475, 516, 875, 1125, or 1900 kHz (got {rf_hz} Hz)"
                )));
            }
            if self.hdr_active_at(rf_hz) && rate_hz != DEFAULT_SAMPLE_RATE_HZ {
                return Err(TetraEarError::unsupported(format!(
                    "sdrplay: HDR currently delivers only {DEFAULT_SAMPLE_RATE_HZ} samples/s; \
                     requested {rate_hz} samples/s has no verified SDRplay LIF plan"
                )));
            }
        }
        if self.bias_t.is_some() && !has_bias_tee(hw_ver) {
            return Err(super::unsupported(
                Backend::SdrPlay,
                &format!("bias tee ({} has none)", model_name(hw_ver)),
            ));
        }
        if self.rf_notch.is_some()
            && !matches!(
                hw_ver,
                HW_VER_RSP1A
                    | HW_VER_RSP1B
                    | HW_VER_RSP2
                    | HW_VER_RSPDUO
                    | HW_VER_RSPDX
                    | HW_VER_RSPDX_R2
            )
        {
            return Err(super::unsupported(
                Backend::SdrPlay,
                &format!("RF notch on {}", model_name(hw_ver)),
            ));
        }
        if self.dab_notch.is_some()
            && !matches!(
                hw_ver,
                HW_VER_RSP1A | HW_VER_RSP1B | HW_VER_RSPDUO | HW_VER_RSPDX | HW_VER_RSPDX_R2
            )
        {
            return Err(super::unsupported(
                Backend::SdrPlay,
                &format!("DAB notch on {}", model_name(hw_ver)),
            ));
        }
        if let Some(setpoint) = self.agc_setpoint_dbfs {
            let (min, max) = agc_setpoint_bounds(rate_hz);
            if !(min..=max).contains(&setpoint) {
                return Err(TetraEarError::invalid(format!(
                    "sdrplay: agc_setpoint={setpoint} dBfs is invalid at {rate_hz} Hz (valid: {min}..={max})"
                )));
            }
        }
        Ok(())
    }
}

/// The valid AGC setpoint interval at an ADC sample rate (API v3.15 section 2.5.3).
#[must_use]
const fn agc_setpoint_bounds(rate_hz: u32) -> (i32, i32) {
    if rate_hz < 8_064_000 {
        (-72, -20)
    } else if rate_hz <= 9_216_000 {
        (-60, -20)
    } else {
        (-48, -20)
    }
}

/// Whether `rf_hz` is one of SDRplay API v3.15 section 3.15's HDR centres.
/// HDR is a fixed low-frequency receiver path rather than a general-purpose
/// tuner mode, so accepting an arbitrary frequency below 2 MHz would leave a
/// source reporting a frequency the hardware did not actually select.
const fn is_hdr_center_frequency(rf_hz: u64) -> bool {
    matches!(
        rf_hz,
        135_000
            | 175_000
            | 220_000
            | 250_000
            | 340_000
            | 475_000
            | 516_000
            | 875_000
            | 1_125_000
            | 1_900_000
    )
}

/// Hardware parameters which produce one requested complex output rate.
///
/// SDRplay API v3.15 section 3.15 documents that 6 MS/s / 1.620 MHz IF /
/// 600 kHz bandwidth enables its LIF down-converter. Its fixed divide-by-three
/// output is therefore 2 MS/s, which is the only HDR delivery rate this seam
/// currently models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DeliveryPlan {
    adc_rate_hz: u32,
    if_type: c_int,
    bandwidth_khz: u32,
}

impl DeliveryPlan {
    fn normal(output_rate_hz: u32) -> Self {
        Self {
            adc_rate_hz: output_rate_hz,
            if_type: IF_ZERO,
            bandwidth_khz: bandwidth_for_sample_rate(output_rate_hz),
        }
    }

    const fn hdr() -> Self {
        Self {
            adc_rate_hz: HDR_ADC_SAMPLE_RATE_HZ,
            if_type: IF_1_620,
            bandwidth_khz: HDR_ANALOG_BANDWIDTH_KHZ,
        }
    }
}

/// Return a vendor-supported physical path for one seam output rate.
fn delivery_plan(output_rate_hz: u32, hdr_active: bool) -> Result<DeliveryPlan> {
    if !hdr_active {
        return Ok(DeliveryPlan::normal(output_rate_hz));
    }
    if output_rate_hz == DEFAULT_SAMPLE_RATE_HZ {
        return Ok(DeliveryPlan::hdr());
    }
    Err(TetraEarError::unsupported(format!(
        "sdrplay: HDR currently delivers only {DEFAULT_SAMPLE_RATE_HZ} samples/s; \
         requested {output_rate_hz} samples/s has no verified SDRplay LIF plan"
    )))
}

/// Pick an initial tune that is valid for a frequency-restricted input path.
/// The runner normally applies the user's requested frequency immediately
/// after open, but opening must also be safe for direct `SdrBackend` callers.
fn initial_center_frequency(hw_ver: u8, front_end: FrontEndOptions) -> u64 {
    if matches!(hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2) && front_end.antenna == Some(Antenna::C) {
        100_000_000
    } else if hw_ver == HW_VER_RSP2 && front_end.antenna == Some(Antenna::Hiz) {
        1_000_000
    } else {
        DEFAULT_CENTER_FREQ_HZ
    }
}

/// The largest standard `sdrplay_api_Bw_MHzT` that fits inside `rate_hz`.
///
/// Zero-IF puts the whole sample rate across the complex baseband, so the
/// analog filter may be as wide as the rate itself; anything wider would alias.
/// Returns kHz, which is exactly how the enum spells its values
/// (`sdrplay_api_BW_1_536 == 1536`). At the default 2 MS/s the answer is
/// 1.536 MHz.
#[must_use]
pub fn bandwidth_for_sample_rate(rate_hz: u32) -> u32 {
    let rate_khz = rate_hz / 1_000;
    BANDWIDTHS_KHZ
        .iter()
        .copied()
        .rfind(|bw| *bw <= rate_khz)
        .unwrap_or(BANDWIDTHS_KHZ[0])
}

/// LNA gain reduction, in dB, per `LNAstate`, for `hw_ver` at `rf_hz`.
///
/// Transcribed from SDRplay API Specification v3.15 §5 "Gain Reduction
/// Tables". [`front_end_lna_gr_table`] additionally selects the RSP2 Hi-Z
/// and RSPdx HDR rows when those device arguments choose their matching path.
///
/// One known conservatism, and it is below the band this application cares
/// about: for the RSPdx the spec's sub-60 MHz rows have 19/20/25 entries,
/// which are the vendor's `RSPDX_NUM_LNA_STATES_AMPORT2_*` counts rather than
/// the 28 of `RSPDX_NUM_LNA_STATES`. Those shorter rows are used for every
/// antenna, so on antenna A/B below 60 MHz some RF attenuation goes unused.
/// That is the safe direction — a shorter table can never name an `LNAstate`
/// the API would reject with `sdrplay_api_OutOfRange` — and TETRA is at
/// 380–430 MHz, where the tables are unambiguous.
///
/// An unrecognized model falls back to the single always-valid state 0, which
/// costs range but likewise can never be rejected.
#[must_use]
pub fn lna_gr_table(hw_ver: u8, rf_hz: u64) -> &'static [u8] {
    const RSP1_LOW: &[u8] = &[0, 24, 19, 43];
    const RSP1_UHF: &[u8] = &[0, 7, 19, 26];
    const RSP1_LBAND: &[u8] = &[0, 5, 19, 24];

    const RSP1A_AM: &[u8] = &[0, 6, 12, 18, 37, 42, 61];
    const RSP1A_VHF: &[u8] = &[0, 6, 12, 18, 20, 26, 32, 38, 57, 62];
    const RSP1A_UHF: &[u8] = &[0, 7, 13, 19, 20, 27, 33, 39, 45, 64];
    const RSP1A_LBAND: &[u8] = &[0, 6, 12, 20, 26, 32, 38, 43, 62];

    const RSP2_LOW: &[u8] = &[0, 10, 15, 21, 24, 34, 39, 45, 64];
    const RSP2_UHF: &[u8] = &[0, 7, 10, 17, 22, 41];
    const RSP2_LBAND: &[u8] = &[0, 5, 21, 15, 15, 34];

    const RSPDX_0_12: &[u8] = &[
        0, 3, 6, 9, 12, 15, 24, 27, 30, 33, 36, 39, 42, 45, 48, 51, 54, 57, 60,
    ];
    const RSPDX_12_50: &[u8] = &[
        0, 3, 6, 9, 12, 15, 18, 24, 27, 30, 33, 36, 39, 42, 45, 48, 51, 54, 57, 60,
    ];
    const RSPDX_50_60: &[u8] = &[
        0, 3, 6, 9, 12, 20, 23, 26, 29, 32, 35, 38, 44, 47, 50, 53, 56, 59, 62, 65, 68, 71, 74, 77,
        80,
    ];
    const RSPDX_60_250: &[u8] = &[
        0, 3, 6, 9, 12, 15, 24, 27, 30, 33, 36, 39, 42, 45, 48, 51, 54, 57, 60, 63, 66, 69, 72, 75,
        78, 81, 84,
    ];
    const RSPDX_250_420: &[u8] = &[
        0, 3, 6, 9, 12, 15, 18, 24, 27, 30, 33, 36, 39, 42, 45, 48, 51, 54, 57, 60, 63, 66, 69, 72,
        75, 78, 81, 84,
    ];
    const RSPDX_420_1000: &[u8] = &[
        0, 7, 10, 13, 16, 19, 22, 25, 31, 34, 37, 40, 43, 46, 49, 52, 55, 58, 61, 64, 67,
    ];
    const RSPDX_LBAND: &[u8] = &[
        0, 5, 8, 11, 14, 17, 20, 32, 35, 38, 41, 44, 47, 50, 53, 56, 59, 62, 65,
    ];

    /// Fallback for a model this build has no table for.
    const UNKNOWN: &[u8] = &[0];

    let mhz = rf_hz / 1_000_000;
    match hw_ver {
        HW_VER_RSP1 => match mhz {
            0..420 => RSP1_LOW,
            420..1000 => RSP1_UHF,
            _ => RSP1_LBAND,
        },
        // The RSP1A and the RSPduo (non-HiZ ports) share one table.
        HW_VER_RSP1A | HW_VER_RSPDUO => match mhz {
            0..60 => RSP1A_AM,
            60..420 => RSP1A_VHF,
            420..1000 => RSP1A_UHF,
            _ => RSP1A_LBAND,
        },
        // The RSP1B differs from the RSP1A only in where the AM band ends.
        HW_VER_RSP1B => match mhz {
            0..50 => RSP1A_AM,
            50..420 => RSP1A_VHF,
            420..1000 => RSP1A_UHF,
            _ => RSP1A_LBAND,
        },
        HW_VER_RSP2 => match mhz {
            0..420 => RSP2_LOW,
            420..1000 => RSP2_UHF,
            _ => RSP2_LBAND,
        },
        HW_VER_RSPDX | HW_VER_RSPDX_R2 => match mhz {
            0..12 => RSPDX_0_12,
            12..50 => RSPDX_12_50,
            50..60 => RSPDX_50_60,
            60..250 => RSPDX_60_250,
            250..420 => RSPDX_250_420,
            420..1000 => RSPDX_420_1000,
            _ => RSPDX_LBAND,
        },
        _ => UNKNOWN,
    }
}

/// LNA table selected by the requested RSP-specific input path.
fn front_end_lna_gr_table(hw_ver: u8, rf_hz: u64, front_end: FrontEndOptions) -> &'static [u8] {
    const RSP2_HIZ: &[u8] = &[0, 6, 12, 18, 37];
    const RSPDX_HDR: &[u8] = &[
        0, 3, 6, 9, 12, 15, 18, 21, 24, 25, 27, 30, 33, 36, 39, 42, 45, 48, 51, 54, 57, 60,
    ];
    if hw_ver == HW_VER_RSP2 && front_end.antenna == Some(Antenna::Hiz) {
        RSP2_HIZ
    } else if matches!(hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2)
        && front_end.hdr == Some(true)
        && is_hdr_center_frequency(rf_hz)
    {
        RSPDX_HDR
    } else {
        lna_gr_table(hw_ver, rf_hz)
    }
}

/// One rung of the gain ladder: the `(LNAstate, gRdB)` the hardware is given,
/// and the total gain reduction it produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GainStep {
    /// `sdrplay_api_GainT::LNAstate`.
    pub lna_state: u8,
    /// `sdrplay_api_GainT::gRdB`, always within `20..=59`.
    pub g_rdb: i32,
    /// `lna_gr + g_rdb`, in dB. Strictly decreasing along the ladder.
    pub total_gr_db: i32,
}

/// Build the gain ladder for an LNA gain-reduction `table`.
///
/// One rung per achievable dB of *total* gain reduction, ordered from the
/// least gain (rung 0, maximum reduction) to the most (the last rung), so the
/// index is monotonic in gain — which is what [`Gain::Db`] carries. Within a
/// rung the **lowest** LNA state that keeps `gRdB` inside `20..=59` is chosen,
/// i.e. IF gain is given up before RF gain, which favours noise figure.
///
/// "Achievable" is load-bearing: a total no `(LNAstate, gRdB)` pair can reach
/// is skipped rather than approximated, so the ladder is strictly monotonic
/// but not necessarily contiguous. Every table the spec publishes *is*
/// contiguous, because none has an LNA step wider than the 39 dB `gRdB` spans.
///
/// The result is never empty: every published table starts at an LNA state of
/// 0 dB, so a total reduction of exactly [`MIN_GAIN_REDUCTION_DB`] is always
/// achievable, and an empty table degenerates to that single rung.
#[must_use]
pub fn gain_ladder(table: &[u8]) -> Vec<GainStep> {
    if table.is_empty() {
        return vec![GainStep {
            lna_state: 0,
            g_rdb: MIN_GAIN_REDUCTION_DB,
            total_gr_db: MIN_GAIN_REDUCTION_DB,
        }];
    }

    // Candidates ordered by LNA reduction ascending, ties by state index, so
    // "the first that fits" is "the least RF attenuation that fits".
    let mut candidates: Vec<(u8, i32)> = table
        .iter()
        .enumerate()
        .filter_map(|(state, gr)| {
            u8::try_from(state)
                .ok()
                .map(|state| (state, i32::from(*gr)))
        })
        .collect();
    candidates.sort_by_key(|(state, gr)| (*gr, *state));

    let min_lna = candidates.iter().map(|(_, gr)| *gr).min().unwrap_or(0);
    let max_lna = candidates.iter().map(|(_, gr)| *gr).max().unwrap_or(0);
    let min_total = min_lna + MIN_GAIN_REDUCTION_DB;
    let max_total = max_lna + MAX_GAIN_REDUCTION_DB;

    let mut ladder: Vec<GainStep> = (min_total..=max_total)
        .filter_map(|total| {
            candidates
                .iter()
                .find(|(_, lna_gr)| {
                    let g = total - lna_gr;
                    (MIN_GAIN_REDUCTION_DB..=MAX_GAIN_REDUCTION_DB).contains(&g)
                })
                .map(|(state, lna_gr)| GainStep {
                    lna_state: *state,
                    g_rdb: total - lna_gr,
                    total_gr_db: total,
                })
        })
        .collect();
    // Least gain first: the ladder index must rise with gain.
    ladder.reverse();
    ladder
}

/// Clamp a [`Gain::Db`] request onto a ladder index.
///
/// A clamped identity, rounding half away from zero, exactly as
/// [`GainSupport::nearest_db`] does for the `0..=len-1` range this backend
/// advertises — the two must agree or [`SdrSource::gain`] would lie. `NaN`
/// maps to rung 0, the least-gain end, which is the safe direction for a front
/// end.
#[must_use]
pub fn gain_index_from_db(db: f32, ladder_len: usize) -> usize {
    let last = ladder_len.saturating_sub(1);
    if db.is_nan() {
        return 0;
    }
    let max = last as f32;
    let clamped = db.clamp(0.0, max).round();
    let index = clamped as usize;
    index.min(last)
}

/// The rung a freshly opened source starts on: the middle of the ladder.
///
/// Some RF attenuation, which is the right starting point in a band as busy as
/// 380–430 MHz, with the AGC then free to move `gRdB` either way.
#[must_use]
pub fn default_gain_index(ladder_len: usize) -> usize {
    ladder_len.saturating_sub(1) / 2
}

/// How many samples the API lost between two stream callbacks.
///
/// `sdrplay_api_StreamCbParamsT::firstSampleNum` is a free-running sample
/// counter, so the next block should begin exactly where the previous one
/// ended. A forward jump is upstream loss (dropped USB packets). A *backward*
/// jump means the counter was reset rather than that time ran backwards, so it
/// is reported as zero rather than as four billion lost samples — the
/// half-range test is what distinguishes the two under `u32` wraparound.
#[must_use]
pub fn dropped_between(previous_first: u32, previous_count: u32, first: u32) -> u32 {
    let expected = previous_first.wrapping_add(previous_count);
    let gap = first.wrapping_sub(expected);
    if gap > u32::MAX / 2 { 0 } else { gap }
}

/// Convert a block of **de-interleaved** 16-bit IQ to normalized
/// `Complex<f32>`.
///
/// The SDRplay stream callback hands over `xi` and `xq` as two separate
/// arrays, which is why [`samples::cs16_slice_to_complex`](super::samples) —
/// which expects one interleaved slice — cannot be reused. The scaling is
/// identical: Q15, `x / 32768.0`, the same as [`SampleFormat::Cs16`].
///
/// Writes `min(xi.len(), xq.len(), out.len())` samples and returns that count.
#[must_use]
pub fn deinterleaved_to_complex(xi: &[i16], xq: &[i16], out: &mut [Complex<f32>]) -> usize {
    let n = xi.len().min(xq.len()).min(out.len());
    for (dst, (i, q)) in out[..n].iter_mut().zip(xi[..n].iter().zip(&xq[..n])) {
        *dst = Complex::new(f32::from(*i) * SAMPLE_SCALE, f32::from(*q) * SAMPLE_SCALE);
    }
    n
}

/// RX queue depth for `rate_hz`, in complex samples.
///
/// [`QUEUE_DEPTH_MS`] of signal, clamped to
/// `MIN_QUEUE_SAMPLES..=MAX_QUEUE_SAMPLES`.
#[must_use]
pub fn queue_capacity_samples(rate_hz: u32) -> usize {
    let by_time = u64::from(rate_hz) * u64::from(QUEUE_DEPTH_MS) / 1_000;
    usize::try_from(by_time)
        .unwrap_or(MAX_QUEUE_SAMPLES)
        .clamp(MIN_QUEUE_SAMPLES, MAX_QUEUE_SAMPLES)
}

// ---------------------------------------------------------------------------
// RX queue and callback context
// ---------------------------------------------------------------------------

/// The bounded FIFO the stream callback fills and [`read`](SdrSource::read)
/// drains.
struct RxQueue {
    /// Converted, normalized samples awaiting a consumer.
    samples: VecDeque<Complex<f32>>,
    /// Preallocated staging buffer for [`deinterleaved_to_complex`], so the
    /// callback never allocates.
    scratch: Vec<Complex<f32>>,
    /// Where samples are missing among them.
    gaps: Gaps,
    /// Maximum `samples.len()`; never above `samples.capacity()`.
    limit: usize,
}

/// State shared between the API's streaming thread, its event thread, and the
/// consumer.
///
/// Lives in an `Arc` whose address is what the API is handed as `cbContext`,
/// so the allocation is stable for the whole life of the stream.
struct RxContext {
    queue: Mutex<RxQueue>,
    /// Signalled after every push, so a blocked reader wakes promptly.
    ready: Condvar,
    /// Complex samples discarded because the FIFO was full, since the last
    /// report. Reported by the *consumer*, never logged from the callback.
    overrun_dropped: AtomicU64,
    /// Samples the API itself lost upstream, detected from `firstSampleNum`.
    upstream_dropped: AtomicU64,
    /// Upstream loss inside the start-up window; see [`STARTUP_GRACE_DIVISOR`].
    startup_dropped: AtomicU64,
    /// Loss across a block the API flagged `grChanged` / `rfChanged` /
    /// `fsChanged`, which is expected but is still counted rather than hidden.
    param_change_dropped: AtomicU64,
    /// Blocks refused because `numSamples` exceeded [`MAX_CALLBACK_SAMPLES`].
    oversized_blocks: AtomicU64,
    /// Samples delivered since [`prepare`](Self::prepare), for that window.
    delivered: AtomicU64,
    /// Width of the start-up window, in samples; set by
    /// [`prepare`](Self::prepare) from the sample rate.
    startup_grace: AtomicU64,
    /// Previous block's `firstSampleNum`, for [`dropped_between`].
    previous_first: AtomicU32,
    /// Previous block's `numSamples`.
    previous_count: AtomicU32,
    /// Whether [`previous_first`](Self::previous_first) is meaningful yet.
    sequence_valid: AtomicBool,
    /// Set when a callback caught an unwind; makes the stream terminal.
    panicked: AtomicBool,
    /// Set by `sdrplay_api_DeviceRemoved` / `_DeviceFailure`.
    device_lost: AtomicBool,
    /// A `sdrplay_api_PowerOverloadChange` awaiting acknowledgement.
    overload_pending: AtomicBool,
    /// Whether the pending overload was "detected" (as opposed to "corrected").
    overload_detected: AtomicBool,
    /// Which tuner the pending overload came from, for the acknowledgement.
    overload_tuner: AtomicI32,
    /// A `sdrplay_api_GainChange` the consumer has not logged yet.
    gain_event: AtomicBool,
    /// Latest `gRdB` reported by a gain-change event.
    event_g_rdb: AtomicU32,
    /// Latest `lnaGRdB` reported by a gain-change event.
    event_lna_g_rdb: AtomicU32,
    /// Latest system gain reported by a gain-change event, as `f64` bits.
    event_system_gain_bits: AtomicU64,
}

impl RxContext {
    /// An idle context: no capacity, nothing queued.
    fn empty() -> Self {
        Self {
            queue: Mutex::new(RxQueue {
                samples: VecDeque::new(),
                scratch: Vec::new(),
                gaps: Gaps::default(),
                limit: 0,
            }),
            ready: Condvar::new(),
            overrun_dropped: AtomicU64::new(0),
            upstream_dropped: AtomicU64::new(0),
            startup_dropped: AtomicU64::new(0),
            param_change_dropped: AtomicU64::new(0),
            oversized_blocks: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
            startup_grace: AtomicU64::new(0),
            previous_first: AtomicU32::new(0),
            previous_count: AtomicU32::new(0),
            sequence_valid: AtomicBool::new(false),
            panicked: AtomicBool::new(false),
            device_lost: AtomicBool::new(false),
            overload_pending: AtomicBool::new(false),
            overload_detected: AtomicBool::new(false),
            overload_tuner: AtomicI32::new(TUNER_A),
            gain_event: AtomicBool::new(false),
            event_g_rdb: AtomicU32::new(0),
            event_lna_g_rdb: AtomicU32::new(0),
            event_system_gain_bits: AtomicU64::new(0),
        }
    }

    /// Size the queue for `rate_hz` and clear every trace of a previous stream.
    ///
    /// Called from [`start_stream`](SdrSource::start_stream) *before*
    /// `sdrplay_api_Init`, so all the allocation happens on the caller's
    /// thread and never on the API's.
    fn prepare(&self, rate_hz: u32) {
        let limit = queue_capacity_samples(rate_hz);
        let mut queue = lock(&self.queue);
        queue.samples.clear();
        queue.samples.reserve(limit);
        queue.limit = limit;
        queue.gaps.prepare();
        queue.scratch.clear();
        queue
            .scratch
            .resize(RX_SCRATCH_SAMPLES, Complex::new(0.0, 0.0));
        drop(queue);
        self.overrun_dropped.store(0, Ordering::Relaxed);
        self.upstream_dropped.store(0, Ordering::Relaxed);
        self.startup_dropped.store(0, Ordering::Relaxed);
        self.param_change_dropped.store(0, Ordering::Relaxed);
        self.oversized_blocks.store(0, Ordering::Relaxed);
        self.delivered.store(0, Ordering::Relaxed);
        self.startup_grace.store(
            u64::from(rate_hz) / STARTUP_GRACE_DIVISOR,
            Ordering::Relaxed,
        );
        self.sequence_valid.store(false, Ordering::Relaxed);
        self.device_lost.store(false, Ordering::Release);
        self.overload_pending.store(false, Ordering::Relaxed);
        self.gain_event.store(false, Ordering::Relaxed);
        self.panicked.store(false, Ordering::Release);
    }

    /// Push one stream callback's block, dropping any tail that does not fit.
    ///
    /// Allocation-free and lock-bounded: the only lock taken is the queue's,
    /// and it is held for a bounded memcpy.
    fn push(&self, xi: &[i16], xq: &[i16], first_sample_num: u32, reset: bool, retuned: bool) {
        let offered = xi.len().min(xq.len());
        let mut missing = 0;

        if reset {
            // "Local buffering should be reset" (spec v3.15 §3.21): the API
            // re-initialised underneath us, so anything queued predates a
            // discontinuity and is worse than useless.
            let mut queue = lock(&self.queue);
            let waiting = queue.samples.len();
            queue.gaps.discard(waiting);
            queue.samples.clear();
            drop(queue);
            self.sequence_valid.store(false, Ordering::Relaxed);
        } else if self.sequence_valid.load(Ordering::Relaxed) {
            let lost = dropped_between(
                self.previous_first.load(Ordering::Relaxed),
                self.previous_count.load(Ordering::Relaxed),
                first_sample_num,
            );
            if lost > 0 {
                // The gap is always *measured*; only where it is filed
                // depends on context, so nothing is silently discarded. With
                // `sdrplay_api_AGC_50HZ` running, `grChanged` can fire many
                // times a second, and treating those blocks as "not a
                // discontinuity at all" would let real USB loss hide behind
                // every AGC step.
                let settling = self.delivered.load(Ordering::Relaxed)
                    < self.startup_grace.load(Ordering::Relaxed);
                let counter = if settling {
                    &self.startup_dropped
                } else if retuned {
                    &self.param_change_dropped
                } else {
                    &self.upstream_dropped
                };
                counter.fetch_add(u64::from(lost), Ordering::Relaxed);
                // Whatever the reason, the samples are not there.
                missing = u64::from(lost);
            }
        }
        self.delivered.fetch_add(
            u64::try_from(offered).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
        self.previous_first
            .store(first_sample_num, Ordering::Relaxed);
        self.previous_count.store(
            u32::try_from(offered).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        self.sequence_valid.store(true, Ordering::Relaxed);

        let mut queue = lock(&self.queue);
        // Destructured so the FIFO and the staging buffer can be borrowed at
        // once.
        let RxQueue {
            samples: queued,
            scratch,
            gaps,
            limit,
        } = &mut *queue;
        gaps.mark(queued.len(), missing);

        let room = limit.saturating_sub(queued.len());
        let accepted = room.min(offered);
        let mut done = 0;
        while done < accepted {
            // Convert in scratch-sized passes: no allocation, any block size,
            // and the normalization stays in one shared helper.
            let take = (accepted - done).min(scratch.len());
            let end = done + take;
            let converted = deinterleaved_to_complex(&xi[done..end], &xq[done..end], scratch);
            // Never reallocates: `limit <= queued.capacity()` after `prepare`.
            queued.extend(scratch[..converted].iter().copied());
            done = end;
        }
        let overrun = (offered - accepted) as u64;
        gaps.mark(queued.len(), overrun);
        drop(queue);

        self.overrun_dropped.fetch_add(overrun, Ordering::Relaxed);
        self.ready.notify_one();
    }

    /// Log and clear the two drop counters, if anything was lost.
    fn report_drops(&self, device: &DeviceInfo) {
        let overrun = self.overrun_dropped.swap(0, Ordering::Relaxed);
        if overrun > 0 {
            tracing::warn!(
                device = %device,
                dropped_samples = overrun,
                "SDRplay RX queue overran; the consumer is slower than the radio"
            );
        }
        let across_change = self.param_change_dropped.swap(0, Ordering::Relaxed);
        if across_change > 0 {
            tracing::debug!(
                device = %device,
                dropped_samples = across_change,
                "the SDRplay sample counter skipped across a gain / RF / Fs change"
            );
        }
        let oversized = self.oversized_blocks.swap(0, Ordering::Relaxed);
        if oversized > 0 {
            tracing::warn!(
                device = %device,
                blocks = oversized,
                "the SDRplay API offered blocks larger than this build believes possible; \
                 they were refused (is the callback ABI what this build expects?)"
            );
        }
        let settling = self.startup_dropped.swap(0, Ordering::Relaxed);
        if settling > 0 {
            tracing::debug!(
                device = %device,
                dropped_samples = settling,
                "the SDRplay API discarded samples while the front end settled after Init"
            );
        }
        let upstream = self.upstream_dropped.swap(0, Ordering::Relaxed);
        if upstream > 0 {
            tracing::warn!(
                device = %device,
                dropped_samples = upstream,
                "the SDRplay API lost samples upstream (firstSampleNum jumped); \
                 check USB bandwidth and the service's CPU load"
            );
        }
    }

    /// Total samples lost — upstream, to start-up settling, and to overrun —
    /// since the last report.
    fn dropped_samples(&self) -> u64 {
        self.overrun_dropped
            .load(Ordering::Relaxed)
            .saturating_add(self.upstream_dropped.load(Ordering::Relaxed))
            .saturating_add(self.startup_dropped.load(Ordering::Relaxed))
            .saturating_add(self.param_change_dropped.load(Ordering::Relaxed))
    }
}

/// Whether enough time has passed since the last sample-loss report.
fn drop_report_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|at| now.duration_since(at) >= DROP_REPORT_INTERVAL)
}

// ---------------------------------------------------------------------------
// The callbacks
// ---------------------------------------------------------------------------

/// SDRplay's `StreamACbFn`: copy one block into the source's queue.
///
/// # Safety
///
/// Called by the SDRplay API on its own thread. It must therefore be true that:
///
/// * `xi` and `xq` each point to `num_samples` initialized, 2-byte aligned
///   `short`s that stay valid until this call returns, which is what the
///   callback contract promises (spec v3.15 §3.21);
/// * `params`, when non-null, points to an initialized
///   `sdrplay_api_StreamCbParamsT`;
/// * `cb_context` is the `Arc<RxContext>` pointer given to `sdrplay_api_Init`,
///   whose allocation the [`SdrplaySource`] keeps alive past
///   `sdrplay_api_Uninit` — see the module docs.
unsafe extern "C" fn stream_a_callback(
    xi: *mut i16,
    xq: *mut i16,
    params: *mut StreamCbParamsT,
    num_samples: c_uint,
    reset: c_uint,
    cb_context: *mut c_void,
) {
    let ctx = cb_context.cast_const().cast::<RxContext>();
    if ctx.is_null() {
        return;
    }
    // SAFETY: `ctx` is the pointer `start_stream` produced with
    // `Arc::into_raw`. That allocation outlives every callback because the
    // source holds a second strong reference and only reclaims the leaked one
    // after `sdrplay_api_Uninit` reported success. Borrowing (rather than
    // rebuilding the `Arc`) means no refcount traffic and no chance of
    // dropping the allocation here.
    let ctx = unsafe { &*ctx };

    let count = usize::try_from(num_samples).unwrap_or(0);
    if count > MAX_CALLBACK_SAMPLES {
        // Refusing the block is the only sound response — building a slice
        // from a length this build does not believe is real would be a wild
        // read — but it must not be silent, because it means the callback ABI
        // is not what was transcribed.
        ctx.oversized_blocks.fetch_add(1, Ordering::Relaxed);
        ctx.ready.notify_one();
        return;
    }
    if count == 0 || xi.is_null() || xq.is_null() {
        return;
    }

    // SAFETY: `xi`/`xq` are the API's own conversion buffers, each holding
    // `num_samples` `short`s for the duration of this call, and allocated by
    // the API so at least 2-byte aligned. `count` is bounded above, so
    // `count * 2` cannot exceed `isize::MAX`. Both borrows end before this
    // function returns, and neither buffer is written.
    let (xi, xq) = unsafe {
        (
            std::slice::from_raw_parts(xi.cast_const(), count),
            std::slice::from_raw_parts(xq.cast_const(), count),
        )
    };

    // SAFETY: non-null is checked by `as_ref`; when non-null, `params` points
    // to an initialized `sdrplay_api_StreamCbParamsT` for the duration of this
    // call, by this function's contract. Only a shared borrow is taken.
    let params = unsafe { params.as_ref() };
    let first_sample_num = params.map_or(0, |p| p.first_sample_num);
    // The API flags the block in which a gain, RF or sample-rate change
    // landed. `firstSampleNum` legitimately jumps across such a change, so the
    // gap is still measured but filed in `param_change_dropped` rather than
    // counted as USB loss — see `RxContext::push`.
    let retuned =
        params.is_none_or(|p| p.gr_changed != 0 || p.rf_changed != 0 || p.fs_changed != 0);

    // The `extern "C"` boundary must never unwind. `push` does not panic in
    // practice (it allocates nothing and indexes only checked ranges), but a
    // future edit must not be able to turn a bug here into undefined behaviour.
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
        ctx.push(xi, xq, first_sample_num, reset != 0, retuned);
    }));
    if let Err(payload) = outcome {
        // Dropping a panic payload can itself panic, and unwinding out of here
        // is undefined behaviour; leaking a few bytes on a path that already
        // means the process is in trouble is the sound trade.
        mem::forget(payload);
        ctx.panicked.store(true, Ordering::Release);
        ctx.ready.notify_all();
    }
}

/// SDRplay's `EventCbFn`: record an event for the consumer to act on.
///
/// Stores flags only — no allocation, no logging, no re-entry into the API.
/// See the module docs, "Events", for why the power-overload acknowledgement
/// is deferred to the consumer rather than issued here as the vendor sample
/// application does.
///
/// # Safety
///
/// Called by the SDRplay API on its own thread. `params`, when non-null,
/// points to an initialized `sdrplay_api_EventParamsT` whose active member is
/// the one `event_id` selects; `cb_context` is the `Arc<RxContext>` pointer
/// given to `sdrplay_api_Init`, alive for the same reason as in
/// [`stream_a_callback`].
unsafe extern "C" fn event_callback(
    event_id: c_int,
    tuner: c_int,
    params: *mut EventParamsT,
    cb_context: *mut c_void,
) {
    let ctx = cb_context.cast_const().cast::<RxContext>();
    if ctx.is_null() {
        return;
    }
    // SAFETY: as in `stream_a_callback` — the context outlives every callback.
    let ctx = unsafe { &*ctx };

    // SAFETY: non-null is checked by `as_ref`; when non-null, `params` points
    // to an initialized `sdrplay_api_EventParamsT` for the duration of this
    // call, by this function's contract. Only a shared borrow is taken.
    let params = unsafe { params.cast_const().as_ref() };

    let outcome = panic::catch_unwind(AssertUnwindSafe(|| match event_id {
        EVENT_GAIN_CHANGE => {
            if let Some(params) = params {
                // SAFETY: `sdrplay_api_GainChange` selects the `gainParams`
                // member of the union (spec v3.15 §3.22), so this reads the
                // active variant.
                let gain = unsafe { params.gain };
                ctx.event_g_rdb.store(gain.g_rdb, Ordering::Relaxed);
                ctx.event_lna_g_rdb.store(gain.lna_g_rdb, Ordering::Relaxed);
                ctx.event_system_gain_bits
                    .store(gain.curr_gain.to_bits(), Ordering::Relaxed);
                ctx.gain_event.store(true, Ordering::Release);
            }
        }
        EVENT_POWER_OVERLOAD_CHANGE => {
            // A missing payload is treated as "detected", the cautious
            // reading: it makes the consumer warn rather than stay quiet.
            //
            // SAFETY: `sdrplay_api_PowerOverloadChange` selects the
            // `powerOverloadParams` member of the union, so this reads the
            // active variant.
            let detected = params.is_none_or(|p| {
                unsafe { p.power_overload }.power_overload_change_type == OVERLOAD_DETECTED
            });
            ctx.overload_detected.store(detected, Ordering::Relaxed);
            ctx.overload_tuner.store(tuner, Ordering::Relaxed);
            ctx.overload_pending.store(true, Ordering::Release);
            ctx.ready.notify_all();
        }
        EVENT_DEVICE_REMOVED | EVENT_DEVICE_FAILURE => {
            ctx.device_lost.store(true, Ordering::Release);
            ctx.ready.notify_all();
        }
        // `sdrplay_api_RspDuoModeChange` only matters in the master/slave mode
        // this backend never enters, and an unknown id is nothing to act on.
        EVENT_RSPDUO_MODE_CHANGE => {}
        _ => {}
    }));
    if let Err(payload) = outcome {
        mem::forget(payload);
        ctx.panicked.store(true, Ordering::Release);
        ctx.ready.notify_all();
    }
}

// ---------------------------------------------------------------------------
// The source
// ---------------------------------------------------------------------------

/// An open SDRplay RSP.
pub struct SdrplaySource {
    /// Entry points plus the [`NativeLibrary`] they were resolved from.
    api: Arc<Api>,
    /// The selected device, as `sdrplay_api_SelectDevice` returned it; its
    /// `dev` field is the handle every device call takes.
    device: DeviceT,
    /// The receive channel this source drives (`rxChannelA` or `rxChannelB`),
    /// taken from `sdrplay_api_GetDeviceParams`: API-owned, valid while the
    /// device is selected, and written through to configure the radio.
    ///
    /// The enclosing `sdrplay_api_DeviceParamsT` is deliberately *not* kept —
    /// it is three pointers the API refills only on a re-select, and holding a
    /// second path to the same memory would just be a second thing to keep
    /// consistent.
    channel: NonNull<RxChannelParamsT>,
    /// `devParams` from the same structure, for the non-channel settings
    /// (sample rate, ppm, RSPdx bias tee).
    dev_params: NonNull<DevParamsT>,
    info: DeviceInfo,
    caps: Capabilities,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    /// The `(LNAstate, gRdB)` rungs available in the current band.
    ladder: Vec<GainStep>,
    /// Index into [`ladder`](Self::ladder) currently programmed.
    gain_index: usize,
    /// Whether the API's AGC is driving `gRdB`.
    agc: bool,
    /// Requested model-specific front-end settings, retained so a restart or
    /// retune cannot quietly revert them to the API defaults.
    front_end: FrontEndOptions,
    /// Ensures an out-of-band HDR request explains itself once, rather than
    /// flooding logs during scanner or trunk retunes.
    hdr_outside_band_warned: bool,
    /// Emits the applied (rather than requested) front-end settings once.
    front_end_logged: bool,
    freq_correction_ppm: i32,
    streaming: bool,
    /// When sample loss was last reported; see [`DROP_REPORT_INTERVAL`].
    drops_reported_at: Option<Instant>,
    /// Shared with the API's callbacks; see [`RxContext`].
    rx: Arc<RxContext>,
    /// The strong reference handed to `sdrplay_api_Init`, awaiting reclamation.
    rx_ctx_leaked: Option<NonNull<RxContext>>,
}

/// Copies only parameter-block inputs this backend may stage during retune.
#[derive(Clone, Copy)]
struct StagedControls {
    fs_hz: f64,
    bw_type: c_int,
    if_type: c_int,
    rf_freq: RfFreqT,
    lna_state: u8,
    g_rdb: c_int,
    agc_enable: c_int,
    agc_setpoint: c_int,
    rsp1a: Rsp1aParamsT,
    rsp1a_tuner: Rsp1aTunerParamsT,
    rsp2: Rsp2TunerParamsT,
    rsp_duo: RspDuoTunerParamsT,
    rsp_dx: RspDxParamsT,
    rsp_dx_tuner: RspDxTunerParamsT,
}

// SAFETY: `SdrplaySource` owns three raw pointers plus an opaque device
// handle, and all of them are safe to move between threads:
//
// * `device.dev` is an opaque API handle with no thread affinity — the API
//   itself hands it to the streaming thread it spawns. It must not be used
//   from two threads *at once*, and it cannot be: every `SdrSource` method
//   takes `&mut self`, and the trait requires `Send` but deliberately not
//   `Sync`, so the sample-pump thread owns the source exclusively (see
//   `sdr::SdrSource`, "Threading").
// * `channel` and `dev_params` point into API-owned memory that lives until
//   `sdrplay_api_ReleaseDevice`, which only `Drop` calls. They are written
//   exclusively through `&mut self`, for the same reason.
// * `rx_ctx_leaked` points into an `Arc<RxContext>` allocation, and
//   `RxContext` is `Send + Sync` (a `Mutex`, a `Condvar` and atomics), which
//   is precisely why the API's threads may touch it while this thread does.
unsafe impl Send for SdrplaySource {}

impl fmt::Debug for SdrplaySource {
    /// Hand-written: the raw handles are not worth printing, and reading the
    /// queue depth here could contend with the stream callback.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SdrplaySource")
            .field("device", &self.info)
            .field("library", &self.api.library.resolved_name())
            .field("api_version", &self.api.version)
            .field("center_freq_hz", &self.center_freq_hz)
            .field("sample_rate_hz", &self.sample_rate_hz)
            .field("gain_index", &self.gain_index)
            .field("agc", &self.agc)
            .field("front_end", &self.front_end)
            .field("streaming", &self.streaming)
            .field("dropped_samples", &self.dropped_samples())
            .finish()
    }
}

impl SdrplaySource {
    /// Report sample loss at most once per [`DROP_REPORT_INTERVAL`]. Until
    /// then the counters keep accumulating, and [`stop`](SdrSource::stop)
    /// reports any remainder, so no loss goes unreported.
    fn report_drops_rate_limited(&mut self, now: Instant) {
        let pending =
            self.rx.dropped_samples() > 0 || self.rx.oversized_blocks.load(Ordering::Relaxed) > 0;
        if pending && drop_report_due(self.drops_reported_at, now) {
            self.rx.report_drops(&self.info);
            self.drops_reported_at = Some(now);
        }
    }

    /// Capabilities of a stock RSP, before the model and band are known.
    ///
    /// The gain descriptor is a placeholder: [`open`](SdrBackend::open)
    /// replaces it with the real ladder for the model it found, and
    /// [`set_center_freq`](SdrSource::set_center_freq) keeps it current as
    /// bands change. See the module docs, "Gain", for what the numbers mean.
    #[must_use]
    pub fn default_capabilities() -> Capabilities {
        Capabilities::new(
            FREQ_RANGE,
            SampleRateSupport::Range {
                min_hz: MIN_SAMPLE_RATE_HZ,
                max_hz: MAX_SAMPLE_RATE_HZ,
                step_hz: 1,
            },
            GainSupport::Range {
                min_db: 0.0,
                max_db: 0.0,
                step_db: 1.0,
            },
            SampleFormat::Cs16,
        )
        .with_agc(true)
        .with_ppm_correction(true)
    }

    /// The vendor library this source was opened against.
    #[must_use]
    pub fn library(&self) -> &NativeLibrary {
        &self.api.library
    }

    /// The SDRplay API version in use.
    #[must_use]
    pub fn api_version(&self) -> f32 {
        self.api.version
    }

    /// Complex samples lost — upstream or to overrun — since the last report.
    #[must_use]
    pub fn dropped_samples(&self) -> u64 {
        self.rx.dropped_samples()
    }

    /// The gain ladder currently in force; see the module docs, "Gain".
    #[must_use]
    pub fn gain_ladder(&self) -> &[GainStep] {
        &self.ladder
    }

    /// The device handle every `sdrplay_api_*` device call takes.
    fn handle(&self) -> Handle {
        self.device.dev
    }

    /// Issue a `sdrplay_api_Update`, enriched with the API's own last-error
    /// text when it fails.
    fn update(&mut self, operation: &str, reason: u32, reason_ext1: u32) -> Result<()> {
        let handle = self.handle();
        let tuner = self.device.tuner;
        // SAFETY: `handle` is the live handle from `sdrplay_api_SelectDevice`,
        // `tuner` is the tuner that selection settled on, and the two reason
        // arguments are 4-byte enum values from `sdrplay_api.h`. The fields the
        // reason refers to were written through `self.channel` /
        // `self.dev_params` before this call, which is exactly the protocol
        // `sdrplay_api_Update` documents (spec v3.15 §3.17).
        let code = unsafe { (self.api.update)(handle, tuner, reason, reason_ext1) };
        if code == SUCCESS {
            return Ok(());
        }
        let mut message = format!(
            "sdrplay: {operation} failed: {} ({code})",
            self.api.error_text(code)
        );
        if let Some(detail) = self.api.last_error_text(&mut self.device) {
            message.push_str(" — ");
            message.push_str(&detail);
        }
        Err(error_of(code, message))
    }

    /// Borrow the receive channel's parameters mutably.
    ///
    /// The pointer is API-owned memory that stays valid until
    /// `sdrplay_api_ReleaseDevice`, and `&mut self` is what guarantees this
    /// process has no other live reference to it.
    fn channel_mut(&mut self) -> &mut RxChannelParamsT {
        // SAFETY: `self.channel` came from `sdrplay_api_GetDeviceParams`,
        // points to an initialized `sdrplay_api_RxChannelParamsT` the API
        // allocated, and stays valid for as long as the device is selected —
        // which is the whole life of this source, since only `Drop` releases
        // it. `&mut self` rules out any aliasing borrow from this process; the
        // API's own threads read these fields only when an `sdrplay_api_Update`
        // tells them to, which happens after the write and from this thread.
        unsafe { self.channel.as_mut() }
    }

    /// Borrow the receive channel's current parameters for readback.
    fn channel(&self) -> &RxChannelParamsT {
        // SAFETY: `self.channel` has the same API-owned lifetime described by
        // `channel_mut`; this shared read occurs only through `&self`.
        unsafe { self.channel.as_ref() }
    }

    /// Borrow the non-channel device parameters mutably. Same contract as
    /// [`channel_mut`](Self::channel_mut).
    fn dev_params_mut(&mut self) -> &mut DevParamsT {
        // SAFETY: as for `channel_mut`; `devParams` is non-null (checked at
        // open, where a null one is rejected as an unsupported RSPduo slave).
        unsafe { self.dev_params.as_mut() }
    }

    /// Borrow the device-wide parameters for diagnostic readback.
    fn dev_params(&self) -> &DevParamsT {
        // SAFETY: `self.dev_params` is valid for the selected-device lifetime,
        // as established in `from_selected`; this is an immutable read.
        unsafe { self.dev_params.as_ref() }
    }

    /// Restore only the input controls this backend stages for a retune. API
    /// parameter blocks also contain output/readback fields, so restoring a
    /// whole struct could overwrite values the service updated concurrently.
    fn restore_staged_controls(&mut self, previous: StagedControls) {
        self.dev_params_mut().fs_freq.fs_hz = previous.fs_hz;
        let channel = self.channel_mut();
        channel.tuner_params.bw_type = previous.bw_type;
        channel.tuner_params.if_type = previous.if_type;
        channel.tuner_params.rf_freq = previous.rf_freq;
        channel.tuner_params.gain.lna_state = previous.lna_state;
        channel.tuner_params.gain.g_rdb = previous.g_rdb;
        channel.ctrl_params.agc.enable = previous.agc_enable;
        channel.ctrl_params.agc.set_point_dbfs = previous.agc_setpoint;
        channel.rsp1a_tuner_params = previous.rsp1a_tuner;
        channel.rsp2_tuner_params = previous.rsp2;
        channel.rsp_duo_tuner_params = previous.rsp_duo;
        channel.rsp_dx_tuner_params = previous.rsp_dx_tuner;
        self.dev_params_mut().rsp1a_params = previous.rsp1a;
        self.dev_params_mut().rsp_dx_params = previous.rsp_dx;
    }

    fn delivery_plan(&self) -> Result<DeliveryPlan> {
        delivery_plan(
            self.sample_rate_hz,
            self.front_end.hdr_active_at(self.center_freq_hz),
        )
    }

    /// Stage the ADC, IF and analog-bandwidth settings for the current seam
    /// output rate. HDR uses the API's documented LIF plan; all other paths
    /// retain zero-IF delivery.
    fn stage_delivery_plan(&mut self) -> Result<DeliveryPlan> {
        let plan = self.delivery_plan()?;
        self.dev_params_mut().fs_freq.fs_hz = f64::from(plan.adc_rate_hz);
        let channel = self.channel_mut();
        channel.tuner_params.if_type = plan.if_type;
        channel.tuner_params.bw_type = c_int::try_from(plan.bandwidth_khz).unwrap_or(1536);
        Ok(plan)
    }

    fn active_delivery_plan_differs(&self, plan: DeliveryPlan) -> bool {
        let channel = self.channel();
        self.dev_params().fs_freq.fs_hz != f64::from(plan.adc_rate_hz)
            || channel.tuner_params.if_type != plan.if_type
            || channel.tuner_params.bw_type != c_int::try_from(plan.bandwidth_khz).unwrap_or(1536)
    }

    /// Bring a freshly selected device to a known, streamable state.
    ///
    /// Runs after the handle is already owned by `self`, so any failure
    /// unwinds through [`Drop`] and releases the device — no manual cleanup
    /// path.
    fn configure_defaults(&mut self) -> Result<()> {
        // Zero-IF: the only mode that yields complex baseband without the
        // API's own down-conversion chain (spec v3.15 §3.15).
        let channel = self.channel_mut();
        channel.tuner_params.if_type = IF_ZERO;
        channel.tuner_params.gain.min_gr = NORMAL_MIN_GR;
        // The API's decimator stays off; `dsp` decimates to the channel.
        channel.ctrl_params.decimation.enable = 0;
        channel.ctrl_params.decimation.decimation_factor = 1;
        // DC and IQ imbalance correction are on by default and wanted in
        // zero-IF, where the LO leaks straight into the centre bin.
        channel.ctrl_params.dc_offset.dc_enable = 1;
        channel.ctrl_params.dc_offset.iq_enable = 1;
        channel.ctrl_params.agc.set_point_dbfs = AGC_SETPOINT_DBFS;

        self.dev_params_mut().ppm = 0.0;

        // Not streaming yet, so each of these only writes the parameter block;
        // `sdrplay_api_Init` applies the lot.
        self.set_sample_rate(DEFAULT_SAMPLE_RATE_HZ)?;
        self.set_center_freq(initial_center_frequency(self.device.hw_ver, self.front_end))?;
        self.gain_index = default_gain_index(self.ladder.len());
        self.set_gain(Gain::Auto)?;
        Ok(())
    }

    /// Stage the configured model-specific controls in the API parameter
    /// blocks and return the exact update flags needed to commit them.
    ///
    /// This does not call the driver. Keeping staging separate lets open apply
    /// the whole block through `Init`, while live tuning can update only the
    /// fields which the vendor API documents as dynamic.
    fn stage_front_end(&mut self) -> Result<(u32, u32)> {
        let options = self.front_end;
        let hw_ver = self.device.hw_ver;
        let mut reason = UPDATE_NONE;
        let mut ext = UPDATE_EXT1_NONE;

        if let Some(lna_state) = options.lna_state {
            let count = front_end_lna_gr_table(hw_ver, self.center_freq_hz, options).len();
            if usize::from(lna_state) >= count {
                return Err(TetraEarError::invalid(format!(
                    "sdrplay: lna_state={lna_state} is invalid for {} at {} Hz (valid states: 0..{})",
                    model_name(hw_ver),
                    self.center_freq_hz,
                    count.saturating_sub(1)
                )));
            }
            self.channel_mut().tuner_params.gain.lna_state = lna_state;
            reason |= UPDATE_TUNER_GR;
        }
        if let Some(if_gr) = options.if_gr {
            self.channel_mut().tuner_params.gain.g_rdb = if_gr;
            reason |= UPDATE_TUNER_GR;
        }

        let agc_mode = options.agc_for_gain(self.agc);
        if let Some(setpoint) = options.agc_setpoint_dbfs {
            let (min, max) = agc_setpoint_bounds(self.sample_rate_hz);
            if !(min..=max).contains(&setpoint) {
                return Err(TetraEarError::invalid(format!(
                    "sdrplay: agc_setpoint={setpoint} dBfs is invalid at {} Hz (valid: {min}..={max})",
                    self.sample_rate_hz
                )));
            }
        }
        if options.agc.is_some() || options.if_gr.is_some() || options.agc_setpoint_dbfs.is_some() {
            let channel = self.channel_mut();
            channel.ctrl_params.agc.enable = agc_mode.api_value();
            channel.ctrl_params.agc.set_point_dbfs =
                options.agc_setpoint_dbfs.unwrap_or(AGC_SETPOINT_DBFS);
            self.agc = agc_mode.enabled();
            reason |= UPDATE_CTRL_AGC;
        }

        match options.antenna {
            None => {}
            Some(Antenna::A | Antenna::B | Antenna::C)
                if matches!(hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2) =>
            {
                self.dev_params_mut().rsp_dx_params.antenna_sel = match options.antenna {
                    Some(Antenna::A) => 0,
                    Some(Antenna::B) => 1,
                    Some(Antenna::C) => 2,
                    Some(Antenna::Hiz) | None => {
                        return Err(TetraEarError::device(
                            "sdrplay: internal antenna selection mismatch",
                        ));
                    }
                };
                ext |= UPDATE_EXT1_RSPDX_ANTENNA;
            }
            Some(Antenna::A | Antenna::B) if hw_ver == HW_VER_RSP2 => {
                self.channel_mut().rsp2_tuner_params.antenna_sel = match options.antenna {
                    Some(Antenna::A) => 5,
                    Some(Antenna::B) => 6,
                    Some(Antenna::C | Antenna::Hiz) | None => {
                        return Err(TetraEarError::device(
                            "sdrplay: internal antenna selection mismatch",
                        ));
                    }
                };
                reason |= UPDATE_RSP2_ANTENNA;
            }
            Some(Antenna::Hiz) if hw_ver == HW_VER_RSP2 => {
                if self.center_freq_hz >= 30_000_000 {
                    return Err(TetraEarError::unsupported(
                        "sdrplay: antenna=hiz is only valid below 30 MHz on the RSP2",
                    ));
                }
                // The Hi-Z port's gain table differs from the 50-ohm ports;
                // its five valid states are represented by the API's AM-port
                // selector, while the standard ladder remains conservative.
                self.channel_mut().rsp2_tuner_params.am_port_sel = 1;
                reason |= UPDATE_RSP2_AM_PORT;
            }
            Some(antenna) => {
                return Err(TetraEarError::unsupported(format!(
                    "sdrplay: antenna={antenna:?} is not supported by {}",
                    model_name(hw_ver)
                )));
            }
        }

        if let Some(enabled) = options.bias_t {
            if !has_bias_tee(hw_ver) {
                return Err(super::unsupported(
                    Backend::SdrPlay,
                    &format!("bias tee ({} has none)", model_name(hw_ver)),
                ));
            }
            let flag = u8::from(enabled);
            match hw_ver {
                HW_VER_RSPDX | HW_VER_RSPDX_R2 => {
                    self.dev_params_mut().rsp_dx_params.bias_t_enable = flag;
                    ext |= UPDATE_EXT1_RSPDX_BIAS_T;
                }
                HW_VER_RSP2 => {
                    self.channel_mut().rsp2_tuner_params.bias_t_enable = flag;
                    reason |= UPDATE_RSP2_BIAS_T;
                }
                HW_VER_RSPDUO => {
                    self.channel_mut().rsp_duo_tuner_params.bias_t_enable = flag;
                    reason |= UPDATE_RSPDUO_BIAS_T;
                }
                _ => {
                    self.channel_mut().rsp1a_tuner_params.bias_t_enable = flag;
                    reason |= UPDATE_RSP1A_BIAS_T;
                }
            }
        }

        for (requested, label) in [
            (options.rf_notch, "rf_notch"),
            (options.dab_notch, "dab_notch"),
        ] {
            let Some(enabled) = requested else { continue };
            let flag = u8::from(enabled);
            match hw_ver {
                HW_VER_RSPDX | HW_VER_RSPDX_R2 => {
                    if label == "rf_notch" {
                        self.dev_params_mut().rsp_dx_params.rf_notch_enable = flag;
                        ext |= UPDATE_EXT1_RSPDX_RF_NOTCH;
                    } else {
                        self.dev_params_mut().rsp_dx_params.rf_dab_notch_enable = flag;
                        ext |= UPDATE_EXT1_RSPDX_DAB_NOTCH;
                    }
                }
                HW_VER_RSP1A | HW_VER_RSP1B => {
                    if label == "rf_notch" {
                        self.dev_params_mut().rsp1a_params.rf_notch_enable = flag;
                        reason |= UPDATE_RSP1A_RF_NOTCH;
                    } else {
                        self.dev_params_mut().rsp1a_params.rf_dab_notch_enable = flag;
                        reason |= UPDATE_RSP1A_DAB_NOTCH;
                    }
                }
                HW_VER_RSPDUO => {
                    if label == "rf_notch" {
                        self.channel_mut().rsp_duo_tuner_params.rf_notch_enable = flag;
                        reason |= UPDATE_RSPDUO_RF_NOTCH;
                    } else {
                        self.channel_mut().rsp_duo_tuner_params.rf_dab_notch_enable = flag;
                        reason |= UPDATE_RSPDUO_DAB_NOTCH;
                    }
                }
                HW_VER_RSP2 => {
                    if label == "rf_notch" {
                        self.channel_mut().rsp2_tuner_params.rf_notch_enable = flag;
                        reason |= UPDATE_RSP2_RF_NOTCH;
                    } else {
                        return Err(super::unsupported(
                            Backend::SdrPlay,
                            "DAB notch on the RSP2",
                        ));
                    }
                }
                _ => {
                    return Err(super::unsupported(
                        Backend::SdrPlay,
                        &format!("{label} on {}", model_name(hw_ver)),
                    ));
                }
            }
        }

        if options.hdr.is_some() || options.hdr_bw.is_some() {
            if !matches!(hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2) {
                return Err(super::unsupported(
                    Backend::SdrPlay,
                    &format!("HDR mode on {}", model_name(hw_ver)),
                ));
            }
            // SDRplay RSPdx HDR documentation: this LF/MF receiver path is
            // available only below 2 MHz. Do not stage an option the API would
            // reject, and say why only once during retunes.
            let hdr_allowed = is_hdr_center_frequency(self.center_freq_hz);
            let enable = options.hdr.unwrap_or(false) && hdr_allowed;
            self.dev_params_mut().rsp_dx_params.hdr_enable = u8::from(enable);
            ext |= UPDATE_EXT1_RSPDX_HDR_ENABLE;
            if let Some(bw) = options.hdr_bw {
                self.channel_mut().rsp_dx_tuner_params.hdr_bw = bw;
                ext |= UPDATE_EXT1_RSPDX_HDR_BW;
            }
            if options.hdr == Some(true) && !hdr_allowed {
                if self.center_freq_hz >= 2_000_000 {
                    if self.streaming && !self.hdr_outside_band_warned {
                        tracing::warn!(
                            freq_hz = self.center_freq_hz,
                            "SDRplay HDR is only available below 2 MHz at fixed API-defined centres; leaving it disabled"
                        );
                        self.hdr_outside_band_warned = true;
                    }
                } else {
                    return Err(TetraEarError::unsupported(format!(
                        "sdrplay: HDR requires one of the fixed centres 135, 175, 220, 250, 340, 475, 516, 875, 1125, or 1900 kHz (got {} Hz)",
                        self.center_freq_hz
                    )));
                }
            }
        }
        Ok((reason, ext))
    }

    /// Validate every front-end choice that depends on the selected model,
    /// frequency, or rate before staging any API-owned parameter memory.
    fn validate_front_end(&self, rf_hz: u64, rate_hz: u32) -> Result<()> {
        self.front_end.validate(self.device.hw_ver, rf_hz, rate_hz)
    }

    /// Rebuild the gain ladder for the band `rf_hz` falls in.
    ///
    /// Returns `true` when the ladder actually changed, which is the only case
    /// in which the gain has to be re-applied.
    fn refresh_gain_ladder(&mut self, rf_hz: u64) -> bool {
        let ladder = gain_ladder(front_end_lna_gr_table(
            self.device.hw_ver,
            rf_hz,
            self.front_end,
        ));
        let changed = ladder != self.ladder;
        if changed {
            self.ladder = ladder;
            self.gain_index = self.gain_index.min(self.ladder.len().saturating_sub(1));
        }
        // Deliberately outside the `if`: the ladder the constructor seeded has
        // not been published to `caps` yet, and the first tune usually lands in
        // the *same* band as the default, so returning early here would leave
        // the placeholder gain descriptor in place for the whole session.
        self.sync_gain_capability();
        changed
    }

    /// Republish [`Capabilities::gain`] from the current ladder.
    ///
    /// The advertised range and [`gain_index_from_db`] must describe the same
    /// `0..=len-1` index set, or [`SdrSource::gain`] would report a rung
    /// [`GainSupport::nearest_db`] says is impossible.
    fn sync_gain_capability(&mut self) {
        let last = self.ladder.len().saturating_sub(1);
        self.caps.gain = GainSupport::Range {
            min_db: 0.0,
            max_db: last as f32,
            step_db: 1.0,
        };
    }

    /// Write the current ladder rung into the tuner parameters.
    fn write_gain(&mut self) {
        let step = self
            .ladder
            .get(self.gain_index)
            .copied()
            .unwrap_or(GainStep {
                lna_state: 0,
                g_rdb: MIN_GAIN_REDUCTION_DB,
                total_gr_db: MIN_GAIN_REDUCTION_DB,
            });
        let channel = self.channel_mut();
        channel.tuner_params.gain.lna_state = step.lna_state;
        channel.tuner_params.gain.g_rdb = step.g_rdb;
    }

    /// Drain whatever the event callback recorded, logging and acknowledging.
    fn drain_events(&mut self) {
        if self.rx.gain_event.swap(false, Ordering::Acquire) {
            tracing::debug!(
                device = %self.info,
                g_rdb = self.rx.event_g_rdb.load(Ordering::Relaxed),
                lna_g_rdb = self.rx.event_lna_g_rdb.load(Ordering::Relaxed),
                system_gain_db =
                    f64::from_bits(self.rx.event_system_gain_bits.load(Ordering::Relaxed)),
                "SDRplay gain change"
            );
        }

        if self.rx.overload_pending.swap(false, Ordering::Acquire) {
            let detected = self.rx.overload_detected.load(Ordering::Relaxed);
            if detected {
                tracing::warn!(
                    device = %self.info,
                    gain_index = self.gain_index,
                    "SDRplay front end is overloading; lower --gain or raise lna_state to add RF attenuation"
                );
            } else {
                tracing::debug!(device = %self.info, "SDRplay overload corrected");
            }
            // Acknowledge on *this* thread, not from inside the event callback
            // — see the module docs, "Events". The tuner comes from the event
            // so a dual-tuner device is acknowledged on the right one.
            let handle = self.handle();
            let tuner = self.rx.overload_tuner.load(Ordering::Relaxed);
            // SAFETY: live handle; `Update_Ctrl_OverloadMsgAck` reads no
            // parameter fields at all (spec v3.15 §3.17's table lists it as
            // "none"),
            // so there is nothing to write first.
            let code = unsafe {
                (self.api.update)(
                    handle,
                    tuner,
                    UPDATE_CTRL_OVERLOAD_MSG_ACK,
                    UPDATE_EXT1_NONE,
                )
            };
            if code != SUCCESS {
                tracing::debug!(
                    code,
                    "sdrplay_api_Update(OverloadMsgAck) reported a failure"
                );
            }
        }
    }

    /// Whether the stream has been declared dead by an event.
    fn stream_fault(&self) -> Option<TetraEarError> {
        if self.rx.panicked.load(Ordering::Acquire) {
            return Some(TetraEarError::device(
                "sdrplay: the stream callback panicked; the stream is dead (stop and reopen)"
                    .to_owned(),
            ));
        }
        if self.rx.device_lost.load(Ordering::Acquire) {
            return Some(TetraEarError::unplugged(
                "sdrplay: the device was removed or failed (sdrplay_api_DeviceRemoved)",
            ));
        }
        None
    }

    /// Give back the strong reference handed to `sdrplay_api_Init`.
    ///
    /// `threads_joined` must be `true` only when *this* call's
    /// `sdrplay_api_Uninit` returned success, because that is what guarantees
    /// the API has stopped its streaming thread and will never touch the
    /// context again. When it cannot be established the reference is **not**
    /// given back: an unreclaimed `Arc` wastes a few dozen bytes, whereas
    /// freeing a context a live API thread still holds would be undefined
    /// behaviour. The pointer is *kept*, not discarded, so a later attempt
    /// ([`stop`](SdrSource::stop) again, or [`Drop`]'s retry) can still
    /// reclaim it.
    fn release_rx_ctx(&mut self, threads_joined: bool) {
        let Some(leaked) = self.rx_ctx_leaked else {
            return;
        };
        if !threads_joined {
            tracing::warn!(
                device = %self.info,
                "sdrplay_api_Uninit did not confirm the stream stopped; \
                 holding on to the callback context"
            );
            return;
        }
        // Cleared *before* the reclaim, and only on this path, so the
        // reference can never be given back twice however often this is called.
        self.rx_ctx_leaked = None;
        // SAFETY: `leaked` came from `Arc::into_raw` in `start_stream` and is
        // reclaimed exactly once (the field is cleared above, and it is the
        // only place that produces `Some`). The caller asserted the API's
        // threads are joined, so no other thread can hold a borrow of the
        // context any more.
        drop(unsafe { Arc::from_raw(leaked.as_ptr().cast_const()) });
    }

    /// Select a device and build a source around it.
    ///
    /// Split out of [`SdrBackend::open`] so the `?`s below all run with the
    /// device already owned by a `SdrplaySource`, whose [`Drop`] releases it.
    fn from_selected(
        api: Arc<Api>,
        device: DeviceT,
        info: &DeviceInfo,
        front_end: FrontEndOptions,
    ) -> Result<Self> {
        let mut params: *mut DeviceParamsT = ptr::null_mut();
        // SAFETY: `device.dev` is the handle `sdrplay_api_SelectDevice` just
        // wrote, and `params` is a single out-pointer the API fills with a
        // pointer to memory it owns (spec v3.15 §3.14).
        let code = unsafe { (api.get_device_params)(device.dev, &raw mut params) };
        api.status("sdrplay_api_GetDeviceParams", code)?;

        let params = NonNull::new(params).ok_or_else(|| {
            TetraEarError::device("sdrplay: GetDeviceParams succeeded but returned no parameters")
        })?;
        // SAFETY: non-null, API-owned and initialized, as just established.
        let fields = unsafe { *params.as_ptr() };

        let dev_params = NonNull::new(fields.dev_params).ok_or_else(|| {
            TetraEarError::unsupported(
                "sdrplay: this device exposes no devParams, which means it is an RSPduo slave; \
                 this backend only drives an RSPduo in single-tuner mode"
                    .to_owned(),
            )
        })?;
        let channel_ptr = if device.tuner == TUNER_B {
            fields.rx_channel_b
        } else {
            fields.rx_channel_a
        };
        let channel = NonNull::new(channel_ptr).ok_or_else(|| {
            TetraEarError::device("sdrplay: the selected tuner exposes no parameters")
        })?;

        let mut resolved = info.clone();
        resolved.backend = Backend::SdrPlay;
        resolved.label = model_name(device.hw_ver).to_owned();
        let serial = device.serial();
        if !serial.is_empty() {
            if resolved.args.is_none() {
                resolved.args = Some(format!("serial={serial}"));
            }
            resolved.serial = Some(serial);
        }

        let mut caps = Self::default_capabilities();
        caps.supports_bias_tee = has_bias_tee(device.hw_ver);

        let mut source = Self {
            api,
            device,
            channel,
            dev_params,
            info: resolved,
            caps,
            center_freq_hz: 0,
            sample_rate_hz: 0,
            ladder: gain_ladder(front_end_lna_gr_table(
                device.hw_ver,
                DEFAULT_CENTER_FREQ_HZ,
                front_end,
            )),
            gain_index: 0,
            agc: true,
            front_end,
            hdr_outside_band_warned: false,
            front_end_logged: false,
            freq_correction_ppm: 0,
            streaming: false,
            drops_reported_at: None,
            rx: Arc::new(RxContext::empty()),
            rx_ctx_leaked: None,
        };

        if let Some(debug_enable) = source.api.debug_enable {
            let level = if tracing::enabled!(tracing::Level::TRACE) {
                DBG_LVL_VERBOSE
            } else {
                DBG_LVL_DISABLE
            };
            // SAFETY: live handle; `sdrplay_api_DebugEnable` takes it and a
            // 4-byte `sdrplay_api_DbgLvl_t` enum value.
            let code = unsafe { debug_enable(source.handle(), level) };
            if code != SUCCESS {
                tracing::debug!(code, "sdrplay_api_DebugEnable reported a failure");
            }
        }

        // Publish the seeded ladder before anything can observe `caps`, so a
        // failure inside `configure_defaults` cannot leave the placeholder
        // descriptor visible on a source that is about to be dropped anyway.
        source.sync_gain_capability();
        source.configure_defaults()?;
        Ok(source)
    }
}

/// The RSP serial a [`DeviceInfo`] names, if any.
///
/// [`DeviceInfo::serial`] wins over a `serial=` device argument, which is what
/// lets a caller hand back an enumerated device unchanged (both carry the same
/// value) while still letting `--device-args serial=…` name one by hand.
/// Whitespace-only values count as absent, so `--device-args serial=` is not
/// read as "the device whose serial is the empty string".
#[must_use]
pub fn requested_serial(info: &DeviceInfo) -> Option<String> {
    let from_field = info
        .serial
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    from_field.or_else(|| {
        info.parsed_args()
            .get("serial")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
}

/// Work out which RSP a [`DeviceInfo`] is asking for, and return it.
///
/// Selection order: [`DeviceInfo::serial`], then a `serial=` device argument,
/// then [`DeviceInfo::index`] against the current list. With none of those,
/// the first valid RSP is taken.
fn select_requested(api: &Api, info: &DeviceInfo) -> Result<DeviceT> {
    let wanted_serial = requested_serial(info);

    with_device_api_lock(api, || {
        let devices = get_devices(api)?;
        let usable: Vec<DeviceT> = devices.iter().copied().filter(|d| d.valid != 0).collect();

        let mut chosen = match &wanted_serial {
            Some(serial) => usable
                .iter()
                .copied()
                .find(|d| d.serial().eq_ignore_ascii_case(serial))
                .ok_or_else(|| {
                    TetraEarError::not_found(format!(
                        "sdrplay: no available RSP with serial {serial:?} ({} available: {}{})",
                        usable.len(),
                        describe_devices(&usable),
                        claimed_note(&devices, &usable),
                    ))
                })?,
            None => {
                let index = usize::try_from(info.index).unwrap_or(usize::MAX);
                usable.get(index).copied().ok_or_else(|| {
                    TetraEarError::not_found(format!(
                        "sdrplay: no available RSP at index {} ({} available{}). Is the SDRplay \
                         API service running, and is the device free?",
                        info.index,
                        usable.len(),
                        claimed_note(&devices, &usable),
                    ))
                })?
            }
        };

        // Pick a concrete tuner. `GetDevices` reports the available ones as a
        // mask; an RSPduo additionally needs a mode, and this backend only
        // drives single-tuner mode (see the module docs).
        if chosen.tuner == TUNER_NEITHER || chosen.tuner == TUNER_BOTH {
            chosen.tuner = TUNER_A;
        }
        if chosen.hw_ver == HW_VER_RSPDUO {
            chosen.rsp_duo_mode = RSPDUO_MODE_SINGLE_TUNER;
            chosen.rsp_duo_sample_freq = 0.0;
        }

        // SAFETY: `chosen` is one of the `sdrplay_api_DeviceT` values
        // `sdrplay_api_GetDevices` filled in during *this* locked section, with
        // only the tuner/mode selection fields the API documents as
        // caller-settable modified. On success the API writes the device handle
        // back through the same pointer.
        let code = unsafe { (api.select_device)(&raw mut chosen) };
        api.status("sdrplay_api_SelectDevice", code)?;
        if chosen.dev.is_null() {
            return Err(TetraEarError::device(
                "sdrplay: SelectDevice succeeded but returned no handle",
            ));
        }
        Ok(chosen)
    })
}

/// `", N claimed by another application"`, or nothing.
///
/// `sdrplay_api_GetDevices` still lists a device another process has selected,
/// with `valid == 0`; saying so turns a baffling "no RSP found" into an
/// actionable message.
fn claimed_note(all: &[DeviceT], usable: &[DeviceT]) -> String {
    match all.len().saturating_sub(usable.len()) {
        0 => String::new(),
        claimed => format!(", {claimed} claimed by another application"),
    }
}

/// One-line summary of a device list, for error messages.
fn describe_devices(devices: &[DeviceT]) -> String {
    if devices.is_empty() {
        return "none".to_owned();
    }
    devices
        .iter()
        .map(|d| format!("{} [{}]", model_name(d.hw_ver), d.serial()))
        .collect::<Vec<_>>()
        .join(", ")
}

impl SdrSource for SdrplaySource {
    fn backend(&self) -> Backend {
        Backend::SdrPlay
    }

    fn device(&self) -> &DeviceInfo {
        &self.info
    }

    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// Retune the tuner. Safe while streaming, which is what a scan needs.
    ///
    /// Crossing a band edge changes which LNA states exist, so the gain ladder
    /// is rebuilt and the current rung re-applied — see the module docs,
    /// "Gain".
    fn set_center_freq(&mut self, hz: u64) -> Result<()> {
        if !self.caps.freq.contains(hz) {
            return Err(TetraEarError::unsupported(format!(
                "sdrplay: {hz} Hz is outside the tunable range {}–{} Hz",
                self.caps.freq.min_hz, self.caps.freq.max_hz
            )));
        }
        self.validate_front_end(hz, self.sample_rate_hz)?;
        let candidate_plan = delivery_plan(self.sample_rate_hz, self.front_end.hdr_active_at(hz))?;
        // Everything the API would read is captured first, so a refused
        // `Update` can put the parameter block back exactly as it was. The
        // alternative — leaving a frequency and a gain rung staged that the
        // hardware never accepted — would make the *next* unrelated `Update`
        // silently apply them.
        let previous_freq = self.center_freq_hz;
        let previous_ladder = self.ladder.clone();
        let previous_index = self.gain_index;
        let previous_agc = self.agc;
        let previous_hdr_warning = self.hdr_outside_band_warned;
        let channel = self.channel();
        let previous_staged = StagedControls {
            fs_hz: self.dev_params().fs_freq.fs_hz,
            bw_type: channel.tuner_params.bw_type,
            if_type: channel.tuner_params.if_type,
            rf_freq: channel.tuner_params.rf_freq,
            lna_state: channel.tuner_params.gain.lna_state,
            g_rdb: channel.tuner_params.gain.g_rdb,
            agc_enable: channel.ctrl_params.agc.enable,
            agc_setpoint: channel.ctrl_params.agc.set_point_dbfs,
            rsp1a: self.dev_params().rsp1a_params,
            rsp1a_tuner: channel.rsp1a_tuner_params,
            rsp2: channel.rsp2_tuner_params,
            rsp_duo: channel.rsp_duo_tuner_params,
            rsp_dx: self.dev_params().rsp_dx_params,
            rsp_dx_tuner: channel.rsp_dx_tuner_params,
        };
        let delivery_plan_changed = self.active_delivery_plan_differs(candidate_plan);
        let restart_after_reconfigure = self.streaming && delivery_plan_changed;
        if restart_after_reconfigure {
            // The LIF tuple is a coordinated API-initialisation setting, not
            // a live update. Do not write any of it until Uninit confirms the
            // old processing chain has stopped.
            self.stop()?;
        }

        let rf_hz = hz as f64;
        self.channel_mut().tuner_params.rf_freq.rf_hz = rf_hz;
        // `stage_front_end` keys its model tables to the requested band.
        // Restore this cached value on an API refusal with the rest below.
        self.center_freq_hz = hz;

        if (!self.streaming || delivery_plan_changed)
            && let Err(error) = self.stage_delivery_plan()
        {
            self.restore_staged_controls(previous_staged);
            self.center_freq_hz = previous_freq;
            if restart_after_reconfigure && let Err(rollback) = self.start_stream() {
                return Err(TetraEarError::device(format!(
                    "sdrplay: HDR delivery-plan staging failed: {error}; \
                             restoring the previous stream also failed: {rollback}"
                )));
            }
            return Err(error);
        }

        let ladder_changed = self.refresh_gain_ladder(hz);
        if ladder_changed {
            self.write_gain();
        }
        let (front_reason, front_ext) = match self.stage_front_end() {
            Ok(update) => update,
            Err(error) => {
                self.restore_staged_controls(previous_staged);
                self.ladder = previous_ladder;
                self.gain_index = previous_index;
                self.agc = previous_agc;
                self.hdr_outside_band_warned = previous_hdr_warning;
                self.center_freq_hz = previous_freq;
                self.sync_gain_capability();
                if restart_after_reconfigure && let Err(rollback) = self.start_stream() {
                    return Err(TetraEarError::device(format!(
                        "sdrplay: HDR front-end staging failed: {error}; \
                             restoring the previous stream also failed: {rollback}"
                    )));
                }
                return Err(error);
            }
        };

        if restart_after_reconfigure {
            // `stop` above joined the old API processing chain before its LIF
            // tuple was staged. Init now applies the complete new plan.
            if let Err(error) = self.start_stream() {
                self.restore_staged_controls(previous_staged);
                self.ladder = previous_ladder;
                self.gain_index = previous_index;
                self.agc = previous_agc;
                self.hdr_outside_band_warned = previous_hdr_warning;
                self.sync_gain_capability();
                self.center_freq_hz = previous_freq;
                if let Err(rollback) = self.start_stream() {
                    return Err(TetraEarError::device(format!(
                        "sdrplay: HDR delivery-plan restart failed: {error}; \
                         restoring the previous stream also failed: {rollback}"
                    )));
                }
                return Err(error);
            }
            return Ok(());
        }

        if self.streaming {
            let mut applied = self.update(
                "sdrplay_api_Update(Tuner_Frf)",
                UPDATE_TUNER_FRF,
                UPDATE_EXT1_NONE,
            );
            if applied.is_ok() && (ladder_changed || front_reason & UPDATE_TUNER_GR != 0) {
                applied = self.update(
                    "sdrplay_api_Update(Tuner_Gr)",
                    UPDATE_TUNER_GR,
                    UPDATE_EXT1_NONE,
                );
            }
            if applied.is_ok()
                && (front_reason & !UPDATE_TUNER_GR != 0 || front_ext != UPDATE_EXT1_NONE)
            {
                applied = self.update(
                    "sdrplay_api_Update(front-end controls)",
                    front_reason & !UPDATE_TUNER_GR,
                    front_ext,
                );
            }
            if let Err(e) = applied {
                // This restores the *parameter block* and this source's view
                // of it, which is all that is in reach: `sdrplay_api_Update`
                // has no rollback of its own. So if `Tuner_Frf` succeeded and
                // `Tuner_Gr` then failed, the tuner is left on the **new**
                // frequency while `center_freq()` reports the old one — it
                // under-reports until the next successful retune. That
                // asymmetry is deliberate: claiming a frequency the caller
                // asked for but did not fully get would be the worse lie, and
                // it is self-healing, because the next successful
                // `set_center_freq` writes and reports the same value again. A
                // caller that cannot tolerate the window should `stop()` and
                // reconfigure, which re-applies everything through
                // `sdrplay_api_Init`.
                self.restore_staged_controls(previous_staged);
                self.ladder = previous_ladder;
                self.gain_index = previous_index;
                self.agc = previous_agc;
                self.hdr_outside_band_warned = previous_hdr_warning;
                self.sync_gain_capability();
                self.center_freq_hz = previous_freq;
                return Err(e);
            }
        }
        self.center_freq_hz = hz;
        Ok(())
    }

    fn center_freq(&self) -> u64 {
        self.center_freq_hz
    }

    /// Set the output rate and the matching ADC/IF/bandwidth delivery plan.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] while streaming. The API *can* change `fsHz`
    /// live (`sdrplay_api_Update_Dev_Fs` stops and restarts the stream
    /// internally), but the seam's contract is that a rate change needs a
    /// stop — and the RX queue is sized from the rate, so re-sizing it under a
    /// live callback would be the very race the bounded FIFO exists to avoid.
    fn set_sample_rate(&mut self, hz: u32) -> Result<()> {
        if self.streaming {
            return Err(TetraEarError::invalid(
                "sdrplay: stop the stream before changing the sample rate",
            ));
        }
        let target = self
            .caps
            .sample_rates
            .nearest(hz)
            .ok_or_else(|| TetraEarError::device("sdrplay: no sample rates are advertised"))?;
        if self.center_freq_hz != 0 {
            self.validate_front_end(self.center_freq_hz, target)?;
        }
        // Same 100 kHz threshold the Python original warns at (`capture.py`).
        if target.abs_diff(hz) > 100_000 {
            tracing::warn!(
                requested_hz = hz,
                applied_hz = target,
                "requested SDRplay sample rate is unsupported; using the nearest"
            );
        }
        let plan = delivery_plan(target, self.front_end.hdr_active_at(self.center_freq_hz))?;
        self.dev_params_mut().fs_freq.fs_hz = f64::from(plan.adc_rate_hz);
        let channel = self.channel_mut();
        channel.tuner_params.if_type = plan.if_type;
        // INVARIANT: every `DeliveryPlan` bandwidth is one of the API enum's
        // small positive kHz values; the fallback keeps an impossible future
        // plan from producing a lossy FFI conversion.
        channel.tuner_params.bw_type = c_int::try_from(plan.bandwidth_khz).unwrap_or(1536);
        self.sample_rate_hz = target;
        tracing::debug!(
            output_rate_hz = target,
            adc_rate_hz = plan.adc_rate_hz,
            if_type = plan.if_type,
            bandwidth_khz = plan.bandwidth_khz,
            "SDRplay sample-delivery plan set"
        );
        Ok(())
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate_hz
    }

    /// Program the gain ladder rung, or hand `gRdB` to the API's AGC.
    ///
    /// See the module docs, "Gain", for what a [`Gain::Db`] value means here:
    /// it is a ladder index, not a calibrated dB figure, and it is reported
    /// back verbatim by [`gain`](SdrSource::gain).
    fn set_gain(&mut self, gain: Gain) -> Result<()> {
        // Captured before anything is staged, so a refused `Update` can put
        // both the parameter block and this source's view of it back — the
        // same discipline as `set_center_freq`, and for the same reason: a
        // rung the hardware never accepted must not sit staged, waiting for
        // the next unrelated `Update` to apply it silently.
        let previous_agc = self.agc;
        let previous_index = self.gain_index;
        let previous_lna_state = self.channel().tuner_params.gain.lna_state;
        let previous_if_gr = self.channel().tuner_params.gain.g_rdb;
        let previous_agc_enable = self.channel().ctrl_params.agc.enable;
        let previous_agc_setpoint = self.channel().ctrl_params.agc.set_point_dbfs;

        let requested_auto = matches!(gain, Gain::Auto);
        let agc_mode = self.front_end.agc_for_gain(requested_auto);
        if !agc_mode.enabled() && self.front_end.agc_setpoint_dbfs.is_some() {
            return Err(TetraEarError::invalid(
                "sdrplay: agc_setpoint requires an enabled AGC mode",
            ));
        }
        match gain {
            Gain::Auto => {}
            Gain::Db(db) => {
                self.gain_index = gain_index_from_db(db, self.ladder.len());
            }
        }
        self.agc = agc_mode.enabled();

        // The AGC drives `gRdB` only, so the LNA state is programmed either
        // way; with AGC on it is the rung's LNA state that stands.
        self.write_gain();
        let manual_lna = self.front_end.lna_state;
        let manual_if_gr = self.front_end.if_gr;
        let setpoint = self
            .front_end
            .agc_setpoint_dbfs
            .unwrap_or(AGC_SETPOINT_DBFS);
        let channel = self.channel_mut();
        if let Some(lna_state) = manual_lna {
            channel.tuner_params.gain.lna_state = lna_state;
        }
        if let Some(if_gr) = manual_if_gr {
            channel.tuner_params.gain.g_rdb = if_gr;
        }
        channel.ctrl_params.agc.enable = agc_mode.api_value();
        channel.ctrl_params.agc.set_point_dbfs = setpoint;

        if self.streaming {
            // Gain reduction first: with AGC being switched *off*, this is the
            // value it lands on, and with AGC being switched *on* the LNA state
            // must already be right before the loop starts moving `gRdB`.
            let mut applied = self.update(
                "sdrplay_api_Update(Tuner_Gr)",
                UPDATE_TUNER_GR,
                UPDATE_EXT1_NONE,
            );
            if applied.is_ok() {
                applied = self.update(
                    "sdrplay_api_Update(Ctrl_Agc)",
                    UPDATE_CTRL_AGC,
                    UPDATE_EXT1_NONE,
                );
            }
            if let Err(e) = applied {
                // Same partial-success caveat as `set_center_freq`: if
                // `Tuner_Gr` landed and `Ctrl_Agc` did not, the tuner holds the
                // new rung while the AGC mode is unchanged, and `gain()` goes
                // back to reporting the previous request. Self-healing on the
                // next successful `set_gain`.
                let channel = self.channel_mut();
                channel.tuner_params.gain.lna_state = previous_lna_state;
                channel.tuner_params.gain.g_rdb = previous_if_gr;
                channel.ctrl_params.agc.enable = previous_agc_enable;
                channel.ctrl_params.agc.set_point_dbfs = previous_agc_setpoint;
                self.gain_index = previous_index;
                self.agc = previous_agc;
                return Err(e);
            }
        }
        Ok(())
    }

    fn usable_bandwidth_hz(&self) -> u32 {
        // The IF filter follows the sample rate in coarse steps and can be the
        // narrower limit: 1.536 MHz at the default 2.048 MS/s.
        let filter_hz = bandwidth_for_sample_rate(self.sample_rate_hz) * 1_000;
        filter_hz.min(self.sample_rate_hz / 5 * 4)
    }

    fn lost_samples(&self) -> u64 {
        lock(&self.rx.queue).gaps.passed()
    }

    /// Everything that was queued before the change.
    fn stale_after_retune(&self) -> Duration {
        Duration::from_millis(u64::from(QUEUE_DEPTH_MS))
    }

    fn gain(&self) -> Gain {
        if self.agc {
            return Gain::Auto;
        }
        // Explicit `lna_state` / `if_gr` may not be the ladder's canonical
        // pair for this total reduction. Report the nearest advertised rung,
        // rather than the stale pre-override index.
        let gain = self.channel().tuner_params.gain;
        let lna_gr =
            front_end_lna_gr_table(self.device.hw_ver, self.center_freq_hz, self.front_end)
                .get(usize::from(gain.lna_state))
                .copied()
                .unwrap_or(0);
        let total = i32::from(lna_gr) + gain.g_rdb;
        let index = self
            .ladder
            .iter()
            .enumerate()
            .min_by_key(|(_, step)| (step.total_gr_db - total).unsigned_abs())
            .map_or(self.gain_index, |(index, _)| index);
        Gain::Db(index as f32)
    }

    /// Apply crystal frequency correction, in parts per million.
    ///
    /// The RSP family exposes this as `devParams->ppm`, a `double`, so unlike
    /// librtlsdr's integer-ppm control the value is applied exactly.
    fn set_freq_correction_ppm(&mut self, ppm: i32) -> Result<()> {
        self.dev_params_mut().ppm = f64::from(ppm);
        if self.streaming {
            self.update(
                "sdrplay_api_Update(Dev_Ppm)",
                UPDATE_DEV_PPM,
                UPDATE_EXT1_NONE,
            )?;
        }
        self.freq_correction_ppm = ppm;
        Ok(())
    }

    fn freq_correction_ppm(&self) -> i32 {
        self.freq_correction_ppm
    }

    /// Switch the antenna-port bias voltage, on the models that have one.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] on a model with no bias tee — see
    /// [`has_bias_tee`], which is also what
    /// [`Capabilities::supports_bias_tee`] reports.
    fn set_bias_tee(&mut self, enabled: bool) -> Result<()> {
        if !self.caps.supports_bias_tee {
            return Err(super::unsupported(
                Backend::SdrPlay,
                &format!("bias tee ({} has none)", model_name(self.device.hw_ver)),
            ));
        }
        let flag = u8::from(enabled);
        let hw_ver = self.device.hw_ver;
        // The RSPdx family keeps its bias tee in `devParams`; every other
        // model keeps it in the receive channel's model-specific block.
        let (reason, reason_ext1) = if matches!(hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2) {
            self.dev_params_mut().rsp_dx_params.bias_t_enable = flag;
            (UPDATE_NONE, UPDATE_EXT1_RSPDX_BIAS_T)
        } else {
            let channel = self.channel_mut();
            match hw_ver {
                HW_VER_RSP2 => {
                    channel.rsp2_tuner_params.bias_t_enable = flag;
                    (UPDATE_RSP2_BIAS_T, UPDATE_EXT1_NONE)
                }
                HW_VER_RSPDUO => {
                    channel.rsp_duo_tuner_params.bias_t_enable = flag;
                    (UPDATE_RSPDUO_BIAS_T, UPDATE_EXT1_NONE)
                }
                // The RSP1A (and, in the API, the RSP1B) share this block.
                _ => {
                    channel.rsp1a_tuner_params.bias_t_enable = flag;
                    (UPDATE_RSP1A_BIAS_T, UPDATE_EXT1_NONE)
                }
            }
        };
        if self.streaming {
            self.update("sdrplay_api_Update(BiasTControl)", reason, reason_ext1)?;
        }
        Ok(())
    }

    /// Initialise the tuner and start the API's streaming thread.
    fn start_stream(&mut self) -> Result<()> {
        if self.streaming {
            return Ok(());
        }
        self.validate_front_end(self.center_freq_hz, self.sample_rate_hz)?;
        let _ = self.stage_delivery_plan()?;
        let _ = self.stage_front_end()?;
        // All the allocation for this stream happens here, on the caller's
        // thread, so the stream callback never has to.
        self.rx.prepare(self.sample_rate_hz);

        // The leaked reference keeps the context alive for the API's threads;
        // `stop`/`Drop` give it back once `Uninit` confirms they are joined.
        let leaked = Arc::into_raw(Arc::clone(&self.rx));
        let mut callbacks = CallbackFnsT {
            stream_a: Some(stream_a_callback),
            stream_b: None,
            event: Some(event_callback),
        };
        let handle = self.handle();
        // SAFETY: live handle. `callbacks` is a local that outlives the call —
        // the API copies it during `Init` (spec v3.15 §3.15) — and its three
        // fields match `sdrplay_api_CallbackFnsT`'s function-pointer types
        // exactly; `stream_b` is NULL because only tuner A is driven. Neither
        // callback can unwind. `leaked` is a valid `RxContext` pointer that
        // outlives the stream and is handed straight back as `cbContext`.
        let code = unsafe {
            (self.api.init)(
                handle,
                &raw mut callbacks,
                leaked.cast_mut().cast::<c_void>(),
            )
        };
        if code != SUCCESS {
            // SAFETY: `sdrplay_api_Init` failed, so no callback can ever see
            // this pointer; reclaiming the reference here is the only way it is
            // not leaked, and it happens exactly once.
            drop(unsafe { Arc::from_raw(leaked) });
            let mut message = format!(
                "sdrplay: sdrplay_api_Init failed: {} ({code})",
                self.api.error_text(code)
            );
            if let Some(detail) = self.api.last_error_text(&mut self.device) {
                message.push_str(" — ");
                message.push_str(&detail);
            }
            if code == OUT_OF_RANGE || code == HW_VER_ERROR || code == FAIL {
                message.push_str(
                    " (check the sample rate, bandwidth and gain are a combination this \
                     model accepts)",
                );
            }
            return Err(error_of(code, message));
        }
        self.rx_ctx_leaked = NonNull::new(leaked.cast_mut());
        self.streaming = true;
        if self.front_end.hdr == Some(true)
            && self.center_freq_hz >= 2_000_000
            && !self.hdr_outside_band_warned
        {
            tracing::warn!(
                freq_hz = self.center_freq_hz,
                "SDRplay HDR is only available below 2 MHz at fixed API-defined centres; leaving it disabled"
            );
            self.hdr_outside_band_warned = true;
        }
        let samples_per_pkt = self.dev_params_mut().samples_per_pkt;
        let channel = self.channel();
        let applied_rf_hz = channel.tuner_params.rf_freq.rf_hz;
        let applied_if_type = channel.tuner_params.if_type;
        let applied_bw_type = channel.tuner_params.bw_type;
        let decimation = channel.ctrl_params.decimation;
        let hdr_bw = channel.rsp_dx_tuner_params.hdr_bw;
        // `devParams` is API-owned and may have been adjusted during Init;
        // record its observed value rather than asserting cached intent.
        let applied_fs_hz = self.dev_params().fs_freq.fs_hz;
        let hdr_enabled_raw = self.dev_params().rsp_dx_params.hdr_enable;
        tracing::debug!(
            device = %self.info,
            rate_hz = self.sample_rate_hz,
            freq_hz = self.center_freq_hz,
            applied_fs_hz,
            applied_rf_hz,
            applied_if_type,
            applied_bw_type,
            decimation_enabled = decimation.enable,
            decimation_factor = decimation.decimation_factor,
            decimation_wide_band_signal = decimation.wide_band_signal,
            hdr_enabled = hdr_enabled_raw,
            hdr_bw,
            samples_per_pkt,
            "SDRplay streaming"
        );
        if !self.front_end_logged {
            let dev = self.dev_params();
            let channel = self.channel();
            let (antenna, rf_notch, dab_notch, bias_t) = match self.device.hw_ver {
                HW_VER_RSPDX | HW_VER_RSPDX_R2 => (
                    dev.rsp_dx_params.antenna_sel,
                    dev.rsp_dx_params.rf_notch_enable,
                    dev.rsp_dx_params.rf_dab_notch_enable,
                    dev.rsp_dx_params.bias_t_enable,
                ),
                HW_VER_RSP1A | HW_VER_RSP1B => (
                    -1,
                    dev.rsp1a_params.rf_notch_enable,
                    dev.rsp1a_params.rf_dab_notch_enable,
                    channel.rsp1a_tuner_params.bias_t_enable,
                ),
                HW_VER_RSP2 => (
                    channel.rsp2_tuner_params.antenna_sel,
                    channel.rsp2_tuner_params.rf_notch_enable,
                    0,
                    channel.rsp2_tuner_params.bias_t_enable,
                ),
                HW_VER_RSPDUO => (
                    channel.rsp_duo_tuner_params.tuner1_am_port_sel,
                    channel.rsp_duo_tuner_params.rf_notch_enable,
                    channel.rsp_duo_tuner_params.rf_dab_notch_enable,
                    channel.rsp_duo_tuner_params.bias_t_enable,
                ),
                _ => (-1, 0, 0, 0),
            };
            let hdr_enabled = matches!(self.device.hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2)
                .then_some(hdr_enabled_raw);
            let hdr_bw = matches!(self.device.hw_ver, HW_VER_RSPDX | HW_VER_RSPDX_R2)
                .then_some(channel.rsp_dx_tuner_params.hdr_bw);
            tracing::info!(
                device = %self.info,
                rf_hz = applied_rf_hz,
                sample_rate_hz = applied_fs_hz,
                lna_state = channel.tuner_params.gain.lna_state,
                if_gr_db = channel.tuner_params.gain.g_rdb,
                agc = channel.ctrl_params.agc.enable,
                agc_setpoint_dbfs = channel.ctrl_params.agc.set_point_dbfs,
                hdr_enabled = ?hdr_enabled,
                hdr_bw = ?hdr_bw,
                antenna,
                rf_notch,
                dab_notch,
                bias_t,
                "applied SDRplay front-end settings"
            );
            self.front_end_logged = true;
        }
        Ok(())
    }

    /// Block until the stream callback has produced something, then drain it.
    ///
    /// Short reads are normal: this returns whatever the queue holds rather
    /// than waiting for `out` to fill.
    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize> {
        if !self.streaming {
            return Err(TetraEarError::invalid(
                "sdrplay: read() called before start_stream()",
            ));
        }
        if out.is_empty() {
            return Ok(0);
        }

        let deadline = Instant::now() + STREAM_STALL_TIMEOUT;
        loop {
            let taken = {
                let mut queue = lock(&self.rx.queue);
                if queue.samples.is_empty() {
                    let (guard, _timeout) = self
                        .rx
                        .ready
                        .wait_timeout(queue, READ_POLL_INTERVAL)
                        .unwrap_or_else(PoisonError::into_inner);
                    queue = guard;
                }
                let waiting = queue.samples.len();
                let n = queue.gaps.take(out.len(), waiting);
                for (dst, src) in out[..n].iter_mut().zip(queue.samples.drain(..n)) {
                    *dst = src;
                }
                n
            };

            self.drain_events();
            // Samples already drained out of the FIFO are good samples, even
            // if the device has since died: hand them over and let the *next*
            // call report the fault, rather than throwing away a block the
            // caller could still decode.
            if taken > 0 {
                self.report_drops_rate_limited(Instant::now());
                return Ok(taken);
            }
            if let Some(fault) = self.stream_fault() {
                return Err(fault);
            }
            // Nothing arrived. A healthy radio is just slow; a removed one has
            // silently stopped, and must not hang the caller forever (the
            // trait says a hardware read blocks or errors, never returns 0).
            if Instant::now() >= deadline {
                return Err(TetraEarError::unplugged(format!(
                    "sdrplay: no samples for {} s (the device was unplugged, or the SDRplay \
                     API service stopped)",
                    STREAM_STALL_TIMEOUT.as_secs()
                )));
            }
        }
    }

    /// Uninitialise the tuner, stopping the API's streaming thread.
    ///
    /// If `sdrplay_api_Uninit` *refuses*, the stream is left marked as running:
    /// the API's thread may well still be, and claiming otherwise would let a
    /// caller reconfigure the device underneath it. [`Drop`] tries once more
    /// (and releases the device regardless), so the state is never permanent.
    fn stop(&mut self) -> Result<()> {
        if !self.streaming {
            return Ok(());
        }
        let handle = self.handle();
        // SAFETY: live handle. `sdrplay_api_Uninit` stops the stream and tears
        // down the API's processing thread, so no callback can be in flight
        // once it returns successfully — which is exactly the precondition
        // `release_rx_ctx` needs.
        let code = unsafe { (self.api.uninit)(handle) };
        let stopped = code == SUCCESS;
        self.streaming = !stopped;
        self.release_rx_ctx(stopped);

        self.rx.report_drops(&self.info);
        let mut queue = lock(&self.rx.queue);
        queue.samples.clear();
        drop(queue);

        self.api.status("sdrplay_api_Uninit", code)?;
        tracing::debug!(device = %self.info, "SDRplay stopped");
        Ok(())
    }

    fn is_streaming(&self) -> bool {
        self.streaming
    }
}

impl Drop for SdrplaySource {
    /// Uninitialise and release, so an abandoned source never leaves the RSP
    /// claimed against the API service.
    fn drop(&mut self) {
        let stopped = if self.streaming {
            // A second chance for a stream whose `stop` failed: if the API
            // confirms this time, the callback context can finally be
            // reclaimed instead of leaked.
            //
            // SAFETY: live handle, and this is its last use before the release
            // below.
            let code = unsafe { (self.api.uninit)(self.device.dev) };
            self.streaming = false;
            code == SUCCESS
        } else {
            // Not streaming, so there is nothing left to join — unless a
            // context is somehow still outstanding, in which case this build's
            // model of the API is wrong and the safe answer is to keep it.
            self.rx_ctx_leaked.is_none()
        };
        self.release_rx_ctx(stopped);

        // SAFETY: `self.device` is the live, selected device, released exactly
        // once — `SdrplaySource` is not `Clone`, and `Drop` runs once. After
        // this the API's `params`/`channel`/`dev_params` pointers are dangling,
        // and nothing reads them again.
        let code = unsafe { (self.api.release_device)(&raw mut self.device) };
        if code != SUCCESS {
            tracing::warn!(
                device = %self.info,
                error = %self.api.error_text(code),
                "sdrplay_api_ReleaseDevice reported a failure"
            );
        }
    }
}

impl SdrBackend for SdrplaySource {
    const BACKEND: Backend = Backend::SdrPlay;

    /// List attached SDRplay RSPs.
    ///
    /// Returns an empty list — never an error — when the SDRplay API is not
    /// installed or its service is not running, matching the trait contract.
    /// Devices another application has already claimed (`valid == 0`) are
    /// logged at `debug` and left out, because offering them in a picker would
    /// only produce a confusing open failure.
    fn enumerate() -> Vec<DeviceInfo> {
        let api = match api() {
            Ok(api) => api,
            Err(e) => {
                tracing::debug!(error = %e, "SDRplay enumeration skipped");
                return Vec::new();
            }
        };
        let devices = match with_device_api_lock(&api, || get_devices(&api)) {
            Ok(devices) => devices,
            Err(e) => {
                tracing::debug!(error = %e, "SDRplay enumeration failed");
                return Vec::new();
            }
        };

        let mut out = Vec::with_capacity(devices.len());
        for device in &devices {
            let serial = device.serial();
            if device.valid == 0 {
                tracing::debug!(
                    serial = %serial,
                    model = model_name(device.hw_ver),
                    "SDRplay device is not available (claimed by another application?)"
                );
                continue;
            }
            let index = u32::try_from(out.len()).unwrap_or(u32::MAX);
            let mut info = DeviceInfo::new(Backend::SdrPlay, index, model_name(device.hw_ver));
            if !serial.is_empty() {
                info = info
                    .with_args(format!("serial={serial}"))
                    .with_serial(serial);
            }
            out.push(info);
        }
        out
    }

    /// Select an RSP and configure it for TETRA.
    ///
    /// Selection order: [`DeviceInfo::serial`], then a `serial=` device
    /// argument, then [`DeviceInfo::index`] resolved against the current
    /// device list; with none of those, the first available RSP.
    ///
    /// The source initially uses [`DEFAULT_CENTER_FREQ_HZ`], except RSPdx
    /// antenna C starts at 100 MHz and RSP2 Hi-Z at 1 MHz. It uses
    /// [`DEFAULT_SAMPLE_RATE_HZ`], zero-IF and a 1.536 MHz analog bandwidth,
    /// and is not streaming. Gain defaults to AGC at the middle ladder rung;
    /// explicit front-end arguments override the corresponding defaults.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if the SDRplay API library is missing, if its
    /// version is not one this build transcribed, if the service is not
    /// running, if no matching RSP is attached or it is already claimed, or if
    /// a `serial=` argument names nothing.
    fn open(info: &DeviceInfo) -> Result<Self> {
        let api = api()?;
        let front_end = FrontEndOptions::parse(&info.parsed_args())?;
        let device = select_requested(&api, info)?;
        let source = Self::from_selected(api, device, info, front_end)?;
        tracing::info!(
            device = %source.info,
            api_version = source.api.version,
            "opened SDRplay RSP"
        );
        Ok(source)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/sdrplay/tests.rs"]
mod tests;
