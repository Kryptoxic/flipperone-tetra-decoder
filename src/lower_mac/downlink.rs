//! Which logical channels a burst of the downlink carries, clause 9.5 of EN 300 392-2.
//!
//! The training sequence says how the slot is cut. What the parts are also depends on the
//! ACCESS-ASSIGN PDU in the broadcast block, and on the frame: frame 18 never carries traffic.

use std::fmt;

use super::channels::{
    LowerMacDecoder, NORMAL_TRAINING_OFFSET, SB1_COLOUR_BITS, SB1_COLOUR_OFFSET, SB1_MCC_BITS,
    SB1_MCC_OFFSET, SB1_MNC_BITS, SB1_MNC_OFFSET, SYNC_TRAINING_OFFSET, Usage,
    decode_access_assign,
};
use super::settled::Settled;
use super::{
    Bits, BlockExtra, BlockType, LowerMacBlock, NDB_BBK1_BITS, NDB_BBK1_OFFSET, NDB_BBK2_BITS,
    NDB_BBK2_OFFSET, NDB_BLK_BITS, NDB_BLK1_OFFSET, NDB_BLK2_OFFSET, SB_BBK_BITS, SB_BBK_OFFSET,
    SB_BLK1_BITS, SB_BLK1_OFFSET, SB_BLK2_BITS, SB_BLK2_OFFSET, bits_to_uint,
};
use crate::phy::burst::{Burst, BurstType, TdmaTime, TrainingSequence};

/// How long the last known use of a timeslot stands for one that could not be read: six frames, a
/// third of a second.
const USAGE_LASTS_SLOTS: u64 = 24;

/// A logical channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Synchronisation: who and when.
    Bsch,
    /// What the slot is used for.
    Aach,
    /// Signalling on half a slot. Whether it is the broadcast channel, only its content tells.
    SchHd,
    /// Signalling on a full slot.
    SchF,
    /// Signalling in place of half a slot of traffic.
    Stch,
    /// Speech or data on a full slot. No block check covers all of it.
    Traffic,
    /// The second half of a slot of traffic whose first half was stolen.
    HalfTraffic,
    /// A slot of which nothing is known.
    Unknown,
}

/// One block of a burst.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    /// What it is.
    pub channel: Channel,
    /// Its bits, and whether they passed their check. Failed blocks are handed out too.
    pub block: LowerMacBlock,
    /// The use of the slot: of a [`Channel::Aach`] what it says, of traffic whose it is. `None` if
    /// not known, and for the AACH of frame 18, which does not speak of the downlink.
    pub usage: Option<Usage>,
}

impl Decoded {
    /// Whether the block passed its check. `None` for channels that have none.
    #[must_use]
    pub const fn check(&self) -> Option<bool> {
        match self.channel {
            Channel::Traffic | Channel::HalfTraffic | Channel::Unknown => None,
            _ => Some(self.block.crc_ok),
        }
    }
}

/// Who sends: country, network and colour code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Identity {
    /// Mobile country code.
    pub mcc: u16,
    /// Mobile network code.
    pub mnc: u16,
    /// Tells neighbouring cells on the same frequency apart.
    pub colour_code: u8,
}

impl Identity {
    /// The network it belongs to: country and network code.
    #[must_use]
    pub const fn network(&self) -> (u16, u16) {
        (self.mcc, self.mnc)
    }
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            mcc,
            mnc,
            colour_code,
        } = self;
        write!(f, "MCC {mcc} MNC {mnc} CC {colour_code}")
    }
}

/// Decodes the bursts of one carrier.
///
/// Every block but the BSCH is scrambled with the identity of the cell. Until a BSCH was read, there
/// is nothing to be had from other bursts.
#[derive(Debug, Default)]
pub struct Downlink {
    decoder: LowerMacDecoder,
    identity: Settled<Identity>,
    /// The last use of each timeslot that was read, and when.
    usage: [Option<(Usage, TdmaTime)>; 4],
}

impl Downlink {
    /// Starts with no knowledge of the cell.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The cell, once a BSCH was read.
    #[must_use]
    pub const fn identity(&self) -> Option<&Identity> {
        self.identity.get()
    }

    /// How often a BSCH named another cell than the one believed in.
    #[must_use]
    pub const fn foreign(&self) -> u32 {
        self.identity.disagreements()
    }

    /// Forgets what the timeslots were used for. For when the slot count was corrected.
    pub fn forget_usage(&mut self) {
        self.usage = [None; 4];
    }

    /// Decodes one burst. `time` is that of the network if `time_known`, or else any count that
    /// goes on by one from slot to slot.
    pub fn decode(&mut self, burst: &Burst, time: TdmaTime, time_known: bool) -> Vec<Decoded> {
        let bits = Bits::Soft(burst.soft.clone());
        let sequence = match burst.burst_type {
            BurstType::Unknown => likely_sequence(&burst.soft),
            _ => burst.training_sequence,
        };
        match sequence {
            Some(TrainingSequence::Synchronization) => self.synchronisation(&bits),
            Some(TrainingSequence::Normal1) => self.normal(&bits, time, time_known, false),
            Some(TrainingSequence::Normal2) => self.normal(&bits, time, time_known, true),
            _ => self.unknown(&bits, time, time_known),
        }
    }

    fn synchronisation(&mut self, bits: &Bits) -> Vec<Decoded> {
        let part = bits.slice(SB_BLK1_OFFSET, SB_BLK1_BITS);
        let mut bsch = self.decoder.decode_block(BlockType::Sb1, &part, None);
        if let Some(seen) = identity(&bsch) {
            bsch.extra = Some(BlockExtra::NetworkIdentity {
                colour_code: seen.colour_code,
                mcc: seen.mcc,
                mnc: seen.mnc,
            });
            if self.identity.observe(seen) {
                self.decoder
                    .set_network_identity(seen.mcc, seen.mnc, seen.colour_code);
                self.forget_usage();
            }
        }
        let mut blocks = vec![Decoded {
            channel: Channel::Bsch,
            block: bsch,
            usage: None,
        }];
        if self.identity.get().is_none() {
            return blocks;
        }
        // If this BSCH was another cell's, these fail their checks, which is right.
        let part = bits.slice(SB_BBK_OFFSET, SB_BBK_BITS);
        let access = self.decoder.decode_block(BlockType::Bbk, &part, None);
        let part = bits.slice(SB_BLK2_OFFSET, SB_BLK2_BITS);
        let half = self.decoder.decode_block(BlockType::Sb2, &part, None);
        blocks.push(Decoded {
            channel: Channel::Aach,
            block: access,
            usage: None,
        });
        blocks.push(Decoded {
            channel: Channel::SchHd,
            block: half,
            usage: None,
        });
        blocks
    }

    /// `split` is training sequence `p`: two half slots.
    fn normal(
        &mut self,
        bits: &Bits,
        time: TdmaTime,
        time_known: bool,
        split: bool,
    ) -> Vec<Decoded> {
        if self.identity.get().is_none() {
            return Vec::new();
        }
        let part = bits
            .slice(NDB_BBK1_OFFSET, NDB_BBK1_BITS)
            .concat(&bits.slice(NDB_BBK2_OFFSET, NDB_BBK2_BITS));
        let access = self.decoder.decode_block(BlockType::Bbk, &part, None);
        let frame_18 = time_known && time.frame_number == 18;
        let said = access
            .type1_bits
            .as_deref()
            .filter(|_| access.crc_ok && !frame_18)
            .and_then(decode_access_assign);
        // While the frame is not known, this may be frame 18 and mean something else.
        if let (Some(usage), true) = (said, time_known) {
            self.remember(usage, time);
        }
        let standing = self.standing_usage(time, time_known);
        let traffic = standing.filter(|usage| usage.is_traffic());
        let mut blocks = vec![Decoded {
            channel: Channel::Aach,
            block: access,
            usage: said,
        }];

        let first = bits.slice(NDB_BLK1_OFFSET, NDB_BLK_BITS);
        let second = bits.slice(NDB_BLK2_OFFSET, NDB_BLK_BITS);
        if split {
            for (number, part) in [(1, first), (2, second)] {
                let mut block = self.decoder.decode_block(BlockType::Ndb, &part, None);
                block.blk_num = number;
                // Whether the second half is stolen as well is said by the first. That is read by
                // the layer above; here the block check tells the same.
                let channel = match traffic {
                    None => Channel::SchHd,
                    Some(_) if number == 1 || block.crc_ok => Channel::Stch,
                    Some(_) => Channel::HalfTraffic,
                };
                blocks.push(Decoded {
                    channel,
                    block,
                    usage: traffic,
                });
            }
            return blocks;
        }

        let whole = first.concat(&second);
        if traffic.is_some() && said.is_some() {
            blocks.push(self.traffic(&whole, traffic));
            return blocks;
        }
        // Signalling, or not certain. Then the block check decides.
        let block = self.decoder.decode_block(BlockType::SchF, &whole, None);
        if block.crc_ok || (traffic.is_none() && !said.is_some_and(Usage::is_traffic)) {
            blocks.push(Decoded {
                channel: Channel::SchF,
                block,
                usage: None,
            });
        } else if traffic.is_some() {
            blocks.push(self.traffic(&whole, traffic));
        } else {
            blocks.push(self.nothing(&whole));
        }
        blocks
    }

    /// A slot without a training sequence. Of speech, even a damaged frame is worth handing on: the
    /// speech decoder must know that time has passed.
    fn unknown(&mut self, bits: &Bits, time: TdmaTime, time_known: bool) -> Vec<Decoded> {
        if self.identity.get().is_none() {
            return Vec::new();
        }
        let whole = bits
            .slice(NDB_BLK1_OFFSET, NDB_BLK_BITS)
            .concat(&bits.slice(NDB_BLK2_OFFSET, NDB_BLK_BITS));
        let usage = self.standing_usage(time, time_known);
        vec![match usage.filter(|usage| usage.is_traffic()) {
            Some(usage) => self.traffic(&whole, Some(usage)),
            None => self.nothing(&whole),
        }]
    }

    fn traffic(&self, bits: &Bits, usage: Option<Usage>) -> Decoded {
        Decoded {
            channel: Channel::Traffic,
            block: self.decoder.descramble_only(BlockType::SchF, bits),
            usage,
        }
    }

    fn nothing(&self, bits: &Bits) -> Decoded {
        Decoded {
            channel: Channel::Unknown,
            block: self.decoder.descramble_only(BlockType::SchF, bits),
            usage: None,
        }
    }

    fn remember(&mut self, usage: Usage, time: TdmaTime) {
        if let Some(entry) = self.usage.get_mut(usize::from(time.slot_number) - 1) {
            *entry = Some((usage, time));
        }
    }

    /// The use of the timeslot as last read, if that was not long ago. Nothing in frame 18.
    fn standing_usage(&self, time: TdmaTime, time_known: bool) -> Option<Usage> {
        if !time_known || time.frame_number == 18 {
            return None;
        }
        let index = usize::from(time.slot_number).checked_sub(1)?;
        let (usage, then) = (*self.usage.get(index)?)?;
        let age = time.slots_since(then)?;
        (age <= USAGE_LASTS_SLOTS).then_some(usage)
    }
}

/// The training sequence of a slot in which the synchroniser recognised none, if one is likely.
///
/// It wants nearly all bits right, because it also has to find the place. Here the place is known,
/// and the soft values say which bits to doubt. A wrong guess does no harm that a block check would
/// not catch.
fn likely_sequence(soft: &[i16]) -> Option<TrainingSequence> {
    let likeness = |sequence: TrainingSequence, offset: usize| {
        let expected = sequence.bits();
        let received = soft.get(offset..offset + expected.len())?;
        let pairs = received.iter().zip(expected);
        let agreement: i32 = pairs
            .map(|(&s, &bit)| i32::from(if bit == 0 { s } else { -s }))
            .sum();
        let weight: i32 = received.iter().map(|&s| i32::from(s).abs()).sum();
        (weight > 0).then(|| (agreement as f32 / weight as f32, sequence))
    };
    let mut all: Vec<_> = [
        (TrainingSequence::Normal1, NORMAL_TRAINING_OFFSET),
        (TrainingSequence::Normal2, NORMAL_TRAINING_OFFSET),
        (TrainingSequence::Synchronization, SYNC_TRAINING_OFFSET),
    ]
    .into_iter()
    .filter_map(|(sequence, offset)| likeness(sequence, offset))
    .collect();
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    match all.as_slice() {
        [(best, sequence), (second, _), ..] if *best >= 0.5 && best - second >= 0.25 => {
            Some(*sequence)
        }
        _ => None,
    }
}

/// The identity in a BSCH that passed its check. Table 21.76: system codes from 8 on are Direct Mode,
/// which has other fields in these places.
fn identity(bsch: &LowerMacBlock) -> Option<Identity> {
    let bits = bsch.type1_bits.as_deref().filter(|_| bsch.crc_ok)?;
    if bits.first() != Some(&0) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)] // reason: 6, 10 and 14 bits
    Some(Identity {
        mcc: bits_to_uint(bits, SB1_MCC_OFFSET, SB1_MCC_BITS) as u16,
        mnc: bits_to_uint(bits, SB1_MNC_OFFSET, SB1_MNC_BITS) as u16,
        colour_code: bits_to_uint(bits, SB1_COLOUR_OFFSET, SB1_COLOUR_BITS) as u8,
    })
}
