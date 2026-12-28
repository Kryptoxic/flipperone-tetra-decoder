//! All carriers of one capture: a channeliser with a [`Carrier`] behind each output.

use num_complex::Complex;

use super::burst::Burst;
use super::carrier::Carrier;
use crate::dsp::channelise::{BIN_HZ, CarrierId, Channeliser, Piece};
use crate::error::Result;

/// Receives any number of carriers from one stream of samples.
#[derive(Debug, Clone)]
pub struct Band {
    channeliser: Channeliser,
    carriers: Vec<Entry>,
}

#[derive(Debug, Clone)]
struct Entry {
    id: CarrierId,
    /// Where the channeliser takes it from.
    bin: i32,
    carrier: Carrier,
}

impl Band {
    /// For a capture of `rate_hz` samples per second.
    ///
    /// # Errors
    ///
    /// If the [`Channeliser`] does not support the rate.
    pub fn new(rate_hz: u32) -> Result<Self> {
        Ok(Self {
            channeliser: Channeliser::new(rate_hz)?,
            carriers: Vec::new(),
        })
    }

    /// Starts to receive the carrier whose centre is about `bin` times 500 Hz above the centre of
    /// the capture. `None` if that is outside.
    ///
    /// # Errors
    ///
    /// As [`Carrier::new`].
    pub fn add(&mut self, bin: i32) -> Result<Option<CarrierId>> {
        let carrier = Carrier::new()?;
        let id = self.channeliser.add(bin);
        if let Some(id) = id {
            self.carriers.push(Entry { id, bin, carrier });
        }
        Ok(id)
    }

    /// Stops receiving a carrier.
    pub fn remove(&mut self, id: CarrierId) {
        self.channeliser.remove(id);
        self.carriers.retain(|entry| entry.id != id);
    }

    /// One of the carriers.
    #[must_use]
    pub fn carrier(&self, id: CarrierId) -> Option<&Carrier> {
        let found = self.carriers.iter().find(|entry| entry.id == id);
        found.map(|entry| &entry.carrier)
    }

    /// One of the carriers, to set its time.
    pub fn carrier_mut(&mut self, id: CarrierId) -> Option<&mut Carrier> {
        let found = self.carriers.iter_mut().find(|entry| entry.id == id);
        found.map(|entry| &mut entry.carrier)
    }

    /// Lets `id` take the network's time from `reference`, see [`Carrier::adopt_time`].
    pub fn share_time(&mut self, reference: CarrierId, id: CarrierId) -> bool {
        let Some(reference) = self.carrier(reference).cloned() else {
            return false;
        };
        self.carrier_mut(id)
            .is_some_and(|carrier| carrier.adopt_time(&reference))
    }

    /// Takes the next samples of the capture. `out` gets every slot of every carrier that has a
    /// lock, in the order in which they are completed.
    pub fn push(&mut self, samples: &[Complex<f32>], out: &mut impl FnMut(CarrierId, Burst)) {
        let edge = self.edge();
        let carriers = &mut self.carriers;
        let sink = &mut |id, piece: Piece<'_>| feed(carriers, edge, id, piece, out);
        self.channeliser.push(samples, sink);
    }

    /// `lost` samples of the capture are missing before the next ones.
    pub fn gap(&mut self, lost: u64, out: &mut impl FnMut(CarrierId, Burst)) {
        let edge = self.edge();
        let carriers = &mut self.carriers;
        let sink = &mut |id, piece: Piece<'_>| feed(carriers, edge, id, piece, out);
        self.channeliser.gap(lost, sink);
    }

    /// The first bin above the capture.
    fn edge(&self) -> i32 {
        (self.channeliser.rate_hz() / (2 * BIN_HZ)) as i32
    }

    /// The averaged spectrum, see [`Channeliser::take_spectrum`].
    pub fn take_spectrum(&mut self, power: &mut Vec<f32>) -> u32 {
        self.channeliser.take_spectrum(power)
    }
}

/// Gives a piece to its carrier, and returns by how many bins to move it.
fn feed(
    carriers: &mut [Entry],
    edge: i32,
    id: CarrierId,
    piece: Piece<'_>,
    out: &mut impl FnMut(CarrierId, Burst),
) -> i32 {
    let Some(Entry { bin, carrier, .. }) = carriers.iter_mut().find(|entry| entry.id == id) else {
        return 0;
    };
    match piece {
        Piece::Samples(samples) => carrier.push(samples, &mut |burst| out(id, burst)),
        Piece::Gap(lost) => carrier.gap(lost, &mut |burst| out(id, burst)),
    }
    let bins = carrier.take_move();
    if (-edge..edge).contains(&(*bin + bins)) {
        *bin += bins;
        bins
    } else {
        carrier.undo_move(bins);
        0
    }
}
