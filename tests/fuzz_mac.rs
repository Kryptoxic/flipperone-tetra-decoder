//! Whatever comes off the air: a million blocks that make no sense, or no longer do.
//!
//! In a program of its own, because it counts memory.

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::RngCore;
use support::follow::moment;
use support::rng;
use support::tx::random_bits;
use support::tx::stories;
use tetra::decode::carrier::{CarrierDecoder, Heard};
use tetra::decode::session::{Event, Input, Session};
use tetra::lower_mac::downlink::{Channel, Identity};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: everything is passed on to the system's allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        // SAFETY: as the caller promised.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: as the caller promised.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static MEMORY: Counting = Counting;

/// Every signalling block of the stories, as the decoder hands them out.
fn templates() -> Vec<Heard> {
    let mut all = Vec::new();
    for story in stories::all() {
        for script in &story.carriers {
            let downlink = script.downlink(story.slots, &mut rng(3));
            let mut decoder = CarrierDecoder::new();
            for slot in 0..story.slots {
                let time = support::air::time_of(slot + 1_000);
                let burst = support::air::burst(downlink.slot(slot), time);
                decoder.decode(&burst, &mut |heard| {
                    let is_signalling = matches!(
                        heard.decoded.channel,
                        Channel::SchF | Channel::SchHd | Channel::Stch
                    );
                    if heard.time_known && is_signalling {
                        all.push(heard);
                    }
                });
            }
        }
    }
    // Most are empty. Of the others, everything.
    let is_empty = |heard: &Heard| {
        let bits = heard.decoded.block.type1_bits.as_deref().unwrap_or(&[]);
        bits.iter().filter(|&&bit| bit == 1).count() < 8
    };
    let mut spare = 50;
    all.retain(|heard| {
        !is_empty(heard) || {
            spare -= i32::from(spare > 0);
            spare > 0
        }
    });
    all
}

fn below(random: &mut ChaCha8Rng, limit: usize) -> usize {
    random.next_u32() as usize % limit
}

/// A block of a story, changed, or with nothing but noise in it.
fn garble(heard: &mut Heard, random: &mut ChaCha8Rng) {
    let Some(bits) = &mut heard.decoded.block.type1_bits else {
        return;
    };
    match below(random, 4) {
        0 => {
            let length = bits.len();
            *bits = random_bits(random, length);
        }
        1 => {
            // The header stays, and what follows does not.
            let from = below(random, bits.len());
            let noise = random_bits(random, bits.len() - from);
            bits[from..].copy_from_slice(&noise);
        }
        2 => {
            for _ in 0..=below(random, 6) {
                let index = below(random, bits.len());
                bits[index] ^= 1;
            }
        }
        // Lengths that no channel has.
        _ => bits.truncate(below(random, bits.len() + 1)),
    }
    heard.time.slot_number = below(random, 4) as u8 + 1;
    if below(random, 8) == 0 {
        heard.decoded.channel = [Channel::SchF, Channel::SchHd, Channel::Stch][below(random, 3)];
    }
}

/// Feeds `count` garbled blocks to a session. Returns how many events of each kind came out, but for
/// those about cells and carriers.
fn feed(
    count: usize,
    seed: u64,
    templates: &[Heard],
    passed: bool,
) -> BTreeMap<&'static str, usize> {
    let mut random = rng(seed);
    let mut session = Session::new();
    let mut kinds = BTreeMap::new();
    for index in 0..count {
        let at: Duration = moment(index);
        let carrier = below(&mut random, 4) as u32;
        if index % 10_000 == 0 {
            for carrier in 0..4 {
                let hz = 390_000_000.0 + f64::from(carrier) * 100_000.0;
                let _ = session.apply(at, Input::Carrier { carrier, hz });
            }
        }
        let mut heard = templates[below(&mut random, templates.len())].clone();
        garble(&mut heard, &mut random);
        heard.decoded.block.crc_ok = passed;
        let input = Input::Block {
            carrier,
            identity: Some(Identity {
                mcc: 901,
                mnc: 9999,
                colour_code: carrier as u8 / 2,
            }),
            heard: &heard,
        };
        for event in session.apply(at, input) {
            let kind = match event {
                Event::CallStarted(_) => "call started",
                Event::CallChanged(_) => "call changed",
                Event::Talker { .. } => "talker",
                Event::CallEnded { .. } => "call ended",
                Event::Message { .. } => "message",
                Event::Registration { .. } => "registration",
                Event::Slot { .. } => "slot",
                Event::Cell(_) | Event::CarrierFound { .. } | Event::CarrierLost { .. } => continue,
            };
            *kinds.entry(kind).or_insert(0) += 1;
        }
    }
    kinds
}

#[test]
fn a_million_blocks_do_no_harm() {
    let templates = templates();
    assert!(templates.len() > 100);
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let sums = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|seed| {
                let templates = &templates;
                scope.spawn(move || {
                    let passed = feed(260_000, seed, templates, true);
                    let failed = feed(260_000, seed + 100, templates, false);
                    (passed, failed)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().expect("no panic"))
            .collect::<Vec<_>>()
    });
    let peak = PEAK.load(Ordering::Relaxed) - before;
    println!("{sums:?}, at most {peak} octets");
    for (passed, failed) in sums {
        // The test has reached the depths: changed blocks still make every kind of event.
        for kind in [
            "call started",
            "call changed",
            "talker",
            "call ended",
            "message",
            "registration",
        ] {
            assert!(passed.contains_key(kind), "no {kind}: {passed:?}");
        }
        // What failed its check says nothing.
        assert!(failed.is_empty(), "{failed:?}");
    }
    // Four sessions at a time.
    assert!(peak < 16_000_000, "{peak}");
}
