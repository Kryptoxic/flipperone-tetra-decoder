// Ported from Rust-TETRA-Decoder 12780f6, src/sdr/airspy.rs.
//! Airspy backend (feature `airspy`) — libairspy, loaded at runtime.
//!
//! **New in this port**: the Python original only speaks to RTL-SDR. Airspy R2
//! and Airspy Mini are a meaningful upgrade for TETRA — 12-bit ADCs instead of
//! 8-bit, a much lower noise figure, and a stable TCXO, so the ppm correction an
//! RTL dongle needs is unnecessary.
//!
//! # Sample rates and decimation
//!
//! Airspy hardware offers only a couple of rates and they are *high*: 10 and
//! 2.5 Msps on the R2, 6 and 3 Msps on the Mini. They are enumerated with
//! `airspy_get_samplerates` at [`open`](SdrBackend::open) time and become the
//! device's [`SampleRateSupport::Discrete`] list — [`R2_SAMPLE_RATES`] and
//! [`MINI_SAMPLE_RATES`] are only a last-resort fallback (and the basis of the
//! R2-vs-Mini label, see [`model_from_sample_rates`]), never the primary source.
//! The lowest reported rate is selected by default because a 25 kHz TETRA
//! channel needs no more, and it is the cheapest option for the USB bus.
//!
//! A 25 kHz TETRA channel at 10 Msps is a 400:1 decimation, so this backend
//! hands `dsp` a much wider stream than the RTL-SDR path does. Decimation is
//! deliberately **not** done here (that is `dsp`'s job); the backend's only
//! obligation is to deliver every sample without overrun, which makes the
//! ring-buffer sizing more demanding than for RTL-SDR — see
//! [`queue_capacity_samples`].
//!
//! # Gain
//!
//! Airspy exposes three separate stages — LNA, mixer, VGA — plus two vendor
//! "one knob" curves that set all three: `airspy_set_linearity_gain` and
//! `airspy_set_sensitivity_gain`, both taking an index in `0..=21`. This backend
//! drives the **linearity** curve, because it keeps the front end backed off in
//! favour of intermodulation performance, and 380–430 MHz is a crowded band
//! where a nearby base station will otherwise generate spurs on top of the
//! channel being decoded. The sensitivity curve is the opposite trade (best
//! noise figure, worst IMD) and is not exposed; the per-stage LNA/mixer/VGA
//! knobs are not exposed either, because the seam deliberately has one gain
//! control.
//!
//! [`Gain::Db`] is mapped onto that curve by [`linearity_step_from_db`] as a
//! **clamped identity**: `28.0` means step 21 (the maximum), `10.4` means step
//! 10. The vendor curve is monotonic but *uncalibrated* — libairspy publishes no
//! dB value per step — so a fabricated dB scale would make
//! [`SdrSource::gain`] report a figure the hardware cannot be
//! held to. Reporting the step index back is honest, and it is what
//! [`Capabilities::gain`] advertises (a `0..=21` range in steps of 1).
//! [`Gain::Auto`] hands the front end to the device's own AGC
//! (`airspy_set_lna_agc` + `airspy_set_mixer_agc`).
//!
//! No ppm control is offered: libairspy has no equivalent of
//! `rtlsdr_set_freq_correction`, and the Airspy TCXO does not need one, so
//! [`Capabilities::supports_ppm_correction`] stays `false` and the trait's
//! default "unsupported" implementation stands.
//!
//! # Native library
//!
//! Opened via [`NativeLibrary`]; **not linked**. Symbols bound:
//!
//! * lifecycle — `airspy_init`, `airspy_open`, `airspy_open_sn`, `airspy_close`
//! * discovery — `airspy_list_devices`
//! * tuning — `airspy_set_freq`, `airspy_set_samplerate`,
//!   `airspy_get_samplerates`
//! * format — `airspy_set_sample_type`
//! * gain — `airspy_set_linearity_gain`, `airspy_set_lna_agc`,
//!   `airspy_set_mixer_agc`
//! * streaming — `airspy_start_rx`, `airspy_stop_rx`, `airspy_is_streaming`
//! * optional — `airspy_set_rf_bias` (bias tee; absent on old builds, which
//!   degrades to [`Capabilities::supports_bias_tee`] `== false`)
//!
//! Three symbols the seam sketch listed are deliberately *not* bound:
//!
//! * `airspy_exit` — it tears down the process-wide libusb context, so calling
//!   it while any other [`AirspySource`] is open would be undefined behaviour.
//!   `airspy_init` is instead called exactly once per process, on the cached
//!   library handle, which is then kept mapped for the process lifetime (that
//!   is also what keeps the resolved function pointers valid — see the
//!   [loader contract](super::loader)).
//! * `airspy_board_id_read` / `airspy_board_id_name` — the enum has a single
//!   valid value (`AIRSPY_BOARD_ID_PROTO_AIRSPY`) for *both* boards, so it
//!   cannot tell an R2 from a Mini. The reported sample rates can
//!   ([`model_from_sample_rates`]), with no extra FFI surface.
//! * `airspy_version_string_read` — the only other way to name the board, but
//!   libairspy writes its NUL terminator at `version[result]`, i.e. one past the
//!   `length` it was given. Depending on that off-by-one for a cosmetic label is
//!   not worth the buffer-overflow foot-gun.
//!
//! # Streaming shape and `unsafe`
//!
//! `airspy_start_rx` is **callback-driven**: libairspy spawns its own threads
//! and calls a C function with an `airspy_transfer` struct. That callback is the
//! sharpest `unsafe` boundary in this crate, and it is handled as follows.
//!
//! * The `rx_callback` shim is `extern "C"` and **cannot unwind**: its body runs
//!   inside `std::panic::catch_unwind`, and a caught payload is
//!   `mem::forget`ten rather than dropped (dropping a payload can itself panic).
//!   A panic sets a flag, returns non-zero — which is how libairspy is told to
//!   stop the stream — and is surfaced as a terminal error from the next
//!   [`read`](SdrSource::read). This containment is belt-and-braces rather than
//!   load-bearing: the release profile is `panic = "abort"`, and since Rust 1.71
//!   an unwind reaching an `extern "C"` boundary aborts anyway. What it buys is
//!   a *diagnosable* failure in a debug build — a stream that reports why it
//!   died — instead of the process dying mid-capture.
//! * `transfer.ctx` is a `*const RxContext` obtained from `Arc::into_raw`, i.e.
//!   a stable heap allocation the source co-owns for as long as it lives. The
//!   extra strong reference handed to libairspy is reclaimed **only** after an
//!   `airspy_stop_rx` returned success, which is where libairspy joins its RX
//!   threads. A successful `airspy_close` is *not* taken as proof: the stop it
//!   performs internally is a no-op that still reports success when the device's
//!   streaming flag is already clear. Until the stop is confirmed the reference
//!   is held (not discarded), so [`stop`](SdrSource::stop) or [`Drop`] can still
//!   reclaim it later; if the driver never confirms, it leaks — a bounded leak
//!   is sound and a premature free is not.
//! * The body does no allocation, no logging and no I/O. It takes one
//!   uncontended mutex, copies into a bounded FIFO, and signals a condvar.
//!
//! A lock-free ring would be nicer. It would be a new dependency, and
//! `std` has no bounded SPSC ring; `Mutex<VecDeque<_>> + Condvar` is the
//! standard-library shape that also gives the consumer the *blocking* wait that
//! [`SdrSource::read`]'s contract requires (a lock-free ring would have to spin
//! or park on top). The lock is held only for a bounded memcpy, never across an
//! FFI call or an allocation. Swapping in `rtrb` later is a change local to this
//! file.
//!
//! Overruns — a consumer too slow for a 10 Msps stream — **drop the incoming
//! block's tail and keep streaming**, as the trait requires: the discontinuity
//! shows up as a gap, is counted, and is reported by
//! [`read`](SdrSource::read)/[`stop`](SdrSource::stop) with `tracing::warn!`
//! (from the *consumer's* thread, never from inside the C callback).
//!
//! Samples are requested as [`AIRSPY_SAMPLE_TYPE_FLOAT32_IQ`] and converted with
//! [`samples::cf32_slice_to_complex`]: libairspy's float output is already in
//! `[-1.0, 1.0]`, so it needs no scaling. `INT16_IQ` with
//! [`samples::cs16_slice_to_complex`] is the lower-bandwidth alternative if USB
//! throughput becomes the constraint.
//! Note the `*_IQ` types are the complex ones; the bare `*_REAL` types deliver
//! the raw undecimated real stream and are not what this backend wants.
//!
//! # Manual hardware test
//!
//! ```text
//! # Linux: the plugdev udev rule from airspy_tools must be installed
//! airspy_info                      # confirm the device is visible at all
//! TETRA_HW_TESTS=1 cargo test --no-default-features --features sdrplay -- --ignored airspy
//! ```
//!
//! Expected: enumeration reports the board serial; tuning to a local TETRA
//! downlink and streaming 1 s at 2.5 Msps (R2) or 3 Msps (Mini) yields no
//! dropped transfers and a power well above the noise floor.

use std::collections::VecDeque;
use std::ffi::{c_int, c_void};
use std::fmt;
use std::mem;
use std::panic::{self, AssertUnwindSafe};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use num_complex::Complex;

use super::{
    Backend, Capabilities, DeviceInfo, FreqRange, Gain, GainSupport, LossCount, SampleFormat,
    SampleRateSupport, SdrBackend, SdrSource, gaps::Gaps, loader::NativeLibrary, samples,
};
use crate::error::{Result, TetraEarError};

// ---------------------------------------------------------------------------
// Vendor constants (libairspy `airspy.h`)
// ---------------------------------------------------------------------------

/// Candidate file names for libairspy, most specific soname first.
///
/// Every platform's spelling is listed unconditionally; the loader keeps the
/// first that opens, which avoids an OS `#[cfg]` here.
pub const LIBRARY_CANDIDATES: &[&str] = &[
    "libairspy.so.0",
    "libairspy.so",
    "libairspy.0.dylib",
    "libairspy.dylib",
    "airspy.dll",
    "libairspy.dll",
];

/// `airspy_sample_type` value for interleaved 32-bit float IQ, the preferred
/// stream format (already normalized, so conversion is a copy).
///
/// `AIRSPY_SAMPLE_FLOAT32_IQ` is the **first** discriminant of libairspy's
/// `airspy_sample_type` enum, hence `0`.
pub const AIRSPY_SAMPLE_TYPE_FLOAT32_IQ: u32 = 0;

/// `airspy_sample_type` value for interleaved signed 16-bit IQ — half the USB
/// bandwidth of float, converted with the Q15 scaling in [`samples`].
///
/// `AIRSPY_SAMPLE_INT16_IQ` is the third discriminant (after `FLOAT32_IQ` and
/// `FLOAT32_REAL`), hence `2`.
pub const AIRSPY_SAMPLE_TYPE_INT16_IQ: u32 = 2;

/// `AIRSPY_SUCCESS`: every libairspy entry point returns this on success.
const AIRSPY_SUCCESS: c_int = 0;

/// `AIRSPY_TRUE`, as returned by `airspy_is_streaming`.
const AIRSPY_TRUE: c_int = 1;

/// `AIRSPY_ERROR_NOT_FOUND`: no board matched, or none is attached.
const AIRSPY_ERROR_NOT_FOUND: c_int = -5;

/// `AIRSPY_ERROR_BUSY`: the board is attached but could not be claimed.
const AIRSPY_ERROR_BUSY: c_int = -6;

/// `AIRSPY_ERROR_LIBUSB`: libusb refused the operation (typically permissions).
const AIRSPY_ERROR_LIBUSB: c_int = -1000;

/// Stock Airspy R2 sample rates, in Hz. Only a fallback for a board whose
/// `airspy_get_samplerates` fails; custom firmware can change them.
pub const R2_SAMPLE_RATES: &[u32] = &[2_500_000, 10_000_000];

/// Stock Airspy Mini sample rates, in Hz. Used to recognize the board, not to
/// configure it.
pub const MINI_SAMPLE_RATES: &[u32] = &[3_000_000, 6_000_000];

/// Number of steps on the vendor linearity/sensitivity gain curves (`0..=21`).
pub const LINEARITY_GAIN_STEPS: u8 = 22;

/// Tuning range of the R820T2 front end used by both boards, in Hz.
pub const FREQ_RANGE: FreqRange = FreqRange::new(24_000_000, 1_800_000_000);

/// Center frequency a freshly opened source comes up on, in Hz.
///
/// 400 MHz sits in the TETRA band and is the Python original's own default
/// (`capture.py`, `TetraCapture.__init__(frequency=400e6)`), so a user who
/// forgets `--freq` lands in the same place on either backend.
pub const DEFAULT_CENTER_FREQ_HZ: u64 = 400_000_000;

// ---------------------------------------------------------------------------
// Tuning knobs for the RX queue
// ---------------------------------------------------------------------------

/// How much signal the RX queue buffers, in milliseconds.
///
/// Large enough that a consumer stalling for a video frame does not lose
/// samples, small enough that a stall is not hidden for long (which would show
/// up downstream as latency rather than as the warning it deserves).
pub const QUEUE_DEPTH_MS: u32 = 100;

/// Floor on the RX queue depth, in complex samples (512 KiB of `Complex<f32>`).
pub const MIN_QUEUE_SAMPLES: usize = 1 << 16;

/// Cap on the RX queue depth, in complex samples (32 MiB of `Complex<f32>`), so
/// a 10 Msps board cannot commit unbounded memory.
pub const MAX_QUEUE_SAMPLES: usize = 1 << 22;

/// Staging buffer the RX callback converts through, in complex samples.
///
/// Preallocated at [`start_stream`](SdrSource::start_stream) so the callback
/// never allocates; a transfer larger than this is converted in several passes.
const RX_SCRATCH_SAMPLES: usize = 8_192;

/// Sanity bound on how many rates `airspy_get_samplerates` may claim.
///
/// Stock firmware reports two. A wild count here would mean the first,
/// count-only call wrote something other than a rate count, so it is refused
/// rather than turned into a huge allocation.
const MAX_REPORTED_SAMPLE_RATES: usize = 64;

/// Sanity bound on `airspy_transfer::sample_count`, in complex samples.
///
/// Real transfers are ~64 Ki samples. Anything past 16 Mi means the struct is
/// not what this build thinks it is, so the callback refuses it instead of
/// building a wild slice.
const MAX_TRANSFER_SAMPLES: usize = 1 << 24;

/// How long [`read`](SdrSource::read) waits on the condvar before re-checking
/// that the device is still streaming.
///
/// The trait says `read` blocks; this only bounds how long it blocks *without
/// noticing* that the radio was unplugged, which libairspy signals by silently
/// ceasing to call the callback.
const READ_POLL_INTERVAL: Duration = Duration::from_millis(200);

// ---------------------------------------------------------------------------
// FFI types
// ---------------------------------------------------------------------------

/// Opaque `struct airspy_device`; only ever handled by pointer.
#[repr(C)]
struct AirspyDevice {
    _opaque: [u8; 0],
}

/// The leading, ABI-stable part of libairspy's `airspy_transfer`.
///
/// The vendor struct continues with `uint64_t dropped_samples` and
/// `enum airspy_sample_type sample_type`, and `dropped_samples` was only added
/// in libairspy 1.0.8 — so the *tail* has two different layouts in the wild
/// while this four-field prefix has always been identical. Declaring only the
/// prefix is sound because the callback receives a `*mut` into a struct C
/// allocated and never reads past the fields below; it also makes the backend
/// work against either vintage of the library. [`AirspyTransferWithLoss`] is
/// the newer one.
#[repr(C)]
struct AirspyTransfer {
    device: *mut AirspyDevice,
    ctx: *mut c_void,
    samples: *mut c_void,
    sample_count: c_int,
}

/// `airspy_transfer` up to `dropped_samples`, from libairspy 1.0.8 on.
#[repr(C)]
struct AirspyTransferWithLoss {
    prefix: AirspyTransfer,
    /// What libairspy dropped before this block, because the callback was too slow.
    dropped_samples: u64,
}

/// `airspy_lib_version_t`.
#[repr(C)]
#[derive(Default)]
struct AirspyVersion {
    major: u32,
    minor: u32,
    revision: u32,
}

/// libairspy's `airspy_sample_block_cb_fn`.
type AirspyRxCallback = unsafe extern "C" fn(*mut AirspyTransfer) -> c_int;

/// The resolved libairspy entry points, plus the handle they came from.
///
/// The [`NativeLibrary`] lives in this same struct, which is what keeps the
/// function pointers valid (see the [loader contract](super::loader), point 3).
/// One `Api` is built per process and cached in [`API`] forever, so the library
/// is never unloaded and `airspy_init` is never run twice.
struct Api {
    library: NativeLibrary,
    list_devices: unsafe extern "C" fn(*mut u64, c_int) -> c_int,
    open: unsafe extern "C" fn(*mut *mut AirspyDevice) -> c_int,
    open_sn: unsafe extern "C" fn(*mut *mut AirspyDevice, u64) -> c_int,
    close: unsafe extern "C" fn(*mut AirspyDevice) -> c_int,
    set_freq: unsafe extern "C" fn(*mut AirspyDevice, u32) -> c_int,
    set_samplerate: unsafe extern "C" fn(*mut AirspyDevice, u32) -> c_int,
    get_samplerates: unsafe extern "C" fn(*mut AirspyDevice, *mut u32, u32) -> c_int,
    set_sample_type: unsafe extern "C" fn(*mut AirspyDevice, u32) -> c_int,
    set_linearity_gain: unsafe extern "C" fn(*mut AirspyDevice, u8) -> c_int,
    set_lna_agc: unsafe extern "C" fn(*mut AirspyDevice, u8) -> c_int,
    set_mixer_agc: unsafe extern "C" fn(*mut AirspyDevice, u8) -> c_int,
    start_rx: unsafe extern "C" fn(*mut AirspyDevice, AirspyRxCallback, *mut c_void) -> c_int,
    stop_rx: unsafe extern "C" fn(*mut AirspyDevice) -> c_int,
    is_streaming: unsafe extern "C" fn(*mut AirspyDevice) -> c_int,
    /// Whether the library is new enough to fill in `dropped_samples`.
    reports_loss: bool,
    /// Absent on libairspy builds predating the bias-tee control.
    set_rf_bias: Option<unsafe extern "C" fn(*mut AirspyDevice, u8) -> c_int>,
}

impl fmt::Debug for Api {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Api")
            .field("library", &self.library.resolved_name())
            .field("bias_tee", &self.set_rf_bias.is_some())
            .finish()
    }
}

impl Api {
    /// Load libairspy, resolve every entry point, and run `airspy_init` once.
    fn load() -> Result<Self> {
        let library = NativeLibrary::open("libairspy", LIBRARY_CANDIDATES)?;

        // SAFETY: each signature below is transcribed from `libairspy/src/airspy.h`
        // (airspy/airspyone_host). All entry points are `extern "C"` (the vendor
        // `ADDCALL` macro is empty on every platform this project targets),
        // return `int`, and take the parameters declared here — `struct
        // airspy_device*` as an opaque pointer, `uint32_t`/`uint8_t`/`uint64_t`
        // as themselves, and the enums as their 32-bit underlying values. The
        // `NativeLibrary` is moved into the struct being built (it is the last
        // field, so every `symbol` call above happens first), which is what
        // keeps these pointers valid for as long as they are reachable.
        let (init, api) = unsafe {
            let init = library.symbol::<unsafe extern "C" fn() -> c_int>("airspy_init")?;
            let mut version = AirspyVersion::default();
            if let Some(ask) = library
                .optional_symbol::<unsafe extern "C" fn(*mut AirspyVersion)>("airspy_lib_version")
            {
                ask(&raw mut version);
            }
            let api = Self {
                list_devices: library.symbol("airspy_list_devices")?,
                open: library.symbol("airspy_open")?,
                open_sn: library.symbol("airspy_open_sn")?,
                close: library.symbol("airspy_close")?,
                set_freq: library.symbol("airspy_set_freq")?,
                set_samplerate: library.symbol("airspy_set_samplerate")?,
                get_samplerates: library.symbol("airspy_get_samplerates")?,
                set_sample_type: library.symbol("airspy_set_sample_type")?,
                set_linearity_gain: library.symbol("airspy_set_linearity_gain")?,
                set_lna_agc: library.symbol("airspy_set_lna_agc")?,
                set_mixer_agc: library.symbol("airspy_set_mixer_agc")?,
                start_rx: library.symbol("airspy_start_rx")?,
                stop_rx: library.symbol("airspy_stop_rx")?,
                is_streaming: library.symbol("airspy_is_streaming")?,
                reports_loss: (version.major, version.minor, version.revision) >= (1, 0, 8),
                set_rf_bias: library.optional_symbol("airspy_set_rf_bias"),
                library,
            };
            (init, api)
        };

        // SAFETY: `airspy_init` takes no arguments and creates the process-wide
        // libusb context. It runs exactly once per process: `API` caches the
        // successful `Api`, and the library it was resolved from is never
        // unloaded, so the context can never be re-created underneath a live
        // handle. Its counterpart `airspy_exit` is deliberately never called
        // (see the module docs).
        let code = unsafe { init() };
        Self::status("airspy_init", code)?;
        Ok(api)
    }

    /// Map a libairspy return code onto the crate error type.
    fn status(operation: &str, code: c_int) -> Result<()> {
        if code == AIRSPY_SUCCESS {
            return Ok(());
        }
        Err(Self::error(operation, code))
    }

    /// Build the [`TetraEarError::Sdr`] for a failed libairspy call.
    fn error(operation: &str, code: c_int) -> TetraEarError {
        let mut message = format!(
            "airspy: {operation} failed: {} ({code})",
            error_code_name(code)
        );
        if matches!(
            code,
            AIRSPY_ERROR_NOT_FOUND | AIRSPY_ERROR_BUSY | AIRSPY_ERROR_LIBUSB
        ) {
            message.push_str(USB_ACCESS_HINT);
        }
        let kind = match code {
            AIRSPY_ERROR_NOT_FOUND => TetraEarError::not_found,
            AIRSPY_ERROR_BUSY => TetraEarError::refused,
            // While opening this means permissions; later, any failed transfer.
            AIRSPY_ERROR_LIBUSB if operation.starts_with("airspy_open") => TetraEarError::refused,
            _ => TetraEarError::device,
        };
        kind(message)
    }
}

/// Appended to the errors that in practice mean "the OS will not let us claim
/// the device", which is the case the Python original prints a banner for
/// (`capture.py`'s Zadig instructions).
const USB_ACCESS_HINT: &str = " — check the Airspy is plugged in and that this user may claim it \
     (Linux: install the airspy udev rules and join the plugdev group; \
     Windows: install the WinUSB driver with Zadig; \
     also make sure no other program has the device open)";

/// Spell a libairspy `airspy_error` code, for diagnosable messages.
///
/// A pure table rather than a binding of `airspy_error_name`: the values are
/// part of the vendor ABI and never change, and keeping this in Rust means one
/// less FFI signature to get wrong and one more thing that can be unit-tested.
/// Transcribed from the `airspy_error` enum in `libairspy/src/airspy.h`.
#[must_use]
pub fn error_code_name(code: c_int) -> &'static str {
    match code {
        AIRSPY_SUCCESS => "AIRSPY_SUCCESS",
        AIRSPY_TRUE => "AIRSPY_TRUE",
        -2 => "AIRSPY_ERROR_INVALID_PARAM",
        AIRSPY_ERROR_NOT_FOUND => "AIRSPY_ERROR_NOT_FOUND",
        AIRSPY_ERROR_BUSY => "AIRSPY_ERROR_BUSY",
        -11 => "AIRSPY_ERROR_NO_MEM",
        AIRSPY_ERROR_LIBUSB => "AIRSPY_ERROR_LIBUSB",
        -1001 => "AIRSPY_ERROR_THREAD",
        -1002 => "AIRSPY_ERROR_STREAMING_THREAD_ERR",
        -1003 => "AIRSPY_ERROR_STREAMING_STOPPED",
        -9999 => "AIRSPY_ERROR_OTHER",
        _ => "unknown airspy error",
    }
}

// ---------------------------------------------------------------------------
// Process-wide library handle
// ---------------------------------------------------------------------------

/// The one [`Api`] this process ever builds.
///
/// Cached rather than reloaded per call for two reasons that are both soundness
/// arguments, not optimizations: `airspy_init` must run exactly once against a
/// given mapping of the library (it creates the libusb context), and the
/// function pointers handed out must not outlive that mapping. A failure is
/// *not* cached, so a user who installs the driver and restarts enumeration —
/// e.g. reopens the GUI device picker — picks it up.
static API: Mutex<Option<Arc<Api>>> = Mutex::new(None);

/// Get (loading on first use) the process-wide libairspy binding.
fn api() -> Result<Arc<Api>> {
    let mut slot = lock(&API);
    if let Some(api) = slot.as_ref() {
        return Ok(Arc::clone(api));
    }
    let api = Arc::new(Api::load()?);
    *slot = Some(Arc::clone(&api));
    tracing::debug!(library = api.library.resolved_name(), "libairspy ready");
    Ok(api)
}

/// See [`driver_available`](super::driver_available).
pub(super) fn available() -> Result<()> {
    api().map(drop)
}

/// Lock a mutex, treating poisoning as "the data is still usable".
///
/// A panic in the RX callback can poison the queue lock; the queue is a plain
/// FIFO of samples with no invariant that a partial push could break, so
/// refusing to look at it afterwards would turn a recoverable overrun into a
/// wedged radio. The panic itself is reported through
/// [`RxContext::panicked`] instead.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------
// RX queue
// ---------------------------------------------------------------------------

/// The bounded FIFO the RX callback fills and [`read`](SdrSource::read) drains.
struct RxQueue {
    /// Converted, normalized samples awaiting a consumer.
    samples: VecDeque<Complex<f32>>,
    /// Preallocated staging buffer for [`samples::cf32_slice_to_complex`], so
    /// the shared conversion path is used without allocating in the callback.
    scratch: Vec<Complex<f32>>,
    /// Where samples are missing among them.
    gaps: Gaps,
    /// Maximum `samples.len()`; never above `samples.capacity()`, which is what
    /// makes the callback's pushes allocation-free.
    limit: usize,
}

/// State shared between the driver's RX thread and the consumer.
///
/// Lives in an `Arc` whose address is what libairspy is handed as its callback
/// context, so the allocation is stable for the whole life of the stream.
struct RxContext {
    queue: Mutex<RxQueue>,
    /// Signalled after every push, so a blocked reader wakes promptly.
    ready: Condvar,
    /// Complex samples discarded because the queue was full, since the last
    /// report. Reported by the *consumer*, never logged from the callback.
    dropped: AtomicU64,
    /// Whether transfers are [`AirspyTransferWithLoss`].
    reports_loss: AtomicBool,
    /// Set when the callback caught an unwind; makes the stream terminal.
    panicked: AtomicBool,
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
            dropped: AtomicU64::new(0),
            reports_loss: AtomicBool::new(false),
            panicked: AtomicBool::new(false),
        }
    }

    /// Size the queue for `rate_hz` and clear every trace of a previous stream.
    ///
    /// Called from [`start_stream`](SdrSource::start_stream) *before*
    /// `airspy_start_rx`, so all the allocation happens on the caller's thread
    /// and never on the driver's.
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
        self.dropped.store(0, Ordering::Relaxed);
        self.panicked.store(false, Ordering::Release);
    }

    /// Push one transfer's worth of interleaved floats, dropping any tail that
    /// does not fit.
    ///
    /// `missing` is what libairspy itself lost before this block.
    fn push(&self, interleaved: &[f32], missing: u64) {
        let offered = interleaved.len() / 2;
        let mut queue = lock(&self.queue);
        // Destructured so the FIFO and the staging buffer can be borrowed at
        // once; `queued` rather than `samples` to keep the `samples` module
        // (the shared converter) readable below.
        let RxQueue {
            samples: queued,
            scratch,
            gaps,
            limit,
        } = &mut *queue;
        gaps.mark(queued.len(), missing);

        let room = limit.saturating_sub(queued.len());
        let accepted = room.min(offered);
        let mut remaining = &interleaved[..accepted * 2];
        while !remaining.is_empty() {
            // Convert in scratch-sized passes: no allocation, any transfer size,
            // and the normalization stays in the one shared `samples` helper.
            let take = remaining.len().min(scratch.len() * 2);
            let (chunk, rest) = remaining.split_at(take);
            let converted = samples::cf32_slice_to_complex(chunk, scratch);
            // Never reallocates: `limit <= queued.capacity()` after `prepare`.
            queued.extend(scratch[..converted].iter().copied());
            remaining = rest;
        }
        let overrun = (offered - accepted) as u64;
        gaps.mark(queued.len(), overrun);
        drop(queue);

        self.dropped
            .fetch_add(missing.saturating_add(overrun), Ordering::Relaxed);
        self.ready.notify_one();
    }

    /// Log and clear the overrun counter, if anything was dropped.
    fn report_drops(&self, device: &DeviceInfo) {
        let dropped = self.dropped.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            tracing::warn!(
                device = %device,
                dropped_samples = dropped,
                "Airspy RX queue overran; the consumer is slower than the radio"
            );
        }
    }
}

/// RX queue depth for `rate_hz`, in complex samples.
///
/// [`QUEUE_DEPTH_MS`] of signal, clamped to
/// `MIN_QUEUE_SAMPLES..=MAX_QUEUE_SAMPLES`. At the Airspy's 10 Msps that is 1 Mi
/// samples (8 MiB); at the Mini's 3 Msps, 300 Ki (2.4 MiB).
#[must_use]
pub fn queue_capacity_samples(rate_hz: u32) -> usize {
    let by_time = u64::from(rate_hz) * u64::from(QUEUE_DEPTH_MS) / 1_000;
    usize::try_from(by_time)
        .unwrap_or(MAX_QUEUE_SAMPLES)
        .clamp(MIN_QUEUE_SAMPLES, MAX_QUEUE_SAMPLES)
}

// ---------------------------------------------------------------------------
// The RX callback
// ---------------------------------------------------------------------------

/// libairspy's RX callback: copy one transfer into the source's queue.
///
/// Returns `0` to keep streaming and non-zero to make libairspy stop, which is
/// used for every "this transfer makes no sense" case as well as for a caught
/// panic.
///
/// # Safety
///
/// Called by libairspy on its own thread with a pointer to a live
/// `airspy_transfer`. It must therefore be true that:
///
/// * `transfer` (when non-null) points to an initialized `airspy_transfer`
///   whose first four fields are the ones [`AirspyTransfer`] declares;
/// * `transfer.ctx` is the `Arc<RxContext>` pointer given to `airspy_start_rx`,
///   whose allocation the [`AirspySource`] keeps alive past
///   `airspy_stop_rx` — see the module docs;
/// * `transfer.samples` points to `2 * sample_count` initialized, 4-byte
///   aligned `f32`s that stay valid until this call returns, which is what the
///   `AIRSPY_SAMPLE_FLOAT32_IQ` contract promises.
unsafe extern "C" fn rx_callback(transfer: *mut AirspyTransfer) -> c_int {
    if transfer.is_null() {
        return 1;
    }
    // SAFETY: non-null by the check above, and valid + initialized for the
    // declared prefix by this function's contract. Only a shared borrow is
    // taken; nothing in the transfer is written.
    let whole = transfer.cast_const();
    let transfer = unsafe { &*whole };

    let ctx = transfer.ctx.cast_const().cast::<RxContext>();
    if ctx.is_null() {
        return 1;
    }
    // SAFETY: `ctx` is the pointer `start_stream` produced with
    // `Arc::into_raw`. That allocation outlives every callback because the
    // source holds a second strong reference and only reclaims the leaked one
    // after `airspy_stop_rx`/`airspy_close` reported success. Borrowing (rather
    // than rebuilding the `Arc`) means no refcount traffic and no chance of
    // dropping the allocation here.
    let ctx = unsafe { &*ctx };

    let Ok(count) = usize::try_from(transfer.sample_count) else {
        return 1; // negative sample_count: nonsense, stop.
    };
    let Some(floats) = count.checked_mul(2) else {
        return 1;
    };
    if count > MAX_TRANSFER_SAMPLES {
        return 1;
    }
    if count == 0 {
        return 0;
    }
    if transfer.samples.is_null() {
        return 1;
    }

    // SAFETY: `samples` is libairspy's conversion buffer, holding
    // `2 * sample_count` `f32`s (one I and one Q per complex sample) for the
    // duration of this call; it is `malloc`ed by the driver and so is at least
    // 4-byte aligned. `count` is bounded above, so `floats * 4` cannot exceed
    // `isize::MAX`. The slice borrow ends before this function returns.
    let interleaved = unsafe { std::slice::from_raw_parts(transfer.samples.cast::<f32>(), floats) };

    let missing = if ctx.reports_loss.load(Ordering::Relaxed) {
        // SAFETY: the flag is set only for libraries whose transfers have the longer layout.
        unsafe { (*whole.cast::<AirspyTransferWithLoss>()).dropped_samples }
    } else {
        0
    };

    // The `extern "C"` boundary must never unwind. `push` does not panic in
    // practice (it allocates nothing and indexes only checked ranges), but a
    // future edit must not be able to turn a bug here into undefined behaviour.
    match panic::catch_unwind(AssertUnwindSafe(|| ctx.push(interleaved, missing))) {
        Ok(()) => 0,
        Err(payload) => {
            // Dropping a panic payload can itself panic, and unwinding out of
            // here is UB; leaking a few bytes on a path that already means the
            // process is in trouble is the sound trade.
            mem::forget(payload);
            ctx.panicked.store(true, Ordering::Release);
            ctx.ready.notify_all();
            1
        }
    }
}

// ---------------------------------------------------------------------------
// The source
// ---------------------------------------------------------------------------

/// An open Airspy R2 or Mini.
pub struct AirspySource {
    /// Entry points plus the [`NativeLibrary`] they were resolved from, which
    /// is what keeps them valid (see [`NativeLibrary::symbol`]'s contract).
    api: Arc<Api>,
    /// `struct airspy_device*` from `airspy_open`/`airspy_open_sn`; closed by
    /// [`Drop`].
    device: NonNull<AirspyDevice>,
    info: DeviceInfo,
    caps: Capabilities,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    gain: Gain,
    streaming: bool,
    /// Shared with the RX callback; see [`RxContext`].
    rx: Arc<RxContext>,
    /// The strong reference handed to `airspy_start_rx`, awaiting reclamation.
    ///
    /// Always equal to `Arc::as_ptr(&self.rx)` while streaming; held explicitly
    /// so [`stop`](SdrSource::stop) gives back exactly what
    /// [`start_stream`](SdrSource::start_stream) leaked, once and only once.
    rx_ctx_leaked: Option<NonNull<RxContext>>,
}

// SAFETY: `AirspySource` owns two raw pointers, and both are safe to move
// between threads:
//
// * `device` is an opaque libairspy handle with no thread affinity — libairspy
//   itself hands it to the RX threads it spawns. It must not be used from two
//   threads *at once*, and it cannot be: every `SdrSource` method takes
//   `&mut self`, and the trait requires `Send` but deliberately not `Sync`, so
//   the sample-pump thread owns the source exclusively (see `sdr::SdrSource`,
//   "Threading").
// * `rx_ctx_leaked` points into an `Arc<RxContext>` allocation, and `RxContext`
//   is `Send + Sync` (a `Mutex`, a `Condvar` and two atomics), which is
//   precisely why the driver thread may touch it while this thread does.
//
// Nothing else in the struct is thread-affine.
unsafe impl Send for AirspySource {}

impl AirspySource {
    /// Capabilities of a stock Airspy, before `airspy_get_samplerates` is
    /// consulted.
    ///
    /// Gain is modelled as a 0–21 step range in "dB" units on the vendor
    /// linearity curve: the curve is monotonic but not calibrated in true dB,
    /// so the numbers are indices the operator turns up or down, and
    /// [`GainSupport::nearest_db`] rounds them to whole steps. See the module
    /// docs for why no dB scale is invented on top.
    #[must_use]
    pub fn default_capabilities() -> Capabilities {
        Capabilities::new(
            FREQ_RANGE,
            SampleRateSupport::Discrete(R2_SAMPLE_RATES.to_vec()),
            GainSupport::Range {
                min_db: 0.0,
                max_db: f32::from(LINEARITY_GAIN_STEPS - 1),
                step_db: 1.0,
            },
            SampleFormat::Cf32,
        )
        .with_agc(true)
        .with_bias_tee(true)
    }

    /// The vendor library this source was opened against.
    #[must_use]
    pub fn library(&self) -> &NativeLibrary {
        &self.api.library
    }

    /// Complex samples dropped to overrun since the counter was last reported.
    #[must_use]
    pub fn dropped_samples(&self) -> u64 {
        self.rx.dropped.load(Ordering::Relaxed)
    }

    /// Ask libairspy which rates this board supports.
    ///
    /// Two calls, as the vendor API requires: `len == 0` writes the *count* into
    /// the first `u32`, then a second call fills a buffer of that size.
    fn query_sample_rates(&self) -> Result<Vec<u32>> {
        let device = self.device.as_ptr();
        let mut count: u32 = 0;
        // SAFETY: `airspy_get_samplerates(device, buffer, 0)` writes exactly one
        // `uint32_t` — the number of supported rates — to `buffer`, so a single
        // local is the right destination. `device` is the live handle this
        // source owns.
        let code = unsafe { (self.api.get_samplerates)(device, &raw mut count, 0) };
        Api::status("airspy_get_samplerates (count)", code)?;

        let len = usize::try_from(count).unwrap_or(0);
        if len == 0 || len > MAX_REPORTED_SAMPLE_RATES {
            return Err(TetraEarError::device(format!(
                "airspy: the board reported {count} sample rates, which cannot be right"
            )));
        }

        let mut rates = vec![0u32; len];
        // SAFETY: `rates` has room for exactly `count` `uint32_t`s, which is
        // what the second form of the call writes; libairspy rejects any `len`
        // above the supported count rather than overrunning.
        let code = unsafe { (self.api.get_samplerates)(device, rates.as_mut_ptr(), count) };
        Api::status("airspy_get_samplerates", code)?;

        rates.retain(|hz| *hz > 0);
        rates.sort_unstable();
        rates.dedup();
        if rates.is_empty() {
            return Err(TetraEarError::device(
                "airspy: the board reported no usable sample rates",
            ));
        }
        Ok(rates)
    }

    /// Bring a freshly opened device to a known, streamable state.
    ///
    /// Runs after the handle is already owned by `self`, so any failure unwinds
    /// through [`Drop`] and closes the device — no manual cleanup path.
    fn configure_defaults(&mut self) -> Result<()> {
        let device = self.device.as_ptr();

        // SAFETY: live handle; the sample type is one of the vendor enum's
        // discriminants, passed as its 32-bit value.
        let code = unsafe { (self.api.set_sample_type)(device, AIRSPY_SAMPLE_TYPE_FLOAT32_IQ) };
        Api::status("airspy_set_sample_type", code)?;

        let rates = match self.query_sample_rates() {
            Ok(rates) => rates,
            Err(e) => {
                // Falling back beats refusing to use an otherwise healthy radio,
                // but it is a real anomaly, so it is loud.
                tracing::warn!(error = %e, "airspy: sample-rate query failed; assuming the stock R2 rates");
                R2_SAMPLE_RATES.to_vec()
            }
        };
        self.info.label = model_from_sample_rates(&rates).to_owned();
        tracing::debug!(
            device = %self.info,
            rates_hz = ?rates,
            "Airspy sample rates"
        );
        let lowest = rates.first().copied().unwrap_or(R2_SAMPLE_RATES[0]);
        self.caps.sample_rates = SampleRateSupport::Discrete(rates);
        self.caps.supports_bias_tee = self.api.set_rf_bias.is_some();

        // The narrowest rate the board offers is still ~100x a TETRA channel.
        self.set_sample_rate(lowest)?;
        self.set_center_freq(DEFAULT_CENTER_FREQ_HZ)?;
        self.set_gain(Gain::Auto)?;
        // `capture.py` disables the bias tee at open and swallows the
        // `AttributeError` from an older DLL. Same policy here, and the same as
        // the RTL-SDR backend's: powering DC down is worth attempting, but a
        // board that refuses is still perfectly good for receiving, so this
        // must not be the thing that fails `open`.
        if self.caps.supports_bias_tee
            && let Err(e) = self.set_bias_tee(false)
        {
            tracing::debug!(error = %e, "could not disable the Airspy bias tee at open");
        }
        Ok(())
    }

    /// Whether libairspy still considers the device to be streaming.
    fn driver_is_streaming(&self) -> bool {
        // SAFETY: live handle; the call only reads two flags out of the device
        // struct and is what libairspy documents for exactly this poll.
        unsafe { (self.api.is_streaming)(self.device.as_ptr()) == AIRSPY_TRUE }
    }

    /// Give back the strong reference handed to `airspy_start_rx`.
    ///
    /// `rx_threads_joined` must be `true` only when *this* call's
    /// `airspy_stop_rx` returned success, because that is what guarantees
    /// libairspy has joined its RX threads and will never touch the context
    /// again. When it cannot be established the reference is **not** given back:
    /// an unreclaimed `Arc` wastes a few dozen bytes, whereas freeing a context
    /// a live driver thread still holds would be undefined behaviour.
    ///
    /// Nothing is lost by waiting, either — the pointer is *kept*, not
    /// discarded, so a later attempt ([`stop`](SdrSource::stop) again, or
    /// [`Drop`]'s retry) can still reclaim it. It only leaks for good if the
    /// driver never once confirms the stop.
    fn release_rx_ctx(&mut self, rx_threads_joined: bool) {
        let Some(leaked) = self.rx_ctx_leaked else {
            return;
        };
        if !rx_threads_joined {
            tracing::warn!(
                device = %self.info,
                "libairspy did not confirm the RX threads stopped; holding on to the callback context"
            );
            return;
        }
        // Cleared *before* the reclaim, and only on this path, so the reference
        // can never be given back twice however often this is called.
        self.rx_ctx_leaked = None;
        // SAFETY: `leaked` came from `Arc::into_raw` in `start_stream` and is
        // reclaimed exactly once (the field is cleared above, and it is the only
        // place that produces `Some`). The caller asserted the driver's RX
        // threads are joined, so no other thread can hold a borrow of the
        // context any more.
        drop(unsafe { Arc::from_raw(leaked.as_ptr().cast_const()) });
    }
}

/// Map a [`Gain::Db`] request onto a vendor linearity-curve step (`0..=21`).
///
/// A clamped identity, rounding half away from zero: the curve is uncalibrated,
/// so "dB" here *is* the step index (see the module docs). `NaN` maps to the
/// minimum, which is the safe end for a front end.
#[must_use]
pub fn linearity_step_from_db(db: f32) -> u8 {
    if db.is_nan() {
        return 0;
    }
    let max = f32::from(LINEARITY_GAIN_STEPS - 1);
    // Clamped first, so the cast is exact and cannot saturate.
    db.clamp(0.0, max).round() as u8
}

/// Name the board from the sample rates it reports.
///
/// `airspy_board_id_read` returns the same id for both boards, but their rate
/// tables differ — 10/2.5 Msps on the R2, 6/3 Msps on the Mini — so this is the
/// cheapest reliable way to label a device (and it needs no extra FFI).
#[must_use]
pub fn model_from_sample_rates(rates: &[u32]) -> &'static str {
    if rates.contains(&10_000_000) {
        "Airspy R2"
    } else if rates.contains(&6_000_000) {
        "Airspy Mini"
    } else {
        "Airspy"
    }
}

/// Parse a serial as libairspy spells it: 16 hexadecimal digits, `0x` optional.
fn parse_serial(text: &str) -> Result<u64> {
    let trimmed = text.trim();
    let digits = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u64::from_str_radix(digits, 16).map_err(|e| {
        TetraEarError::invalid(format!(
            "airspy: {text:?} is not an Airspy serial ({e}); expected up to 16 hex digits, \
             as printed by `airspy_info`"
        ))
    })
}

/// Format a serial the way `airspy_info` and [`DeviceInfo::serial`] show it.
fn format_serial(serial: u64) -> String {
    format!("{serial:016X}")
}

/// The serials of every attached board, in libairspy's enumeration order.
fn list_serials(api: &Api) -> Result<Vec<u64>> {
    // SAFETY: with a null buffer and a zero count, `airspy_list_devices` only
    // counts devices — the vendor's own `airspy_info` uses exactly this form.
    let count = unsafe { (api.list_devices)(ptr::null_mut(), 0) };
    if count < 0 {
        return Err(Api::error("airspy_list_devices (count)", count));
    }
    let len = usize::try_from(count).unwrap_or(0);
    if len == 0 {
        return Ok(Vec::new());
    }

    let mut serials = vec![0u64; len];
    // SAFETY: the buffer holds exactly `count` `uint64_t`s, which is the length
    // being declared; libairspy writes at most that many and zeroes the rest.
    let filled = unsafe { (api.list_devices)(serials.as_mut_ptr(), count) };
    if filled < 0 {
        return Err(Api::error("airspy_list_devices", filled));
    }
    serials.truncate(usize::try_from(filled).unwrap_or(0).min(len));
    Ok(serials)
}

/// Work out which board [`DeviceInfo`] is asking for.
///
/// `None` means "whichever libairspy opens first", which is what a bare
/// `--device airspy` should do.
fn requested_serial(api: &Api, info: &DeviceInfo) -> Result<Option<u64>> {
    if let Some(serial) = info.serial.as_deref() {
        return parse_serial(serial).map(Some);
    }
    if let Some(serial) = info.parsed_args().get("serial") {
        return parse_serial(serial).map(Some);
    }
    if info.index == 0 {
        return Ok(None);
    }
    // A non-zero index only means anything against a fresh enumeration, so
    // resolve it to the stable identifier before opening.
    let serials = list_serials(api)?;
    let wanted = usize::try_from(info.index).unwrap_or(usize::MAX);
    serials.get(wanted).copied().map(Some).ok_or_else(|| {
        TetraEarError::not_found(format!(
            "airspy: no device at index {} ({} attached)",
            info.index,
            serials.len()
        ))
    })
}

impl fmt::Debug for AirspySource {
    /// Hand-written: the raw handles are not worth printing, and reading the
    /// queue depth here could contend with the RX callback.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AirspySource")
            .field("device", &self.info)
            .field("library", &self.api.library.resolved_name())
            .field("center_freq_hz", &self.center_freq_hz)
            .field("sample_rate_hz", &self.sample_rate_hz)
            .field("gain", &self.gain)
            .field("streaming", &self.streaming)
            .field("dropped_samples", &self.dropped_samples())
            .finish()
    }
}

impl SdrSource for AirspySource {
    fn backend(&self) -> Backend {
        Backend::Airspy
    }

    fn device(&self) -> &DeviceInfo {
        &self.info
    }

    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// Retune the R820T2. Safe while streaming, which is what a scan needs.
    fn set_center_freq(&mut self, hz: u64) -> Result<()> {
        if !self.caps.freq.contains(hz) {
            return Err(TetraEarError::unsupported(format!(
                "airspy: {hz} Hz is outside the tunable range {}–{} Hz",
                self.caps.freq.min_hz, self.caps.freq.max_hz
            )));
        }
        // Infallible given the range check (the ceiling is 1.8 GHz), but written
        // as a conversion rather than a cast so it stays true if the range moves.
        let narrowed = u32::try_from(hz).map_err(|e| {
            TetraEarError::unsupported(format!("airspy: {hz} Hz does not fit libairspy's u32: {e}"))
        })?;
        // SAFETY: live handle; `airspy_set_freq` takes the frequency in Hz as a
        // `uint32_t` and only issues a control transfer.
        let code = unsafe { (self.api.set_freq)(self.device.as_ptr(), narrowed) };
        Api::status("airspy_set_freq", code)?;
        self.center_freq_hz = hz;
        Ok(())
    }

    fn center_freq(&self) -> u64 {
        self.center_freq_hz
    }

    /// Snap to one of the rates the board reported and apply it.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] while streaming (libairspy reconfigures its
    /// transfer buffers here), or if the driver rejects the rate.
    fn set_sample_rate(&mut self, hz: u32) -> Result<()> {
        if self.streaming {
            return Err(TetraEarError::invalid(
                "airspy: stop the stream before changing the sample rate",
            ));
        }
        let target =
            self.caps.sample_rates.nearest(hz).ok_or_else(|| {
                TetraEarError::device("airspy: the board reported no sample rates")
            })?;
        // Same 100 kHz threshold the Python original warns at (`capture.py`).
        if target.abs_diff(hz) > 100_000 {
            tracing::warn!(
                requested_hz = hz,
                applied_hz = target,
                "requested Airspy sample rate is unsupported; using the nearest"
            );
        }
        // SAFETY: live handle; `airspy_set_samplerate` takes Hz as a `uint32_t`
        // and validates the value against the board's own table.
        let code = unsafe { (self.api.set_samplerate)(self.device.as_ptr(), target) };
        Api::status("airspy_set_samplerate", code)?;
        self.sample_rate_hz = target;
        Ok(())
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate_hz
    }

    /// Drive the vendor linearity curve, or hand over to the board's AGC.
    ///
    /// See the module docs for why the linearity curve is used and why the dB
    /// value is treated as the curve's step index.
    fn set_gain(&mut self, gain: Gain) -> Result<()> {
        let device = self.device.as_ptr();
        match gain {
            Gain::Auto => {
                // SAFETY: live handle; both calls take a `uint8_t` flag.
                let code = unsafe { (self.api.set_lna_agc)(device, 1) };
                Api::status("airspy_set_lna_agc", code)?;
                // SAFETY: as above.
                let code = unsafe { (self.api.set_mixer_agc)(device, 1) };
                Api::status("airspy_set_mixer_agc", code)?;
                self.gain = Gain::Auto;
            }
            Gain::Db(db) => {
                let step = linearity_step_from_db(db);
                // SAFETY: live handle; `airspy_set_linearity_gain` takes a
                // `uint8_t` index and clamps it internally. It also clears the
                // LNA and mixer AGC itself, so no separate call is needed to
                // leave `Gain::Auto`.
                let code = unsafe { (self.api.set_linearity_gain)(device, step) };
                Api::status("airspy_set_linearity_gain", code)?;
                self.gain = Gain::Db(f32::from(step));
            }
        }
        Ok(())
    }

    fn lost_samples(&self) -> u64 {
        lock(&self.rx.queue).gaps.passed()
    }

    /// Builds of libairspy before 1.0.8 keep their own losses to themselves.
    fn loss_count(&self) -> LossCount {
        if self.api.reports_loss {
            LossCount::Exact
        } else {
            LossCount::Estimated
        }
    }

    /// Everything that was queued before the change.
    fn stale_after_retune(&self) -> Duration {
        Duration::from_millis(u64::from(QUEUE_DEPTH_MS))
    }

    fn gain(&self) -> Gain {
        self.gain
    }

    /// Switch the antenna-port bias voltage.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] when the loaded libairspy predates
    /// `airspy_set_rf_bias` — which is also reported as
    /// [`Capabilities::supports_bias_tee`] `== false`.
    fn set_bias_tee(&mut self, enabled: bool) -> Result<()> {
        let set_rf_bias = self
            .api
            .set_rf_bias
            .ok_or_else(|| super::unsupported(Backend::Airspy, "bias tee (libairspy too old)"))?;
        // SAFETY: live handle; `airspy_set_rf_bias` takes a `uint8_t` flag.
        let code = unsafe { set_rf_bias(self.device.as_ptr(), u8::from(enabled)) };
        Api::status("airspy_set_rf_bias", code)
    }

    /// Start the driver's RX threads and begin filling the queue.
    fn start_stream(&mut self) -> Result<()> {
        if self.streaming {
            return Ok(());
        }
        // All the allocation for this stream happens here, on the caller's
        // thread, so the RX callback never has to.
        self.rx.prepare(self.sample_rate_hz);
        self.rx
            .reports_loss
            .store(self.api.reports_loss, Ordering::Relaxed);

        let device = self.device.as_ptr();
        // SAFETY: live handle. Re-asserted rather than assumed: a caller may
        // have driven the device through another path between streams, and a
        // mismatch here would make the callback misread the transfer buffer.
        let code = unsafe { (self.api.set_sample_type)(device, AIRSPY_SAMPLE_TYPE_FLOAT32_IQ) };
        Api::status("airspy_set_sample_type", code)?;

        // The leaked reference keeps the context alive for the driver threads;
        // `stop`/`Drop` give it back once libairspy confirms they are joined.
        let leaked = Arc::into_raw(Arc::clone(&self.rx));
        // SAFETY: live handle. `rx_callback` matches libairspy's
        // `airspy_sample_block_cb_fn` (an `extern "C" fn(airspy_transfer*) -> int`)
        // and cannot unwind; `leaked` is a valid `RxContext` pointer that
        // outlives the stream, and is handed straight back to the callback as
        // `transfer.ctx`.
        let code = unsafe { (self.api.start_rx)(device, rx_callback, leaked.cast_mut().cast()) };
        if code != AIRSPY_SUCCESS {
            // SAFETY: `airspy_start_rx` failed, so no callback can ever see this
            // pointer; reclaiming the reference here is the only way it is not
            // leaked, and it happens exactly once.
            drop(unsafe { Arc::from_raw(leaked) });
            return Err(Api::error("airspy_start_rx", code));
        }
        self.rx_ctx_leaked = NonNull::new(leaked.cast_mut());
        self.streaming = true;
        tracing::debug!(
            device = %self.info,
            rate_hz = self.sample_rate_hz,
            freq_hz = self.center_freq_hz,
            "Airspy streaming"
        );
        Ok(())
    }

    /// Block until the RX callback has produced something, then drain it.
    ///
    /// Short reads are normal: this returns whatever the queue holds rather
    /// than waiting for `out` to fill.
    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize> {
        if !self.streaming {
            return Err(TetraEarError::invalid(
                "airspy: read() called before start_stream()",
            ));
        }
        if out.is_empty() {
            return Ok(0);
        }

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

            if self.rx.panicked.load(Ordering::Acquire) {
                return Err(TetraEarError::device(
                    "airspy: the RX callback panicked; the stream is dead (stop and reopen)"
                        .to_owned(),
                ));
            }
            if taken > 0 {
                self.rx.report_drops(&self.info);
                return Ok(taken);
            }
            // Nothing arrived within the poll interval. A healthy radio is just
            // slow; a removed one has silently stopped, and must not hang the
            // caller forever (the trait says a hardware read blocks or errors,
            // never returns 0).
            if !self.driver_is_streaming() {
                return Err(TetraEarError::unplugged(
                    "airspy: the device stopped streaming (unplugged, or the USB link failed)"
                        .to_owned(),
                ));
            }
        }
    }

    /// Stop the driver's RX threads and drop anything still queued.
    ///
    /// If libairspy *refuses* to stop, the stream is left marked as running:
    /// its RX threads may well still be, and claiming otherwise would let a
    /// caller reconfigure the device underneath them. [`Drop`] tries once more
    /// (and closes the device regardless), so the state is never permanent.
    fn stop(&mut self) -> Result<()> {
        if !self.streaming {
            return Ok(());
        }
        // SAFETY: live handle. `airspy_stop_rx` asks the RX threads to finish
        // and joins them, so no callback can be in flight once it returns
        // successfully — which is exactly the precondition `release_rx_ctx`
        // needs.
        let code = unsafe { (self.api.stop_rx)(self.device.as_ptr()) };
        let stopped = code == AIRSPY_SUCCESS;
        self.streaming = !stopped;
        self.release_rx_ctx(stopped);

        self.rx.report_drops(&self.info);
        let mut queue = lock(&self.rx.queue);
        queue.samples.clear();
        drop(queue);

        Api::status("airspy_stop_rx", code)?;
        tracing::debug!(device = %self.info, "Airspy stopped");
        Ok(())
    }

    fn is_streaming(&self) -> bool {
        self.streaming
    }
}

impl Drop for AirspySource {
    /// Stop and close, so an abandoned source never leaves the board wedged.
    fn drop(&mut self) {
        let stopped = if self.streaming {
            // A second chance for a stream whose `stop` failed: if libairspy
            // confirms the stop this time, the callback context can finally be
            // reclaimed instead of leaked.
            //
            // SAFETY: live handle, and this is its last use before the close
            // below.
            let code = unsafe { (self.api.stop_rx)(self.device.as_ptr()) };
            self.streaming = false;
            code == AIRSPY_SUCCESS
        } else {
            // Not streaming, so there is nothing left to join — unless a
            // context is somehow still outstanding, in which case this build's
            // model of libairspy is wrong and the safe answer is to keep it.
            self.rx_ctx_leaked.is_none()
        };
        // SAFETY: live handle, closed exactly once — `AirspySource` is not
        // `Clone`, and `Drop` runs once. `airspy_close` stops any stream, frees
        // the transfers and the device struct; the pointer is never used again.
        let code = unsafe { (self.api.close)(self.device.as_ptr()) };
        if code != AIRSPY_SUCCESS {
            tracing::warn!(
                device = %self.info,
                error = %error_code_name(code),
                "airspy_close reported a failure"
            );
        }
        // Deliberately *not* `stopped || code == AIRSPY_SUCCESS`: the stop
        // `airspy_close` performs internally is a no-op that still reports
        // success when the device's `streaming` flag is already clear, so a
        // successful close does not by itself prove the RX threads were ever
        // joined. Only an `airspy_stop_rx` that succeeded does — leak on doubt.
        self.release_rx_ctx(stopped);
    }
}

impl SdrBackend for AirspySource {
    const BACKEND: Backend = Backend::Airspy;

    /// List attached Airspy boards.
    ///
    /// Returns an empty list — never an error — when libairspy is not
    /// installed, matching the trait contract. Boards are identified by the
    /// 64-bit serial `airspy_list_devices` reports, which is stable across
    /// replugs (unlike [`DeviceInfo::index`]); the R2/Mini distinction needs the
    /// device to be opened, so the label is refined by
    /// [`open`](SdrBackend::open).
    fn enumerate() -> Vec<DeviceInfo> {
        let api = match api() {
            Ok(api) => api,
            Err(e) => {
                tracing::debug!(error = %e, "Airspy enumeration skipped");
                return Vec::new();
            }
        };
        match list_serials(&api) {
            Ok(serials) => serials
                .iter()
                .enumerate()
                .map(|(index, serial)| {
                    DeviceInfo::new(
                        Backend::Airspy,
                        u32::try_from(index).unwrap_or(u32::MAX),
                        "Airspy",
                    )
                    .with_serial(format_serial(*serial))
                })
                .collect(),
            Err(e) => {
                tracing::debug!(error = %e, "Airspy enumeration failed");
                Vec::new()
            }
        }
    }

    /// Open a board and configure it for TETRA.
    ///
    /// Selection order: [`DeviceInfo::serial`], then a `serial=` device
    /// argument, then [`DeviceInfo::index`] resolved against a fresh
    /// enumeration; with none of those, libairspy opens the first free board.
    ///
    /// The source comes back tuned to [`DEFAULT_CENTER_FREQ_HZ`], at the lowest
    /// rate the board reports, with AGC on and the bias tee off — and **not**
    /// streaming.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] if libairspy is missing, no matching board is
    /// attached, another process holds it, the OS denies access (see the hint
    /// in the message), or a serial argument is malformed.
    fn open(info: &DeviceInfo) -> Result<Self> {
        let api = api()?;
        let serial = requested_serial(&api, info)?;

        let mut device: *mut AirspyDevice = ptr::null_mut();
        let (operation, code) = match serial {
            // SAFETY: `airspy_open_sn` writes the new handle through the
            // out-pointer and leaves it untouched on failure; a local `*mut` is
            // the right destination.
            Some(sn) => ("airspy_open_sn", unsafe {
                (api.open_sn)(&raw mut device, sn)
            }),
            // SAFETY: as above, for the "first available board" form.
            None => ("airspy_open", unsafe { (api.open)(&raw mut device) }),
        };
        Api::status(operation, code)?;
        let device = NonNull::new(device).ok_or_else(|| {
            TetraEarError::device(format!(
                "airspy: {operation} succeeded but returned no handle"
            ))
        })?;

        let mut resolved = info.clone();
        resolved.backend = Backend::Airspy;
        if let Some(sn) = serial {
            resolved.serial = Some(format_serial(sn));
        }

        // From here on the handle is owned by `source`, so every `?` below
        // closes the device through `Drop` instead of leaking it.
        let mut source = Self {
            api,
            device,
            info: resolved,
            caps: Self::default_capabilities(),
            center_freq_hz: 0,
            sample_rate_hz: 0,
            gain: Gain::Auto,
            streaming: false,
            rx: Arc::new(RxContext::empty()),
            rx_ctx_leaked: None,
        };
        source.configure_defaults()?;
        tracing::info!(device = %source.info, "opened Airspy");
        Ok(source)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/airspy/tests.rs"]
mod tests;
