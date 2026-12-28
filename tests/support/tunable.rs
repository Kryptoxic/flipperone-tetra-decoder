//! A receiver that hears made-up stations.

use std::time::Duration;

use num_complex::Complex;
use tetra::error::{Result, TetraEarError};
use tetra::sdr::{
    Backend, Capabilities, DeviceInfo, FreqRange, Gain, GainSupport, SampleFormat,
    SampleRateSupport, SdrSource,
};

use super::source::Journal;
use super::tx::{Carrier, Modulator, Scene, Stream};

/// A receiver in a band with stations, which can be tuned like a real one. Time goes on while it is.
#[derive(Debug)]
pub struct Tunable {
    info: DeviceInfo,
    caps: Capabilities,
    stations: Vec<(u64, Modulator)>,
    /// How much too fast its crystal is.
    ppm: f64,
    centre: u64,
    stream: Option<Stream>,
    /// Samples since it was opened.
    now: u64,
    /// It fails after so many samples.
    unplug_at: Option<u64>,
    /// The width it says it receives well.
    usable: u32,
    pub journal: Journal,
    rate: u32,
    /// Samples from before the last retune that are still to come.
    stale: u64,
}

impl Tunable {
    pub const RATE: u32 = 1_000_000;

    pub fn new(stations: Vec<(u64, Modulator)>) -> Self {
        Self {
            info: DeviceInfo::new(Backend::RtlSdr, 0, "tunable"),
            caps: Capabilities::new(
                FreqRange::new(24_000_000, 1_700_000_000),
                SampleRateSupport::Fixed(Self::RATE),
                GainSupport::None,
                SampleFormat::Cf32,
            ),
            stations,
            ppm: 0.0,
            unplug_at: None,
            usable: Self::RATE / 5 * 4,
            journal: Journal::default(),
            centre: 100_000_000,
            stream: None,
            now: 0,
            rate: Self::RATE,
            stale: 0,
        }
    }

    /// It can be set to these rates, and starts with [`RATE`](Self::RATE).
    pub fn rates(mut self, rates: &[u32]) -> Self {
        self.caps.sample_rates = SampleRateSupport::Discrete(rates.to_vec());
        self
    }

    /// Its crystal is this much too fast.
    pub fn ppm(mut self, ppm: f64) -> Self {
        self.ppm = ppm;
        self
    }

    /// Nothing gets lost when the reader is slow. Time stands still instead.
    pub fn patient(mut self) -> Self {
        self.info = DeviceInfo::new(Backend::File, 0, "tunable");
        self
    }

    /// Like a recording that was made at `hz`.
    pub fn recorded_at(mut self, hz: u64) -> Self {
        self = self.patient();
        self.set_center_freq(hz).expect("in range");
        (self.usable, self.stale) = (0, 0);
        self
    }

    /// It is pulled out after so many samples. A recording ends there.
    pub fn until(mut self, samples: u64) -> Self {
        self.unplug_at = Some(samples);
        self
    }

    /// How often it was tuned.
    pub fn tuned(&self) -> usize {
        let journal = self.journal.lock().expect("journal");
        journal.iter().filter(|e| e.starts_with("center")).count()
    }

    /// Samples since it was opened.
    pub fn now(&self) -> u64 {
        self.now
    }

    fn note(&self, what: impl Into<String>) {
        self.journal.lock().expect("journal").push(what.into());
    }
}

impl SdrSource for Tunable {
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
        self.centre = hz;
        if !self.caps.freq.contains(hz) {
            return Err(TetraEarError::unsupported("out of range"));
        }
        self.note(format!("center {hz}"));
        let middle = hz as f64 * (1.0 + self.ppm * 1e-6);
        let mut scene = Scene::new(f64::from(self.rate))
            .noise(12.0)
            .clock(self.ppm)
            .seed(hz);
        for (place, signal) in &self.stations {
            let offset = *place as f64 - middle;
            if offset.abs() < 0.48 * f64::from(self.rate) {
                scene = scene.carrier(Carrier::new(signal.clone()).offset(offset));
            }
        }
        let mut stream = scene.stream();
        stream.skip(self.now);
        self.stream = Some(stream);
        self.stale = u64::from(self.rate / 50);
        Ok(())
    }
    fn center_freq(&self) -> u64 {
        self.centre
    }
    fn set_sample_rate(&mut self, hz: u32) -> Result<()> {
        self.note(format!("rate {hz}"));
        self.rate = hz;
        self.usable = hz / 5 * 4;
        Ok(())
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn set_gain(&mut self, _: Gain) -> Result<()> {
        Ok(())
    }
    fn gain(&self) -> Gain {
        Gain::Auto
    }
    fn stale_after_retune(&self) -> Duration {
        Duration::from_millis(20)
    }
    fn start_stream(&mut self) -> Result<()> {
        Ok(())
    }
    fn usable_bandwidth_hz(&self) -> u32 {
        self.usable
    }
    fn read(&mut self, out: &mut [Complex<f32>]) -> Result<usize> {
        let mut count = out.len().min(7_777);
        if let Some(end) = self.unplug_at {
            count = count.min((end - self.now) as usize);
        }
        if count == 0 && self.usable == 0 {
            return Ok(0);
        }
        if count == 0 {
            return Err(TetraEarError::unplugged("gone"));
        }
        match &mut self.stream {
            Some(stream) => stream.fill(&mut out[..count]),
            None => out[..count].fill(Complex::default()),
        }
        self.now += count as u64;
        // What is left of the old frequency: a strong signal that must not be looked at.
        let stale = count.min(self.stale as usize);
        self.stale -= stale as u64;
        out[..stale].fill(Complex::new(100.0, 0.0));
        Ok(count)
    }
    fn stop(&mut self) -> Result<()> {
        self.note("stop");
        Ok(())
    }
    fn is_streaming(&self) -> bool {
        true
    }
}

impl Drop for Tunable {
    fn drop(&mut self) {
        self.note("close");
    }
}
