// Ported from Rust-TETRA-Decoder 12780f6, src/sdr/rtl_tcp.rs.
//! Client backend for an Osmocom [`rtl_tcp`] server.
//!
//! An `rtl_tcp` server prefixes its byte stream with the twelve-byte `RTL0`
//! device header, then sends a continuous stream of interleaved unsigned
//! 8-bit I/Q samples. Controls travel in the other direction as a one-byte
//! command followed by a four-byte network-byte-order value. This module
//! follows the protocol implemented by the authoritative Osmocom
//! [`rtl_tcp.c`](https://github.com/osmocom/rtl-sdr/blob/master/src/rtl_tcp.c).
//!
//! # No remote acknowledgement
//!
//! The protocol has no response for a control command. A successful setter
//! means Rust wrote the complete command to TCP; it does **not** prove the
//! remote driver accepted or applied it. Consequently, getters report the
//! most recently requested value, and a retune clears only this client's
//! staged samples. TCP data already queued by the server can still belong to
//! the prior frequency. This backend deliberately avoids an unbounded drain:
//! there is no protocol marker that could distinguish stale samples from new
//! ones.
//!
//! # Lifecycle and deadlines
//!
//! Opening connects, reads the header under an absolute deadline, then sends
//! the default rate and auto-gain commands. Enumeration returns an empty list
//! and never connects. `stop` is idempotent and closes the TCP connection;
//! `start_stream` reconnects, validates a fresh header, and restores cached
//! settings before it reads any IQ. That avoids carrying a server or kernel
//! backlog from an old rate into a reconfigured session. Every network read
//! has a finite timeout, so a stalled peer produces an error instead of being
//! misreported as the end of a hardware stream. DNS lookup uses
//! `ToSocketAddrs`, whose platform resolver is outside the standard library's
//! timeout control.
//!
//! [`rtl_tcp`]: https://osmocom.org/projects/rtl-sdr/wiki/Rtl-sdr

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use num_complex::Complex;

use super::{
    Backend, Capabilities, DeviceInfo, FreqRange, Gain, GainSupport, LossCount, SampleFormat,
    SampleRateSupport, SdrBackend, SdrSource,
    gaps::{self, BufferedReads, Clock},
    samples,
};
use crate::error::{Result, TetraEarError};

/// The standard loopback `rtl_tcp` host when no `host=` argument is provided.
pub const DEFAULT_HOST: &str = "127.0.0.1";
/// The standard `rtl_tcp` port when no `port=` argument is provided.
pub const DEFAULT_PORT: u16 = 1234;

/// Default network source sample rate, in Hz.
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 2_048_000;
/// Upper bound of samples converted by one [`SdrSource::read`] call.
pub const MAX_READ_SAMPLES: usize = 32_768;
/// Deadline for a TCP connection attempt to one resolved address.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Absolute deadline for receiving the full `RTL0` header.
pub const HEADER_TIMEOUT: Duration = Duration::from_secs(1);
/// Read and write timeout after the server header has completed.
pub const IO_TIMEOUT: Duration = Duration::from_secs(1);
const HEADER_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// The byte count of the `RTL0` server header.
pub const HEADER_LEN: usize = 12;
const MAGIC: [u8; 4] = *b"RTL0";

/// Standard `rtl_tcp` command: set center frequency in Hz.
pub const CMD_SET_CENTER_FREQ: u8 = 0x01;
/// Standard `rtl_tcp` command: set sample rate in Hz.
pub const CMD_SET_SAMPLE_RATE: u8 = 0x02;
/// Standard `rtl_tcp` command: select automatic (`0`) or manual (`1`) gain.
pub const CMD_SET_GAIN_MODE: u8 = 0x03;
/// Standard `rtl_tcp` command: set manual gain in tenths of a dB.
pub const CMD_SET_GAIN: u8 = 0x04;
/// Standard `rtl_tcp` command: set crystal correction in ppm.
pub const CMD_SET_FREQ_CORRECTION: u8 = 0x05;
/// Standard `rtl_tcp` command: set antenna-port bias tee.
pub const CMD_SET_BIAS_TEE: u8 = 0x0e;

const R820_FREQ_RANGE: FreqRange = FreqRange::new(24_000_000, 1_766_000_000);
const SAMPLE_RATES: &[u32] = &[
    225_000, 900_000, 1_024_000, 1_536_000, 1_800_000, 1_920_000, 2_048_000, 2_400_000, 2_560_000,
    2_880_000, 3_200_000,
];

/// A connected `rtl_tcp` source.
pub struct RtlTcpSource {
    /// Present for a configured session, absent after `stop` or a transport
    /// failure. Reconnecting starts a fresh, header-aligned byte stream.
    stream: Option<TcpStream>,
    info: DeviceInfo,
    caps: Capabilities,
    tuner_type: u32,
    tuner_gain_count: u32,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    gain: Gain,
    freq_correction_ppm: i32,
    /// Distinguishes the default 0 ppm from a caller explicitly resetting a
    /// prior remote correction to 0, which must survive reconnects.
    ppm_configured: bool,
    /// `None` until a caller explicitly sets the bias tee. Unlike rate and
    /// gain, avoid sending a bias command merely because a session restarted.
    bias_tee: Option<bool>,
    streaming: bool,
    /// A partial TCP command write can leave the server's command parser out
    /// of frame. Only an explicit stop/start may create a clean new session.
    session_failed: bool,
    /// Raw CU8 bytes staged between reads. It holds at most one odd byte plus
    /// one bounded socket read, preserving I/Q alignment across TCP packets.
    scratch: Vec<u8>,
    scratch_pos: usize,
    scratch_len: usize,
    arrivals: BufferedReads,
    clock: Clock,
    lost: u64,
    /// A discarded partial I byte means the next byte on TCP is its Q partner.
    /// Drop it before resuming conversion to preserve I/Q phase across a
    /// stop/restart or a staged-buffer flush.
    discard_next_byte: bool,
}

impl fmt::Debug for RtlTcpSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RtlTcpSource")
            .field("device", &self.info)
            .field("tuner_type", &self.tuner_type)
            .field("tuner_gain_count", &self.tuner_gain_count)
            .field("sample_rate_hz", &self.sample_rate_hz)
            .field("center_freq_hz", &self.center_freq_hz)
            .field("gain", &self.gain)
            .field("streaming", &self.streaming)
            .finish()
    }
}

impl RtlTcpSource {
    fn default_capabilities(tuner_type: u32, tuner_gain_count: u32) -> Capabilities {
        // `rtl_tcp` exposes the librtlsdr tuner enum but no capability-query
        // command. Use precise frequency bounds only for enum values defined
        // by librtlsdr. An unrecognised extension is left at the protocol's
        // u32 command range, and commands remain requests without an ACK.
        let freq = match tuner_type {
            1 => FreqRange::new(52_000_000, 2_200_000_000), // Elonics E4000
            2 => FreqRange::new(22_000_000, 948_000_000),   // Fitipower FC0012
            3 => FreqRange::new(22_000_000, 1_100_000_000), // Fitipower FC0013
            // FC2580 has a gap around 308--438 MHz. `FreqRange` cannot
            // describe a discontinuous band, so expose its safe outer bounds
            // and let the remote driver decide the gap.
            4 => FreqRange::new(146_000_000, 924_000_000),
            5 | 6 => R820_FREQ_RANGE, // Rafael R820T / R828D
            _ => FreqRange::new(0, u64::from(u32::MAX)),
        };
        // The header gives only a count, not the table. Manual control is
        // advertised solely for the familiar 29-entry R820/R828 table; every
        // other server gets Auto gain but no invented manual steps.
        let gain = if matches!(tuner_type, 5 | 6) && tuner_gain_count == 29 {
            GainSupport::Steps(vec![
                0.0, 0.9, 1.4, 2.7, 3.7, 7.7, 8.7, 12.5, 14.4, 15.7, 16.6, 19.7, 20.7, 22.9, 25.4,
                28.0, 29.7, 32.8, 33.8, 36.4, 37.2, 38.6, 40.2, 42.1, 43.4, 43.9, 44.5, 48.0, 49.6,
            ])
        } else {
            GainSupport::None
        };
        if tuner_type == 0 {
            tracing::debug!(
                "rtl_tcp server did not identify its tuner; frequency bounds are protocol limits"
            );
        }
        Capabilities::new(
            freq,
            SampleRateSupport::Discrete(SAMPLE_RATES.to_vec()),
            gain,
            SampleFormat::Cu8,
        )
        .with_agc(true)
        .with_ppm_correction(true)
        .with_bias_tee(true)
    }

    fn endpoint(info: &DeviceInfo) -> Result<(String, u16)> {
        let args = info.parsed_args();
        let host = args.get("host").unwrap_or(DEFAULT_HOST).trim();
        if host.is_empty() {
            return Err(TetraEarError::invalid(
                "rtl_tcp device argument host must not be empty",
            ));
        }
        let port = args.parse_value::<u16>("port")?.unwrap_or(DEFAULT_PORT);
        if port == 0 {
            return Err(TetraEarError::invalid(
                "rtl_tcp device argument port must be between 1 and 65535",
            ));
        }
        Ok((host.to_owned(), port))
    }

    fn connect(host: &str, port: u16) -> Result<TcpStream> {
        let target = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let addresses = target.to_socket_addrs().map_err(|error| {
            TetraEarError::not_found(format!("rtl_tcp cannot resolve {target}: {error}"))
        })?;

        let mut last_error = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
                Ok(stream) => return Ok(stream),
                Err(error) => last_error = Some(error),
            }
        }
        let reason = last_error.map_or_else(
            || "resolver returned no TCP addresses".to_owned(),
            |error| error.to_string(),
        );
        Err(TetraEarError::not_found(format!(
            "rtl_tcp could not connect to {target}: {reason}"
        )))
    }

    fn configure_stream(stream: &TcpStream, timeout: Duration) -> Result<()> {
        stream
            .set_nodelay(true)
            .map_err(|error| io_error("set TCP_NODELAY", error))?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|error| io_error("set TCP read timeout", error))?;
        stream
            .set_write_timeout(Some(IO_TIMEOUT))
            .map_err(|error| io_error("set TCP write timeout", error))?;
        Ok(())
    }

    fn read_header(stream: &mut TcpStream) -> Result<(u32, u32)> {
        let mut header = [0_u8; HEADER_LEN];
        let mut filled = 0;
        let deadline = Instant::now() + HEADER_TIMEOUT;
        while filled < header.len() {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| {
                    TetraEarError::device("rtl_tcp timed out waiting for the RTL0 header")
                })?;
            stream
                .set_read_timeout(Some(remaining.min(HEADER_POLL_INTERVAL)))
                .map_err(|error| io_error("set RTL0 header timeout", error))?;
            match stream.read(&mut header[filled..]) {
                Ok(0) => {
                    return Err(TetraEarError::device(format!(
                        "rtl_tcp server disconnected during RTL0 header after {filled}/{HEADER_LEN} bytes"
                    )));
                }
                Ok(read) => filled += read,
                Err(error) if is_timeout(&error) => continue,
                Err(error) => return Err(io_error("read RTL0 header", error)),
            }
        }
        if header[..4] != MAGIC {
            return Err(TetraEarError::device(format!(
                "rtl_tcp server sent invalid header magic {:?} (expected RTL0)",
                &header[..4]
            )));
        }
        Ok((
            u32::from_be_bytes([header[4], header[5], header[6], header[7]]),
            u32::from_be_bytes([header[8], header[9], header[10], header[11]]),
        ))
    }

    fn write_command(&mut self, command: u8, value: u32) -> Result<()> {
        let mut frame = [0_u8; 5];
        frame[0] = command;
        frame[1..].copy_from_slice(&value.to_be_bytes());
        let result = match self.stream.as_mut() {
            Some(stream) => stream
                .write_all(&frame)
                .map_err(|error| io_error("write rtl_tcp command", error)),
            None => Err(TetraEarError::invalid(
                "rtl_tcp has no connected session; call start_stream()",
            )),
        };
        if result.is_err() {
            self.poison_session();
        }
        result
    }

    fn clear_staged(&mut self) {
        let pending_bytes = self.scratch_len - self.scratch_pos;
        if self.streaming {
            self.lost += (pending_bytes / 2) as u64;
        }
        // Staging always begins aligned. If one I byte was left after the last
        // conversion, discard its Q partner when the stream resumes. Keep an
        // earlier pending drop request too: repeated stop/retune calls before
        // the next TCP read must not accidentally restore the wrong phase.
        self.discard_next_byte |= pending_bytes % 2 == 1;
        self.scratch_pos = 0;
        self.scratch_len = 0;
    }

    fn clear_staged_for_new_session(&mut self) {
        self.scratch_pos = 0;
        self.scratch_len = 0;
        self.discard_next_byte = false;
    }

    fn poison_session(&mut self) {
        if let Some(stream) = self.stream.take()
            && let Err(error) = stream.shutdown(Shutdown::Both)
        {
            tracing::debug!(error = %error, "rtl_tcp failed while closing a poisoned session");
        }
        self.streaming = false;
        self.session_failed = true;
        self.clear_staged_for_new_session();
    }

    fn close_session(&mut self) {
        if let Some(stream) = self.stream.take()
            && let Err(error) = stream.shutdown(Shutdown::Both)
        {
            tracing::debug!(error = %error, "rtl_tcp failed while closing a session");
        }
        self.streaming = false;
        self.session_failed = false;
        self.clear_staged_for_new_session();
    }

    fn ensure_session_healthy(&self) -> Result<()> {
        if self.session_failed {
            return Err(TetraEarError::invalid(
                "rtl_tcp session failed; call stop() then start_stream() to recover",
            ));
        }
        Ok(())
    }

    fn connect_and_restore(&mut self) -> Result<()> {
        let (host, port) = Self::endpoint(&self.info)?;
        let mut stream = match Self::connect(&host, port) {
            Ok(stream) => stream,
            Err(error) => {
                self.session_failed = true;
                return Err(error);
            }
        };
        if let Err(error) = Self::configure_stream(&stream, HEADER_POLL_INTERVAL) {
            self.session_failed = true;
            return Err(error);
        }
        let (tuner_type, tuner_gain_count) = match Self::read_header(&mut stream) {
            Ok(header) => header,
            Err(error) => {
                self.session_failed = true;
                return Err(error);
            }
        };
        if let Err(error) = Self::configure_stream(&stream, IO_TIMEOUT) {
            self.session_failed = true;
            return Err(error);
        }

        self.stream = Some(stream);
        self.tuner_type = tuner_type;
        self.tuner_gain_count = tuner_gain_count;
        self.caps = Self::default_capabilities(tuner_type, tuner_gain_count);

        // Keep a client-selected manual gain only when the replacement server
        // advertises the same known gain table. Otherwise fail safely instead
        // of transmitting an arbitrary, unsupported table entry.
        if matches!(self.gain, Gain::Db(_)) && matches!(self.caps.gain, GainSupport::None) {
            self.poison_session();
            return Err(super::unsupported(Backend::RtlTcp, "manual gain control"));
        }

        if let Err(error) = self.restore_controls() {
            // `write_command` already poisoned the session for a partial or
            // failed write. Preserve that state even if a future implementation
            // changes the helper's failure policy.
            self.poison_session();
            return Err(error);
        }
        self.session_failed = false;
        Ok(())
    }

    fn restore_controls(&mut self) -> Result<()> {
        self.write_command(CMD_SET_SAMPLE_RATE, self.sample_rate_hz)?;
        match self.gain {
            Gain::Auto => self.write_command(CMD_SET_GAIN_MODE, 0)?,
            Gain::Db(db) => {
                let applied =
                    self.caps.gain.nearest_db(db).ok_or_else(|| {
                        super::unsupported(Backend::RtlTcp, "manual gain control")
                    })?;
                self.write_command(CMD_SET_GAIN_MODE, 1)?;
                let tenths = (applied * 10.0).round() as i32;
                self.write_command(CMD_SET_GAIN, u32::from_be_bytes(tenths.to_be_bytes()))?;
            }
        }
        if self.center_freq_hz != 0 {
            let hz = u32::try_from(self.center_freq_hz).map_err(|_| {
                TetraEarError::unsupported(format!(
                    "{}: frequency exceeds rtl_tcp u32 Hz",
                    self.info
                ))
            })?;
            self.write_command(CMD_SET_CENTER_FREQ, hz)?;
        }
        if self.ppm_configured {
            self.write_command(
                CMD_SET_FREQ_CORRECTION,
                u32::from_be_bytes(self.freq_correction_ppm.to_be_bytes()),
            )?;
        }
        if let Some(enabled) = self.bias_tee {
            self.write_command(CMD_SET_BIAS_TEE, u32::from(enabled))?;
        }
        Ok(())
    }

    fn discard_pending_byte(&mut self, requested_samples: usize) -> Result<()> {
        if !self.discard_next_byte {
            return Ok(());
        }
        if self.scratch_len == self.scratch_pos {
            self.refill(requested_samples)?;
        }
        self.scratch_pos += 1;
        self.discard_next_byte = false;
        Ok(())
    }

    fn take_staged(&mut self, out: &mut [Complex<f32>]) -> usize {
        let bytes = &self.scratch[self.scratch_pos..self.scratch_len];
        let written = samples::cu8_slice_to_complex(bytes, out);
        self.scratch_pos += written * SampleFormat::Cu8.bytes_per_sample();
        written
    }

    fn refill(&mut self, requested_samples: usize) -> Result<()> {
        let leftover = self.scratch_len - self.scratch_pos;
        if leftover > 0 && self.scratch_pos > 0 {
            self.scratch
                .copy_within(self.scratch_pos..self.scratch_len, 0);
        }
        self.scratch_pos = 0;
        self.scratch_len = leftover;

        let wanted_bytes = requested_samples
            .saturating_mul(SampleFormat::Cu8.bytes_per_sample())
            .max(SampleFormat::Cu8.bytes_per_sample());
        let capacity = wanted_bytes.saturating_add(1);
        if self.scratch.len() < capacity {
            self.scratch.resize(capacity, 0);
        }

        let read_result = match self.stream.as_mut() {
            Some(stream) => stream
                .read(&mut self.scratch[self.scratch_len..capacity])
                .map_err(|error| io_error("read rtl_tcp IQ stream", error)),
            None => Err(TetraEarError::invalid(
                "rtl_tcp has no connected session; call stop() then start_stream()",
            )),
        };
        let read = match read_result {
            Ok(read) => read,
            Err(error) => {
                self.poison_session();
                return Err(error);
            }
        };
        if read == 0 {
            let error = TetraEarError::unplugged(format!(
                "{}: rtl_tcp server disconnected while streaming",
                self.info
            ));
            self.poison_session();
            return Err(error);
        }
        self.scratch_len += read;
        let now = (self.clock)();
        self.lost += self.arrivals.arrived(now, read / 2, self.sample_rate_hz);
        Ok(())
    }
}

impl SdrSource for RtlTcpSource {
    fn backend(&self) -> Backend {
        Backend::RtlTcp
    }

    fn device(&self) -> &DeviceInfo {
        &self.info
    }

    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn set_center_freq(&mut self, hz: u64) -> Result<()> {
        self.ensure_session_healthy()?;
        if !self.caps.freq.contains(hz) {
            return Err(TetraEarError::unsupported(format!(
                "{}: {hz} Hz is outside the RTL tuner range {}-{} Hz",
                self.info, self.caps.freq.min_hz, self.caps.freq.max_hz
            )));
        }
        let hz = u32::try_from(hz).map_err(|_| {
            TetraEarError::unsupported(format!("{}: frequency exceeds rtl_tcp u32 Hz", self.info))
        })?;
        if self.stream.is_some() {
            self.write_command(CMD_SET_CENTER_FREQ, hz)?;
        }
        self.center_freq_hz = u64::from(hz);
        // The server provides no reset or tune-complete acknowledgement. Drop
        // only locally staged bytes; see the module docs for TCP backlog caveat.
        self.clear_staged();
        Ok(())
    }

    fn center_freq(&self) -> u64 {
        self.center_freq_hz
    }

    fn set_sample_rate(&mut self, hz: u32) -> Result<()> {
        self.ensure_session_healthy()?;
        if self.streaming {
            return Err(TetraEarError::invalid(format!(
                "{}: stop the stream before changing the sample rate",
                self.info
            )));
        }
        let applied = self.caps.sample_rates.nearest(hz).ok_or_else(|| {
            TetraEarError::device(format!("{}: rtl_tcp reports no sample rates", self.info))
        })?;
        if applied != hz {
            tracing::warn!(
                device = %self.info,
                requested_hz = hz,
                applied_hz = applied,
                "sample rate is not valid for RTL-SDR; using the nearest supported rate"
            );
        }
        if self.stream.is_some() {
            self.write_command(CMD_SET_SAMPLE_RATE, applied)?;
        }
        self.sample_rate_hz = applied;
        Ok(())
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate_hz
    }

    fn set_gain(&mut self, gain: Gain) -> Result<()> {
        self.ensure_session_healthy()?;
        match gain {
            Gain::Auto => {
                if self.stream.is_some() {
                    self.write_command(CMD_SET_GAIN_MODE, 0)?;
                }
                self.gain = Gain::Auto;
            }
            Gain::Db(requested_db) => {
                if !requested_db.is_finite() {
                    return Err(TetraEarError::invalid(format!(
                        "{}: gain must be finite",
                        self.info
                    )));
                }
                let applied_db =
                    self.caps.gain.nearest_db(requested_db).ok_or_else(|| {
                        super::unsupported(Backend::RtlTcp, "manual gain control")
                    })?;
                let tenths = (applied_db * 10.0).round() as i32;
                if self.stream.is_some() {
                    self.write_command(CMD_SET_GAIN_MODE, 1)?;
                    self.write_command(CMD_SET_GAIN, u32::from_be_bytes(tenths.to_be_bytes()))?;
                }
                self.gain = Gain::Db(applied_db);
            }
        }
        Ok(())
    }

    fn gain(&self) -> Gain {
        self.gain
    }

    fn set_freq_correction_ppm(&mut self, ppm: i32) -> Result<()> {
        self.ensure_session_healthy()?;
        if self.stream.is_some() {
            self.write_command(
                CMD_SET_FREQ_CORRECTION,
                u32::from_be_bytes(ppm.to_be_bytes()),
            )?;
        }
        self.freq_correction_ppm = ppm;
        self.ppm_configured = true;
        self.clear_staged();
        Ok(())
    }

    fn freq_correction_ppm(&self) -> i32 {
        self.freq_correction_ppm
    }

    fn set_bias_tee(&mut self, enabled: bool) -> Result<()> {
        self.ensure_session_healthy()?;
        if self.stream.is_some() {
            self.write_command(CMD_SET_BIAS_TEE, u32::from(enabled))?;
        }
        self.bias_tee = Some(enabled);
        Ok(())
    }

    fn start_stream(&mut self) -> Result<()> {
        if self.streaming {
            return Ok(());
        }
        if self.session_failed {
            return Err(TetraEarError::invalid(
                "rtl_tcp session failed; call stop() before starting a fresh session",
            ));
        }
        if self.stream.is_none() {
            self.connect_and_restore()?;
        }
        self.clear_staged_for_new_session();
        self.arrivals.restart();
        self.streaming = true;
        tracing::debug!(
            device = %self.info,
            rate_hz = self.sample_rate_hz,
            freq_hz = self.center_freq_hz,
            "rtl_tcp streaming"
        );
        Ok(())
    }

    fn lost_samples(&self) -> u64 {
        self.lost
    }

    /// The protocol has no word for it.
    fn loss_count(&self) -> LossCount {
        LossCount::Estimated
    }

    /// The server's buffers are not known. This covers a local network and a healthy server.
    fn stale_after_retune(&self) -> Duration {
        Duration::from_millis(500)
    }

    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.session_failed {
            return Err(TetraEarError::invalid(
                "rtl_tcp session failed; call stop() then start_stream() to recover",
            ));
        }
        if !self.streaming {
            return Err(TetraEarError::invalid(format!(
                "{}: read() called before start_stream()",
                self.info
            )));
        }
        let requested_samples = out.len().min(MAX_READ_SAMPLES);
        loop {
            self.discard_pending_byte(requested_samples)?;
            let written = self.take_staged(&mut out[..requested_samples]);
            if written > 0 {
                return Ok(written);
            }
            // At most one unpaired I byte can remain here. A subsequent read
            // yields its Q byte or fails under the finite socket timeout.
            self.refill(requested_samples)?;
        }
    }

    fn stop(&mut self) -> Result<()> {
        let was_streaming = self.streaming;
        self.close_session();
        if was_streaming {
            tracing::debug!(device = %self.info, "rtl_tcp stopped");
        }
        Ok(())
    }

    fn is_streaming(&self) -> bool {
        self.streaming
    }
}

impl SdrBackend for RtlTcpSource {
    const BACKEND: Backend = Backend::RtlTcp;

    /// `rtl_tcp` endpoints are supplied by the user; enumeration never
    /// connects or probes the network.
    fn enumerate() -> Vec<DeviceInfo> {
        Vec::new()
    }

    fn open(info: &DeviceInfo) -> Result<Self> {
        let (host, port) = Self::endpoint(info)?;

        let label = if info.label.is_empty() {
            format!("rtl_tcp://{host}:{port}")
        } else {
            info.label.clone()
        };
        let source_info = DeviceInfo::new(Backend::RtlTcp, info.index, label)
            .with_args(format!("host={host},port={port}"));
        let mut source = Self {
            stream: None,
            info: source_info,
            caps: Self::default_capabilities(0, 0),
            tuner_type: 0,
            tuner_gain_count: 0,
            center_freq_hz: 0,
            sample_rate_hz: DEFAULT_SAMPLE_RATE_HZ,
            gain: Gain::Auto,
            freq_correction_ppm: 0,
            ppm_configured: false,
            bias_tee: None,
            streaming: false,
            session_failed: false,
            scratch: Vec::new(),
            scratch_pos: 0,
            scratch_len: 0,
            arrivals: BufferedReads::new(),
            clock: gaps::now,
            lost: 0,
            discard_next_byte: false,
        };
        // Match the local RTL-SDR backend's defined initial state. The server
        // has no reported current frequency, so do not send an unsafe 0 Hz.
        source.connect_and_restore()?;
        tracing::info!(
            device = %source.info,
            tuner_type = source.tuner_type,
            tuner_gain_count = source.tuner_gain_count,
            rate_hz = source.sample_rate_hz,
            "rtl_tcp opened"
        );
        Ok(source)
    }
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn io_error(operation: &str, error: io::Error) -> TetraEarError {
    let kind = match error.kind() {
        // The server is gone, or silent for longer than it may be.
        io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe
        | io::ErrorKind::NotConnected
        | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::TimedOut
        | io::ErrorKind::WouldBlock => TetraEarError::unplugged,
        _ => TetraEarError::device,
    };
    let detail = if is_timeout(&error) {
        "timed out".to_owned()
    } else {
        error.to_string()
    };
    kind(format!("rtl_tcp {operation}: {detail}"))
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/rtl_tcp/tests.rs"]
mod tests;
