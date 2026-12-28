//! A made-up speech decoder. The real one is not in the repository, see `src/voice/program.rs`.
//!
//! A frame becomes a tone that depends on each of its bits, and that goes on from the frame before. A mistake in what
//! is decoded, or in which order, is therefore a different sound. The demo plays with it too.

use tetra::error::Result;
use tetra::voice::channel::{FRAME_BITS, Frame};
use tetra::voice::program::{FRAME_SAMPLES, Source, SpeechDecoder};

/// Remembers where the wave was.
#[derive(Debug, Default)]
pub struct Tones {
    word: u16,
    phase: f64,
}

/// The frame of a tone: its pitch in steps of 5 Hz from 200 Hz.
pub fn tone(pitch: u8) -> Vec<u8> {
    let mut bits = vec![0; FRAME_BITS];
    for (index, bit) in bits.iter_mut().enumerate().take(8) {
        *bit = pitch >> index & 1;
    }
    bits
}

/// The decoder for a program or a test.
pub fn source() -> Source {
    Source::new(|| Ok(Box::new(Tones::default())))
}

impl SpeechDecoder for Tones {
    fn decode(&mut self, frame: &Frame) -> Result<[i16; FRAME_SAMPLES]> {
        if frame.is_good {
            self.word = 0;
            for (index, bit) in frame.bits.iter().enumerate() {
                self.word ^= u16::from(*bit) << (index % 16);
            }
        }
        let [loudness, pitch] = self.word.to_be_bytes();
        let step = (200.0 + 5.0 * f64::from(pitch)) / 8_000.0;
        let height = 6_000.0 + 40.0 * f64::from(loudness);
        Ok(std::array::from_fn(|_| {
            self.phase = (self.phase + step).fract();
            (height * (self.phase * std::f64::consts::TAU).sin()) as i16
        }))
    }
}
