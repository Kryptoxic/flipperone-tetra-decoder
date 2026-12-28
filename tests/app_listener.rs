//! From samples to identified cells: whole scenes, end to end.

mod support;

use num_complex::Complex;
use support::receive::wrong_bits;
use support::tx::coding::{Cell, MainCarrier};
use support::tx::{Carrier, Downlink, Modulator, Scene, Site};
use support::{assert_close, rng};
use tetra::app::listener::Listener;
use tetra::decode::carrier::Heard;
use tetra::decode::reference::Reference;
use tetra::dsp::detect::Found;
use tetra::phy::burst::TdmaTime;
use tetra::phy::frequency::Link;

const CENTRE: u64 = 390_500_000;

fn cell(mnc: u16, colour: u8) -> Cell {
    Cell {
        mcc: 901,
        mnc,
        colour,
    }
}

fn site(cell: Cell, main_hz: u64, first: usize) -> Site {
    Site {
        cell,
        main: MainCarrier::at(main_hz),
        location_area: 1042,
        first,
        traffic: [0, 0, 9, 0],
        encrypts: false,
        security: None,
    }
}

/// `count` slots of a site. The same every time.
fn sent(site: &Site, count: usize) -> Downlink {
    Downlink::of_site(site, count, &mut rng(site.first as u64 + 1))
}

/// They are received `hz` above the centre.
fn transmitter(site: &Site, hz: f64, count: usize) -> Carrier {
    let bits = sent(site, count).bits;
    Carrier::new(Modulator::new(&bits)).start(10.7).offset(hz)
}

fn at(hz: f64) -> Found {
    Found {
        offset_hz: hz,
        strength_db: 20.0,
        fit: 1.0,
    }
}

/// Pushes the samples in pieces of 20 ms.
fn hear(listener: &mut Listener, rate: u32, samples: &[Complex<f32>]) -> Vec<(usize, f64, Heard)> {
    let mut all = Vec::new();
    for piece in samples.chunks(rate as usize / 50) {
        listener.push(piece, 0, &mut |index, hz, heard| {
            all.push((index, hz, heard))
        });
    }
    all
}

#[test]
fn three_cells_in_one_capture_are_told_apart() {
    const RATE: u32 = 1_000_000;
    // The first two have the same network, main carrier and frequency plan. Only the colour code
    // differs, as with neighbours of one network, one of which is heard on another carrier.
    let sites = [
        site(cell(9999, 12), 390_212_500, 30),
        site(cell(9999, 13), 390_212_500, 1000),
        site(cell(20, 12), 390_812_500, 2222),
    ];
    let offsets = [-287_500.0, 62_500.0, 312_500.0];
    let mut scene = Scene::new(f64::from(RATE)).noise(12.0);
    for (site, hz) in sites.iter().zip(offsets) {
        scene = scene.carrier(transmitter(site, hz, 170));
    }
    let samples = scene.take(2.3);
    let mut listener = Listener::new(RATE, CENTRE, Reference::new()).unwrap();
    let look = RATE as usize / 10;
    hear(&mut listener, RATE, &samples[..look]);
    let found = listener.find();
    assert_eq!(found.len(), 3, "{found:?}");
    for one in &found {
        assert!(listener.add(one).unwrap());
        assert!(!listener.add(one).unwrap(), "twice the same");
    }
    let heard = hear(&mut listener, RATE, &samples[look..]);

    for (index, (site, hz)) in sites.iter().zip(offsets).enumerate() {
        let carrier = &listener.carriers()[index];
        let decoder = carrier.decoder();
        let identity = decoder.identity().expect("identified");
        assert_eq!(
            (identity.mcc, identity.mnc, identity.colour_code),
            (site.cell.mcc, site.cell.mnc, site.cell.colour)
        );
        let sysinfo = decoder.sysinfo().expect("SYSINFO");
        assert_eq!(sysinfo.location_area, 1042);
        let main = sysinfo.main_carrier.unwrap().frequency_hz(Link::Downlink);
        assert_eq!(
            main.unwrap() as u64,
            [390_212_500, 390_212_500, 390_812_500][index]
        );
        assert_close(listener.received_hz(carrier), CENTRE as f64 + hz, 100.0);
        assert_eq!(carrier.is_main(), index != 1);
        assert_eq!(decoder.disagreements(), (0, 0));
        assert!(
            decoder.counts().share().unwrap() > 0.99,
            "{:?}",
            decoder.counts()
        );

        // Every slot with a known time carries what was sent at that time.
        let sent = sent(site, 170);
        let hyperframe = (site.first / 4320) as u16;
        let mut times = Vec::new();
        for (_, _, block) in heard
            .iter()
            .filter(|(i, _, h)| *i == index && h.time_known && h.channel_name() != "AACH")
        {
            times.push(block.time);
            // The hyperframe comes a little later than the rest.
            let time = TdmaTime {
                hyperframe_number: hyperframe,
                ..block.time
            };
            let slot = time.slots_since(TdmaTime::start()).unwrap() as usize - site.first;
            let coded = &block.decoded.block;
            let is_right = sent.blocks[slot].iter().any(|one| {
                one.channel == block.channel_name()
                    && match &coded.type1_bits {
                        Some(bits) => *bits == one.bits,
                        None => wrong_bits(&coded.type4_bits.to_hard(), &one.bits) < 5,
                    }
            });
            assert!(is_right, "slot {slot}: {block:?}");
        }
        times.dedup();
        assert!(times.len() > 40, "{}", times.len());
        assert!(times.windows(2).all(|two| two[0].shifted(1) == two[1]
            || two[0].hyperframe_number != two[1].hyperframe_number));
        assert_eq!(times.last().unwrap().hyperframe_number, hyperframe);
    }
}

#[test]
fn a_second_carrier_of_the_cell_need_not_wait_for_its_bsch() {
    const RATE: u32 = 200_000;
    let main = site(cell(9999, 12), 390_500_000, 0);
    // The same cell on the next carrier but one, with the same slot count and no signal at first.
    let scene = Scene::new(f64::from(RATE))
        .noise(15.0)
        .carrier(transmitter(&main, 0.0, 400))
        .carrier(transmitter(&main, 50_000.0, 400));
    let samples = scene.take(5.0);
    let mut listener = Listener::new(RATE, CENTRE, Reference::new()).unwrap();
    listener.add(&at(0.0)).unwrap();
    listener.add(&at(50_000.0)).unwrap();
    let heard = hear(&mut listener, RATE, &samples);
    assert!(!listener.carriers()[1].is_main(), "50 kHz away");
    let last = |index| {
        let block = heard.iter().rev().find(|(i, _, _)| *i == index).unwrap();
        block.2.time
    };
    assert_eq!(last(0), last(1));
}

#[test]
fn the_clock_survives_a_fade_of_five_seconds() {
    const RATE: u32 = 72_000;
    let site = site(cell(9999, 12), CENTRE, 4320 + 100);
    let slots = 800;
    let clean = Scene::new(f64::from(RATE)).carrier(transmitter(&site, 300.0, slots));
    let noise = Scene::new(f64::from(RATE)).noise(15.0);
    let seconds = 11.0;
    let (from, until) = (3 * RATE as usize, 8 * RATE as usize);
    let samples: Vec<_> = clean
        .take(seconds)
        .into_iter()
        .zip(noise.take(seconds))
        .enumerate()
        .map(|(n, (signal, noise))| {
            let there = !(from..until).contains(&n);
            noise + signal * f32::from(u8::from(there))
        })
        .collect();
    let mut listener = Listener::new(RATE, CENTRE, Reference::new()).unwrap();
    listener.add(&at(0.0)).unwrap();
    hear(&mut listener, RATE, &samples[..until]);
    assert!(!listener.carriers()[0].is_locked(), "the fade is real");
    // Half a second of signal. The time is known before any new BSCH, which is a second away at
    // worst.
    let heard = hear(&mut listener, RATE, &samples[until..]);
    let first = &heard.first().expect("found again").2;
    assert!(first.time_known);
    let mut checked = 0;
    for (_, _, block) in &heard {
        assert!(block.time_known);
        let speech = block.time.slot_number == 3 && block.time.frame_number != 18;
        if block.channel_name() != "AACH" {
            assert_eq!(block.channel_name() == "TCH", speech, "{:?}", block.time);
            checked += 1;
        }
    }
    assert!(checked > 100, "{checked}");
    assert_eq!(listener.carriers()[0].decoder().disagreements(), (0, 0));
}

/// A receiver whose crystal is `ppm` too fast listens to a carrier at `hz` that names `main_hz`.
fn learn(ppm: f64, hz: u64, main_hz: u64) -> (Reference, bool) {
    const RATE: u32 = 72_000;
    let site = site(cell(9999, 12), main_hz, 0);
    // Its synthesiser is off as much as its sampler.
    let offset = hz as f64 - CENTRE as f64 * (1.0 + ppm * 1e-6);
    let bin = (offset / 500.0).round() * 500.0;
    let samples = Scene::new(f64::from(RATE))
        .noise(15.0)
        .clock(ppm)
        .carrier(transmitter(&site, offset, 330))
        .take(4.5);
    let mut listener = Listener::new(RATE, CENTRE, Reference::new()).unwrap();
    listener.add(&at(bin)).unwrap();
    hear(&mut listener, RATE, &samples);
    let carrier = &listener.carriers()[0];
    assert!(carrier.decoder().sysinfo().is_some(), "{ppm} ppm, {hz} Hz");
    (listener.reference(), carrier.is_main())
}

#[test]
fn the_receivers_error_is_learnt_from_the_main_carrier_only() {
    for ppm in [0.0, 25.0, -40.0] {
        let (reference, is_main) = learn(ppm, CENTRE, CENTRE);
        assert!(is_main);
        let learnt = reference.ppm().expect("learnt");
        println!("{ppm} ppm: learnt {learnt:.2}");
        assert_close(learnt, -ppm, 0.5);
    }
    // The neighbours of the main carrier. 64 ppm away, so the size alone would not give them away.
    for main in [CENTRE - 25_000, CENTRE + 25_000] {
        for ppm in [0.0, 15.0, -15.0] {
            let (reference, is_main) = learn(ppm, CENTRE, main);
            assert_eq!((reference.ppm(), is_main), (None, false), "{main} {ppm}");
        }
    }
}
