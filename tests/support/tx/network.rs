//! A stream of slots as a cell sends them: with payloads that can be told apart, or with the
//! broadcasts that identify the cell. What a cell says to its terminals is in [`super::script`].

use rand_chacha::ChaCha8Rng;

use super::burst::{NormalSequence, normal_burst, sync_burst};
use super::coding::{Cell, MainCarrier, null_pdu, scramble, sync_block, sync_pdu, sysinfo_pdu};
use super::messages::pack;
use super::random_bits;
use super::speech::{FRAME, Pair, full_slot, half_slot};

/// Bits at the start of each slot's first block that hold the number of the slot.
pub const LABEL_BITS: usize = 32;

/// What was sent in one slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotContent {
    /// A synchronisation burst.
    Sync,
    /// A normal burst.
    Normal(NormalSequence),
}

/// Slots sent one after the other, without a pause.
#[derive(Clone, Debug)]
pub struct Downlink {
    /// All bits.
    pub bits: Vec<u8>,
    /// What each slot is.
    pub slots: Vec<SlotContent>,
    /// The blocks in each slot before coding, those of a [`Site`] only.
    pub blocks: Vec<Vec<Sent>>,
}

/// One block of a slot, before coding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    /// The logical channel's name in the standard.
    pub channel: &'static str,
    /// Its bits. Of traffic, those on air before scrambling.
    pub bits: Vec<u8>,
}

/// One carrier of a cell.
#[derive(Clone, Copy, Debug)]
pub struct Site {
    /// Who.
    pub cell: Cell,
    /// Where the main carrier is, which may be another one.
    pub main: MainCarrier,
    /// Location area.
    pub location_area: u16,
    /// Slots since the network's count began. 72 slots are a multiframe, 4320 a hyperframe.
    pub first: usize,
    /// The usage marker of each timeslot that carries speech, 4 to 63. 0: control or nothing.
    pub traffic: [u8; 4],
    /// Whether it says that it can encrypt.
    pub encrypts: bool,
    /// What it says about its keys, as the eight bits of EN 300 392-7 table A.104.
    pub security: Option<u8>,
}

/// What to send in a slot in place of nothing or speech.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    /// 268 bits on a full slot.
    Full(Vec<u8>),
    /// 124 bits on the first half. With traffic it is stolen, and so is the second half if there
    /// are bits for it.
    Halves(Vec<u8>, Option<Vec<u8>>),
    /// Two frames of speech. Without it, traffic is random frames, coded as speech is.
    Speech(Pair),
    /// 124 bits on the first half, and one frame of speech on the second.
    HalfSpeech(Vec<u8>, Vec<u8>),
}

impl Site {
    /// One slot of this carrier, `slot` counted as [`Site::first`].
    pub fn slot(&self, slot: usize, rng: &mut ChaCha8Rng) -> (Vec<u8>, SlotContent, Vec<Sent>) {
        self.slot_with(slot, None, rng)
    }

    /// One slot with something in it.
    pub fn slot_with(
        &self,
        slot: usize,
        payload: Option<&Payload>,
        rng: &mut ChaCha8Rng,
    ) -> (Vec<u8>, SlotContent, Vec<Sent>) {
        let timeslot = slot % 4 + 1;
        let frame = slot / 4 % 18 + 1;
        let multiframe = slot / 72 % 60 + 1;
        let hyperframe = (slot / 4320) as u16;
        let marker = self.traffic[timeslot - 1];
        let cell = self.cell;
        let mut null = |len: usize| null_pdu(&random_bits(rng, len - 16));
        let sent = |channel, bits: &[u8]| Sent {
            channel,
            bits: bits.to_vec(),
        };
        let first_half = match payload {
            Some(Payload::Halves(first, _) | Payload::HalfSpeech(first, _)) => first.clone(),
            _ => null(124),
        };
        if frame == 18 && (multiframe + timeslot) % 4 == 3 {
            let (sync, half) = (sync_pdu(cell, timeslot, frame, multiframe), first_half);
            let burst = sync_burst(
                &sync_block(&sync),
                &cell.access_assign(0, 0, 0),
                &cell.half_slot(&half),
            );
            let blocks = vec![sent("BSCH", &sync), sent("SCH/HD", &half)];
            return (burst, SlotContent::Sync, blocks);
        }
        if frame == 18 {
            // In this frame the marker says whose the timeslot remains, not what is in it.
            let access = match marker {
                0 => cell.access_assign(0, 0, 0),
                marker => cell.access_assign(3, marker, 0),
            };
            let first = first_half;
            let (name, second) = if (multiframe + timeslot) % 4 == 1 {
                ("BNCH", {
                    let mut pdu = sysinfo_pdu(self.main, self.location_area, hyperframe);
                    // The eleventh of the twelve services: table 18.26.
                    pdu[122] = u8::from(self.encrypts);
                    if let Some(security) = self.security {
                        // The optional field is the one of tables 21.67 and 21.68: which one, the
                        // information itself, and nothing in the rest.
                        let field = [(3, 2), (u64::from(security), 8), (0, 12)];
                        pdu[60..82].copy_from_slice(&pack(&field));
                    }
                    pdu
                })
            } else {
                ("SCH/HD", null(124))
            };
            let burst = normal_burst(
                &cell.half_slot(&first),
                &access,
                NormalSequence::Two,
                &cell.half_slot(&second),
            );
            let blocks = vec![sent("SCH/HD", &first), sent(name, &second)];
            return (burst, SlotContent::Normal(NormalSequence::Two), blocks);
        }
        let stolen = match payload {
            Some(Payload::Halves(first, second)) => Some((first, second.as_ref(), None)),
            Some(Payload::HalfSpeech(first, frame)) => Some((first, None, Some(frame.clone()))),
            _ => None,
        };
        if let Some((first, second, frame)) = stolen {
            let access = match (marker, timeslot) {
                (0, 1) => cell.access_assign(0, 0, 0),
                _ => cell.access_assign(3, marker, marker),
            };
            let name = if marker == 0 { "SCH/HD" } else { "STCH" };
            let mut blocks = vec![sent(name, first)];
            let coded = match second {
                Some(second) => {
                    blocks.push(sent(name, second));
                    cell.half_slot(second)
                }
                None if marker == 0 => cell.half_slot(&null(124)),
                None => {
                    let frame = frame.unwrap_or_else(|| random_bits(rng, FRAME));
                    scramble(&half_slot(&frame), &cell.extended_colour_code())
                }
            };
            let burst = normal_burst(&cell.half_slot(first), &access, NormalSequence::Two, &coded);
            return (burst, SlotContent::Normal(NormalSequence::Two), blocks);
        }
        let (channel, access, bits, coded) = if marker == 0 {
            // Common control in timeslot 1, the others not in use.
            let access = match timeslot {
                1 => cell.access_assign(0, 0, 0),
                _ => cell.access_assign(3, 0, 0),
            };
            let bits = match payload {
                Some(Payload::Full(bits)) => bits.clone(),
                _ => null(268),
            };
            let coded = cell.full_slot(&bits);
            ("SCH/F", access, bits, coded)
        } else {
            let bits = match payload {
                Some(Payload::Speech(frames)) => full_slot(frames),
                _ => full_slot(&[random_bits(rng, FRAME), random_bits(rng, FRAME)]),
            };
            let coded = scramble(&bits, &cell.extended_colour_code());
            ("TCH", cell.access_assign(3, marker, marker), bits, coded)
        };
        let burst = normal_burst(&coded[..216], &access, NormalSequence::One, &coded[216..]);
        let blocks = vec![sent(channel, &bits)];
        (burst, SlotContent::Normal(NormalSequence::One), blocks)
    }
}

impl Downlink {
    /// `count` slots, the first being timeslot 1 of frame 1 of multiframe 1. Synchronisation
    /// bursts are where table 9.27 puts the BSCH: frame 18, where (multiframe + timeslot) mod 4
    /// is 3. All other slots are normal bursts with either training sequence.
    pub fn new(count: usize, rng: &mut ChaCha8Rng) -> Self {
        Self::starting_at(0, count, rng)
    }

    /// As [`Downlink::new`], beginning `first` slots later. Labels still count from 0.
    pub fn starting_at(first: usize, count: usize, rng: &mut ChaCha8Rng) -> Self {
        Self::build(first, count, rng)
    }

    /// `count` slots of a carrier of a cell.
    pub fn of_site(site: &Site, count: usize, rng: &mut ChaCha8Rng) -> Self {
        Self::of_slots(count, |slot| site.slot(site.first + slot, rng))
    }

    /// `count` slots from wherever.
    pub fn of_slots(
        count: usize,
        mut next: impl FnMut(usize) -> (Vec<u8>, SlotContent, Vec<Sent>),
    ) -> Self {
        let mut all = Self {
            bits: Vec::with_capacity(count * super::burst::SLOT_BITS),
            slots: Vec::with_capacity(count),
            blocks: Vec::with_capacity(count),
        };
        for slot in 0..count {
            let (burst, content, blocks) = next(slot);
            all.bits.extend(burst);
            all.slots.push(content);
            all.blocks.push(blocks);
        }
        all
    }

    fn build(first: usize, count: usize, rng: &mut ChaCha8Rng) -> Self {
        let mut bits = Vec::with_capacity(count * super::burst::SLOT_BITS);
        let mut slots = Vec::with_capacity(count);
        for label in 0..count {
            let slot = first + label;
            let timeslot = slot % 4 + 1;
            let frame = slot / 4 % 18 + 1;
            let multiframe = slot / 72 % 60 + 1;
            let content = if frame == 18 && (multiframe + timeslot) % 4 == 3 {
                SlotContent::Sync
            } else if random_bits(rng, 1)[0] == 0 {
                SlotContent::Normal(NormalSequence::One)
            } else {
                SlotContent::Normal(NormalSequence::Two)
            };
            let mut labelled = |len: usize| {
                let mut block = random_bits(rng, len);
                for (i, bit) in block[..LABEL_BITS].iter_mut().enumerate() {
                    *bit = (label >> (LABEL_BITS - 1 - i) & 1) as u8;
                }
                block
            };
            let burst = match content {
                SlotContent::Sync => {
                    let block = labelled(120);
                    sync_burst(&block, &random_bits(rng, 30), &random_bits(rng, 216))
                }
                SlotContent::Normal(sequence) => {
                    let block = labelled(216);
                    let broadcast = random_bits(rng, 30);
                    normal_burst(&block, &broadcast, sequence, &random_bits(rng, 216))
                }
            };
            bits.extend(burst);
            slots.push(content);
        }
        Self {
            bits,
            slots,
            blocks: Vec::new(),
        }
    }

    /// The bits sent in slot `index`.
    pub fn slot(&self, index: usize) -> &[u8] {
        &self.bits[index * super::burst::SLOT_BITS..][..super::burst::SLOT_BITS]
    }
}

/// Reads the number of a slot back from its bits.
pub fn label(content: SlotContent, bits: &[u8]) -> usize {
    // Block 1 begins at bit 15 of a normal burst, the synchronisation block at bit 95.
    let start = match content {
        SlotContent::Sync => 94,
        SlotContent::Normal(_) => 14,
    };
    bits[start..start + LABEL_BITS]
        .iter()
        .fold(0, |value, bit| value << 1 | usize::from(*bit))
}
