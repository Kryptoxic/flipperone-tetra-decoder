//! Being told to end.
//!
//! The device's system software ends an app with SIGTERM, and kills it 200 ms later. In between, a
//! recording has to be closed and the receiver given back.

use std::thread;

use crate::error::Result;

/// Calls `end` when the program is told to end. Must be called before any other thread is started: threads
/// inherit that these signals wait.
///
/// # Errors
///
/// If there can be no thread.
pub fn on_request(end: impl FnOnce() + Send + 'static) -> Result<()> {
    // SAFETY: the set is filled by sigemptyset before anything reads it, and lives until the end of the call.
    let signals = unsafe {
        let mut signals = std::mem::zeroed();
        libc::sigemptyset(&raw mut signals);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&raw mut signals, signal);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &raw const signals, std::ptr::null_mut());
        signals
    };
    thread::Builder::new()
        .name("ending".to_owned())
        .spawn(move || {
            let mut signal = 0;
            // SAFETY: both point to values that live as long as the call.
            if unsafe { libc::sigwait(&raw const signals, &raw mut signal) } == 0 {
                end();
            }
        })?;
    Ok(())
}
