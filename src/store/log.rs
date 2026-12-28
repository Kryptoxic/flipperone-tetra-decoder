//! Events as JSON Lines: one object per line, and a first line that says what the rest is.
//!
//! What people wrote to each other is not written down unless the user asks for it. Nothing here is
//! ever sent anywhere.

use std::ffi::OsString;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};

use crate::error::{Result, TetraEarError};

/// Changes when a reader of old files would misunderstand new ones.
pub const SCHEMA: u32 = 1;

/// How much is written down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Level {
    /// Who, when and where: cells, calls, groups, radio numbers, and that there was a message.
    #[default]
    Activity,
    /// Also what the messages say: text, status numbers, locations.
    Content,
}

impl Level {
    /// For the setting that turns contents on.
    pub const CONTENT_NOTICE: &str = "Shows and stores what others wrote and where they are. In many \
                                      countries that is only allowed for your own network.";

    const fn name(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Content => "content",
        }
    }
}

/// Writes events, each on a line of its own.
#[derive(Debug)]
pub struct Log<W: Write> {
    out: W,
}

impl<W: Write> Log<W> {
    /// Writes the first line. `started` is the moment that all times are counted from, if it is
    /// known.
    ///
    /// # Errors
    ///
    /// If it cannot be written.
    pub fn new(out: W, level: Level, started: Option<SystemTime>) -> Result<Self> {
        let started = started
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|since| since.as_millis() as u64);
        let mut log = Self { out };
        log.write(&json!({
            "event": "log",
            "schema": SCHEMA,
            "level": level.name(),
            "started_unix_ms": started,
            "program": concat!("tetra-app ", env!("CARGO_PKG_VERSION")),
        }))?;
        Ok(log)
    }

    /// Writes one event.
    ///
    /// # Errors
    ///
    /// If it cannot be written.
    pub fn write(&mut self, event: &Value) -> Result<()> {
        // Text in JSON has no line breaks: they are escaped.
        writeln!(self.out, "{event}")?;
        Ok(())
    }

    /// Hands over what is still in memory.
    ///
    /// # Errors
    ///
    /// If it cannot be written.
    pub fn flush(&mut self) -> Result<()> {
        self.out.flush()?;
        Ok(())
    }
}

impl Log<BufWriter<File>> {
    /// Makes a new file that only the user can read. One that exists is not touched.
    ///
    /// # Errors
    ///
    /// If there is such a file already, or it cannot be made.
    pub fn create(path: &Path, level: Level, started: Option<SystemTime>) -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        Self::new(BufWriter::new(file), level, started)
    }
}

/// The directory for the app's files: `tetra-app` in `XDG_DATA_HOME`, or in `~/.local/share`. It is
/// made if it is missing, for the user alone.
///
/// # Errors
///
/// If neither variable is set, or it cannot be made.
pub fn data_dir() -> Result<PathBuf> {
    let variable = |name| std::env::var_os(name).filter(|value: &OsString| !value.is_empty());
    let base = variable("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(variable("HOME")?).join(".local/share")))
        .ok_or_else(|| TetraEarError::Config("there is no home directory".to_owned()))?;
    let path = base.join("tetra-app");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)?;
    Ok(path)
}
