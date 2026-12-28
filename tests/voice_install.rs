//! Building the real speech decoder, the way the app does it. Needs the internet and a compiler, so it is run by hand.
#![cfg(feature = "voice")]

mod support;

use std::time::Duration;

use support::scratch::Scratch;
use tetra::voice::channel::Frame;
use tetra::voice::install::Installer;
use tetra::voice::program::Source;

#[test]
#[ignore = "downloads from ETSI"]
fn the_real_decoder_is_built_and_runs() {
    let dir = Scratch::new("real-install");
    let target = dir.path().join("tetra-speech");
    let mut job = Installer::new(target.clone()).start().unwrap();
    let result = loop {
        if let Some(result) = job.result() {
            break result;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    result.unwrap();
    let mut decoder = Source::program(Some(&target)).start().unwrap();
    assert_eq!(decoder.decode(&Frame::LOST).unwrap().len(), 240);
}
