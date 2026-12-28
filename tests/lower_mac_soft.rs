//! What soft decisions gain, from the signal to the block check, and what noise gets past it.

mod support;

use std::thread;

use support::air::{burst, time_of};
use support::receive::receive;
use support::rng;
use support::tx::coding::{Cell, MainCarrier};
use support::tx::{Carrier, Downlink as Sent, Fading, Modulator, Scene, Site, random_bits};
use tetra::lower_mac::channels::LowerMacDecoder;
use tetra::lower_mac::downlink::{Channel, Downlink};
use tetra::lower_mac::{Bits, BlockType, SOFT_ONE, SOFT_ZERO};

const SITE: Site = Site {
    cell: Cell {
        mcc: 901,
        mnc: 9999,
        colour: 12,
    },
    main: MainCarrier {
        band: 3,
        carrier: 3608,
        offset: 3,
    },
    location_area: 1042,
    first: 0,
    traffic: [0; 4],
    encrypts: false,
    security: None,
};

/// The shares of SCH/F blocks that fail, of AACHs that are refused, and of AACHs that are taken for
/// something that was not sent. For hard and for soft decisions.
fn failures(ebn0: f64, fading: Option<Fading>, slots: usize, seed: u64) -> [[f64; 3]; 2] {
    let mut random = rng(seed);
    let sent = Sent::of_site(&SITE, slots, &mut random);
    let mut carrier = Carrier::new(Modulator::new(&sent.bits)).start(20.2);
    if let Some(fading) = fading {
        carrier = carrier.fading(fading);
    }
    let scene = Scene::new(72_000.0).carrier(carrier).noise(ebn0).seed(seed);
    let got = receive(
        scene.stream(),
        72_000,
        0.0,
        (slots - 1) as f64 * 255.0 / 18_000.0,
    );

    let introduction = burst(&SITE.slot(71, &mut random).0, time_of(71));
    let result = [false, true].map(|soft| {
        let mut downlink = Downlink::new();
        downlink.decode(&introduction, introduction.time, true);
        let mut slots = 0_usize;
        let mut counts = [0_usize; 3];
        for received in &got.bursts {
            slots += 1;
            let mut received = received.clone();
            if !soft {
                for value in &mut received.soft {
                    *value = if *value < 0 { SOFT_ONE } else { SOFT_ZERO };
                }
            }
            // The frame is not known here, so the check alone tells signalling from traffic.
            for block in downlink.decode(&received, received.time, false) {
                match block.channel {
                    // Unknown is a full slot whose damaged AACH claimed traffic.
                    Channel::SchF | Channel::Unknown => {
                        counts[0] += usize::from(!block.block.crc_ok);
                    }
                    Channel::Aach => match &block.block.type1_bits {
                        None => counts[1] += 1,
                        // Header 0, or header 3 with "unallocated".
                        Some(bits) => {
                            let right = bits[0] == bits[1] && bits[2..].iter().all(|b| *b == 0);
                            counts[2] += usize::from(!right);
                        }
                    },
                    _ => {}
                }
            }
        }
        counts.map(|count| count as f64 / slots as f64)
    });
    let [hard, soft] = result.map(|shares| shares.map(|share| 100.0 * share));
    println!(
        "{ebn0:>4} dB{}: SCH/F fails {:6.2} % hard, {:6.2} % soft; AACH refused {:5.2} %, {:5.2} %, wrong {:5.3} %, {:5.3} %",
        if fading.is_some() { ", TU50" } else { "" },
        hard[0],
        soft[0],
        hard[1],
        soft[1],
        hard[2],
        soft[2],
    );
    result
}

#[test]
fn soft_decisions_are_used_and_gain() {
    let [hard, soft] = failures(5.0, None, 300, 1);
    assert!(soft[0] < hard[0] / 3.0, "{soft:?} {hard:?}");
}

#[test]
#[ignore = "long: run by tools/check/run.sh --full"]
fn the_gain_of_soft_decisions_for_whole_blocks() {
    thread::scope(|scope| {
        for ebn0 in [3.0, 4.0, 5.0, 6.0, 7.0, 8.0] {
            scope.spawn(move || failures(ebn0, None, 4_000, 2));
        }
    });
    thread::scope(|scope| {
        for ebn0 in [8.0, 10.0, 12.0, 14.0, 16.0, 18.0] {
            scope.spawn(move || failures(ebn0, Some(Fading::TU50), 8_000, 3));
        }
    });
}

#[test]
fn noise_passes_the_block_check_one_time_in_65536() {
    const EACH: usize = 100_000;
    let passed: usize = thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|seed| {
                scope.spawn(move || {
                    let mut decoder = LowerMacDecoder::new();
                    decoder.set_network_identity(901, 9999, 12);
                    let mut random = rng(100 + seed);
                    (0..EACH)
                        .filter(|_| {
                            let bits = random_bits(&mut random, 216 * 4);
                            // Of random sign and size.
                            let soft = bits
                                .chunks(4)
                                .map(|b| {
                                    let size = i16::from(b[1] * 4 + b[2] * 2 + b[3]) * 16 + 10;
                                    if b[0] == 1 { -size } else { size }
                                })
                                .collect();
                            decoder
                                .decode_block(BlockType::Ndb, &Bits::Soft(soft), None)
                                .crc_ok
                        })
                        .count()
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).sum()
    });
    println!("{passed} of {} blocks of noise passed", 4 * EACH);
    // 6.1 are expected. More than 15 happen once in a thousand times, and the seeds are fixed.
    assert!(passed <= 15, "{passed}");
}

#[test]
fn a_block_of_which_nothing_was_received_does_not_pass() {
    let mut decoder = LowerMacDecoder::new();
    decoder.set_network_identity(901, 9999, 12);
    for kind in BlockType::ALL {
        let nothing = Bits::Soft(vec![0; kind.params().type345_bits]);
        assert!(
            !decoder.decode_block(kind, &nothing, None).crc_ok,
            "{kind:?}"
        );
    }
}
