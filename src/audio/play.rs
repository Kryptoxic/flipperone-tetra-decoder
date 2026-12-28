//! Sound on the device: from decoded speech to the sound server.
//!
//! [`Playout`] evens out how speech comes in. Seventeen slots of a multiframe bring 60 ms each, the
//! eighteenth brings none. [`Player`] cleans the speech up and feeds it to the server over PulseAudio's
//! socket, which PipeWire serves on the device.

use std::collections::VecDeque;
use std::ffi::CString;
use std::io::{self, BufReader, Cursor, Read};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pulseaudio::protocol::{self, ChannelVolume, Command, Volume};

use crate::audio::level::{TETRA_SPEECH_SAMPLE_RATE, peak_amplitude};
use crate::audio::speech::{ENHANCED_SAMPLE_RATE, SpeechEnhancer, SpeechProcessing};
use crate::error::Result;

/// Length of a speech frame.
const FRAME_MS: usize = 30;
/// So much has to be in hand before it is played. The hole of frame 18 takes 57 ms of it.
const RESERVE_MS: usize = 180;
/// Something shorter is played after all when nothing follows for this long.
const REST_AFTER_MS: usize = 300;
/// Never more than this waits. Without a sound server it would only grow.
const MOST_MS: usize = 1_000;
/// Fades at the edges of a call.
const FADE_MS: usize = 5;
/// The least that is in hand within this time says whether the two clocks drift apart. It is a
/// little longer than a multiframe, to always see one hole.
const WATCH_MS: usize = 1_200;
/// A frame is repeated if it was less than this. A call that begins just before a hole starts at 66 ms.
const LOW_MS: usize = 40;
/// A frame is dropped if it was more than this. One that begins just after a hole starts at 123 ms.
const HIGH_MS: usize = 155;
/// Quieter than this, a frame can be dropped or repeated without being noticed. About -46 dB.
const QUIET: f32 = 0.005;

#[derive(Debug)]
struct Frame {
    samples: Vec<i16>,
    /// The first of a call.
    starts: bool,
    /// The last of a call.
    ends: bool,
}

/// What a [`Playout`] had to do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayoutStats {
    /// It ran dry in the middle of a call.
    pub underruns: u64,
    /// Frames of silence that were left out.
    pub dropped: u64,
    /// Frames of silence that were played twice.
    pub repeated: u64,
}

/// Turns speech that comes in pieces into an even stream.
#[derive(Debug)]
pub struct Playout {
    /// Samples per millisecond.
    per_ms: usize,
    queue: VecDeque<Frame>,
    /// Samples of the first frame that are played already.
    position: usize,
    is_playing: bool,
    /// The first frame was played once and comes again.
    is_repeat: bool,
    /// The next frame begins a call.
    is_fresh: bool,
    /// Samples since playing began, up to the length of the fade.
    faded_in: usize,
    /// The last sample, and how much of the way to silence is left.
    tail: (i16, usize),
    /// Samples given out since something came in.
    waited: usize,
    /// Samples given out in this watch, and the least in hand meanwhile.
    watched: usize,
    least: usize,
    /// Whether to repeat a frame (1) or to drop one (-1).
    correction: i8,
    stats: PlayoutStats,
}

impl Playout {
    /// For a sample rate, which has to be whole kilohertz.
    #[must_use]
    pub fn new(rate_hz: u32) -> Self {
        Self {
            per_ms: rate_hz as usize / 1_000,
            queue: VecDeque::new(),
            position: 0,
            is_playing: false,
            is_repeat: false,
            is_fresh: true,
            faded_in: 0,
            tail: (0, 0),
            waited: 0,
            watched: 0,
            least: usize::MAX,
            correction: 0,
            stats: PlayoutStats::default(),
        }
    }

    /// What it had to do so far.
    #[must_use]
    pub const fn stats(&self) -> PlayoutStats {
        self.stats
    }

    /// Samples in hand.
    #[must_use]
    pub fn queued(&self) -> usize {
        let all: usize = self.queue.iter().map(|frame| frame.samples.len()).sum();
        all - self.position
    }

    /// Whether nothing was to be played for this many samples.
    #[must_use]
    pub fn is_idle_for(&self, samples: usize) -> bool {
        self.queue.is_empty() && self.waited >= samples
    }

    /// More of the call.
    pub fn push(&mut self, samples: &[i16]) {
        for part in samples.chunks(FRAME_MS * self.per_ms) {
            self.queue.push_back(Frame {
                samples: part.to_vec(),
                starts: std::mem::take(&mut self.is_fresh),
                ends: false,
            });
        }
        self.waited = 0;
        while self.queued() > MOST_MS * self.per_ms {
            self.queue.pop_front();
            self.position = 0;
            self.is_playing = false;
        }
    }

    /// The call is over. What is in hand is still played.
    pub fn end(&mut self) {
        self.is_fresh = true;
        let fade = FADE_MS * self.per_ms;
        if let Some(last) = self.queue.back_mut() {
            last.ends = true;
            let length = last.samples.len();
            for (left, sample) in last.samples.iter_mut().rev().take(fade).enumerate() {
                *sample = scaled(*sample, left, fade.min(length));
            }
        }
    }

    /// Forgets what is in hand and falls silent.
    pub fn cut(&mut self) {
        self.queue.clear();
        self.is_playing = false;
        self.position = 0;
        self.is_fresh = true;
    }

    /// The next samples to play. Silence, if there is nothing.
    pub fn pull(&mut self, out: &mut [i16]) {
        let mut done = 0;
        while done < out.len() {
            if !self.is_playing {
                if !self.is_ready() {
                    self.fall_silent(&mut out[done..]);
                    break;
                }
                self.is_playing = true;
                self.faded_in = 0;
                self.position = 0;
                (self.watched, self.least, self.correction) = (0, usize::MAX, 0);
            }
            done += self.play(&mut out[done..]);
        }
        self.waited = self.waited.saturating_add(out.len());
        self.watch(out.len());
    }

    /// Whether the call at the head of the queue can begin.
    fn is_ready(&self) -> bool {
        let mut all = 0;
        for frame in &self.queue {
            all += frame.samples.len();
            if frame.ends || all >= RESERVE_MS * self.per_ms {
                return true;
            }
        }
        all > 0 && self.waited >= REST_AFTER_MS * self.per_ms
    }

    /// Plays from the first frame. Returns how many samples that gave.
    fn play(&mut self, out: &mut [i16]) -> usize {
        let fade = FADE_MS * self.per_ms;
        let Some(frame) = self.queue.front() else {
            self.is_playing = false;
            return 0;
        };
        if self.position == 0 && self.correction != 0 && !frame.starts && !frame.ends {
            let is_quiet = peak_amplitude(&frame.samples) < QUIET;
            if is_quiet && self.correction < 0 && self.queue.len() > 1 {
                self.correction = 0;
                self.stats.dropped += 1;
                self.queue.pop_front();
                return 0;
            }
            if is_quiet && self.correction > 0 {
                self.correction = 0;
                self.stats.repeated += 1;
                self.is_repeat = true;
            }
        }
        let Some(frame) = self.queue.front() else {
            return 0;
        };
        let rest = &frame.samples[self.position..];
        let count = rest.len().min(out.len());
        for (to, from) in out.iter_mut().zip(rest) {
            *to = if self.faded_in < fade {
                self.faded_in += 1;
                scaled(*from, self.faded_in, fade)
            } else {
                *from
            };
        }
        self.position += count;
        if self.position < frame.samples.len() {
            return count;
        }
        self.position = 0;
        if std::mem::take(&mut self.is_repeat) {
            return count;
        }
        let ends = frame.ends;
        self.tail = (out[count - 1], fade);
        self.queue.pop_front();
        match self.queue.front() {
            None => {
                self.is_playing = false;
                self.stats.underruns += u64::from(!ends);
            }
            // The next call gathers a reserve of its own.
            Some(next) if next.starts => self.is_playing = false,
            Some(_) => {}
        }
        count
    }

    /// Silence, but without a click.
    fn fall_silent(&mut self, out: &mut [i16]) {
        let fade = FADE_MS * self.per_ms;
        for sample in out {
            let (last, left) = &mut self.tail;
            *left = left.saturating_sub(1);
            *sample = scaled(*last, *left, fade);
        }
    }

    fn watch(&mut self, samples: usize) {
        if !self.is_playing {
            return;
        }
        self.least = self.least.min(self.queued());
        self.watched += samples;
        if self.watched < WATCH_MS * self.per_ms {
            return;
        }
        self.correction = if self.least < LOW_MS * self.per_ms {
            1
        } else if self.least > HIGH_MS * self.per_ms {
            -1
        } else {
            0
        };
        (self.watched, self.least) = (0, usize::MAX);
    }
}

/// `part` of `whole` of a sample.
fn scaled(sample: i16, part: usize, whole: usize) -> i16 {
    (i64::from(sample) * part as i64 / whole.max(1) as i64) as i16
}

/// How to play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// 0 to 100. That of our stream, not of the device.
    pub volume: u8,
    /// Take the buzz out of the speech and even out its loudness.
    pub clean_up: bool,
    /// The server's socket. Without it, where the environment says.
    pub server: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 100,
            clean_up: true,
            server: None,
        }
    }
}

/// How playing goes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum State {
    /// There is nothing to play.
    #[default]
    Idle,
    /// The server takes sound.
    Playing,
    /// There is no server, for this reason. It is tried again and again.
    Unavailable(String),
}

struct Inner {
    playout: Playout,
    enhancer: SpeechEnhancer,
    clean_up: bool,
    volume: u8,
    state: State,
    stop: bool,
    /// The connection, to break it off.
    socket: Option<UnixStream>,
}

struct Shared {
    inner: Mutex<Inner>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, inner: MutexGuard<'a, Inner>, time: Duration) -> MutexGuard<'a, Inner> {
        let result = self.changed.wait_timeout(inner, time);
        result.unwrap_or_else(PoisonError::into_inner).0
    }
}

/// Between two attempts to reach the server.
const RETRY: Duration = Duration::from_secs(2);
/// The connection is given up when there was nothing to play for this long.
const IDLE_MS: usize = 5_000;
/// So much sound the server holds.
const SERVER_MS: usize = 40;

/// Plays speech on a thread of its own. Nothing here waits for the sound server.
pub struct Player {
    shared: Arc<Shared>,
    settings: Settings,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Player")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl Player {
    /// Starts. The server is only asked for once there is something to play.
    ///
    /// # Errors
    ///
    /// If there can be no thread.
    pub fn start(settings: Settings) -> Result<Self> {
        let rate_hz = if settings.clean_up {
            ENHANCED_SAMPLE_RATE
        } else {
            TETRA_SPEECH_SAMPLE_RATE
        };
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                playout: Playout::new(rate_hz),
                enhancer: SpeechEnhancer::new(),
                clean_up: settings.clean_up,
                volume: settings.volume,
                state: State::Idle,
                stop: false,
                socket: None,
            }),
            changed: Condvar::new(),
        });
        let theirs = Arc::clone(&shared);
        let server = settings.server.clone();
        let thread = thread::Builder::new()
            .name("sound".to_owned())
            .spawn(move || run(&theirs, server.as_ref(), rate_hz))?;
        Ok(Self {
            shared,
            settings,
            thread: Some(thread),
        })
    }

    /// The settings it was started with, and the volume as it is now.
    #[must_use]
    pub const fn settings(&self) -> &Settings {
        &self.settings
    }

    /// More of the call, at 8 kHz.
    pub fn push(&self, pcm: &[i16]) {
        let mut inner = self.shared.lock();
        let inner = &mut *inner;
        if inner.clean_up {
            let mut cleaned = Vec::with_capacity(2 * pcm.len());
            let stages = SpeechProcessing::default();
            inner.enhancer.process(pcm, stages, &mut cleaned);
            inner.playout.push(&cleaned);
        } else {
            inner.playout.push(pcm);
        }
        self.shared.changed.notify_all();
    }

    /// The call is over, or another one comes next.
    pub fn end(&self) {
        let mut inner = self.shared.lock();
        inner.playout.end();
        inner.enhancer.reset();
    }

    /// Falls silent at once.
    pub fn cut(&self) {
        let mut inner = self.shared.lock();
        inner.playout.cut();
        inner.enhancer.reset();
    }

    /// 0 to 100.
    pub fn set_volume(&mut self, volume: u8) {
        self.settings.volume = volume;
        self.shared.lock().volume = volume;
    }

    /// How it goes.
    #[must_use]
    pub fn state(&self) -> State {
        self.shared.lock().state.clone()
    }

    /// What the queue had to do.
    #[must_use]
    pub fn stats(&self) -> PlayoutStats {
        self.shared.lock().playout.stats()
    }

    /// Waits until everything in hand is played.
    pub fn finish(&self) {
        let wanted = Duration::from_millis((MOST_MS + SERVER_MS) as u64);
        let deadline = Instant::now() + wanted;
        let mut inner = self.shared.lock();
        while inner.playout.queued() > 0
            && !matches!(inner.state, State::Unavailable(_))
            && Instant::now() < deadline
        {
            inner = self.shared.wait(inner, Duration::from_millis(50));
        }
        let played = inner.state == State::Playing;
        drop(inner);
        if played {
            // What the server still holds.
            thread::sleep(Duration::from_millis(2 * SERVER_MS as u64));
        }
    }

    /// Waits until less than half a second is in hand, so that a recording is played no faster than it was made.
    /// Without a server there is nothing to wait for.
    pub fn wait_for_room(&self) {
        let deadline = Instant::now() + Duration::from_millis(MOST_MS as u64);
        let mut inner = self.shared.lock();
        while inner.playout.queued() > MOST_MS / 2 * inner.playout.per_ms
            && !matches!(inner.state, State::Unavailable(_))
            && Instant::now() < deadline
        {
            inner = self.shared.wait(inner, Duration::from_millis(50));
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let mut inner = self.shared.lock();
        inner.stop = true;
        if let Some(socket) = &inner.socket {
            // It may be gone already.
            let _ = socket.shutdown(Shutdown::Both);
        }
        drop(inner);
        self.shared.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(shared: &Shared, server: Option<&PathBuf>, rate_hz: u32) {
    loop {
        let mut inner = shared.lock();
        while !inner.stop && inner.playout.queued() == 0 {
            inner = shared.wait(inner, RETRY);
        }
        if inner.stop {
            return;
        }
        drop(inner);
        let result = serve(shared, server, rate_hz);
        let mut inner = shared.lock();
        inner.socket = None;
        if inner.stop {
            return;
        }
        let Err(error) = result else {
            inner.state = State::Idle;
            continue;
        };
        // Whoever shows the state tells it once. This is every attempt.
        tracing::debug!("no sound: {error}");
        inner.state = State::Unavailable(error.to_string());
        shared.changed.notify_all();
        let until = Instant::now() + RETRY;
        while !inner.stop && Instant::now() < until {
            let left = until.saturating_duration_since(Instant::now());
            inner = shared.wait(inner, left);
        }
    }
}

fn broken(error: protocol::ProtocolError) -> io::Error {
    match error {
        protocol::ProtocolError::Io(error) => error,
        other => io::Error::other(other.to_string()),
    }
}

fn volume_of(percent: u8) -> ChannelVolume {
    let norm = u64::from(Volume::NORM.as_u32());
    let raw = norm * u64::from(percent.min(100)) / 100;
    let mut volume = ChannelVolume::empty();
    volume.push(Volume::from_u32_clamped(raw as u32));
    volume
}

/// A connection to the server.
struct Connection {
    socket: BufReader<UnixStream>,
    version: u16,
    number: u32,
}

impl Connection {
    fn open(shared: &Shared, server: Option<&PathBuf>) -> io::Result<Self> {
        let path = server.cloned().or_else(pulseaudio::socket_path_from_env);
        let path = path.ok_or_else(|| io::Error::other("there is no sound server"))?;
        let socket = UnixStream::connect(path)?;
        {
            let mut inner = shared.lock();
            if inner.stop {
                return Err(io::ErrorKind::Interrupted.into());
            }
            inner.socket = Some(socket.try_clone()?);
        }
        let mut this = Self {
            socket: BufReader::new(socket),
            version: protocol::MAX_VERSION,
            number: 0,
        };
        let cookie = pulseaudio::cookie_path_from_env().and_then(|path| std::fs::read(path).ok());
        let reply: protocol::AuthReply = this.ask(&Command::Auth(protocol::AuthParams {
            version: protocol::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie: cookie.unwrap_or_default(),
        }))?;
        this.version = this.version.min(reply.version);
        let mut about = protocol::Props::new();
        about.set(protocol::Prop::ApplicationName, c"TETRA");
        let _: protocol::SetClientNameReply = this.ask(&Command::SetClientName(about))?;
        Ok(this)
    }

    fn send(&mut self, command: &Command) -> io::Result<()> {
        self.number += 1;
        let (to, version) = (self.socket.get_mut(), self.version);
        protocol::write_command_message(to, self.number, command, version).map_err(broken)
    }

    fn ask<R: protocol::CommandReply>(&mut self, command: &Command) -> io::Result<R> {
        self.send(command)?;
        let reply = protocol::read_reply_message::<R>(&mut self.socket, self.version);
        reply.map(|(_, reply)| reply).map_err(broken)
    }
}

/// Plays until there has been nothing to play for a while.
fn serve(shared: &Shared, server: Option<&PathBuf>, rate_hz: u32) -> io::Result<()> {
    let mut connection = Connection::open(shared, server)?;
    let bytes = |ms: usize| (ms * rate_hz as usize / 1_000 * 2) as u32;
    let mut volume = shared.lock().volume;
    let sink = std::env::var("PULSE_SINK").ok();
    let stream = Command::CreatePlaybackStream(protocol::PlaybackStreamParams {
        sample_spec: protocol::SampleSpec {
            format: protocol::SampleFormat::S16Le,
            channels: 1,
            sample_rate: rate_hz,
        },
        channel_map: protocol::ChannelMap::mono(),
        sink_name: sink.and_then(|name| CString::new(name).ok()),
        cvolume: Some(volume_of(volume)),
        buffer_attr: protocol::stream::BufferAttr {
            target_length: bytes(SERVER_MS),
            minimum_request_length: bytes(SERVER_MS / 4),
            // It never waits: we fill pauses with silence.
            pre_buffering: 0,
            ..Default::default()
        },
        flags: protocol::stream::StreamFlags {
            adjust_latency: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let reply: protocol::CreatePlaybackStreamReply = connection.ask(&stream)?;
    let channel = reply.channel;
    shared.lock().state = State::Playing;

    let mut wanted = reply.requested_bytes as usize;
    loop {
        if wanted > 0 {
            let mut samples = vec![0; wanted.min(1 << 20) / 2];
            let mut inner = shared.lock();
            if inner.playout.is_idle_for(IDLE_MS * inner.playout.per_ms) {
                return Ok(());
            }
            inner.playout.pull(&mut samples);
            let new_volume = inner.volume;
            drop(inner);
            shared.changed.notify_all();
            let raw: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            protocol::write_memblock(connection.socket.get_mut(), channel, &raw, 0)
                .map_err(broken)?;
            if new_volume != volume {
                volume = new_volume;
                connection.send(&Command::SetSinkInputVolume(
                    protocol::SetStreamVolumeParams {
                        index: reply.stream_index,
                        volume: volume_of(volume),
                    },
                ))?;
            }
        }
        wanted = 0;
        let head = protocol::read_descriptor(&mut connection.socket).map_err(broken)?;
        // A message to us is short. Anything else is not the protocol.
        if head.length > 1 << 20 {
            return Err(io::Error::other("the sound server makes no sense"));
        }
        let mut body = vec![0; head.length as usize];
        connection.socket.read_exact(&mut body)?;
        if head.channel != u32::MAX {
            continue;
        }
        let mut body = Cursor::new(&body[..]);
        // Replies and news of no interest are not read further.
        match Command::read_tag_prefixed(&mut body, connection.version) {
            Ok((_, Command::Request(request))) if request.channel == channel => {
                wanted = request.length as usize;
            }
            Ok((_, Command::PlaybackStreamKilled(killed))) if killed == channel => {
                return Err(io::Error::other("the sound output went away"));
            }
            _ => {}
        }
    }
}
