// Ported from Rust-TETRA-Decoder 12780f6, tests/common/mod.rs.
//! A directory for the files of one test.

use std::path::{Path, PathBuf};

/// A scratch directory scoped to a single test, removed on drop (even if the
/// test panics partway through an assertion, so a failing test never leaks a
/// stale file for the next run to trip over).
///
/// Backed by `CARGO_TARGET_TMPDIR` (a cargo-managed, per-package directory
/// under `target/`), not `std::env::temp_dir()` / `/tmp`: it's hermetic,
/// doesn't depend on `TMPDIR`, and keeps test scratch state out of shared
/// system temp space.
pub struct Scratch(PathBuf);

impl Scratch {
    /// Create a fresh, empty subdirectory named `test_name` under the cargo
    /// target tmpdir. Panics if the directory cannot be (re)created — test
    /// setup failures should fail loudly and immediately.
    #[must_use]
    pub fn new(test_name: &str) -> Self {
        // Namespace by test-binary crate name: CARGO_TARGET_TMPDIR is only
        // per-package, and cargo runs test binaries in parallel, so two suites
        // reusing a test name must not clobber each other's scratch dirs.
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(env!("CARGO_CRATE_NAME"))
            .join(test_name);
        // Best-effort: a previous run may have panicked before its own
        // `Drop` ran and left the directory behind.
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}
