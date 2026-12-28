//! Speech frames to sound samples.
//!
//! Belongs here: the channel coding of speech, and running the speech decoder, which is a program of its own.
//! Does not belong here: playback and recording, and deciding whether a call may be heard. An
//! encrypted frame passes its checksum, so only signalling can tell.

pub mod channel;
pub mod install;
pub mod program;
pub mod slots;
