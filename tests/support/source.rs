//! A receiver that does what a test tells it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use num_complex::Complex;
use tetra::error::{Result, TetraEarError};
use tetra::sdr::{
    Backend, Capabilities, DeviceInfo, FreqRange, Gain, GainSupport, SampleFormat,
    SampleRateSupport, SdrSource,
};

/// What one call of `read` does.
#[derive(Debug)]
pub enum Step {
    /// Return at most this many samples, numbered on from the last ones.
    Give(usize),
    /// Lose this many samples, then go on with the next step.
    Lose(u64),
    /// Fail as if pulled out.
    Unplug,
    /// Panic, which no driver should.
    Panic,
    /// Wait until the test sends something, then go on with the next step.
    Wait(std::sync::mpsc::Receiver<()>),
}

/// What was done to the receiver, in order. Shared with the test.
pub type Journal = Arc<Mutex<Vec<String>>>;

/// Follows a script, then ends like a recording.
#[derive(Debug)]
pub struct Scripted {
    pub info: DeviceInfo,
    pub caps: Capabilities,
    pub steps: VecDeque<Step>,
    pub journal: Journal,
    pub stale: Duration,
    center: u64,
    rate: u32,
    gain: Gain,
    next: u64,
    lost: u64,
    streaming: bool,
}

impl Scripted {
    pub fn new(steps: impl IntoIterator<Item = Step>) -> Self {
        Self {
            info: DeviceInfo::new(Backend::RtlSdr, 0, "scripted"),
            caps: Capabilities::new(
                FreqRange::new(24_000_000, 1_700_000_000),
                SampleRateSupport::Discrete(vec![1_000_000, 2_048_000, 2_400_000]),
                GainSupport::Range {
                    min_db: 0.0,
                    max_db: 50.0,
                    step_db: 1.0,
                },
                SampleFormat::Cf32,
            )
            .with_agc(true)
            .with_bias_tee(true),
            steps: steps.into_iter().collect(),
            journal: Journal::default(),
            stale: Duration::ZERO,
            center: 390_000_000,
            rate: 1_000_000,
            gain: Gain::Auto,
            next: 0,
            lost: 0,
            streaming: false,
        }
    }

    /// Behave like a recording, which waits for its reader.
    pub fn recording(mut self) -> Self {
        self.info = DeviceInfo::new(Backend::File, 0, "scripted");
        self
    }

    fn note(&self, what: impl Into<String>) {
        self.journal.lock().expect("journal").push(what.into());
    }
}

impl SdrSource for Scripted {
    fn backend(&self) -> Backend {
        self.info.backend
    }
    fn device(&self) -> &DeviceInfo {
        &self.info
    }
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    fn set_center_freq(&mut self, hz: u64) -> Result<()> {
        if !self.caps.freq.contains(hz) {
            return Err(TetraEarError::unsupported("out of range"));
        }
        self.note(format!("center {hz}"));
        self.center = hz;
        Ok(())
    }
    fn center_freq(&self) -> u64 {
        self.center
    }
    fn set_sample_rate(&mut self, hz: u32) -> Result<()> {
        self.note(format!("rate {hz}"));
        self.rate = hz;
        Ok(())
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn set_gain(&mut self, gain: Gain) -> Result<()> {
        self.note(format!("gain {gain}"));
        self.gain = gain;
        Ok(())
    }
    fn gain(&self) -> Gain {
        self.gain
    }
    fn set_bias_tee(&mut self, enabled: bool) -> Result<()> {
        self.note(format!("bias tee {enabled}"));
        Ok(())
    }
    fn set_amplifier(&mut self, enabled: bool) -> Result<()> {
        self.note(format!("amplifier {enabled}"));
        Ok(())
    }
    fn lost_samples(&self) -> u64 {
        self.lost
    }
    fn stale_after_retune(&self) -> Duration {
        self.stale
    }
    fn start_stream(&mut self) -> Result<()> {
        self.note("start");
        self.streaming = true;
        Ok(())
    }
    /// The real part of each sample is its number in the original stream, lost ones counted.
    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize> {
        loop {
            match self.steps.pop_front() {
                None => return Ok(0),
                Some(Step::Lose(count)) => {
                    self.lost += count;
                    self.next += count;
                }
                Some(Step::Wait(signal)) => signal.recv().expect("the test is still there"),
                Some(Step::Unplug) => return Err(TetraEarError::unplugged("gone")),
                Some(Step::Panic) => panic!("scripted"),
                Some(Step::Give(count)) => {
                    let now = count.min(out.len());
                    if count > now {
                        self.steps.push_front(Step::Give(count - now));
                    }
                    for sample in &mut out[..now] {
                        *sample = Complex::new(self.next as f32, 0.0);
                        self.next += 1;
                    }
                    return Ok(now);
                }
            }
        }
    }
    fn stop(&mut self) -> Result<()> {
        self.note("stop");
        self.streaming = false;
        Ok(())
    }
    fn is_streaming(&self) -> bool {
        self.streaming
    }
}

impl Drop for Scripted {
    fn drop(&mut self) {
        self.note("close");
    }
}
