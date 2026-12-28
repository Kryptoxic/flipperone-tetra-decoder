// Ported from Rust-TETRA-Decoder 12780f6, src/sdr/loader.rs.
//! Runtime loading of vendor SDR libraries.
//!
//! Shared by the `rtlsdr`, `airspy`, `soapy`, and `sdrplay` backends (plain
//! text, not intra-doc links: each module is feature-gated and a link to a
//! compiled-out module fails `cargo doc`) so all four resolve symbols, phrase
//! errors, and reason about `unsafe` the same way. See the [module
//! docs](super) section "Runtime loading, not link-time" for *why* the vendor
//! SDKs are opened with `dlopen`/`LoadLibrary` instead of being linked.
//!
//! # The soundness contract
//!
//! Loading a library and calling a symbol out of it is unsound in three
//! distinct ways, and each is handled explicitly here:
//!
//! 1. **Loading runs foreign initializers.** `dlopen` executes the library's
//!    constructors, which can do anything. [`NativeLibrary::open`] is therefore
//!    safe *by convention*: it only ever accepts the fixed, hard-coded
//!    candidate lists in the backend modules — never a user-supplied path — so
//!    an operator cannot point it at a hostile object. Backends must keep it
//!    that way.
//!
//!    **One narrow, documented exception** exists, and it has its own entry
//!    point so it is greppable: [`NativeLibrary::open_with_paths`] additionally
//!    accepts *absolute installation paths that the backend itself derived*.
//!    The motivating case is SDRplay, whose Windows installer puts
//!    `sdrplay_api.dll` in a directory that is **not** on `PATH` and records
//!    that directory in its own registry key
//!    (`HKLM\SOFTWARE\SDRplay\Service\API\Install_Dir`) — the vendor's
//!    published way of locating the library (SDRplay API Specification v3.15,
//!    §6). Two sources are permitted, and only these two:
//!
//!    * a path built from the **vendor installer's own registry value**, which
//!      is already as trusted as the library it points at (an attacker who can
//!      write `HKLM` can replace the DLL itself), and
//!    * a path built from an explicit **`SDRPLAY_API_DIR` environment
//!      variable**, set deliberately by the operator running the program to
//!      point at a non-standard installation.
//!
//!    Neither is reachable from the config file, the CLI, or a device-args
//!    string, so a *remote* or *file-supplied* value can still never select
//!    what gets loaded. Backends must not widen this: no `--library-path`
//!    flag, and nothing derived from [`DeviceInfo::args`](super::DeviceInfo).
//! 2. **The declared type must be a function pointer matching the vendor
//!    header.** Nothing checks either half: `libloading` reinterprets the
//!    symbol address *as* the requested type, so only function-pointer types
//!    are meaningful, and a wrong signature is instant undefined behaviour.
//!    [`NativeLibrary::symbol`] is `unsafe` for exactly this reason, and every
//!    call site carries a `// SAFETY:` note citing the header the signature was
//!    copied from.
//! 3. **Function pointers must not outlive the library.** `symbol` hands back a
//!    plain `unsafe extern "C" fn` pointer that has lost `libloading`'s
//!    lifetime tie to the [`Library`]. Callers must store the returned
//!    [`NativeLibrary`] (or a clone of it, which shares the same `Arc`) in the
//!    *same* struct as the pointers, so the library stays mapped for at least
//!    as long as any pointer derived from it.
//!
//! [`Library`]: libloading::Library

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::{Result, TetraEarError};

/// Whether `name` is a shared-library file name this platform can load:
/// `.dll` on Windows, `.dylib` on macOS, `.so`/`.so.N` elsewhere. A name with
/// no recognised extension is kept.
fn is_native_library_name(name: &str) -> bool {
    let is_dll = name.ends_with(".dll");
    let is_dylib = name.ends_with(".dylib");
    let is_so = name.ends_with(".so") || name.contains(".so.");
    if !(is_dll || is_dylib || is_so) {
        return true;
    }
    if cfg!(target_os = "windows") {
        is_dll
    } else if cfg!(target_os = "macos") {
        is_dylib
    } else {
        is_so
    }
}

/// A vendor library opened at runtime, plus the file name it was found under.
///
/// Cheap to clone: clones share one `dlopen` handle, and the library stays
/// mapped until the last clone is dropped.
#[derive(Debug, Clone)]
pub struct NativeLibrary {
    library: Arc<libloading::Library>,
    /// The candidate that actually loaded — useful in logs when several
    /// sonames are tried.
    resolved_name: String,
}

impl NativeLibrary {
    /// Open the first of `candidates` that loads.
    ///
    /// `candidates` are platform-specific file names tried in order (most
    /// specific soname first, bare name last, so a system-wide install wins
    /// over a stale local copy). `display_name` is the human name used in the
    /// error, e.g. `"librtlsdr"`.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] listing every candidate tried and the loader's
    /// message for each, so an operator can tell "not installed" from
    /// "installed but the wrong architecture" or "missing a dependency".
    ///
    /// # Panics
    ///
    /// Never; an empty `candidates` list yields an error like any other.
    pub fn open(display_name: &str, candidates: &[&str]) -> Result<Self> {
        Self::open_with_paths(display_name, candidates, &[])
    }

    /// Open the first of `candidates`, then of `installation_paths`, that
    /// loads.
    ///
    /// Exactly [`NativeLibrary::open`] plus a second list of **absolute paths
    /// the backend derived from the vendor installer's own records** — see the
    /// module docs, point 1, for the (deliberately narrow) contract those
    /// paths must satisfy.
    ///
    /// `candidates` are tried first and `installation_paths` second. Which of
    /// the two a backend wants to win is the *backend's* policy, not this
    /// function's: a caller that prefers the search path passes both lists,
    /// and a caller that prefers the installation directory calls this twice
    /// (installation paths with an empty `candidates`, then the bare sonames)
    /// so it can also reject a library that loads but turns out to be
    /// unusable. The `sdrplay` backend does the latter, and documents why.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] listing every candidate *and* path tried, with
    /// the loader's message for each.
    pub fn open_with_paths(
        display_name: &str,
        candidates: &[&str],
        installation_paths: &[PathBuf],
    ) -> Result<Self> {
        // Backends list every platform's file names in one table. Only this
        // platform's can load, and the others only clutter the error.
        let native: Vec<&str> = candidates
            .iter()
            .copied()
            .filter(|c| is_native_library_name(c))
            .collect();
        let candidates = if native.is_empty() {
            candidates
        } else {
            native.as_slice()
        };
        let named = candidates
            .iter()
            .map(|c| ((*c).to_owned(), OsString::from(*c)));
        let installed = installation_paths
            .iter()
            .map(|p| (p.display().to_string(), p.clone().into_os_string()));

        let mut failures = Vec::with_capacity(candidates.len() + installation_paths.len());
        for (label, target) in named.chain(installed) {
            // SAFETY: `dlopen`/`LoadLibrary` runs the target's initializers,
            // which is why `Library::new` is unsafe. `candidates` is always a
            // hard-coded list of vendor sonames from a backend module, and
            // `installation_paths` is restricted by this module's documented
            // contract to paths derived from the vendor installer's own
            // registry key or from an explicit operator-set environment
            // variable — never from the config file, the CLI, or a device-args
            // string. So this cannot be pointed at arbitrary code by
            // configuration or remote input.
            match unsafe { libloading::Library::new(&target) } {
                Ok(library) => {
                    tracing::debug!(library = %label, "loaded vendor SDR library");
                    return Ok(Self {
                        library: Arc::new(library),
                        resolved_name: label,
                    });
                }
                Err(e) => failures.push(format!("{label}: {e}")),
            }
        }
        Err(TetraEarError::driver_missing(format!(
            "{display_name} is not available — install it and make sure it is on the \
             library search path. Tried: {}",
            if failures.is_empty() {
                "(no candidates)".to_owned()
            } else {
                failures.join("; ")
            }
        )))
    }

    /// The file name the library was actually loaded from.
    #[must_use]
    pub fn resolved_name(&self) -> &str {
        &self.resolved_name
    }

    /// Resolve a required symbol into a raw function pointer.
    ///
    /// # Safety
    ///
    /// Three obligations, all on the caller:
    ///
    /// 1. **`T` must be a function-pointer type**, spelled
    ///    `unsafe extern "C" fn(..) -> ..`. `libloading` reinterprets the raw
    ///    symbol address *as* a `T` rather than as a pointer to one, so this is
    ///    only meaningful for function pointers, which are themselves addresses.
    ///    Instantiating it with a value type (`u32`, a struct, anything owning)
    ///    would fabricate that value out of the address and is immediate
    ///    undefined behaviour. A *data* symbol must be read through a raw
    ///    pointer type — `T = *mut u32`, never `T = u32`. The `T: Copy` bound
    ///    cannot express "function pointer", so it does not enforce this.
    /// 2. **The signature must match the vendor header exactly** — same ABI
    ///    (`extern "C"`), same parameter and return types, same arity. Nothing
    ///    checks it; a mismatch is undefined behaviour on the first call.
    /// 3. **The pointer must not outlive the library.** It has lost
    ///    `libloading`'s lifetime tie to the [`Library`](libloading::Library),
    ///    so keep this [`NativeLibrary`] (or a clone, which shares the same
    ///    `Arc`) alive alongside it — see the module docs, point 3.
    ///
    /// # Errors
    ///
    /// [`TetraEarError::Sdr`] naming the symbol and the library it was missing
    /// from — which is how a too-old vendor library is diagnosed.
    pub unsafe fn symbol<T: Copy>(&self, symbol: &str) -> Result<T> {
        // SAFETY: delegated to this function's own contract — the caller has
        // asserted that `T` is a function-pointer type matching the vendor
        // declaration. Dereferencing the `Symbol` copies out that pointer; it
        // is kept valid by the `NativeLibrary` the caller is required to retain.
        unsafe { self.library.get::<T>(symbol) }
            .map(|resolved| *resolved)
            .map_err(|e| {
                TetraEarError::driver_missing(format!(
                    "{} does not export {symbol}: {e} (vendor library too old?)",
                    self.resolved_name
                ))
            })
    }

    /// Resolve an optional symbol, returning `None` when it is absent.
    ///
    /// For entry points that only newer vendor releases have — the motivating
    /// case is `rtlsdr_set_bias_tee`, which the Python original guards with
    /// `except AttributeError` (`capture.py`). A `None` here should be surfaced
    /// as a `false` in [`Capabilities`](super::Capabilities), not as an error.
    ///
    /// # Safety
    ///
    /// Same contract as [`NativeLibrary::symbol`].
    pub unsafe fn optional_symbol<T: Copy>(&self, symbol: &str) -> Option<T> {
        // SAFETY: delegated to this function's own contract, as for `symbol`.
        let resolved = unsafe { self.symbol::<T>(symbol) };
        match resolved {
            Ok(f) => Some(f),
            Err(e) => {
                tracing::debug!(symbol, error = %e, "optional vendor symbol unavailable");
                None
            }
        }
    }
}

/// Where SoapySDR shall look for drivers inside the bundle at `appdir`, in front of what `existing`
/// already names. `None` if the bundle has none.
///
/// SoapySDR adds the places in `SOAPY_SDR_PLUGIN_PATH` to its own, so drivers installed on the device are
/// still found.
#[must_use]
pub fn soapy_plugin_path(appdir: &Path, existing: Option<&OsStr>) -> Option<OsString> {
    // The directory between is Debian's name for the architecture.
    let bundled = std::fs::read_dir(appdir.join("usr/lib"))
        .ok()?
        .flatten()
        .map(|arch| arch.path().join("SoapySDR/modules0.8"))
        .find(|modules| modules.is_dir())?;
    let others = existing.into_iter().flat_map(std::env::split_paths);
    std::env::join_paths(std::iter::once(bundled).chain(others)).ok()
}

/// Make SoapySDR find the drivers in our own bundle, if we run from one.
///
/// # Safety
///
/// Changes the environment. Call it first thing in `main`, before there is a second thread.
pub unsafe fn use_bundled_drivers() {
    const VARIABLE: &str = "SOAPY_SDR_PLUGIN_PATH";
    let Some(appdir) = std::env::var_os("APPDIR") else {
        return;
    };
    let existing = std::env::var_os(VARIABLE);
    if let Some(path) = soapy_plugin_path(Path::new(&appdir), existing.as_deref()) {
        // SAFETY: the caller promises that no other thread exists.
        unsafe { std::env::set_var(VARIABLE, path) };
    }
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/loader/tests.rs"]
mod tests;
