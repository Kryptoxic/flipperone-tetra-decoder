//! What is kept on disk.
//!
//! Belongs here: settings and exports, and the rules on what may be stored at all.
//! Does not belong here: audio files, which `audio` writes.
//!
//! [`log`] holds exports, [`settings`] what the user has set.

pub mod log;
pub mod settings;
