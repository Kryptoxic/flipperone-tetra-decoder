//! Messages that are sent in pieces: EN 300 392-2 clauses 23.4.3.1 and 23.8.4.2.2.
//!
//! The pieces of a message follow each other in the same timeslot. They carry no address, so
//! whatever comes in that slot belongs to what was started there last.

use super::pdu::{Allocation, Carriage, EncryptionMode, Resource};

/// N.202, the longest message in bits: annex B.2.
pub const LONGEST: usize = 2_632;

/// N.203, so many slots of the channel without a piece end a message: annex B.2.
pub const PATIENCE: u32 = 4;

/// Why messages were given up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Discarded {
    /// Another one began in its place.
    pub replaced: u64,
    /// A block between its pieces was damaged.
    pub damaged: u64,
    /// No piece came for too long, or not in the other half of a stolen slot.
    pub late: u64,
    /// It grew too long.
    pub too_long: u64,
}

/// How it went so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// Messages that arrived whole.
    pub complete: u64,
    /// Messages that did not.
    pub discarded: Discarded,
    /// Pieces of messages whose beginning was not heard.
    pub orphans: u64,
}

/// A message under way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending<T> {
    /// What was in the header of its first piece.
    pub head: T,
    /// Applies to all pieces.
    pub encryption: EncryptionMode,
    /// The first allocation. The last piece can have one of its own.
    pub allocation: Option<Allocation>,
    /// The bits so far.
    pub bits: Vec<u8>,
    quiet_slots: u32,
}

impl<T> Pending<T> {
    /// A message without allocation.
    #[must_use]
    pub const fn plain(head: T, encryption: EncryptionMode, bits: Vec<u8>) -> Self {
        Self {
            head,
            encryption,
            allocation: None,
            bits,
            quiet_slots: 0,
        }
    }

    /// The first piece, or all of the message if it has only one.
    #[must_use]
    pub fn whole(head: T, resource: &Resource<'_>) -> Self {
        Self {
            allocation: resource.allocation,
            ..Self::plain(head, resource.encryption, resource.sdu.to_vec())
        }
    }
}

/// The messages under way on one carrier. For each timeslot one on the normal channel and one on
/// the stealing channel.
#[derive(Debug, Clone)]
pub struct Reassembly<T> {
    normal: [Option<Pending<T>>; 4],
    stolen: [Option<Pending<T>>; 4],
    /// A piece came in the current slot.
    fed: [bool; 4],
    tally: Tally,
}

impl<T> Default for Reassembly<T> {
    fn default() -> Self {
        Self {
            normal: [const { None }; 4],
            stolen: [const { None }; 4],
            fed: [false; 4],
            tally: Tally::default(),
        }
    }
}

impl<T> Reassembly<T> {
    fn place(&mut self, timeslot: u8, carriage: Carriage) -> &mut Option<Pending<T>> {
        let index = usize::from(timeslot.wrapping_sub(1) & 3);
        if carriage == Carriage::Stolen {
            &mut self.stolen[index]
        } else {
            self.fed[index] = true;
            &mut self.normal[index]
        }
    }

    /// A message begins.
    pub fn begin(&mut self, timeslot: u8, carriage: Carriage, first: &Resource<'_>, head: T) {
        let place = self.place(timeslot, carriage);
        let before = place.replace(Pending::whole(head, first));
        self.tally.discarded.replaced += u64::from(before.is_some());
    }

    /// The message goes on.
    pub fn extend(&mut self, timeslot: u8, carriage: Carriage, bits: &[u8]) {
        let place = self.place(timeslot, carriage);
        let Some(pending) = place else {
            self.tally.orphans += 1;
            return;
        };
        pending.quiet_slots = 0;
        if pending.bits.len() + bits.len() > LONGEST {
            *place = None;
            self.tally.discarded.too_long += 1;
        } else {
            pending.bits.extend_from_slice(bits);
        }
    }

    /// The encryption of the message under way, which its last piece shares.
    #[must_use]
    pub fn encryption(&self, timeslot: u8, carriage: Carriage) -> Option<EncryptionMode> {
        let index = usize::from(timeslot.wrapping_sub(1) & 3);
        let of = if carriage == Carriage::Stolen {
            &self.stolen
        } else {
            &self.normal
        };
        of[index].as_ref().map(|pending| pending.encryption)
    }

    /// The message ends with these bits. Returns it if it is whole.
    pub fn finish(&mut self, timeslot: u8, carriage: Carriage, bits: &[u8]) -> Option<Pending<T>> {
        self.extend(timeslot, carriage, bits);
        let done = self.place(timeslot, carriage).take()?;
        self.tally.complete += 1;
        Some(done)
    }

    /// A block of signalling was damaged. It may have been a piece.
    pub fn damaged(&mut self, timeslot: u8, carriage: Carriage) {
        let lost = self.place(timeslot, carriage).take().is_some();
        self.tally.discarded.damaged += u64::from(lost);
    }

    /// A slot is over: all its blocks were passed in.
    pub fn slot_over(&mut self, timeslot: u8) {
        let index = usize::from(timeslot.wrapping_sub(1) & 3);
        // On the stealing channel a message has to end in the second half of the same slot.
        if self.stolen[index].take().is_some() {
            self.tally.discarded.late += 1;
        }
        let fed = std::mem::take(&mut self.fed[index]);
        if let Some(pending) = &mut self.normal[index]
            && !fed
        {
            pending.quiet_slots += 1;
            if pending.quiet_slots >= PATIENCE {
                self.normal[index] = None;
                self.tally.discarded.late += 1;
            }
        }
    }

    /// The carrier was lost, and the count of slots with it.
    pub fn forget(&mut self) {
        let left = self.normal.iter_mut().chain(&mut self.stolen);
        let lost = left.filter_map(Option::take).count();
        self.tally.discarded.late += lost as u64;
    }

    /// How it went so far.
    #[must_use]
    pub const fn tally(&self) -> Tally {
        self.tally
    }
}
