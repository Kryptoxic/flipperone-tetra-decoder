//! Builds the speech decoder on this machine, for users who ask for it.
//!
//! What is carried here is our script and our half of the program. The script downloads the other half from ETSI: see
//! `tools/speech/build.sh`, which does the same when it is run by hand.

use std::fs::{self, DirBuilder, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::error::{Result, TetraEarError};

const SCRIPT: &str = include_str!("../../tools/speech/build.sh");
const WRAPPER: &str = include_str!("../../tools/speech/decoder.c");
/// The directory it works in, beside the result. It is removed afterwards.
const WORKSHOP: &str = "speech-build";
/// Five minutes are for the download.
const PATIENCE: Duration = Duration::from_secs(15 * 60);
/// So much of its output is looked at, in bytes.
const LONGEST_LOG: u64 = 8 * 1024;
/// In characters.
const LONGEST_LINE: usize = 40;
/// All that the script gets of our environment. The paths of the bundle's libraries would upset the compiler.
const PASSED_ON: [&str; 6] = [
    "HOME",
    "PATH",
    "https_proxy",
    "HTTPS_PROXY",
    "CURL_CA_BUNDLE",
    "SSL_CERT_FILE",
];

/// What builds it, and where the result goes.
#[derive(Debug, Clone)]
pub struct Installer {
    script: String,
    target: PathBuf,
}

impl Installer {
    /// The real one. `target` is the file to make.
    #[must_use]
    pub fn new(target: PathBuf) -> Self {
        Self::with_script(SCRIPT.to_owned(), target)
    }

    /// With another script, for tests.
    #[must_use]
    pub const fn with_script(script: String, target: PathBuf) -> Self {
        Self { script, target }
    }

    /// Starts it, and does not wait.
    ///
    /// # Errors
    ///
    /// If files cannot be written, or there is no shell.
    pub fn start(&self) -> Result<Job> {
        let above = self.target.parent().unwrap_or_else(|| Path::new("."));
        let workshop = above.join(WORKSHOP);
        // Left behind if the program was killed.
        remove(&workshop)?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&workshop)?;
        let script = workshop.join("build.sh");
        fs::write(&script, &self.script)?;
        fs::write(workshop.join("decoder.c"), WRAPPER)?;
        let log = File::create(workshop.join("log"))?;
        let environment = PASSED_ON
            .iter()
            .filter_map(|name| Some((name, std::env::var_os(name)?)));
        let child = Command::new("bash")
            .arg(&script)
            .env_clear()
            .envs(environment)
            .env("LC_ALL", "C")
            .env("TETRA_SPEECH", &self.target)
            .env("TMPDIR", &workshop)
            // So that all it has started ends with it.
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()?;
        Ok(Job {
            child,
            workshop,
            started: Instant::now(),
        })
    }
}

fn remove(directory: &Path) -> Result<()> {
    match fs::remove_dir_all(directory) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// One that is going on. Dropping it breaks it off.
#[derive(Debug)]
pub struct Job {
    child: Child,
    workshop: PathBuf,
    started: Instant,
}

impl Job {
    /// How it ended, or nothing while it is going on. The text of an error is for the user.
    pub fn result(&mut self) -> Option<Result<()>> {
        let failed = |why: String| Some(Err(TetraEarError::Voice(why)));
        match self.child.try_wait() {
            Ok(None) if self.started.elapsed() < PATIENCE => None,
            Ok(None) => failed("it took too long".to_owned()),
            Ok(Some(status)) if status.success() => Some(Ok(())),
            Ok(Some(_)) => failed(self.last_words()),
            Err(error) => Some(Err(error.into())),
        }
    }

    /// Time since the start.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// The last lines that the script and what it runs have written, to show that something is going on.
    #[must_use]
    pub fn output(&self, lines: usize) -> Vec<String> {
        let log = self.log();
        let written: Vec<_> = log.lines().filter(|line| !line.trim().is_empty()).collect();
        let last = &written[written.len().saturating_sub(lines)..];
        let short = |line: &&str| line.chars().take(LONGEST_LINE).collect();
        last.iter().map(short).collect()
    }

    /// The end of what was written. A compiler can complain at length.
    fn log(&self) -> String {
        let read = || {
            let mut file = File::open(self.workshop.join("log"))?;
            let length = file.metadata()?.len();
            file.seek(SeekFrom::Start(length.saturating_sub(LONGEST_LOG)))?;
            let mut end = Vec::new();
            file.take(LONGEST_LOG).read_to_end(&mut end)?;
            std::io::Result::Ok(end)
        };
        String::from_utf8_lossy(&read().unwrap_or_default()).into_owned()
    }

    /// Why it failed, in the words of the script.
    fn last_words(&self) -> String {
        let log = self.log();
        let last = log
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix("speech: "));
        let text = last.unwrap_or("the script has failed");
        text.chars().take(200).collect()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // While it has not been waited for, its number is not given to anything else.
        if matches!(self.child.try_wait(), Ok(None))
            && let Ok(group) = libc::pid_t::try_from(self.child.id())
        {
            // SAFETY: no memory is involved. The group is the one made for it.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
        let _ = self.child.wait();
        let _ = remove(&self.workshop);
    }
}
