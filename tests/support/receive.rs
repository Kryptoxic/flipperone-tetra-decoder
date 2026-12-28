//! Runs a synthetic downlink through the receiver and compares what comes out.

use num_complex::Complex;
use tetra::phy::band::Band;
use tetra::phy::burst::{Burst, BurstType};
use tetra::phy::carrier::CarrierStatus;
use tetra::phy::sync::SyncState;

use super::tx::network::label;
use super::tx::{Downlink, NormalSequence, SlotContent, Stream};

/// What the receiver made of a capture with one carrier.
pub struct Received {
    /// Every slot handed out.
    pub bursts: Vec<Burst>,
    /// Milliseconds until the lock.
    pub locked_ms: Option<usize>,
    /// How the carrier did at the end.
    pub status: CarrierStatus,
}

/// Receives the carrier near `tune_hz` in the first `seconds` of `stream`.
pub fn receive(mut stream: Stream, rate: u32, tune_hz: f64, seconds: f64) -> Received {
    let mut band = Band::new(rate).unwrap();
    let id = band.add((tune_hz / 500.0).round() as i32).unwrap().unwrap();
    let mut chunk = vec![Complex::new(0.0, 0.0); rate as usize / 1000];
    let (mut bursts, mut locked_ms) = (Vec::new(), None);
    for ms in 1..=(seconds * 1000.0) as usize {
        stream.fill(&mut chunk);
        band.push(&chunk, &mut |_, burst| bursts.push(burst));
        let state = band.carrier(id).unwrap().status().sync.state;
        if locked_ms.is_none() && state == SyncState::Locked {
            locked_ms = Some(ms);
        }
    }
    Received {
        bursts,
        locked_ms,
        status: band.carrier(id).unwrap().status(),
    }
}

/// Wrong bits between two slots.
pub fn wrong_bits(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).filter(|(a, b)| a != b).count()
}

/// The first burst's place in what was sent.
pub fn first_slot(sent: &Downlink, bursts: &[Burst]) -> usize {
    let first = &bursts.first().expect("nothing was received").bits;
    let best = (0..sent.slots.len())
        .min_by_key(|slot| wrong_bits(first, sent.slot(*slot)))
        .unwrap();
    assert!(
        wrong_bits(first, sent.slot(best)) < 150,
        "the first burst was never sent"
    );
    best
}

/// The share of wrong bits over all slots handed out, a slot out of step counting as noise.
pub fn bit_error_rate(sent: &Downlink, bursts: &[Burst]) -> f64 {
    let first = first_slot(sent, bursts);
    let wrong: usize = bursts
        .iter()
        .zip(first..sent.slots.len())
        .map(|(burst, slot)| wrong_bits(&burst.bits, sent.slot(slot)))
        .sum();
    wrong as f64 / (bursts.len() * 510) as f64
}

/// The number that was sent in this slot, if its training sequence was recognised.
pub fn received_label(burst: &Burst) -> Option<usize> {
    let content = match burst.burst_type {
        BurstType::Synchronization => SlotContent::Sync,
        BurstType::Unknown => return None,
        _ => SlotContent::Normal(NormalSequence::One),
    };
    Some(label(content, &burst.bits))
}

/// Slots from the first of the count to this burst.
pub fn count_of(burst: &Burst) -> usize {
    let time = burst.time;
    (usize::from(time.hyperframe_number) * 60 + usize::from(time.multiframe_number) - 1) * 72
        + (usize::from(time.frame_number) - 1) * 4
        + usize::from(time.slot_number)
        - 1
}
