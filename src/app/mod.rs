//! The running program, without its interface.
//!
//! Belongs here: threads, scanning, call following, what may be heard, and the `Command` and
//! `Event` types through which the panel and `tetra-cli` use all of it.
//! Does not belong here: anything about how it looks.
//!
//! [`live`] is the way in: it starts the threads, takes commands and tells events. What may be heard
//! is decided in [`policy`], and which call is heard in [`select`].

pub mod board;
pub mod clock;
pub mod ending;
pub mod events;
pub mod export;
pub mod follow;
pub mod listener;
pub mod live;
pub mod policy;
pub mod pump;
pub mod receivers;
pub mod scan;
pub mod select;
#[cfg(feature = "voice")]
pub mod speech;
pub mod station;
