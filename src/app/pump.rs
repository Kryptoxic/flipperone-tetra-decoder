//! The thread that reads the receiver.
//!
//! It turns reads of any length into [`Block`]s of whole milliseconds and hands them to one consumer.
//! A receiver does not wait, so when the consumer is late the oldest block goes, and the next one says
//! so. A recording does wait.
//!
//! However it ends, the order is the same: stop the stream, close the device, give it back to flipctl.

use std::collections::VecDeque;
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use num_complex::Complex;

use crate::error::{Result, TetraEarError};
use crate::sdr::claim::Claim;
use crate::sdr::{Backend, Gain, SdrSource};

/// A receiver, with the loan that lets us use it.
#[derive(Debug)]
pub struct Receiver {
    // Dropped in this order: the device is closed before it is given back.
    source: Box<dyn SdrSource>,
    _claim: Option<Claim>,
}

impl Receiver {
    /// `claim` is given back after `source` is closed.
    #[must_use]
    pub fn new(source: Box<dyn SdrSource>, claim: Option<Claim>) -> Self {
        Self {
            source,
            _claim: claim,
        }
    }

    /// The open device.
    #[must_use]
    pub fn source(&self) -> &dyn SdrSource {
        self.source.as_ref()
    }

    /// The open device, for settings.
    pub fn source_mut(&mut self) -> &mut dyn SdrSource {
        self.source.as_mut()
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        if self.source.is_streaming()
            && let Err(error) = self.source.stop()
        {
            tracing::warn!(%error, "the receiver did not stop cleanly");
        }
    }
}

/// How the pump cuts and queues.
#[derive(Debug, Clone, Copy)]
pub struct PumpConfig {
    /// Length of a block.
    pub block_ms: u32,
    /// Blocks that may wait for the consumer.
    pub queue_blocks: usize,
}

impl Default for PumpConfig {
    /// 10 ms, short beside a timeslot of 14.17 ms, and half a second of patience.
    fn default() -> Self {
        Self {
            block_ms: 10,
            queue_blocks: 50,
        }
    }
}

/// A stretch of samples without a known gap inside.
#[derive(Debug, Clone)]
pub struct Block {
    /// The samples. The memory is used again once nobody holds it.
    pub samples: Arc<[Complex<f32>]>,
    /// The number of the first sample since the start, the lost ones counted.
    pub first: u64,
    /// How many samples are missing directly before this block, for whatever reason.
    pub lost: u64,
    /// Where the receiver is tuned.
    pub center_hz: u64,
    /// `false` while samples from before the last retune may still be coming.
    pub settled: bool,
}

/// What [`Pump::recv`] has.
#[derive(Debug)]
pub enum Received {
    /// The next samples.
    Block(Block),
    /// The recording is over, or somebody stopped the pump.
    End,
    /// The receiver failed. Nothing follows.
    Failed(TetraEarError),
}

/// Counters, for the interface and the log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PumpStats {
    /// Samples lost for whatever reason, `dropped_blocks` included.
    pub lost_samples: u64,
    /// Blocks thrown away because the consumer was late.
    pub dropped_blocks: u64,
}

/// A setting that the receiver did not take.
#[derive(Debug)]
pub struct Refusal {
    /// The frequency it was asked to tune to, if it was about that.
    pub center_hz: Option<u64>,
    /// Why.
    pub error: TetraEarError,
}

#[derive(Debug)]
enum Setting {
    Center(u64),
    Gain(Gain),
}

#[derive(Default)]
struct State {
    blocks: VecDeque<Block>,
    settings: VecDeque<Setting>,
    refused: Option<Refusal>,
    stop: bool,
    /// Set by the thread as its last act.
    end: Option<Result<()>>,
    stats: PumpStats,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// A running receiver. Dropping it stops the receiver and waits until the device is given back.
pub struct Pump {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for Pump {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pump")
            .field("stats", &self.stats())
            .finish()
    }
}

impl Pump {
    /// Start the stream and the thread.
    ///
    /// # Errors
    ///
    /// Whatever the receiver says when it is started, `Unsupported` if its rate is no whole number of
    /// kHz, `Invalid` if `config` has a zero in it, or [`TetraEarError::Io`] if there can be no thread.
    pub fn start(mut receiver: Receiver, config: PumpConfig) -> Result<Self> {
        let rate = receiver.source().sample_rate();
        if rate == 0 || !rate.is_multiple_of(1_000) {
            return Err(TetraEarError::unsupported(format!(
                "{rate} samples per second is no whole number per millisecond"
            )));
        }
        if config.block_ms == 0 || config.queue_blocks == 0 {
            return Err(TetraEarError::invalid("blocks and queue cannot be empty"));
        }
        receiver.source_mut().start_stream()?;
        let shared = Arc::new(Shared::default());
        let theirs = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("receiver".to_owned())
            .spawn(move || {
                let result = panic::catch_unwind(AssertUnwindSafe(|| {
                    // Owned in here, so that the device is given back even after a panic, and
                    // before anybody hears of the end.
                    let mut reader = Reader::new(receiver, config);
                    reader.run(&theirs)
                }))
                .unwrap_or_else(|_| Err(TetraEarError::device("the receiver thread panicked")));
                theirs.lock().end = Some(result);
                theirs.changed.notify_all();
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Wait for the next block. After the end, returns [`Received::End`] for ever.
    #[must_use]
    pub fn recv(&self) -> Received {
        let mut state = self.shared.lock();
        loop {
            if let Some(block) = state.blocks.pop_front() {
                self.shared.changed.notify_all();
                return Received::Block(block);
            }
            match state.end.replace(Ok(())) {
                Some(Ok(())) => return Received::End,
                Some(Err(error)) => return Received::Failed(error),
                None => state.end = None,
            }
            state = self.shared.wait(state);
        }
    }

    /// Retune without stopping. Blocks say when it has happened.
    pub fn set_center_freq(&self, hz: u64) {
        self.set(Setting::Center(hz));
    }

    /// Change the gain without stopping.
    pub fn set_gain(&self, gain: Gain) {
        self.set(Setting::Gain(gain));
    }

    fn set(&self, setting: Setting) {
        self.shared.lock().settings.push_back(setting);
        self.shared.changed.notify_all();
    }

    /// The last setting the receiver refused, once. It goes on with the old one.
    #[must_use]
    pub fn take_refused(&self) -> Option<Refusal> {
        self.shared.lock().refused.take()
    }

    /// The counters.
    #[must_use]
    pub fn stats(&self) -> PumpStats {
        self.shared.lock().stats
    }

    /// Stop the receiver and wait until the device is given back.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.shared.lock().stop = true;
        self.shared.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            // It catches its own panics, so there is nothing to learn here.
            let _ = thread.join();
        }
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.halt();
    }
}

/// The thread's side.
struct Reader {
    receiver: Receiver,
    queue_blocks: usize,
    /// A recording waits for its reader.
    waits: bool,
    /// The block being filled, and how far.
    buffer: Arc<[Complex<f32>]>,
    filled: usize,
    /// Every buffer that may be used again.
    pool: Vec<Arc<[Complex<f32>]>>,
    first: u64,
    lost: u64,
    /// The source's count at the last read.
    counted: u64,
    /// Samples up to this number may be from before a retune.
    stale_until: u64,
}

impl Reader {
    fn new(receiver: Receiver, config: PumpConfig) -> Self {
        let source = receiver.source();
        let length = (source.sample_rate() / 1_000) as usize * config.block_ms as usize;
        Self {
            queue_blocks: config.queue_blocks,
            waits: source.backend() == Backend::File,
            buffer: empty(length),
            filled: 0,
            pool: Vec::new(),
            first: 0,
            lost: 0,
            counted: source.lost_samples(),
            stale_until: 0,
            receiver,
        }
    }

    fn run(&mut self, shared: &Shared) -> Result<()> {
        loop {
            let settings = {
                let mut state = shared.lock();
                if state.stop {
                    return Ok(());
                }
                std::mem::take(&mut state.settings)
            };
            for setting in settings {
                if let Err(error) = self.apply(&setting) {
                    tracing::warn!(?setting, %error, "the receiver refused a setting");
                    let center_hz = match setting {
                        Setting::Center(hz) => Some(hz),
                        Setting::Gain(_) => None,
                    };
                    shared.lock().refused = Some(Refusal { center_hz, error });
                }
            }
            if self.filled == 0 {
                self.renew_buffer();
            }
            let Some(buffer) = Arc::get_mut(&mut self.buffer) else {
                return Err(TetraEarError::device("a buffer in use was handed out"));
            };
            let count = self
                .receiver
                .source_mut()
                .read(&mut buffer[self.filled..])?;
            if count == 0 {
                // Less than a block is left of the recording. It is no use to anybody.
                return Ok(());
            }
            self.notice_gap(count, shared);
            self.filled += count;
            if self.filled == self.buffer.len() && !self.hand_over(shared) {
                return Ok(());
            }
        }
    }

    /// If something is missing before the `count` samples just read, start the block anew with them.
    /// What was in it is lost as well.
    fn notice_gap(&mut self, count: usize, shared: &Shared) {
        let total = self.receiver.source().lost_samples();
        let missing = total.saturating_sub(self.counted);
        self.counted = total;
        if missing == 0 {
            return;
        }
        self.restart_block(missing, shared);
        let from = self.filled;
        self.filled = 0;
        if from > 0
            && let Some(buffer) = Arc::get_mut(&mut self.buffer)
        {
            buffer.copy_within(from..from + count, 0);
        }
    }

    /// Give up the `filled` samples of the unfinished block, behind which `missing` more are gone.
    /// The caller resets `filled`.
    fn restart_block(&mut self, missing: u64, shared: &Shared) {
        let gone = missing.saturating_add(self.filled as u64);
        self.first = self.first.saturating_add(gone);
        self.lost = self.lost.saturating_add(gone);
        let mut state = shared.lock();
        state.stats.lost_samples = state.stats.lost_samples.saturating_add(gone);
    }

    fn apply(&mut self, setting: &Setting) -> Result<()> {
        match *setting {
            Setting::Center(hz) => self.retune(hz),
            Setting::Gain(gain) => self.receiver.source_mut().set_gain(gain),
        }
    }

    fn retune(&mut self, hz: u64) -> Result<()> {
        let source = self.receiver.source_mut();
        source.set_center_freq(hz)?;
        let stale = source.stale_after_retune().as_millis() as u64
            * u64::from(source.sample_rate() / 1_000);
        let here = self.first + self.filled as u64;
        self.stale_until = self.stale_until.max(here + stale);
        // The unfinished block has samples from both sides. It keeps the new frequency and is not
        // settled, which is the truth about it as long as there is anything in it.
        if self.filled > 0 {
            self.stale_until = self.stale_until.max(self.first + 1);
        }
        Ok(())
    }

    /// Queue the full block. Returns whether to go on.
    fn hand_over(&mut self, shared: &Shared) -> bool {
        let length = self.buffer.len() as u64;
        let block = Block {
            samples: Arc::clone(&self.buffer),
            first: self.first,
            lost: std::mem::take(&mut self.lost),
            center_hz: self.receiver.source().center_freq(),
            settled: self.first >= self.stale_until,
        };
        self.first = self.first.saturating_add(length);
        self.filled = 0;

        let mut state = shared.lock();
        while state.blocks.len() >= self.queue_blocks {
            if !self.waits {
                break;
            }
            if state.stop {
                return false;
            }
            state = shared.wait(state);
        }
        state.blocks.push_back(block);
        if state.blocks.len() > self.queue_blocks
            && let Some(oldest) = state.blocks.pop_front()
        {
            let length = oldest.samples.len() as u64;
            state.stats.dropped_blocks += 1;
            state.stats.lost_samples = state.stats.lost_samples.saturating_add(length);
            if let Some(next) = state.blocks.front_mut() {
                next.lost = next.lost.saturating_add(oldest.lost).saturating_add(length);
            }
        }
        drop(state);
        shared.changed.notify_all();
        true
    }

    /// Take a buffer nobody holds any more, or make one. There are never more than fit in the queue,
    /// one here, and what the consumer keeps.
    fn renew_buffer(&mut self) {
        if Arc::get_mut(&mut self.buffer).is_some() {
            return;
        }
        let length = self.buffer.len();
        let free = self
            .pool
            .iter_mut()
            .position(|buffer| Arc::get_mut(buffer).is_some());
        let fresh = match free {
            Some(index) => self.pool.swap_remove(index),
            None => empty(length),
        };
        let used = std::mem::replace(&mut self.buffer, fresh);
        // A consumer that hoards blocks shall not make us search a long list.
        if self.pool.len() <= self.queue_blocks + 8 {
            self.pool.push(used);
        }
    }
}

fn empty(length: usize) -> Arc<[Complex<f32>]> {
    vec![Complex::new(0.0, 0.0); length].into()
}
