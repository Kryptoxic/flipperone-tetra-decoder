//! Bursts as the synchroniser hands them out, without a signal in between.

use tetra::phy::burst::{Burst, BurstType, TdmaTime, TrainingSequence};

use super::tx::burst::{N, P, Y};

/// The slot of 510 bits as a burst, every bit equally sure. What it is, its training sequence says.
pub fn burst(bits: &[u8], time: TdmaTime) -> Burst {
    assert_eq!(bits.len(), 510);
    let (burst_type, training_sequence) = if bits[214..252] == Y {
        (
            BurstType::Synchronization,
            Some(TrainingSequence::Synchronization),
        )
    } else if bits[244..266] == N {
        (BurstType::NormalDownlink, Some(TrainingSequence::Normal1))
    } else if bits[244..266] == P {
        (BurstType::NormalDownlink, Some(TrainingSequence::Normal2))
    } else {
        (BurstType::Unknown, None)
    };
    Burst {
        burst_type,
        time,
        time_known: false,
        sync_generation: 1,
        bits: bits.to_vec(),
        soft: bits
            .iter()
            .map(|bit| if *bit == 0 { 90 } else { -90 })
            .collect(),
        error_vector: Some(0.0),
        training_sequence,
        training_offset: None,
        correlation: 1.0,
    }
}

/// The time of a slot of the network, counted from 0.
pub fn time_of(slot: usize) -> TdmaTime {
    TdmaTime::start().shifted(slot as i64)
}
