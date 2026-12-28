//! The panel app.
//!
//! With `--demo` it receives a made-up network, in development builds only.

use std::error::Error;
use std::process::ExitCode;

use tetra::app::station::{Config, Usb};

#[cfg(debug_assertions)]
#[path = "../tools/demo/mod.rs"]
mod demo;

#[cfg(debug_assertions)]
fn run_demo() -> Result<(), Box<dyn Error>> {
    let dir = std::env::temp_dir().join(format!("tetra-demo-{}", std::process::id()));
    println!(
        "Everything you hear and see is made up. Files go to {}.",
        dir.display()
    );
    tetra::ui::run(Box::new(demo::Demo::new()), demo::config(&dir)?)
}

#[cfg(not(debug_assertions))]
fn run_demo() -> Result<(), Box<dyn Error>> {
    Err("--demo is only in development builds: cargo run --bin tetra-app -- --demo".into())
}

fn main() -> ExitCode {
    // SAFETY: nothing has started a thread yet.
    unsafe { tetra::sdr::loader::use_bundled_drivers() };
    let done = if std::env::args().any(|argument| argument == "--demo") {
        run_demo()
    } else {
        tetra::ui::run(Box::new(Usb::default()), Config::default())
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tetra-app: {error}");
            ExitCode::FAILURE
        }
    }
}
