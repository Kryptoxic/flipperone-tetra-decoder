//! The app on the panel.
//!
//! [`model`] and [`nav`] are plain Rust and decide what is shown and what the keys do. They build without
//! the toolkit. The drawing layer behind the feature `ui` puts it on the panel. Nothing outside it, `main.rs`
//! and `build.rs` mentions Slint.
//! Does not belong here: decoding, devices and threads. Those are reached through `app`.

#[cfg(feature = "ui")]
mod draw;
pub mod model;
pub mod nav;
#[cfg(feature = "ui")]
mod pages;

#[cfg(feature = "ui")]
pub use draw::Placed;
#[cfg(feature = "ui")]
pub use flipctl_app::{Ethernet, Status};
#[cfg(feature = "ui")]
pub use pages::run;
#[cfg(feature = "render")]
pub use pages::{Picture, render};

/// Width of the panel in pixels.
#[cfg(feature = "ui")]
pub const PANEL_WIDTH: usize = flipctl_app::theme::PANEL_W as usize;
/// Height of the panel in pixels.
#[cfg(feature = "ui")]
pub const PANEL_HEIGHT: usize = flipctl_app::theme::PANEL_H as usize;

/// The greys the panel's design allows, from Flipper's design tokens.
#[cfg(feature = "ui")]
#[must_use]
pub fn palette() -> Vec<u8> {
    flipctl_app::theme::ALL_COLORS
        .iter()
        .map(|&(_, _, red, ..)| red)
        .collect()
}
