//! Compiles the panel's Slint pages. Without the `ui` feature there is nothing to do.

fn main() {
    println!("cargo:rerun-if-changed=src/build.rs");
    #[cfg(feature = "ui")]
    flipctl_app::build::compile("src/ui/slint/app.slint");
}

/// Makes the generated code the same in every build.
///
/// Slint 1.17 numbers the glyphs of embedded fonts in the order of a `HashSet`, which the standard
/// library seeds with `getrandom`. So each build came out different. This definition takes the place
/// of the C library's in the build script, and only there. The seed defends against hostile input;
/// this program reads nothing but our own pages. Remove it when Slint sorts the characters.
///
/// # Safety
///
/// `buffer` has to be valid for writing `length` bytes, as for the original.
#[cfg(all(feature = "ui", target_os = "linux"))]
#[unsafe(no_mangle)]
unsafe extern "C" fn getrandom(buffer: *mut u8, length: usize, _flags: u32) -> isize {
    // SAFETY: the caller promises that the buffer is valid for this length.
    unsafe { std::ptr::write_bytes(buffer, 0x5a, length) };
    isize::try_from(length).unwrap_or(isize::MAX)
}
