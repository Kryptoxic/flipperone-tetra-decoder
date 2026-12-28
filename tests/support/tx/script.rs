//! A carrier that says what it is told to, when it is told to.

use std::collections::{BTreeMap, BTreeSet};

use rand_chacha::ChaCha8Rng;

use super::messages::block;
use super::network::{Downlink, Payload, Site};
use super::random_bits;
use super::speech::Pair;

/// The number of a slot: multiframes counted from 0, frames 1 to 18, timeslots 1 to 4.
pub const fn at(multiframe: usize, frame: usize, timeslot: usize) -> usize {
    multiframe * 72 + (frame - 1) * 4 + timeslot - 1
}

/// One carrier and what happens on it.
#[derive(Clone, Debug)]
pub struct Script {
    pub site: Site,
    /// Its frequency in Hz.
    pub hz: u64,
    /// From which slot on a timeslot, 1 to 4, has which usage marker.
    markers: Vec<(usize, usize, u8)>,
    payloads: BTreeMap<usize, Payload>,
    damaged: BTreeSet<usize>,
    /// What is said in all calls, from the beginning of each, again and again.
    speech: Vec<Pair>,
    /// Markers that carry on a call from elsewhere: the slot of the marker, and the first of the call.
    carried_on: BTreeMap<usize, usize>,
    /// From here on it sends nothing.
    off: Option<usize>,
}

impl Script {
    pub fn new(site: Site, hz: u64) -> Self {
        Self {
            site,
            hz,
            markers: Vec::new(),
            payloads: BTreeMap::new(),
            damaged: BTreeSet::new(),
            speech: Vec::new(),
            carried_on: BTreeMap::new(),
            off: None,
        }
    }

    /// From `slot` on its timeslot carries traffic with this marker, or none with 0.
    pub fn marker(&mut self, slot: usize, marker: u8) -> &mut Self {
        self.markers.push((slot, slot % 4 + 1, marker));
        self.markers.sort_unstable();
        self
    }

    /// The call with the marker set at `slot` began at `start`, perhaps on another carrier. What is said goes on.
    pub fn carry_on(&mut self, slot: usize, start: usize) -> &mut Self {
        self.carried_on.insert(slot, start);
        self
    }

    /// Sends these frames in all calls.
    pub fn speak(&mut self, frames: Vec<Pair>) -> &mut Self {
        self.speech = frames;
        self
    }

    /// The frames for a slot with traffic, and what steals half of it.
    fn spoken(&self, slot: usize) -> Option<Payload> {
        let said = self.payloads.get(&slot);
        let of_slot = |m: &&(usize, usize, u8)| m.0 <= slot && m.1 == slot % 4 + 1;
        let since = self.markers.iter().rfind(of_slot).map_or((0, 0, 0), |m| *m);
        if self.speech.is_empty() || since.2 == 0 || slot / 4 % 18 == 17 {
            return said.cloned();
        }
        // Seventeen slots in a multiframe.
        let count = |slot: usize| slot / 72 * 17 + (slot / 4 % 18).min(17);
        let start = self.carried_on.get(&since.0).unwrap_or(&since.0);
        let frames = &self.speech[(count(slot) - count(*start)) % self.speech.len()];
        match said {
            None => Some(Payload::Speech(frames.clone())),
            Some(Payload::Halves(first, None)) => {
                Some(Payload::HalfSpeech(first.clone(), frames[1].clone()))
            }
            other => other.cloned(),
        }
    }

    fn marker_at(&self, slot: usize) -> u8 {
        let before =
            |(from, timeslot, _): &&(usize, usize, u8)| *from <= slot && *timeslot == slot % 4 + 1;
        self.markers.iter().rfind(before).map_or(0, |m| m.2)
    }

    /// PDUs for one slot. Without traffic they get the full slot, with traffic half of it is
    /// stolen, and in frame 18 they get the first half.
    pub fn say(&mut self, slot: usize, pdus: &[Vec<u8>]) -> &mut Self {
        let payload = if slot / 4 % 18 == 17 || self.marker_at(slot) != 0 {
            Payload::Halves(block(pdus, 124), None)
        } else {
            Payload::Full(block(pdus, 268))
        };
        self.put(slot, payload)
    }

    /// Anything for one slot.
    pub fn put(&mut self, slot: usize, payload: Payload) -> &mut Self {
        let before = self.payloads.insert(slot, payload);
        assert!(before.is_none(), "slot {slot} is taken");
        self
    }

    /// The blocks of this slot arrive damaged.
    pub fn damage(&mut self, slot: usize) -> &mut Self {
        self.damaged.insert(slot);
        self
    }

    /// The carrier is switched off.
    pub fn switch_off(&mut self, slot: usize) -> &mut Self {
        self.off = Some(slot);
        self
    }

    /// Whether anything is sent in this slot.
    pub fn is_on(&self, slot: usize) -> bool {
        self.off.is_none_or(|off| slot < off)
    }

    /// The first `count` slots.
    pub fn downlink(&self, count: usize, rng: &mut ChaCha8Rng) -> Downlink {
        Downlink::of_slots(count, |slot| {
            let mut site = self.site;
            site.traffic = std::array::from_fn(|timeslot| self.marker_at(slot / 4 * 4 + timeslot));
            let (mut bits, content, blocks) =
                site.slot_with(site.first + slot, self.spoken(slot).as_ref(), rng);
            if self.damaged.contains(&slot) {
                // The two blocks, clause 9.4.4.2.1. The training sequence and the AACH remain.
                for range in [14..230, 282..498] {
                    let noise = random_bits(rng, range.len());
                    bits[range].copy_from_slice(&noise);
                }
            }
            (bits, content, blocks)
        })
    }
}
