//! What is particular to each kind of receiver, and where to tune it.

use super::usb::Family;
use super::{Backend, Capabilities, FreqRange, Gain, SampleRateSupport};
use crate::error::{Result, TetraEarError};

/// Bands TETRA networks use in some country, in Hz. A receiver that reaches none is of no use.
const BANDS: [(u64, u64); 4] = [
    (138_000_000, 174_000_000),
    (350_000_000, 470_000_000),
    (806_000_000, 876_000_000),
    (915_000_000, 933_000_000),
];

/// Half a carrier.
const HALF_CARRIER_HZ: u64 = 12_500;
/// How far a carrier stays from the centre where the receiver has a spur of its own. The value of
/// the existing decoder, tried on real networks.
const CENTRE_CLEARANCE_HZ: u64 = 30_000;
/// The step in which centres are tried. A quarter of a carrier's spacing, rounded.
const CENTRE_STEP_HZ: u64 = 5_000;

/// How to use a kind of receiver.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Profile {
    /// Which kind.
    pub family: Family,
    /// The driver that opens it.
    pub backend: Backend,
    /// Rates to offer, the preferred one first. Empty: whatever the device has.
    pub rates: &'static [u32],
    /// The part of the rate free of filter edges, in percent.
    pub usable_percent: u32,
    /// The gain to start with.
    pub gain: Gain,
    /// Keep carriers away from the centre, where this receiver has a spur.
    pub avoid_centre: bool,
    /// Whether flipctl has to lend it. SDRplay's service opens the device, not we.
    pub needs_claim: bool,
}

/// The profile of `family`.
#[must_use]
pub const fn profile(family: Family) -> Profile {
    let base = Profile {
        family,
        backend: Backend::Soapy,
        rates: &[],
        usable_percent: 80,
        gain: Gain::Auto,
        avoid_centre: true,
        needs_claim: true,
    };
    match family {
        // Automatic gain follows the strongest signal in reach, not ours, so it is off.
        Family::RtlSdr => Profile {
            backend: Backend::RtlSdr,
            rates: &[2_400_000, 2_048_000, 1_024_000],
            gain: Gain::Db(28.0),
            avoid_centre: false,
            ..base
        },
        // A step of the "linearity" curve, not dB. R2 and Mini share the numbers, not the rates.
        Family::Airspy => Profile {
            backend: Backend::Airspy,
            rates: &[2_500_000, 3_000_000, 6_000_000, 10_000_000],
            gain: Gain::Db(12.0),
            avoid_centre: false,
            ..base
        },
        // The total of both stages. The amplifier is a switch of its own.
        Family::HackRf => Profile {
            rates: &[4_000_000, 2_000_000, 8_000_000],
            gain: Gain::Db(40.0),
            ..base
        },
        // The analogue filter is 1.536 MHz wide at 2 Msps.
        Family::SdrPlay => Profile {
            backend: Backend::SdrPlay,
            rates: &[2_000_000, 6_000_000],
            usable_percent: 75,
            avoid_centre: false,
            needs_claim: false,
            ..base
        },
        Family::Unknown => base,
    }
}

impl Profile {
    /// Choose a rate the device has, that is a whole number of kHz, and whose clean part is at
    /// least `span_hz` wide. With several, the preferred one if it is wide enough, otherwise the
    /// lowest.
    ///
    /// # Errors
    ///
    /// `Unsupported` if there is none.
    pub fn choose_rate(&self, device: &SampleRateSupport, span_hz: u32) -> Result<u32> {
        let fits = |rate: &u32| {
            rate.is_multiple_of(1_000)
                && device.nearest(*rate) == Some(*rate)
                && u64::from(*rate) * u64::from(self.usable_percent) / 100 >= u64::from(span_hz)
        };
        let known = self.rates.iter().copied().filter(fits);
        if let Some(rate) = self.rates.first().copied().filter(fits) {
            return Ok(rate);
        }
        known
            .min()
            .or_else(|| {
                // A device nobody described, or one whose rates are not what we expect.
                let own: Vec<u32> = match device {
                    SampleRateSupport::Discrete(rates) => rates.clone(),
                    SampleRateSupport::Fixed(rate) => vec![*rate],
                    SampleRateSupport::Range { .. } => {
                        (1..=20).map(|msps| msps * 1_000_000).collect()
                    }
                };
                own.into_iter().filter(fits).filter(|r| *r >= 200_000).min()
            })
            .ok_or_else(|| {
                TetraEarError::unsupported(format!(
                    "{} has no sample rate that covers {:.3} MHz",
                    self.family.name(),
                    f64::from(span_hz) / 1e6
                ))
            })
    }

    /// Why a device with these abilities is of no use, if so.
    #[must_use]
    pub fn unsuitable(&self, device: &Capabilities) -> Option<String> {
        if !reaches_tetra(device.freq) {
            return Some(format!(
                "tunes from {} to {} MHz, where there is no TETRA",
                device.freq.min_hz / 1_000_000,
                device.freq.max_hz / 1_000_000
            ));
        }
        self.choose_rate(&device.sample_rates, 0)
            .is_err()
            .then(|| "has no usable sample rate".to_owned())
    }
}

fn reaches_tetra(range: FreqRange) -> bool {
    BANDS
        .iter()
        .any(|&(low, high)| range.min_hz <= high && low <= range.max_hz)
}

/// Where to tune so that every carrier in `wanted` lies in the clean `usable_hz` around the centre,
/// and clear of the centre if `avoid_centre` is set. `None` if they are too far apart.
///
/// The centre is as near to the middle of them as possible. If it can be had, no carrier is the
/// mirror image of another either, because imperfect receivers put a faint copy there.
#[must_use]
pub fn plan_centre(wanted: &[u64], usable_hz: u32, avoid_centre: bool) -> Option<u64> {
    let low = *wanted.iter().min()?;
    let high = *wanted.iter().max()?;
    let reach = (u64::from(usable_hz) / 2).checked_sub(HALF_CARRIER_HZ)?;
    // Nothing tunes there, and the sums below shall not overflow.
    if high > u64::MAX / 4 || high - low > 2 * reach {
        return None;
    }
    let middle = low + (high - low) / 2;
    let slack = reach - (high - middle);
    let candidates = || {
        (0..=slack / CENTRE_STEP_HZ).flat_map(move |step| {
            let away = step * CENTRE_STEP_HZ;
            [middle.checked_sub(away), Some(middle + away)]
        })
    };
    let clear = |centre: &u64| {
        wanted.iter().all(|hz| {
            let distance = centre.abs_diff(*hz);
            distance <= reach && (!avoid_centre || distance >= CENTRE_CLEARANCE_HZ)
        })
    };
    let no_mirrors = |centre: &u64| {
        wanted.iter().enumerate().all(|(i, a)| {
            wanted[i + 1..]
                .iter()
                .all(|b| a == b || (a + b).abs_diff(2 * centre) >= 2 * HALF_CARRIER_HZ)
        })
    };
    let mut fallback = None;
    for centre in candidates().flatten().filter(clear) {
        if no_mirrors(&centre) {
            return Some(centre);
        }
        fallback = fallback.or(Some(centre));
    }
    fallback
}
