// Ported from Rust-TETRA-Decoder 12780f6, src/sdr/spyserver.rs.
//! Native TCP client for SpyServer-compatible IQ servers.
//!
//! The little-endian packet layout and identifiers are documented by SDR++'s
//! public SpyServer protocol header (GPL-3.0), consulted solely as
//! interoperability documentation. This is an independent Rust implementation.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use num_complex::Complex;

use super::{
    Backend, Capabilities, DeviceInfo, FreqRange, Gain, GainSupport, LossCount, SampleFormat,
    SampleRateSupport, SdrBackend, SdrSource, gaps, samples,
};
use crate::error::{Result, TetraEarError};

/// Default TCP port used by SpyServer.
pub const DEFAULT_PORT: u16 = 5555;
const DEFAULT_HOST: &str = "127.0.0.1";
const PROTOCOL_VERSION: u32 = (2 << 24) | 1700;
const MAX_BODY: usize = 1 << 20;
const MAX_COMMAND_BODY: usize = 256;
const MAX_READ_MESSAGES_WITHOUT_SAMPLE: usize = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(2);
const NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(5);
const CMD_HELLO: u32 = 0;
const CMD_SET_SETTING: u32 = 2;
const CMD_PING: u32 = 3;
const SET_STREAM_MODE: u32 = 0;
const SET_STREAMING: u32 = 1;
const SET_GAIN: u32 = 2;
const SET_IQ_FORMAT: u32 = 100;
const SET_IQ_FREQUENCY: u32 = 101;
const SET_IQ_DECIMATION: u32 = 102;
const MODE_IQ: u32 = 1;
const FORMAT_UINT8: u32 = 1;
const FORMAT_INT16: u32 = 2;
const MSG_DEVICE_INFO: u32 = 0;
const MSG_CLIENT_SYNC: u32 = 1;
const MSG_PONG: u32 = 2;
const MSG_READ_SETTING: u32 = 3;
const MSG_UINT8_IQ: u32 = 100;
const MSG_INT16_IQ: u32 = 101;

#[derive(Clone, Copy)]
struct WireInfo {
    max_rate: u32,
    stages: u32,
    max_gain_index: u32,
    min_decimation: u32,
    forced_format: u32,
}

#[derive(Clone, Copy)]
struct Sync {
    can_control: bool,
    gain: u32,
    iq_freq: u32,
    min_iq_freq: u32,
    max_iq_freq: u32,
}

struct Message {
    ty: u32,
    flags: u32,
    sequence: u32,
    body: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IqFormat {
    U8,
    I16,
}

enum TuneFence {
    Applied,
    OrderedOnly,
}

impl IqFormat {
    const fn native(self) -> SampleFormat {
        match self {
            Self::U8 => SampleFormat::Cu8,
            Self::I16 => SampleFormat::Cs16,
        }
    }
    const fn setting(self) -> u32 {
        match self {
            Self::U8 => FORMAT_UINT8,
            Self::I16 => FORMAT_INT16,
        }
    }
    const fn message(self) -> u32 {
        match self {
            Self::U8 => MSG_UINT8_IQ,
            Self::I16 => MSG_INT16_IQ,
        }
    }
}

/// A connected SpyServer source.
pub struct SpyServerSource {
    stream: Option<TcpStream>,
    info: DeviceInfo,
    caps: Capabilities,
    host: String,
    port: u16,
    wire: WireInfo,
    format: IqFormat,
    can_control: bool,
    center_hz: u64,
    rate_hz: u32,
    gain_index: Option<u32>,
    streaming: bool,
    /// Bounded to one protocol body, retaining samples for short caller buffers.
    pending: VecDeque<Complex<f32>>,
    /// The number of the last message of this stream, of any type.
    last_sequence: Option<u32>,
    lost: u64,
}

impl SpyServerSource {
    fn endpoint(info: &DeviceInfo) -> Result<(String, u16)> {
        let raw = info.args.as_deref().unwrap_or("").trim();
        if let Some(endpoint) = raw.strip_prefix("sdr://") {
            if endpoint.contains('/') || endpoint.contains('?') || endpoint.contains('#') {
                return Err(TetraEarError::invalid(
                    "SpyServer sdr:// endpoints cannot contain a path, query, or fragment; use host=HOST,port=PORT,gain_index=N for options",
                ));
            }
            return split_endpoint(endpoint);
        }
        let args = super::DeviceArgs::parse(raw);
        let host = args.get("host").unwrap_or(DEFAULT_HOST).trim();
        if host.is_empty() {
            return Err(TetraEarError::invalid("SpyServer host must not be empty"));
        }
        let port = args.parse_value::<u16>("port")?.unwrap_or(DEFAULT_PORT);
        validate_port(port)?;
        Ok((host.to_owned(), port))
    }

    fn configured_gain_index(info: &DeviceInfo) -> Result<Option<u32>> {
        let raw = info.args.as_deref().unwrap_or("").trim();
        if raw.starts_with("sdr://") {
            return Ok(None);
        }
        super::DeviceArgs::parse(raw).parse_value("gain_index")
    }

    fn connect(host: &str, port: u16) -> Result<TcpStream> {
        let target = socket_target(host, port);
        let addresses = target.to_socket_addrs().map_err(|error| {
            TetraEarError::not_found(format!("SpyServer cannot resolve {target}: {error}"))
        })?;
        let mut last = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, IO_TIMEOUT) {
                Ok(stream) => {
                    stream
                        .set_nodelay(true)
                        .map_err(|e| io_error("set TCP_NODELAY", e))?;
                    stream
                        .set_read_timeout(Some(IO_TIMEOUT))
                        .map_err(|e| io_error("set read timeout", e))?;
                    stream
                        .set_write_timeout(Some(IO_TIMEOUT))
                        .map_err(|e| io_error("set write timeout", e))?;
                    return Ok(stream);
                }
                Err(error) => last = Some(error),
            }
        }
        let reason = last.map_or_else(
            || "resolver returned no TCP addresses".into(),
            |e| e.to_string(),
        );
        Err(TetraEarError::not_found(format!(
            "SpyServer could not connect to {target}: {reason}"
        )))
    }

    fn poison(&mut self) {
        self.streaming = false;
        self.pending.clear();
        if let Some(stream) = self.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    fn command(&mut self, command: u32, body: &[u8]) -> Result<()> {
        if body.len() > MAX_COMMAND_BODY {
            return Err(TetraEarError::device(
                "SpyServer command body exceeds protocol limit",
            ));
        }
        let result = (|| -> io::Result<()> {
            let stream = self
                .stream
                .as_mut()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no active session"))?;
            stream.write_all(&command.to_le_bytes())?;
            stream.write_all(&(body.len() as u32).to_le_bytes())?;
            stream.write_all(body)
        })();
        result.map_err(|e| {
            self.poison();
            io_error("write command", e)
        })?;
        tracing::debug!(command, body_len = body.len(), "SpyServer command sent");
        Ok(())
    }

    fn setting(&mut self, setting: u32, value: u32) -> Result<()> {
        let mut body = [0_u8; 8];
        body[..4].copy_from_slice(&setting.to_le_bytes());
        body[4..].copy_from_slice(&value.to_le_bytes());
        self.command(CMD_SET_SETTING, &body)
    }

    fn message_until(&mut self, deadline: Instant) -> Result<Message> {
        let result = (|| -> io::Result<Message> {
            let stream = self
                .stream
                .as_mut()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no active session"))?;
            let mut header = [0_u8; 20];
            read_exact_until(stream, &mut header, deadline)?;
            if u32_at(&header, 0)? & 0xffff_0000 != PROTOCOL_VERSION & 0xffff_0000 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsupported SpyServer protocol id",
                ));
            }
            let message_type = u32_at(&header, 4)?;
            let sequence = u32_at(&header, 12)?;
            let size = u32_at(&header, 16)? as usize;
            if size > MAX_BODY {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "SpyServer message exceeds body limit",
                ));
            }
            let mut body = vec![0; size];
            read_exact_until(stream, &mut body, deadline)?;
            tracing::debug!(
                protocol_id = u32_at(&header, 0)?,
                message_type,
                sequence,
                size,
                "SpyServer message received"
            );
            Ok(Message {
                ty: message_type & 0xffff,
                flags: message_type >> 16,
                sequence,
                body,
            })
        })();
        result.map_err(|e| {
            self.poison();
            io_error("read message", e)
        })
    }

    fn handshake(&mut self) -> Result<()> {
        let result = self.handshake_inner();
        if result.is_err() {
            self.poison();
        }
        result
    }

    fn handshake_inner(&mut self) -> Result<()> {
        let mut body = PROTOCOL_VERSION.to_le_bytes().to_vec();
        body.extend_from_slice(b"Rust TETRA Decoder");
        self.command(CMD_HELLO, &body)?;
        let (mut device, mut sync) = (None, None);
        let deadline = Instant::now() + NEGOTIATION_TIMEOUT;
        while device.is_none() || sync.is_none() {
            if Instant::now() >= deadline {
                return Err(TetraEarError::device(
                    "SpyServer timed out waiting for device capabilities",
                ));
            }
            let msg = self.message_until(deadline)?;
            match msg.ty {
                MSG_DEVICE_INFO => device = Some(parse_device(&msg.body)?),
                MSG_CLIENT_SYNC => sync = Some(parse_sync(&msg.body)?),
                _ => {}
            }
        }
        let wire = device.ok_or_else(|| TetraEarError::device("SpyServer omitted device info"))?;
        let sync = sync.ok_or_else(|| TetraEarError::device("SpyServer omitted client sync"))?;
        let format = match wire.forced_format {
            0 | FORMAT_INT16 => IqFormat::I16,
            FORMAT_UINT8 => IqFormat::U8,
            other => {
                return Err(TetraEarError::unsupported(format!(
                    "SpyServer requires unsupported IQ format {other}"
                )));
            }
        };
        let rates = rates(wire)?;
        self.wire = wire;
        self.format = format;
        self.caps = capabilities(sync, &rates, format);
        self.can_control = sync.can_control;
        self.validate_gain_index(wire, sync)?;
        self.center_hz = u64::from(sync.iq_freq);
        self.rate_hz = rates[0];
        tracing::debug!(
            server_gain_index = sync.gain,
            iq_center_hz = sync.iq_freq,
            can_control = sync.can_control,
            min_iq_hz = sync.min_iq_freq,
            max_iq_hz = sync.max_iq_freq,
            "SpyServer reported initial client state"
        );
        Ok(())
    }

    fn validate_gain_index(&self, wire: WireInfo, sync: Sync) -> Result<()> {
        let Some(index) = self.gain_index else {
            return Ok(());
        };
        if !sync.can_control {
            return Err(TetraEarError::refused(
                "SpyServer gain_index requires control permission",
            ));
        }
        if wire.max_gain_index == 0 {
            return Err(TetraEarError::unsupported(
                "SpyServer does not report a configurable gain index",
            ));
        }
        if index > wire.max_gain_index {
            return Err(TetraEarError::invalid(format!(
                "SpyServer gain_index {index} exceeds reported maximum {}",
                wire.max_gain_index
            )));
        }
        Ok(())
    }

    fn restore(&mut self) -> Result<()> {
        let result = self.restore_inner();
        if result.is_err() {
            self.poison();
        }
        result
    }

    fn restore_inner(&mut self) -> Result<()> {
        self.setting(SET_STREAM_MODE, MODE_IQ)?;
        self.setting(SET_IQ_FORMAT, self.format.setting())?;
        self.setting(SET_IQ_DECIMATION, decimation_for(self.wire, self.rate_hz)?)?;
        self.setting(
            SET_IQ_FREQUENCY,
            u32::try_from(self.center_hz)
                .map_err(|_| TetraEarError::unsupported("SpyServer frequency exceeds u32"))?,
        )?;
        if let Some(index) = self.gain_index {
            self.setting(SET_GAIN, index)?;
            tracing::debug!(
                gain_index = index,
                "SpyServer requested configured raw gain index without readback"
            );
        }
        Ok(())
    }

    fn reconnect(&mut self) -> Result<()> {
        let result = self.reconnect_inner();
        if result.is_err() {
            self.poison();
        }
        result
    }

    fn reconnect_inner(&mut self) -> Result<()> {
        let (center, rate) = (self.center_hz, self.rate_hz);
        self.stream = Some(Self::connect(&self.host, self.port)?);
        if let Err(error) = self.handshake() {
            self.poison();
            return Err(error);
        }
        if !self.caps.freq.contains(center) {
            let error = TetraEarError::unsupported(format!(
                "SpyServer cached frequency {center} is outside the reconnected session IQ range"
            ));
            self.poison();
            return Err(error);
        }
        self.center_hz = center;
        self.rate_hz = nearest(&rates(self.wire)?, rate)
            .ok_or_else(|| TetraEarError::device("SpyServer has no usable rate"))?;
        Ok(())
    }

    fn tune_ack(&mut self, wanted: u32) -> Result<TuneFence> {
        let result = self.tune_ack_inner(wanted);
        if result.is_err() {
            self.poison();
        }
        result
    }

    fn tune_ack_inner(&mut self, wanted: u32) -> Result<TuneFence> {
        self.lost += self.pending.len() as u64;
        self.pending.clear();
        // Older SpyServer releases do not publish ClientSync for a client DDC
        // retune. A PONG has no request id, so it cannot prove it belongs to
        // this PING. It is only a cue to replace the whole IQ session below.
        self.command(CMD_PING, &[])?;
        let deadline = Instant::now() + NEGOTIATION_TIMEOUT;
        loop {
            if Instant::now() >= deadline {
                return Err(TetraEarError::device(format!(
                    "SpyServer timed out waiting for IQ-center acknowledgement {wanted}"
                )));
            }
            let msg = self.message_until(deadline)?;
            self.follow_sequence(&msg);
            if msg.ty == self.format.message() {
                // Samples from the old frequency, thrown away here.
                self.lost += self.samples_in(&msg);
            }
            if msg.ty == MSG_PONG {
                tracing::debug!(
                    sequence = msg.sequence,
                    iq_center_hz = wanted,
                    "SpyServer PONG observed without a verifiable IQ-centre readback"
                );
                return Ok(TuneFence::OrderedOnly);
            }
            if msg.ty == MSG_READ_SETTING && setting_echoes(&msg.body, SET_IQ_FREQUENCY, wanted) {
                tracing::debug!(
                    sequence = msg.sequence,
                    iq_center_hz = wanted,
                    "SpyServer setting readback acknowledged IQ-centre command"
                );
                return Ok(TuneFence::Applied);
            }
            if msg.ty == MSG_CLIENT_SYNC {
                let sync = parse_sync(&msg.body)?;
                self.can_control = sync.can_control;
                if sync.iq_freq == wanted {
                    tracing::debug!(
                        sequence = msg.sequence,
                        iq_center_hz = wanted,
                        "SpyServer IQ-centre acknowledgement"
                    );
                    return Ok(TuneFence::Applied);
                }
            } else if msg.ty != self.format.message() {
                tracing::debug!(
                    message_type = msg.ty,
                    sequence = msg.sequence,
                    body_len = msg.body.len(),
                    word0 = ?u32_at(&msg.body, 0).ok(),
                    word1 = ?u32_at(&msg.body, 4).ok(),
                    "SpyServer ignored non-IQ message while awaiting retune acknowledgement"
                );
            }
        }
    }

    fn restart_after_ordered_tune(&mut self) -> Result<()> {
        let since = gaps::now();
        self.streaming = false;
        self.pending.clear();
        if let Some(stream) = self.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        self.reconnect()?;
        self.restore()?;
        self.setting(SET_STREAMING, 1)?;
        self.last_sequence = None;
        self.lost += gaps::samples_in(gaps::now().saturating_sub(since), self.rate_hz);
        self.streaming = true;
        Ok(())
    }

    /// Follow the message numbers. A jump before a block of samples means that the server dropped
    /// blocks for a client that was too slow; they are taken to be as long as this one.
    fn follow_sequence(&mut self, msg: &Message) {
        /// A larger jump is a server that numbers differently, not a loss.
        const PLAUSIBLE: u32 = 10_000;
        let previous = self.last_sequence.replace(msg.sequence);
        if msg.ty != self.format.message() {
            return;
        }
        let missing = previous.map_or(0, |last| msg.sequence.wrapping_sub(last).wrapping_sub(1));
        if missing < PLAUSIBLE {
            self.lost += u64::from(missing) * self.samples_in(msg);
        }
    }

    fn samples_in(&self, msg: &Message) -> u64 {
        (msg.body.len() / self.format.native().bytes_per_sample()) as u64
    }

    fn queue_iq(&mut self, msg: Message) -> Result<()> {
        if msg.ty != self.format.message() {
            return Ok(());
        }
        let bytes = self.format.native().bytes_per_sample();
        if !msg.body.len().is_multiple_of(bytes) {
            return Err(TetraEarError::device(
                "SpyServer IQ body is not sample-aligned",
            ));
        }
        let gain = 10_f32.powf(msg.flags as f32 / 20.0);
        if !gain.is_finite() || gain <= 0.0 {
            return Err(TetraEarError::device("SpyServer IQ gain flag is invalid"));
        }
        self.pending.reserve(msg.body.len() / bytes);
        match self.format {
            IqFormat::U8 => {
                for pair in msg.body.as_chunks::<2>().0 {
                    self.pending.push_back(Complex::new(
                        (f32::from(pair[0]) - 128.0) / (128.0 * gain),
                        (f32::from(pair[1]) - 128.0) / (128.0 * gain),
                    ));
                }
            }
            IqFormat::I16 => {
                for quad in msg.body.as_chunks::<4>().0 {
                    let i = i16::from_le_bytes([quad[0], quad[1]]);
                    let q = i16::from_le_bytes([quad[2], quad[3]]);
                    self.pending.push_back(Complex::new(
                        f32::from(i) * samples::CS16_SCALE / gain,
                        f32::from(q) * samples::CS16_SCALE / gain,
                    ));
                }
            }
        }
        Ok(())
    }
}

impl fmt::Debug for SpyServerSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpyServerSource")
            .field("device", &self.info)
            .field("center_hz", &self.center_hz)
            .field("rate_hz", &self.rate_hz)
            .field("streaming", &self.streaming)
            .finish()
    }
}

impl Drop for SpyServerSource {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

impl SdrSource for SpyServerSource {
    fn backend(&self) -> Backend {
        Backend::SpyServer
    }
    fn device(&self) -> &DeviceInfo {
        &self.info
    }
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    fn set_center_freq(&mut self, hz: u64) -> Result<()> {
        if !self.caps.freq.contains(hz) {
            return Err(TetraEarError::unsupported(format!(
                "SpyServer frequency {hz} is outside the reported IQ range"
            )));
        }
        let hz = u32::try_from(hz)
            .map_err(|_| TetraEarError::unsupported("SpyServer frequency exceeds u32"))?;
        if u64::from(hz) == self.center_hz {
            return Ok(());
        }
        if !self.streaming {
            // Several server releases acknowledge DDC frequency only while IQ
            // streaming is enabled. Defer this request to start_stream.
            self.center_hz = u64::from(hz);
            return Ok(());
        }
        self.setting(SET_IQ_FREQUENCY, hz)?;
        match self.tune_ack(hz)? {
            TuneFence::Applied => {
                self.center_hz = u64::from(hz);
                Ok(())
            }
            TuneFence::OrderedOnly => {
                // PONG only orders commands on the control connection. Start a
                // fresh IQ session so stale packets cannot be relabelled as
                // the requested tuning; hardware application remains unverified.
                self.center_hz = u64::from(hz);
                self.restart_after_ordered_tune()?;
                tracing::warn!(
                    requested_hz = hz,
                    "SpyServer did not provide a retune readback; using cached request after a fresh IQ session"
                );
                Ok(())
            }
        }
    }
    fn center_freq(&self) -> u64 {
        self.center_hz
    }
    fn set_sample_rate(&mut self, hz: u32) -> Result<()> {
        if self.streaming {
            return Err(TetraEarError::invalid(
                "stop SpyServer streaming before changing sample rate",
            ));
        }
        let rate = self
            .caps
            .sample_rates
            .nearest(hz)
            .ok_or_else(|| TetraEarError::device("SpyServer has no usable rate"))?;
        if rate.abs_diff(hz) > 100_000 {
            tracing::warn!(
                requested_hz = hz,
                applied_hz = rate,
                "SpyServer snapped sample rate"
            );
        }
        self.rate_hz = rate;
        Ok(())
    }
    fn sample_rate(&self) -> u32 {
        self.rate_hz
    }
    fn set_gain(&mut self, gain: Gain) -> Result<()> {
        if matches!(gain, Gain::Auto) {
            return Ok(());
        }
        Err(super::unsupported(
            Backend::SpyServer,
            "manual gain (SpyServer gain is server-managed)",
        ))
    }
    fn gain(&self) -> Gain {
        Gain::Auto
    }
    fn start_stream(&mut self) -> Result<()> {
        if self.streaming {
            return Ok(());
        }
        if self.stream.is_none() {
            self.reconnect()?;
        }
        if let Err(error) = self.restore() {
            self.poison();
            return Err(error);
        }
        if let Err(error) = self.setting(SET_STREAMING, 1) {
            self.poison();
            return Err(error);
        }
        self.last_sequence = None;
        self.streaming = true;
        Ok(())
    }
    fn lost_samples(&self) -> u64 {
        self.lost
    }

    /// Worked out from the sequence numbers. Their meaning is not documented; a server that counts
    /// differently would make this wrong.
    fn loss_count(&self) -> LossCount {
        LossCount::Estimated
    }

    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if !self.streaming {
            return Err(TetraEarError::invalid("SpyServer read before start_stream"));
        }
        if self.pending.is_empty() {
            let deadline = Instant::now() + NEGOTIATION_TIMEOUT;
            for _ in 0..MAX_READ_MESSAGES_WITHOUT_SAMPLE {
                if Instant::now() >= deadline {
                    self.poison();
                    return Err(TetraEarError::unplugged(
                        "SpyServer did not provide an IQ sample before the read deadline",
                    ));
                }
                let message = self.message_until(deadline)?;
                self.follow_sequence(&message);
                if message.ty != self.format.message() {
                    tracing::debug!(
                        message_type = message.ty,
                        sequence = message.sequence,
                        "SpyServer skipped non-IQ message while reading"
                    );
                    continue;
                }
                if let Err(error) = self.queue_iq(message) {
                    self.poison();
                    return Err(error);
                }
                if !self.pending.is_empty() {
                    break;
                }
            }
            if self.pending.is_empty() {
                self.poison();
                return Err(TetraEarError::device(format!(
                    "SpyServer sent {MAX_READ_MESSAGES_WITHOUT_SAMPLE} messages without an IQ sample"
                )));
            }
        }
        let count = out.len().min(self.pending.len());
        for dst in &mut out[..count] {
            *dst = self
                .pending
                .pop_front()
                .ok_or_else(|| TetraEarError::device("SpyServer IQ queue unexpectedly empty"))?;
        }
        Ok(count)
    }
    fn stop(&mut self) -> Result<()> {
        if self.streaming {
            let _ = self.setting(SET_STREAMING, 0);
        }
        self.streaming = false;
        self.pending.clear();
        if let Some(stream) = self.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        Ok(())
    }
    fn is_streaming(&self) -> bool {
        self.streaming
    }
}

impl SdrBackend for SpyServerSource {
    const BACKEND: Backend = Backend::SpyServer;
    fn enumerate() -> Vec<DeviceInfo> {
        Vec::new()
    }
    fn open(info: &DeviceInfo) -> Result<Self> {
        let (host, port) = Self::endpoint(info)?;
        let gain_index = Self::configured_gain_index(info)?;
        let placeholder = WireInfo {
            max_rate: 1,
            stages: 0,
            max_gain_index: 0,
            min_decimation: 0,
            forced_format: 0,
        };
        let mut source = Self {
            stream: Some(Self::connect(&host, port)?),
            // Keep the user-supplied endpoint and optional raw gain index
            // visible through SdrSource::device and across restart diagnostics.
            info: info.clone(),
            caps: capabilities(
                Sync {
                    can_control: false,
                    gain: 0,
                    iq_freq: 0,
                    min_iq_freq: 0,
                    max_iq_freq: 0,
                },
                &[1],
                IqFormat::I16,
            ),
            host,
            port,
            wire: placeholder,
            format: IqFormat::I16,
            can_control: false,
            center_hz: 0,
            rate_hz: 1,
            gain_index,
            streaming: false,
            last_sequence: None,
            lost: 0,
            pending: VecDeque::new(),
        };
        source.handshake()?;
        tracing::info!(device=%source.info, center_hz=source.center_hz, rate_hz=source.rate_hz, native_format=%source.format.native(), can_control=source.can_control, "SpyServer opened");
        Ok(source)
    }
}

fn split_endpoint(authority: &str) -> Result<(String, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, port) = rest.rsplit_once("]:").ok_or_else(|| {
            TetraEarError::invalid("SpyServer IPv6 endpoint must use sdr://[host]:port")
        })?;
        return Ok((host.to_owned(), parse_port(port)?));
    }
    let (host, port) = authority
        .rsplit_once(':')
        .ok_or_else(|| TetraEarError::invalid("SpyServer sdr:// endpoint needs host:port"))?;
    if host.is_empty() {
        return Err(TetraEarError::invalid(
            "SpyServer sdr:// host must not be empty",
        ));
    }
    Ok((host.to_owned(), parse_port(port)?))
}

fn socket_target(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn parse_port(raw: &str) -> Result<u16> {
    let port = raw
        .parse()
        .map_err(|e| TetraEarError::invalid(format!("SpyServer port {raw:?} is invalid: {e}")))?;
    validate_port(port)?;
    Ok(port)
}

fn validate_port(port: u16) -> Result<()> {
    if port == 0 {
        Err(TetraEarError::invalid(
            "SpyServer port must be between 1 and 65535",
        ))
    } else {
        Ok(())
    }
}

fn u32_at(bytes: &[u8], offset: usize) -> io::Result<u32> {
    let field = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated u32"))?;
    let field: [u8; 4] = field
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid u32 width"))?;
    Ok(u32::from_le_bytes(field))
}

fn parse_device(bytes: &[u8]) -> Result<WireInfo> {
    if bytes.len() != 48 {
        return Err(TetraEarError::device(format!(
            "SpyServer device-info body is {} bytes; expected 48",
            bytes.len()
        )));
    }
    Ok(WireInfo {
        max_rate: u32_at(bytes, 8).map_err(|e| io_error("parse device info", e))?,
        stages: u32_at(bytes, 16).map_err(|e| io_error("parse device info", e))?,
        max_gain_index: u32_at(bytes, 24).map_err(|e| io_error("parse device info", e))?,
        min_decimation: u32_at(bytes, 40).map_err(|e| io_error("parse device info", e))?,
        forced_format: u32_at(bytes, 44).map_err(|e| io_error("parse device info", e))?,
    })
}

fn parse_sync(bytes: &[u8]) -> Result<Sync> {
    if !matches!(bytes.len(), 36 | 40) {
        return Err(TetraEarError::device(format!(
            "SpyServer client-sync body is {} bytes; expected the documented 36-byte prefix or its observed 40-byte extension",
            bytes.len()
        )));
    }
    if bytes.len() > 36 {
        tracing::debug!(
            extension_bytes = bytes.len() - 36,
            "SpyServer client-sync has an ignored trailing extension"
        );
    }
    Ok(Sync {
        can_control: u32_at(bytes, 0).map_err(|e| io_error("parse client sync", e))? != 0,
        gain: u32_at(bytes, 4).map_err(|e| io_error("parse client sync", e))?,
        iq_freq: u32_at(bytes, 12).map_err(|e| io_error("parse client sync", e))?,
        min_iq_freq: u32_at(bytes, 20).map_err(|e| io_error("parse client sync", e))?,
        max_iq_freq: u32_at(bytes, 24).map_err(|e| io_error("parse client sync", e))?,
    })
}

fn rates(wire: WireInfo) -> Result<Vec<u32>> {
    if wire.max_rate == 0 || wire.min_decimation > wire.stages || wire.stages > 31 {
        return Err(TetraEarError::device(
            "SpyServer reported an invalid IQ decimation range",
        ));
    }
    let mut values = (wire.min_decimation..=wire.stages)
        .filter_map(|stage| wire.max_rate.checked_shr(stage))
        .filter(|rate| *rate != 0)
        .collect::<Vec<_>>();
    values.sort_unstable();
    values.dedup();
    if values.is_empty() {
        Err(TetraEarError::device(
            "SpyServer reported no usable IQ sample rates",
        ))
    } else {
        Ok(values)
    }
}

fn capabilities(sync: Sync, rates: &[u32], format: IqFormat) -> Capabilities {
    Capabilities::new(
        FreqRange::new(
            u64::from(sync.min_iq_freq),
            u64::from(sync.max_iq_freq.max(sync.min_iq_freq)),
        ),
        SampleRateSupport::Discrete(rates.to_vec()),
        GainSupport::None,
        format.native(),
    )
}

fn nearest(rates: &[u32], requested: u32) -> Option<u32> {
    rates
        .iter()
        .copied()
        .min_by_key(|rate| (rate.abs_diff(requested), *rate))
}

fn decimation_for(wire: WireInfo, rate: u32) -> Result<u32> {
    (wire.min_decimation..=wire.stages)
        .find(|stage| wire.max_rate.checked_shr(*stage) == Some(rate))
        .ok_or_else(|| {
            TetraEarError::device(format!(
                "SpyServer cannot map {rate} samples/s to a decimation stage"
            ))
        })
}

fn setting_echoes(body: &[u8], setting: u32, value: u32) -> bool {
    body.len() == 8 && u32_at(body, 0).ok() == Some(setting) && u32_at(body, 4).ok() == Some(value)
}

/// Read one complete protocol field before an absolute deadline.
///
/// `Read::read_exact` applies the socket timeout to each underlying read, so a
/// peer that trickles bytes just below that timeout can otherwise extend a
/// handshake or retune indefinitely.
fn read_exact_until(stream: &mut TcpStream, bytes: &mut [u8], deadline: Instant) -> io::Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "SpyServer protocol read deadline elapsed",
            ));
        }
        stream.set_read_timeout(Some(remaining.min(IO_TIMEOUT)))?;
        match stream.read(&mut bytes[offset..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "SpyServer closed the connection mid-message",
                ));
            }
            Ok(read) => offset += read,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "SpyServer protocol read deadline elapsed",
                    ));
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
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
    kind(format!("SpyServer {operation}: {error}"))
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/spyserver/tests.rs"]
mod tests;
