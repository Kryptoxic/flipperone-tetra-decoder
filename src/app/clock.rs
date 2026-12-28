//! The time of day where the user is.

use std::time::SystemTime;

/// A moment on the user's calendar and clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    /// Year, month from 1, day from 1.
    pub date: (i32, i32, i32),
    /// Hour, minute, second.
    pub time: (i32, i32, i32),
}

impl Local {
    /// What the user's clock shows at `moment`.
    #[must_use]
    pub fn at(moment: SystemTime) -> Self {
        let since = moment.duration_since(SystemTime::UNIX_EPOCH);
        let seconds = since.map_or(0, |since| since.as_secs()) as libc::time_t;
        // SAFETY: all zeros is a valid `tm`, and both pointers are valid for the call.
        let parts = unsafe {
            let mut parts: libc::tm = std::mem::zeroed();
            libc::localtime_r(&raw const seconds, &raw mut parts);
            parts
        };
        Self {
            date: (parts.tm_year + 1_900, parts.tm_mon + 1, parts.tm_mday),
            time: (parts.tm_hour, parts.tm_min, parts.tm_sec),
        }
    }
}
