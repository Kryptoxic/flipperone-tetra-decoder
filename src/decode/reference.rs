//! The error of the receiver's crystal, learnt from what a cell says about itself.

/// A correction beyond this is a mistake. Crystals of receivers are off by 100 ppm at most.
const MAX_PPM: f64 = 100.0;
/// How well two measurements must agree. The frequency control is good to about 100 Hz, which is a
/// quarter of this at 390 MHz.
const AGREE_PPM: f64 = 1.0;
/// How well the frequency must agree with the symbol clock, which is measured less exactly.
const CLOCK_PPM: f64 = 20.0;

/// How much too high the receiver believes every frequency to be, in parts per million.
///
/// A cell names the frequency of its main carrier. The difference from where that was received is the
/// error of the receiver, because a base station's own is a thousand times smaller. But SYSINFO is
/// sent on the cell's other carriers too, and it names the main one there as well. At 390 MHz the
/// next channel is only 64 ppm away, so a limit on the size alone would take a neighbour for the
/// main carrier.
///
/// The symbol clock settles it. In a receiver one crystal drives the tuner and the sampler, so both
/// are off by the same share. A frequency error that the clock does not show is no error of the
/// crystal, and is refused.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Reference {
    ppm: Option<f64>,
    candidate: Option<f64>,
}

impl Reference {
    /// Nothing known yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes in a SYSINFO: a carrier `received_hz` high names `announced_hz` as the main one.
    /// `clock_error_ppm` is how much too fast its symbols seem to come. Returns whether this is
    /// the main carrier as far as can be told.
    pub fn observe(&mut self, received_hz: f64, announced_hz: f64, clock_error_ppm: f64) -> bool {
        let ppm = (received_hz / announced_hz - 1.0) * 1e6;
        // Written so that a value that is not a number is refused.
        let plausible = ppm.abs() < MAX_PPM && (ppm - clock_error_ppm).abs() < CLOCK_PPM;
        if !plausible {
            return false;
        }
        match self.candidate {
            Some(before) if (ppm - before).abs() < AGREE_PPM => self.ppm = Some(ppm),
            _ => {}
        }
        self.candidate = Some(ppm);
        true
    }

    /// The error, once two measurements in a row have agreed.
    #[must_use]
    pub const fn ppm(&self) -> Option<f64> {
        self.ppm
    }

    /// The true frequency of something received at `hz`. Unchanged while the error is not known.
    #[must_use]
    pub fn correct(&self, hz: f64) -> f64 {
        hz / (1.0 + self.ppm.unwrap_or(0.0) * 1e-6)
    }

    /// Where something that is really at `hz` will be received.
    #[must_use]
    pub fn expect(&self, hz: f64) -> f64 {
        hz * (1.0 + self.ppm.unwrap_or(0.0) * 1e-6)
    }
}
