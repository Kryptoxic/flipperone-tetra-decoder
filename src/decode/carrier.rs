//! One carrier: from bursts to blocks with a time, and what it broadcasts.

use crate::lower_mac::LowerMacBlock;
use crate::lower_mac::channels::Usage;
use crate::lower_mac::downlink::{Channel, Decoded, Downlink, Identity};
use crate::lower_mac::settled::Settled;
use crate::mac::broadcast::{Bsch, Sysinfo};
use crate::phy::burst::{Burst, SLOTS_PER_HYPERFRAME, TdmaTime};

/// What a block said, as far as it is understood.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Info {
    /// The synchronisation channel.
    Bsch(Bsch),
    /// The broadcast channel.
    Sysinfo(Sysinfo),
}

/// A block of a carrier.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    /// When.
    pub time: TdmaTime,
    /// Whether that is the network's time, or a count of our own.
    pub time_known: bool,
    /// Which channel, and the bits.
    pub decoded: Decoded,
    /// What it said.
    pub info: Option<Info>,
}

/// A correction of the slot count, for the synchroniser that keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shift {
    /// Which lock it is about, [`Burst::sync_generation`].
    pub generation: u64,
    /// Slots to add.
    pub slots: i64,
}

/// Blocks with a check, and how many passed it. The AACH does not count, whose code is weaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    /// All of them.
    pub blocks: u64,
    /// The good ones.
    pub good: u64,
}

impl Counts {
    /// The share of good ones, 0 to 1. `None` if there were none at all.
    #[must_use]
    pub fn share(self) -> Option<f64> {
        (self.blocks > 0).then(|| self.good as f64 / self.blocks as f64)
    }
}

/// Decodes one carrier and keeps its clock.
///
/// The clock is a slot count that the synchroniser advances. The BSCH says what it should be. The
/// decoder adds the difference to all times until the owner of the synchroniser has taken it over
/// with [`CarrierDecoder::take_shift`]. A single BSCH that disagrees is only counted, two in a row
/// that agree with each other correct the clock.
#[derive(Debug, Default)]
pub struct CarrierDecoder {
    downlink: Downlink,
    sysinfo: Settled<Sysinfo>,
    generation: u64,
    /// By how many slots the count was wrong, last time it was looked at. 0 once it is right.
    clock: Settled<i64>,
    /// The same for hyperframes.
    hyperframe: Settled<i64>,
    /// To be added to the synchroniser's count.
    offset: i64,
    /// There is a correction, though it may be 0, that was not taken over yet.
    pending: bool,
    counts: Counts,
    direct_mode: bool,
}

impl CarrierDecoder {
    /// Starts with no knowledge of the carrier.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Which cell this is, once a BSCH was read.
    #[must_use]
    pub const fn identity(&self) -> Option<&Identity> {
        self.downlink.identity()
    }

    /// What the cell says about itself, with the hyperframe left out.
    #[must_use]
    pub const fn sysinfo(&self) -> Option<&Sysinfo> {
        self.sysinfo.get()
    }

    /// How many blocks were good.
    #[must_use]
    pub const fn counts(&self) -> Counts {
        self.counts
    }

    /// Whether radios that talk directly to each other were heard here.
    #[must_use]
    pub const fn direct_mode(&self) -> bool {
        self.direct_mode
    }

    /// How often a BSCH disagreed with the clock, or named another cell.
    #[must_use]
    pub const fn disagreements(&self) -> (u32, u32) {
        (self.clock.disagreements(), self.downlink.foreign())
    }

    /// Decodes the next burst. `out` gets its blocks.
    pub fn decode(&mut self, burst: &Burst, out: &mut impl FnMut(Heard)) {
        if burst.sync_generation != self.generation {
            self.generation = burst.sync_generation;
            self.downlink.forget_usage();
            if !burst.time_known {
                // A new count that has nothing to do with the last one.
                self.forget_clock();
            }
        }
        if burst.time_known && self.clock.get().is_none() {
            // Taken over from another carrier of the cell.
            self.clock.settle(0);
        }
        let known = self.clock.get().is_some();
        let time = burst.time.shifted(self.offset);
        let before = self.downlink.identity().copied();
        let blocks = self.downlink.decode(burst, time, known);
        if before.is_some() && before != self.downlink.identity().copied() {
            // Another cell has taken over the frequency.
            self.sysinfo.forget();
            self.counts = Counts::default();
            self.forget_clock();
        }
        for decoded in blocks {
            let info = understand(&decoded);
            match info {
                Some(Info::Bsch(Bsch::DirectMode)) => self.direct_mode = true,
                Some(Info::Bsch(Bsch::Sync(sync)))
                    if self.downlink.identity() == Some(&sync.identity) =>
                {
                    self.check_clock(sync.time, burst.time);
                }
                Some(Info::Sysinfo(sysinfo)) => {
                    self.sysinfo.observe(sysinfo.settings());
                    if let Some(hyperframe) = sysinfo.hyperframe {
                        self.check_hyperframe(hyperframe, burst.time);
                    }
                }
                _ => {}
            }
            if decoded.channel != Channel::Aach
                && let Some(good) = decoded.check()
            {
                self.counts.blocks += 1;
                self.counts.good += u64::from(good);
            }
            out(Heard {
                time: burst.time.shifted(self.offset),
                time_known: self.clock.get().is_some(),
                decoded,
                info,
            });
        }
    }

    /// The correction for the synchroniser, once. To be called when every burst it has handed out
    /// was decoded, and to be applied with
    /// [`BurstSynchronizer::shift_time`](crate::phy::sync::BurstSynchronizer::shift_time).
    pub fn take_shift(&mut self) -> Option<Shift> {
        std::mem::take(&mut self.pending).then(|| Shift {
            generation: self.generation,
            slots: std::mem::take(&mut self.offset),
        })
    }

    fn forget_clock(&mut self) {
        self.clock.forget();
        self.hyperframe.forget();
        self.offset = 0;
        self.pending = false;
    }

    fn check_clock(&mut self, told: TdmaTime, counted: TdmaTime) {
        let hyperframe = SLOTS_PER_HYPERFRAME as i64;
        let ours = counted.shifted(self.offset);
        let place = |time: TdmaTime| {
            let origin = TdmaTime {
                hyperframe_number: 0,
                ..time
            };
            origin.slots_since(TdmaTime::start()).unwrap_or(0) as i64
        };
        // The shorter way around the hyperframe.
        let half = hyperframe / 2;
        let error = (place(told) - place(ours) + half).rem_euclid(hyperframe) - half;
        if self.clock.observe(error) {
            self.offset += error;
            self.clock.settle(0);
            self.pending = true;
            self.downlink.forget_usage();
        }
    }

    fn check_hyperframe(&mut self, told: u16, counted: TdmaTime) {
        if self.clock.get().is_none() {
            return;
        }
        let ours = counted.shifted(self.offset).hyperframe_number;
        let error = i64::from(told.wrapping_sub(ours).cast_signed());
        if self.hyperframe.observe(error) {
            self.offset += error * SLOTS_PER_HYPERFRAME as i64;
            self.hyperframe.settle(0);
            self.pending = true;
        }
    }
}

/// Reads the broadcasts. They need no state.
fn understand(decoded: &Decoded) -> Option<Info> {
    let LowerMacBlock {
        type1_bits: Some(bits),
        crc_ok: true,
        ..
    } = &decoded.block
    else {
        return None;
    };
    match decoded.channel {
        Channel::Bsch => Bsch::parse(bits).map(Info::Bsch),
        Channel::SchHd => Sysinfo::parse(bits).map(Info::Sysinfo),
        _ => None,
    }
}

impl Heard {
    /// The channel's name in the standard. Only its content tells the broadcast channel from other
    /// signalling.
    #[must_use]
    pub const fn channel_name(&self) -> &'static str {
        match (self.decoded.channel, self.info) {
            (Channel::Bsch, _) => "BSCH",
            (Channel::Aach, _) => "AACH",
            (Channel::SchHd, Some(Info::Sysinfo(_))) => "BNCH",
            (Channel::SchHd, _) => "SCH/HD",
            (Channel::SchF, _) => "SCH/F",
            (Channel::Stch, _) => "STCH",
            (Channel::Traffic, _) => "TCH",
            (Channel::HalfTraffic, _) => "TCH/2",
            (Channel::Unknown, _) => "?",
        }
    }

    /// The use of the slot, if this block tells it.
    #[must_use]
    pub const fn usage(&self) -> Option<Usage> {
        self.decoded.usage
    }
}
