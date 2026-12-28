//! Borrowing a USB device from flipctl.
//!
//! An app under flipctl has no USB access until flipctl lends it a device, and it keeps the device
//! for as long as the connection it asked on stays open. `flipctl_app::claim` does the same, but it
//! comes with the panel interface, and `tetra-cli` has to work without one.
//!
//! A claim can block for seconds. Never make one on the thread that draws.

use std::env;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;
use std::time::Duration;

use super::usb;
use crate::error::{Result, TetraEarError};

/// The variable in which flipctl names its socket.
const SOCKET: &str = "FLIPCTL_SOCKET";
/// A device that was just given back is busy for a moment. Flipper's framework waits as long.
const BUSY_TRIES: u32 = 17;
const BUSY_PAUSE: Duration = Duration::from_millis(500);
/// flipctl needs a second or two. After this it is not going to answer.
const PATIENCE: Duration = Duration::from_secs(20);
/// An answer is a few lines.
const MAX_ANSWER: u64 = 8192;

/// A device on loan. Dropping it gives the device back, and so does the end of the process.
#[derive(Debug)]
#[must_use = "the device is given back when this is dropped"]
pub struct Claim {
    /// `None` outside flipctl, where the system's own rules grant access.
    connection: Option<UnixStream>,
}

impl Claim {
    /// Borrow the device at `port`, as in [`UsbDevice::port`](super::usb::UsbDevice::port).
    ///
    /// Outside flipctl nothing is asked and nothing is held.
    ///
    /// # Errors
    ///
    /// `Refused` with flipctl's reason, `NotFound` if there is nothing at that port, `Invalid` if
    /// it is no port.
    pub fn usb(port: &str) -> Result<Self> {
        match env::var_os(SOCKET) {
            Some(socket) => Self::usb_from(Path::new(&socket), port, BUSY_PAUSE),
            None => Ok(Self { connection: None }),
        }
    }

    /// The same, from the flipctl listening on `socket`, waiting `pause` between tries while the
    /// device is busy.
    ///
    /// # Errors
    ///
    /// As [`Claim::usb`].
    pub fn usb_from(socket: &Path, port: &str, pause: Duration) -> Result<Self> {
        if !usb::is_port(port) {
            return Err(TetraEarError::invalid(format!("{port:?} is no USB port")));
        }
        let mut tries = 1;
        loop {
            let (status, connection, text) =
                ask(socket, port).map_err(|e| TetraEarError::refused(format!("flipctl: {e}")))?;
            match status {
                200 => {
                    return Ok(Self {
                        connection: Some(connection),
                    });
                }
                409 if tries < BUSY_TRIES => {
                    tries += 1;
                    thread::sleep(pause);
                }
                404 => return Err(TetraEarError::not_found(text)),
                _ => return Err(TetraEarError::refused(text)),
            }
        }
    }

    /// Whether flipctl lent something, as opposed to not being there.
    #[must_use]
    pub const fn is_held(&self) -> bool {
        self.connection.is_some()
    }
}

/// One request. Returns the status, the connection, and what flipctl had to say.
fn ask(socket: &Path, port: &str) -> io::Result<(u16, UnixStream, String)> {
    let mut connection = UnixStream::connect(socket)?;
    connection.set_read_timeout(Some(PATIENCE))?;
    write!(
        connection,
        "POST /claim/usb/{port} HTTP/1.1\r\nHost: flipctl\r\nContent-Length: 0\r\n\r\n"
    )?;
    // The answer to a granted claim has no end, so read lines and nothing beyond the first of the body.
    let mut reader = BufReader::new(connection.try_clone()?).take(MAX_ANSWER);
    let mut status = String::new();
    reader.read_line(&mut status)?;
    let code = status
        .strip_prefix("HTTP/")
        .and_then(|rest| rest.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no answer to the request"))?;
    let mut line = String::new();
    while reader.read_line(&mut line)? > 0 && !line.trim_end().is_empty() {
        line.clear();
    }
    if code == 200 {
        return Ok((code, connection, String::new()));
    }
    let mut body = String::new();
    reader.read_line(&mut body)?;
    let text = error_text(&body).unwrap_or_else(|| format!("flipctl: {}", status.trim_end()));
    Ok((code, connection, text))
}

/// The text in `{"error":"..."}`.
fn error_text(body: &str) -> Option<String> {
    let rest = body.split_once("\"error\"")?.1.trim_start();
    let mut chars = rest
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?
        .chars();
    let mut text = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(text),
            '\\' => match chars.next()? {
                'n' | 'r' | 't' => text.push(' '),
                'u' => {
                    let code: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&code, 16).ok()?;
                    text.push(char::from_u32(code).unwrap_or('?'));
                }
                other => text.push(other),
            },
            other => text.push(other),
        }
    }
}
