//! The parts that run for every block must not allocate. A binary of its own, because it replaces
//! the allocator, and with a single test, because other tests would be counted too.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};

use num_complex::Complex;
use tetra::dsp::channelise::{Channeliser, Piece};
use tetra::phy::afc::Afc;

struct Counting;

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

// SAFETY: everything is passed on to the system's allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: as promised by the caller.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: as promised by the caller.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: as promised by the caller.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

#[test]
fn splitting_and_frequency_control_do_not_allocate() {
    for rate in [
        2_048_000, 2_400_000, 2_500_000, 3_000_000, 4_000_000, 10_000_000,
    ] {
        let mut channeliser = Channeliser::new(rate).unwrap();
        let mut controls = Vec::new();
        for bin in 0..10 {
            controls.push((channeliser.add(50 * bin).unwrap(), Afc::new()));
        }
        let samples: Vec<Complex<f32>> = (0..rate / 100)
            .map(|n| Complex::new((n % 17) as f32, (n % 23) as f32))
            .collect();
        let mut power = Vec::with_capacity(rate as usize / 500);
        let mut moves = 0;
        let before = ALLOCATIONS.load(Ordering::Relaxed);
        for _ in 0..20 {
            let mut sink = |id, piece: Piece<'_>| {
                let (_, afc) = controls.iter_mut().find(|c| c.0 == id).unwrap();
                if let Piece::Samples(block) = piece {
                    for four in block.chunks(4) {
                        for sample in four {
                            std::hint::black_box(afc.correct(*sample));
                        }
                        // A signal 1 kHz off, so that it also moves.
                        afc.observe(Complex::from_polar(1.0, std::f32::consts::FRAC_PI_4 + 0.35));
                    }
                }
                let bins = afc.take_move();
                moves += i32::from(bins != 0);
                bins
            };
            channeliser.push(&samples, &mut sink);
            channeliser.gap(12_345, &mut sink);
            channeliser.take_spectrum(&mut power);
        }
        assert_eq!(ALLOCATIONS.load(Ordering::Relaxed) - before, 0, "at {rate}");
        assert!(
            moves > 0 && !power.is_empty(),
            "the test did not do what it should"
        );
    }
}
