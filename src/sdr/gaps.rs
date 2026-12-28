//! Where samples were lost, not only how many.
//!
//! [`SdrSource::lost_samples`](super::SdrSource::lost_samples) promises that a loss shows up with
//! the read that returns the first sample after it. A driver with a queue learns of a loss when it
//! happens, long before that read, so [`Gaps`] keeps the place. A driver that is told nothing has to
//! judge by the time that passed, which is what the two estimators are for.

use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// More losses than this can wait in a queue only when it is hopeless anyway. The oldest places
/// stay exact and the rest are added to the last one.
const MAX_MARKS: usize = 64;

/// Time since some fixed moment. A plain function, so that tests can bring their own.
pub(super) type Clock = fn() -> Duration;

/// The real clock.
pub(super) fn now() -> Duration {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

/// The samples that last `time` at `rate_hz`.
pub(super) fn samples_in(time: Duration, rate_hz: u32) -> u64 {
    let samples = time.as_nanos() * u128::from(rate_hz) / 1_000_000_000;
    u64::try_from(samples).unwrap_or(u64::MAX)
}

/// The losses in a queue of samples. Lives beside the queue, under the same lock.
#[derive(Debug, Default)]
pub(super) struct Gaps {
    /// The number of samples ever taken out, and what was lost just before that sample.
    marks: VecDeque<(u64, u64)>,
    taken: u64,
    passed: u64,
}

impl Gaps {
    /// Reserve the memory, so that marking never allocates.
    pub fn prepare(&mut self) {
        self.marks.clear();
        self.marks.reserve(MAX_MARKS);
    }

    /// `lost` samples are missing behind the `queued` samples now waiting.
    pub fn mark(&mut self, queued: usize, lost: u64) {
        if lost == 0 {
            return;
        }
        let at = self.taken + queued as u64;
        let full = self.marks.len() >= MAX_MARKS;
        match self.marks.back_mut() {
            Some(last) if last.0 == at || full => last.1 = last.1.saturating_add(lost),
            _ => self.marks.push_back((at, lost)),
        }
    }

    /// How many of `queued` samples to hand out for a request of `want`. It stops at the next gap,
    /// so that a read never has one in the middle.
    pub fn take(&mut self, want: usize, queued: usize) -> usize {
        let mut count = want.min(queued);
        if count == 0 {
            return 0;
        }
        while let Some(&(at, lost)) = self.marks.front() {
            if at > self.taken {
                count = count.min(usize::try_from(at - self.taken).unwrap_or(usize::MAX));
                break;
            }
            self.passed = self.passed.saturating_add(lost);
            self.marks.pop_front();
        }
        self.taken += count as u64;
        count
    }

    /// The `queued` samples were thrown away in the middle of a stream.
    #[cfg_attr(not(feature = "sdrplay"), allow(dead_code))] // Only that driver does this.
    pub fn discard(&mut self, queued: usize) {
        let waiting: u64 = self.marks.drain(..).map(|(_, lost)| lost).sum();
        self.passed = self.passed.saturating_add(waiting + queued as u64);
        self.taken += queued as u64;
    }

    /// Everything lost before the last sample taken, since the source was opened.
    pub fn passed(&self) -> u64 {
        self.passed
    }
}

/// Estimates losses for a driver that reads straight from the device, with nothing in between that
/// could hold samples back: time that passed without samples is time that was lost.
#[derive(Debug, Default)]
pub(super) struct DirectReads {
    last: Option<Duration>,
}

impl DirectReads {
    /// Less than this is the scheduler, not a loss. Shorter losses stay unnoticed.
    const TOLERANCE: Duration = Duration::from_millis(1);

    pub fn restart(&mut self) {
        self.last = None;
    }

    /// `count` samples arrived at `now`. Returns what is missing before them.
    pub fn arrived(&mut self, now: Duration, count: usize, rate_hz: u32) -> u64 {
        let lost = self.last.map_or(0, |last| {
            let passed = samples_in(now.saturating_sub(last), rate_hz);
            let missing = passed.saturating_sub(count as u64);
            if missing > samples_in(Self::TOLERANCE, rate_hz) {
                missing
            } else {
                0
            }
        });
        self.last = Some(now);
        lost
    }
}

/// Estimates losses for a server that says nothing and buffers an unknown amount. Samples that come
/// late are normal there; samples that stay late are samples that were left out.
///
/// The verdict comes up to two windows after the gap, so its place is less exact than its size.
#[derive(Debug)]
pub(super) struct BufferedReads {
    last: Option<Duration>,
    /// How far the stream lags behind the clock, in seconds, compared with the best it ever did.
    lag: f64,
    /// The smallest lag in this window, and when the window began.
    least: f64,
    window: Duration,
}

impl BufferedReads {
    const WINDOW: Duration = Duration::from_secs(1);
    const TOLERANCE: f64 = 0.05;
    /// A slow crystal makes the lag grow for ever. Real ones are within 100 ppm.
    const DRIFT: f64 = 200e-6;

    pub const fn new() -> Self {
        Self {
            last: None,
            lag: 0.0,
            least: f64::INFINITY,
            window: Duration::ZERO,
        }
    }

    pub fn restart(&mut self) {
        *self = Self::new();
    }

    /// `count` samples arrived at `now`. Returns what is missing before them.
    pub fn arrived(&mut self, now: Duration, count: usize, rate_hz: u32) -> u64 {
        let Some(last) = self.last.replace(now) else {
            self.window = now;
            return 0;
        };
        let passed = now.saturating_sub(last).as_secs_f64();
        let received = count as f64 / f64::from(rate_hz.max(1));
        self.lag = (self.lag + passed * (1.0 - Self::DRIFT) - received).max(0.0);
        self.least = self.least.min(self.lag);
        if now.saturating_sub(self.window) < Self::WINDOW {
            return 0;
        }
        let missing = self.least;
        self.window = now;
        self.least = f64::INFINITY;
        if missing <= Self::TOLERANCE {
            return 0;
        }
        self.lag -= missing;
        (missing * f64::from(rate_hz)) as u64
    }
}

/// Measures what a SoapySDR driver lost when it reports an overflow, which comes without a number.
#[derive(Debug, Default)]
pub(super) struct Overflows {
    pending: bool,
    /// When the last read came back, and the hardware time that belongs to the next sample.
    last: Option<(Duration, Option<i64>)>,
}

impl Overflows {
    pub fn restart(&mut self) {
        *self = Self::default();
    }

    pub fn overflowed(&mut self) {
        self.pending = true;
    }

    /// `count` samples arrived at `now`, the first of them taken at `hardware_ns` if the driver
    /// says so. Returns what is missing before them: from the hardware's time when both sides of
    /// the gap have one, otherwise from the clock. The latter is too much by what the driver still
    /// had buffered, and never less than one sample, because something was lost.
    pub fn arrived(
        &mut self,
        now: Duration,
        hardware_ns: Option<i64>,
        count: usize,
        rate_hz: u32,
    ) -> u64 {
        let mut lost = 0;
        if self.pending {
            let from_hardware = match (self.last, hardware_ns) {
                (Some((_, Some(expected))), Some(first)) => first
                    .checked_sub(expected)
                    .and_then(|gap| u64::try_from(gap).ok())
                    .map(|gap| samples_in(Duration::from_nanos(gap), rate_hz)),
                _ => None,
            };
            lost = from_hardware
                .unwrap_or_else(|| {
                    self.last.map_or(0, |(last, _)| {
                        samples_in(now.saturating_sub(last), rate_hz).saturating_sub(count as u64)
                    })
                })
                .max(1);
        }
        self.pending = false;
        let length = count as u64 * 1_000_000_000 / u64::from(rate_hz.max(1));
        let next = hardware_ns.and_then(|ns| ns.checked_add_unsigned(length));
        self.last = Some((now, next));
        lost
    }
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/gaps/tests.rs"]
mod tests;
