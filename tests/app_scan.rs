//! Scanning a band, from a recording and with a receiver that can be tuned.

mod support;

use num_complex::Complex;
use support::scratch::Scratch;
use support::tunable::Tunable;
use support::tx::coding::{Cell, MainCarrier};
use support::tx::{Carrier, Downlink, Modulator, Scene, Site};
use support::{assert_close, rng};
use tetra::app::scan::{Range, centres, scan};
use tetra::sdr::SampleFormat;
use tetra::sdr::capture::FileSink;

/// The station number `index` of a band, with everything about it different.
fn station(index: usize, hz: u64) -> Site {
    Site {
        cell: Cell {
            mcc: 901,
            mnc: 100 + index as u16,
            colour: index as u8 + 1,
        },
        main: MainCarrier::at(hz),
        location_area: 1000 + index as u16,
        first: 1000 * index + 13,
        traffic: [0; 4],
        encrypts: false,
        security: None,
    }
}

fn signal(site: &Site, slots: usize) -> Modulator {
    let mut random = rng(site.first as u64);
    Modulator::new(&Downlink::of_site(site, slots, &mut random).bits)
}

#[test]
fn a_band_of_five_megahertz_is_scanned_from_a_file() {
    const RATE: u32 = 6_000_000;
    const CENTRE: u64 = 392_500_000;
    const SECONDS: f64 = 2.3;
    let places = [
        390_212_500_u64,
        390_987_500,
        391_962_500,
        392_712_500,
        393_737_500,
        394_787_500,
    ];
    let slots = (SECONDS * 18_000.0 / 255.0) as usize + 1;
    let sites: Vec<_> = (0..6).map(|i| station(i, places[i])).collect();
    // Each on its own thread, because 14 million samples of six carriers take a while. All at 10 dB.
    let count = (SECONDS * f64::from(RATE)) as usize;
    let parts: Vec<Vec<Complex<f32>>> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|part| {
                let (sites, places) = (&sites, &places);
                scope.spawn(move || {
                    let mut scene = Scene::new(f64::from(RATE));
                    for index in (0..6).filter(|index| index % 3 == part) {
                        let offset = places[index] as f64 - CENTRE as f64;
                        let carrier = Carrier::new(signal(&sites[index], slots));
                        scene = scene.carrier(carrier.offset(offset).start(index as f64 * 31.0));
                    }
                    if part == 3 {
                        scene = scene.noise(10.0);
                    }
                    let mut out = vec![Complex::default(); count];
                    scene.stream().fill(&mut out);
                    out
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let samples: Vec<_> = (0..count)
        .map(|n| parts.iter().map(|part| part[n]).sum::<Complex<f32>>() * 0.02)
        .collect();
    let scratch = Scratch::new("scan");
    let path = scratch.path().join("band.cs16");
    let mut sink = FileSink::create(&path, SampleFormat::Cs16, RATE, CENTRE).unwrap();
    sink.write(&samples, 0).unwrap();
    sink.finish().unwrap();

    let info = tetra::app::receivers::parse_source(path.to_str().unwrap()).unwrap();
    let mut receiver = tetra::app::receivers::open_named(&info).unwrap();
    let range = Range {
        low_hz: 390_000_000,
        high_hz: 395_000_000,
    };
    let started = std::time::Instant::now();
    let survey = scan(receiver.source_mut(), range).unwrap();
    println!("{SECONDS} s of signal scanned in {:?}", started.elapsed());
    assert_eq!((survey.steps, survey.lost_samples), (1, 0));
    assert!(survey.unidentified.is_empty());
    assert_eq!(survey.stations.len(), 6);
    for (index, found) in survey.stations.iter().enumerate() {
        let site = &sites[index];
        assert_eq!(found.identity.mnc, site.cell.mnc);
        assert_eq!(found.identity.colour_code, site.cell.colour);
        assert_eq!(
            found.sysinfo.expect("SYSINFO").location_area,
            site.location_area
        );
        assert!(found.is_main);
        assert_eq!(survey.frequency_hz(found) as u64, places[index]);
        // Eb/N0 of 10 dB is a height of 13.
        assert_close(f64::from(found.strength_db), 13.0, 2.0);
        assert!(found.counts.share().unwrap() > 0.97, "{:?}", found.counts);
    }

    // What lies outside the range is left out.
    let mut receiver = tetra::app::receivers::open_named(&info).unwrap();
    let range = Range {
        low_hz: 391_500_000,
        high_hz: 393_000_000,
    };
    let survey = scan(receiver.source_mut(), range).unwrap();
    assert_eq!(survey.stations.len(), 2);
}

#[test]
fn a_wide_band_is_scanned_in_steps() {
    // One where two steps meet, one near each end, and two more in the first step, so that the
    // error of the receiver is known early.
    let places = [
        390_012_500,
        390_212_500,
        390_387_500,
        390_775_000,
        391_987_500,
    ];
    let stations = (0..5)
        .map(|i| (places[i], signal(&station(i, places[i]), 800)))
        .collect();
    let mut source = Tunable::new(stations).ppm(20.0);
    let range = Range {
        low_hz: 390_000_000,
        high_hz: 392_000_000,
    };
    let survey = scan(&mut source, range).unwrap();
    assert_eq!(survey.steps, source.tuned());
    assert_eq!(survey.steps, 3);
    let found: Vec<_> = survey
        .stations
        .iter()
        .map(|s| (survey.frequency_hz(s) as u64, s.identity.mnc))
        .collect();
    let expected: Vec<_> = (0..5).map(|i| (places[i], 100 + i as u16)).collect();
    assert_eq!(found, expected);
    assert!(survey.unidentified.is_empty());
    assert_close(survey.reference.ppm().expect("learnt"), -20.0, 0.5);
    println!("{:.1} s on the air", source.now() as f64 / 1e6);
    assert!(source.now() < 3 * 2_300_000);
}

#[test]
fn the_steps_cover_the_band() {
    let band = |low: u64, high: u64| Range {
        low_hz: low * 1_000,
        high_hz: high * 1_000,
    };
    for (range, usable) in [
        (band(380_000, 400_000), 1_920_000),
        (band(390_000, 392_000), 800_000),
        (band(410_000, 430_013), 8_000_000),
        (band(390_000, 390_100), 1_920_000),
        (band(390_000, 391_900), 1_920_000),
    ] {
        let centres = centres(range, usable).unwrap();
        let half = u64::from(usable) / 2;
        assert!(centres[0] - half <= range.low_hz, "{range:?} {centres:?}");
        assert!(centres.last().unwrap() + half >= range.high_hz, "{range:?}");
        // Every channel lies whole in one of the windows.
        for pair in centres.windows(2) {
            assert!(pair[1] - pair[0] + 25_000 <= u64::from(usable));
        }
    }
    assert!(centres(band(392_000, 390_000), 800_000).is_err());
    assert!(centres(band(390_000, 392_000), 40_000).is_err());
}

#[test]
fn an_empty_band_gives_an_empty_list() {
    let mut source = Tunable::new(Vec::new());
    let range = Range {
        low_hz: 390_000_000,
        high_hz: 390_500_000,
    };
    let survey = scan(&mut source, range).unwrap();
    assert!(survey.stations.is_empty() && survey.unidentified.is_empty());
    assert!(source.now() < 200_000, "nothing to wait for");
}
