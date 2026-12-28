//! Receive-only TETRA decoder for the Flipper One.
//!
//! Everything lives in this library, so that `tests/` can reach it. The panel app (`main.rs`) and
//! `tetra-cli` only start it. Which module may use which is in `docs/PLAN.md` section 3.3, and
//! `tests/architecture.rs` enforces it.

pub mod app;
pub mod audio;
pub mod decode;
pub mod dsp;
pub mod error;
pub mod lower_mac;
pub mod mac;
pub mod phy;
pub mod sdr;
pub mod store;
pub mod ui;
#[cfg(feature = "voice")]
pub mod voice;
