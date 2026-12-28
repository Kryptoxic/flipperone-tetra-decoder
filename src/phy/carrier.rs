//! One carrier: from its samples at 72 ksps to bursts.

use num_complex::Complex;

use super::SymbolDecision;
use super::afc::Afc;
use super::burst::Burst;
use super::demod::decide;
use super::sync::{BurstSynchronizer, SyncState, SyncStatus};
use super::timing::{GardnerConfig, GardnerSync};
use crate::dsp::channelise::{BLOCK, CARRIER_RATE_HZ};
use crate::error::Result;
use crate::phy::SYMBOL_RATE_HZ;

/// Symbols handed to the synchroniser at once, a fifth of a slot. It decides on what it has at each
/// call, so the number must not depend on how the samples arrive.
const BATCH: usize = 51;

/// How a carrier is doing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarrierStatus {
    /// The state of the burst synchronisation.
    pub sync: SyncStatus,
    /// How far the carrier is from where it was first taken from the capture, in hertz.
    pub frequency_offset_hz: f64,
    /// How much faster than nominal the transmitter's symbols come, in parts per million of this
    /// receiver's clock. The momentary value of the timing loop, which noise moves by tens of ppm.
    pub clock_error_ppm: f64,
    /// The same, counted since the lock began. `None` for the first half second of a lock. Then it
    /// is good to about 10 ppm, and better with time.
    pub mean_clock_error_ppm: Option<f64>,
}

/// Follows the frequency and the symbol clock of one carrier, decides the bits, and finds the
/// slots.
///
/// It is fed by a [`Channeliser`](crate::dsp::channelise::Channeliser), which has already applied
/// the matched filter. The output does not depend on the sizes of the pieces it is fed.
#[derive(Debug, Clone)]
pub struct Carrier {
    afc: Afc,
    timing: GardnerSync,
    previous: Option<Complex<f32>>,
    pending: Vec<SymbolDecision>,
    sync: BurstSynchronizer,
    /// Samples and symbols since the start, lost ones included.
    samples: u64,
    symbols: u64,
    /// Where the lock began: the place of a symbol in samples, and its number.
    locked_from: Option<(f64, u64)>,
}

impl Carrier {
    /// Starts with no knowledge of the carrier.
    ///
    /// # Errors
    ///
    /// Never in practice: the settings of the timing loop are constants, and valid.
    pub fn new() -> Result<Self> {
        let samples_per_symbol = f64::from(CARRIER_RATE_HZ) / f64::from(SYMBOL_RATE_HZ);
        let timing = GardnerConfig {
            still_divisor: 4.0,
            // Both clocks at their worst are off by 100 ppm together.
            max_clock_error: 500e-6,
            ..GardnerConfig::new(samples_per_symbol)?
        };
        Ok(Self {
            afc: Afc::new(),
            timing: GardnerSync::new(timing)?,
            previous: None,
            pending: Vec::with_capacity(BATCH),
            sync: BurstSynchronizer::default(),
            samples: 0,
            symbols: 0,
            locked_from: None,
        })
    }

    /// Takes the next samples. `out` gets every slot once there is a lock.
    pub fn push(&mut self, samples: &[Complex<f32>], out: &mut impl FnMut(Burst)) {
        for sample in samples {
            let corrected = self.afc.correct(*sample);
            self.samples += 1;
            let Self {
                afc,
                timing,
                previous,
                pending,
                symbols,
                ..
            } = self;
            timing.push(corrected, &mut |symbol| {
                *symbols += 1;
                let Some(before) = previous.replace(symbol) else {
                    return;
                };
                afc.observe(symbol * before.conj());
                pending.push(decide(before, symbol));
            });
            if self.pending.len() >= BATCH {
                self.synchronise(out);
            }
        }
    }

    /// `lost` samples at 72 ksps are missing before the next ones, or a few around here are zeros
    /// if it is 0. The slot count goes on.
    pub fn gap(&mut self, lost: u64, out: &mut impl FnMut(Burst)) {
        self.synchronise(out);
        let mut symbols = self.timing.skip(lost);
        self.samples = self.samples.saturating_add(lost);
        self.symbols = self.symbols.saturating_add(symbols);
        // The first symbol after a loss has nothing to be compared with, and gives no decision.
        if lost > 0 && self.previous.take().is_some() {
            symbols += 1;
        }
        self.hand_out(|sync| sync.gap(symbols), out);
    }

    /// By how many bins the channeliser should move this carrier, 0 for not at all. The caller must
    /// do so before the next samples. If it cannot, [`Carrier::undo_move`] takes it back.
    pub fn take_move(&mut self) -> i32 {
        self.afc.take_move()
    }

    /// The channeliser could not move by `bins`: the carrier would leave the capture.
    pub fn undo_move(&mut self, bins: i32) {
        self.afc.undo_move(bins);
    }

    /// Takes the network's time from another carrier of the same base station, if this one has none
    /// yet. Both must have been fed the same stretch of the capture. Returns whether it did.
    pub fn adopt_time(&mut self, reference: &Self) -> bool {
        let ahead = self.pending.len() as i64 - reference.pending.len() as i64;
        self.sync.adopt_time(&reference.sync, ahead)
    }

    /// The burst synchroniser, to read its state.
    #[must_use]
    pub fn sync(&self) -> &BurstSynchronizer {
        &self.sync
    }

    /// The burst synchroniser, to set the time that a synchronisation burst told.
    pub fn sync_mut(&mut self) -> &mut BurstSynchronizer {
        &mut self.sync
    }

    /// The place of the next symbol in samples, and its number.
    fn place(&self) -> (f64, u64) {
        (
            self.samples as f64 + self.timing.until_symbol(),
            self.symbols,
        )
    }

    fn mean_clock_error_ppm(&self) -> Option<f64> {
        let (from, first) = self.locked_from?;
        let (until, last) = self.place();
        let symbols = last.saturating_sub(first);
        if symbols < SYMBOL_RATE_HZ as u64 / 2 {
            return None;
        }
        let expected = symbols as f64 * self.timing.config().samples_per_symbol;
        Some((expected / (until - from) - 1.0) * 1e6)
    }

    /// How it is doing.
    #[must_use]
    pub fn status(&self) -> CarrierStatus {
        let nominal = self.timing.config().samples_per_symbol;
        CarrierStatus {
            sync: self.sync.status(),
            frequency_offset_hz: self.afc.total_hz(),
            clock_error_ppm: (nominal / self.timing.estimated_samples_per_symbol() - 1.0) * 1e6,
            mean_clock_error_ppm: self.mean_clock_error_ppm(),
        }
    }

    fn synchronise(&mut self, out: &mut impl FnMut(Burst)) {
        let mut pending = std::mem::take(&mut self.pending);
        self.hand_out(|sync| sync.push(&pending), out);
        pending.clear();
        self.pending = pending;
        let quarters = self.sync.take_quarters();
        if quarters != 0 {
            self.afc.correct_quarters(quarters);
            self.previous = None;
        }
        let locked = self.sync.status().state == SyncState::Locked;
        if locked {
            self.afc.confirm();
        }
        self.timing.hold_still(locked);
        if !locked {
            self.locked_from = None;
        } else if self.locked_from.is_none() {
            self.locked_from = Some(self.place());
        }
    }

    fn hand_out(
        &mut self,
        work: impl FnOnce(&mut BurstSynchronizer) -> Result<Vec<Burst>>,
        out: &mut impl FnMut(Burst),
    ) {
        match work(&mut self.sync) {
            Ok(bursts) => bursts.into_iter().for_each(out),
            // It has already reset itself, and finds the slots again.
            Err(error) => tracing::warn!(%error, "phy::carrier: the synchroniser started over"),
        }
    }
}

const _: () = assert!(BLOCK.is_multiple_of(4), "a block must hold whole symbols");
