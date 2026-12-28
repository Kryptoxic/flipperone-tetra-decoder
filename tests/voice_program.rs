//! Running a program that is not ours, with stand-ins that behave and that do not.
#![cfg(feature = "voice")]

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use support::scratch::Scratch;
use tetra::voice::channel::Frame;
use tetra::voice::program::{MISSING, Source};

struct Programs(Scratch);

impl Programs {
    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.path().join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Why it cannot be used.
    fn refusal(&self, name: &str, text: &str) -> String {
        let source = Source::program(Some(&self.file(name, text)));
        source.start().expect_err(name).to_string()
    }
}

// One test, because a file that another thread is about to write cannot be started.
#[test]
fn whatever_is_there_is_run_or_refused() {
    let programs = Programs(Scratch::new("programs"));
    let nowhere = programs.0.path().join("nowhere");
    for source in [Source::program(None), Source::program(Some(&nowhere))] {
        assert!(source.start().unwrap_err().to_string().contains(MISSING));
    }
    let text = programs.refusal("other", "#!/bin/sh\necho hello\n");
    assert!(text.contains("Build it again"), "{text}");
    let text = programs.refusal("ends", "#!/bin/sh\n");
    assert!(text.contains("Build it again"), "{text}");
    let text = programs.refusal("machine", "\u{7f}ELF made for another machine");
    assert!(text.contains("does not start"), "{text}");
    let begun = Instant::now();
    programs.refusal("mute", "#!/bin/sh\nexec sleep 60\n");
    assert!(begun.elapsed() < Duration::from_secs(10));

    // Gives the numbers of its frames, says whether it saw a bad one, and gives up after three. It gets none of our
    // environment.
    let good = "#!/bin/sh
        test -z \"$HOME\" || exit 1
        printf 'tetra-speech 1\\n'
        for frame in 1 2 3; do
            first=$(head -c 138 | od -An -tu1 -N1)
            printf \"\\\\00$frame\\\\00$(echo $first)\"
            head -c 478 /dev/zero
        done
    ";
    let source = Source::program(Some(&programs.file("good", good)));
    let (mut one, mut two) = (source.start().unwrap(), source.start().unwrap());
    let clear = Frame {
        is_good: true,
        ..Frame::LOST
    };
    assert_eq!(one.decode(&clear).unwrap()[..2], [1, 0]);
    assert_eq!(one.decode(&Frame::LOST).unwrap()[..2], [0x102, 0]);
    assert_eq!(two.decode(&clear).unwrap()[..2], [1, 0], "its own copy");
    assert_eq!(one.decode(&clear).unwrap()[..2], [3, 0]);
    let text = one.decode(&clear).unwrap_err().to_string();
    assert!(text.contains("has stopped"), "{text}");
    assert!(two.decode(&clear).is_ok());
}
