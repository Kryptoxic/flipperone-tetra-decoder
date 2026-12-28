//! Every carrier of one capture, from samples to blocks.

use std::time::Duration;

use num_complex::Complex;

use crate::decode::carrier::{CarrierDecoder, Heard, Info};
use crate::decode::reference::Reference;
use crate::dsp::channelise::{BIN_HZ, CarrierId};
use crate::dsp::detect::{DetectConfig, Found, find_carriers};
use crate::error::Result;
use crate::phy::band::Band;
use crate::phy::burst::Burst;
use crate::phy::carrier::CarrierStatus;
use crate::phy::frequency::Link;
use crate::phy::sync::SyncState;

/// Two finds closer than this are the same carrier, in Hz. The nearest real ones are 25 kHz apart.
pub const SAME_CARRIER_HZ: f64 = 10_000.0;

/// A carrier that is being received.
#[derive(Debug)]
pub struct Tracked {
    id: CarrierId,
    key: usize,
    /// Samples since it was last locked.
    silent: u64,
    /// Where it was taken from the capture, relative to the centre.
    start_hz: f64,
    strength_db: f32,
    decoder: CarrierDecoder,
    /// The last SYSINFO named this carrier as the main one.
    is_main: bool,
    /// The main carrier's frequency from a SYSINFO that came before the symbol clock was known well
    /// enough to judge it.
    unjudged_hz: Option<f64>,
    /// The symbol clock and the frequency at the last burst.
    status: Option<CarrierStatus>,
}

impl Tracked {
    /// The number it is reported under. Never used again for another one.
    #[must_use]
    pub const fn key(&self) -> usize {
        self.key
    }

    /// Strength over the noise when it was found, in dB.
    #[must_use]
    pub const fn strength_db(&self) -> f32 {
        self.strength_db
    }

    /// What was learnt from it.
    #[must_use]
    pub const fn decoder(&self) -> &CarrierDecoder {
        &self.decoder
    }

    /// Whether it is the main carrier of its cell, as far as frequency and clock can tell.
    #[must_use]
    pub const fn is_main(&self) -> bool {
        self.is_main
    }

    /// Whether its bursts are being followed.
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.status
            .is_some_and(|status| status.sync.state == SyncState::Locked)
    }

    /// Whether [`Tracked::is_main`] still waits for a measurement of the symbol clock.
    #[must_use]
    pub const fn is_unjudged(&self) -> bool {
        self.unjudged_hz.is_some()
    }

    /// How far it is from the centre of the capture, in Hz.
    fn offset_hz(&self) -> f64 {
        self.start_hz + self.status.map_or(0.0, |status| status.frequency_offset_hz)
    }
}

/// Receives and decodes any number of carriers of one capture.
#[derive(Debug)]
pub struct Listener {
    band: Band,
    rate_hz: u32,
    centre_hz: u64,
    carriers: Vec<Tracked>,
    next_key: usize,
    /// Bursts of the samples being pushed. Kept for its memory.
    queue: Vec<(CarrierId, Burst)>,
    spectrum: Vec<f32>,
    reference: Reference,
}

impl Listener {
    /// For a capture of `rate_hz` around `centre_hz`. `reference` is what is known of the
    /// receiver's error.
    ///
    /// # Errors
    ///
    /// If the rate is not supported.
    pub fn new(rate_hz: u32, centre_hz: u64, reference: Reference) -> Result<Self> {
        Ok(Self {
            band: Band::new(rate_hz)?,
            rate_hz,
            centre_hz,
            carriers: Vec::new(),
            next_key: 0,
            queue: Vec::new(),
            spectrum: Vec::new(),
            reference,
        })
    }

    /// The carriers in the spectrum since the last call.
    pub fn find(&mut self) -> Vec<Found> {
        if !self.take_spectrum() {
            return Vec::new();
        }
        find_carriers(&self.spectrum, &DetectConfig::default())
    }

    /// Takes a new spectrum, averaged since the last one. Returns whether there is one.
    pub fn take_spectrum(&mut self) -> bool {
        self.band.take_spectrum(&mut self.spectrum) > 0
    }

    /// The last spectrum that was taken: power per 500 Hz, the lowest frequency first.
    #[must_use]
    pub fn spectrum(&self) -> &[f32] {
        &self.spectrum
    }

    /// Starts to receive a carrier. Returns whether it is a new one, and within the capture.
    ///
    /// # Errors
    ///
    /// Never in practice.
    pub fn add(&mut self, found: &Found) -> Result<bool> {
        let known =
            |carrier: &Tracked| (carrier.offset_hz() - found.offset_hz).abs() < SAME_CARRIER_HZ;
        if self.carriers.iter().any(known) {
            return Ok(false);
        }
        let Some(id) = self.band.add(found.bin())? else {
            return Ok(false);
        };
        self.carriers.push(Tracked {
            id,
            key: self.next_key,
            silent: 0,
            start_hz: f64::from(found.bin()) * f64::from(BIN_HZ),
            strength_db: found.strength_db,
            decoder: CarrierDecoder::new(),
            is_main: false,
            unjudged_hz: None,
            status: None,
        });
        self.next_key += 1;
        Ok(true)
    }

    /// Starts to receive a carrier that is known to be at `hz`, by the network's account. Returns
    /// whether it is a new one, and within the capture.
    ///
    /// # Errors
    ///
    /// Never in practice.
    pub fn add_at(&mut self, hz: f64) -> Result<bool> {
        self.add(&Found {
            offset_hz: self.reference.expect(hz) - self.centre_hz as f64,
            strength_db: 0.0,
            fit: 1.0,
        })
    }

    /// Stops receiving carriers that have not been locked for `limit`. The search finds shapes in
    /// noise now and then, and a network switches carriers off.
    pub fn forget_silent(&mut self, limit: Duration) {
        let limit = (limit.as_secs_f64() * f64::from(self.rate_hz)) as u64;
        let band = &mut self.band;
        self.carriers.retain(|carrier| {
            let stays = carrier.silent < limit;
            if !stays {
                band.remove(carrier.id);
            }
            stays
        });
    }

    /// The receiver was tuned to `centre_hz`. Carriers that are still within the capture keep their
    /// numbers, but have to be locked and identified anew.
    ///
    /// # Errors
    ///
    /// Never in practice.
    pub fn retune(&mut self, centre_hz: u64) -> Result<()> {
        let mut fresh = Self::new(self.rate_hz, centre_hz, self.reference)?;
        for carrier in &self.carriers {
            fresh.next_key = carrier.key;
            fresh.add(&Found {
                offset_hz: self.received_hz(carrier) - centre_hz as f64,
                strength_db: carrier.strength_db,
                fit: 1.0,
            })?;
        }
        fresh.next_key = self.next_key;
        *self = fresh;
        Ok(())
    }

    /// The carriers that are being received.
    #[must_use]
    pub fn carriers(&self) -> &[Tracked] {
        &self.carriers
    }

    /// Where a carrier was received, by the receiver's own account, in Hz.
    #[must_use]
    pub fn received_hz(&self, carrier: &Tracked) -> f64 {
        self.centre_hz as f64 + carrier.offset_hz()
    }

    /// The receiver's error as far as it is known.
    #[must_use]
    pub const fn reference(&self) -> Reference {
        self.reference
    }

    /// Takes the next samples, before which `lost` are missing. `out` gets every block, with the
    /// [`Tracked::key`] of its carrier and the frequency it was received at.
    pub fn push(
        &mut self,
        samples: &[Complex<f32>],
        lost: u64,
        out: &mut impl FnMut(usize, f64, Heard),
    ) {
        let mut queue = std::mem::take(&mut self.queue);
        let keep = &mut |id, burst| queue.push((id, burst));
        if lost > 0 {
            self.band.gap(lost, keep);
        }
        self.band.push(samples, keep);
        for carrier in &mut self.carriers {
            carrier.status = self.band.carrier(carrier.id).map(|c| c.status());
            if carrier.is_locked() {
                carrier.silent = 0;
            } else {
                carrier.silent += samples.len() as u64 + lost;
            }
        }
        for (id, burst) in queue.drain(..) {
            self.decode(id, &burst, out);
        }
        self.queue = queue;
        self.judge();
        self.correct_clocks();
    }

    fn decode(&mut self, id: CarrierId, burst: &Burst, out: &mut impl FnMut(usize, f64, Heard)) {
        let Some(index) = self.carriers.iter().position(|carrier| carrier.id == id) else {
            return;
        };
        let carrier = &mut self.carriers[index];
        let key = carrier.key;
        let hz = self.centre_hz as f64 + carrier.offset_hz();
        let (unjudged_hz, is_main) = (&mut carrier.unjudged_hz, &mut carrier.is_main);
        carrier.decoder.decode(burst, &mut |heard| {
            if let Some(Info::Sysinfo(sysinfo)) = heard.info {
                let announced = sysinfo
                    .main_carrier
                    .and_then(|plan| plan.frequency_hz(Link::Downlink));
                *unjudged_hz = announced;
                *is_main &= announced.is_some();
            }
            out(key, hz, heard);
        });
    }

    /// Compares the main carriers that were named with where they were received.
    fn judge(&mut self) {
        for carrier in &mut self.carriers {
            let clock_error = carrier
                .status
                .and_then(|status| status.mean_clock_error_ppm);
            if let Some(clock_error) = clock_error
                && let Some(announced) = carrier.unjudged_hz.take()
            {
                let hz = self.centre_hz as f64 + carrier.offset_hz();
                carrier.is_main = self.reference.observe(hz, announced, clock_error);
            }
        }
    }

    /// Passes what the decoders found out about the time on to the synchronisers, and from there to
    /// other carriers of the same cell.
    fn correct_clocks(&mut self) {
        for carrier in &mut self.carriers {
            if let Some(shift) = carrier.decoder.take_shift()
                && let Some(receiver) = self.band.carrier_mut(carrier.id)
            {
                receiver
                    .sync_mut()
                    .shift_time(shift.generation, shift.slots);
            }
        }
        // A new lock on a carrier whose cell is known need not wait a second for its BSCH.
        let anchored = |band: &Band, id| {
            band.carrier(id)
                .is_some_and(|carrier| carrier.sync().is_anchored())
        };
        for index in 0..self.carriers.len() {
            let carrier = &self.carriers[index];
            let (id, Some(cell)) = (carrier.id, carrier.decoder.identity()) else {
                continue;
            };
            if !carrier.is_locked() || anchored(&self.band, id) {
                continue;
            }
            let teacher = self.carriers.iter().find(|other| {
                other.decoder.identity() == Some(cell) && anchored(&self.band, other.id)
            });
            if let Some(teacher) = teacher {
                self.band.share_time(teacher.id, id);
            }
        }
    }
}
