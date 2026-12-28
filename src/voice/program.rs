//! The speech decoder: a program that users build themselves.
//!
//! The only description of TETRA's speech decoder that can be built from is source code of ETSI, which we may not pass
//! on. `tools/speech/build.sh` fetches it from ETSI and makes a program of it. Each call has a running copy, because a
//! copy remembers what was said. `tools/speech/decoder.c` describes what goes in and out.
//!
//! The program is not trusted to be the right one, to answer or to live.

use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::channel::{FRAME_BITS, Frame};
use crate::error::{Result, TetraEarError};

/// 30 ms at 8 kHz, clause 4.1.
pub const FRAME_SAMPLES: usize = 240;
/// The name of the program.
pub const NAME: &str = "tetra-speech";
/// Why there is no sound, if nobody has built it.
pub const MISSING: &str = "the speech decoder is not installed. The user guide says how";

/// What it says first.
const GREETING: &[u8] = b"tetra-speech 1\n";
/// It takes 40 µs for a frame. This is for a machine with much else to do.
const PATIENCE: Duration = Duration::from_secs(2);

/// Makes sound of the frames of one call, in their order.
pub trait SpeechDecoder: fmt::Debug + Send {
    /// The next 30 ms. A frame that is not good is made up from those before.
    ///
    /// # Errors
    ///
    /// If it cannot go on. It is of no use from then on.
    fn decode(&mut self, frame: &Frame) -> Result<[i16; FRAME_SAMPLES]>;
}

type Start = dyn Fn() -> Result<Box<dyn SpeechDecoder>> + Send + Sync;

/// Where speech decoders come from.
#[derive(Clone)]
pub struct Source(Arc<Start>);

impl Source {
    /// From a function.
    pub fn new(start: impl Fn() -> Result<Box<dyn SpeechDecoder>> + Send + Sync + 'static) -> Self {
        Self(Arc::new(start))
    }

    /// Running copies of the program in this file. `None` stands for a file that is not there.
    #[must_use]
    pub fn program(path: Option<&Path>) -> Self {
        let path = path.map(Path::to_owned);
        Self::new(move || match &path {
            Some(path) => Ok(Box::new(Program::start(path)?)),
            None => Err(voice(MISSING)),
        })
    }

    /// One for a new call.
    ///
    /// # Errors
    ///
    /// If there is none, or it does not work. The text is for the user.
    pub fn start(&self) -> Result<Box<dyn SpeechDecoder>> {
        (self.0)()
    }
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Source")
    }
}

fn voice(text: impl Into<String>) -> TetraEarError {
    TetraEarError::Voice(text.into())
}

/// A running copy. Dropping it ends it.
#[derive(Debug)]
pub struct Program {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

impl Program {
    /// Starts it, and waits until it has named itself.
    ///
    /// # Errors
    ///
    /// If it is missing, cannot run here or is something else.
    pub fn start(path: &Path) -> Result<Self> {
        let mut child = Command::new(path)
            // The paths of the bundle's libraries are not for it.
            .env_clear()
            // The interrupt key is for us, and we end it in our own time.
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| match error.kind() {
                ErrorKind::NotFound => voice(MISSING),
                _ => voice(format!("the speech decoder does not start: {error}")),
            })?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(voice("the speech decoder has no input or output"));
        };
        let mut program = Self {
            child,
            input,
            output,
        };
        let mut greeting = [0; GREETING.len()];
        match program.read(&mut greeting) {
            Ok(()) if greeting == GREETING => Ok(program),
            _ => Err(voice(format!(
                "{} is not the speech decoder that is needed. Build it again",
                path.display()
            ))),
        }
    }

    /// Fills `out`, but does not wait for ever.
    fn read(&mut self, out: &mut [u8]) -> Result<()> {
        let end = Instant::now() + PATIENCE;
        let mut done = 0;
        while done < out.len() {
            let left = end.saturating_duration_since(Instant::now());
            let mut wanted = libc::pollfd {
                fd: self.output.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid entry, and the descriptor is open as long as `self` lives.
            let ready = unsafe { libc::poll(&raw mut wanted, 1, left.as_millis() as libc::c_int) };
            if ready == 0 {
                return Err(voice("the speech decoder does not answer"));
            }
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(error.into());
            }
            match self.output.read(&mut out[done..]) {
                Ok(0) => return Err(voice("the speech decoder has stopped")),
                Ok(count) => done += count,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

impl SpeechDecoder for Program {
    fn decode(&mut self, frame: &Frame) -> Result<[i16; FRAME_SAMPLES]> {
        let mut sent = [0; 1 + FRAME_BITS];
        sent[0] = u8::from(!frame.is_good);
        sent[1..].copy_from_slice(&frame.bits);
        // It is answered before the next one, so a pipe always has room for it.
        self.input
            .write_all(&sent)
            .map_err(|_| voice("the speech decoder has stopped"))?;
        let mut bytes = [0; 2 * FRAME_SAMPLES];
        self.read(&mut bytes)?;
        let (pairs, _) = bytes.as_chunks::<2>();
        let mut pcm = [0; FRAME_SAMPLES];
        for (sample, pair) in pcm.iter_mut().zip(pairs) {
            *sample = i16::from_le_bytes(*pair);
        }
        Ok(pcm)
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
