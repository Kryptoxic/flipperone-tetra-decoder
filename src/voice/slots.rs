//! From slots to sound: what happens to stolen, damaged and missing ones.
//!
//! The speech decoder carries its state from frame to frame. It has to be told of every frame that should have been
//! there, or time and state would slip.

use super::channel::{self, ChannelDecoder, SLOT_BITS};
use super::program::{FRAME_SAMPLES, SpeechDecoder};
use crate::error::Result;
use crate::lower_mac::NDB_BLK_BITS;

/// Samples of a slot: 60 ms at 8 kHz.
pub const SLOT_SAMPLES: usize = 2 * FRAME_SAMPLES;

/// So many slots without speech in a row are filled with what the decoder makes up. Then there is
/// silence.
pub const MOST_CONCEALED: u32 = 5;

/// What came in a slot of a call. Soft values are positive for 0 and descrambled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot<'a> {
    /// 432 soft values: two frames.
    Full(&'a [i16]),
    /// The first half was stolen for signalling. 216 soft values: the second frame.
    Half(&'a [i16]),
    /// Both halves were stolen, or nothing was received.
    Missing,
}

/// What became of a frame of 30 ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Frame {
    /// It passed its check.
    Good,
    /// It was sent as speech and arrived damaged.
    Bad,
    /// It was not sent as speech, or not received at all.
    Lost,
}

/// 60 ms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sound {
    /// 8 kHz.
    pub pcm: [i16; SLOT_SAMPLES],
    /// The two frames in it.
    pub frames: [Frame; 2],
}

/// Decodes the slots of one call.
#[derive(Debug)]
pub struct SlotDecoder {
    channel: ChannelDecoder,
    speech: Box<dyn SpeechDecoder>,
    missing: u32,
}

impl SlotDecoder {
    /// For a new call, with a speech decoder that has not been used.
    #[must_use]
    pub fn new(speech: Box<dyn SpeechDecoder>) -> Self {
        Self {
            channel: ChannelDecoder::default(),
            speech,
            missing: 0,
        }
    }

    /// The next slot. Always gives 60 ms. A slot of the wrong length, or in which nothing is known of any bit,
    /// counts as missing.
    ///
    /// # Errors
    ///
    /// If the speech decoder fails. This one is of no use from then on.
    pub fn decode(&mut self, slot: Slot<'_>) -> Result<Sound> {
        let is_heard = |soft: &[i16]| soft.iter().any(|&value| value != 0);
        let decoded = match slot {
            Slot::Full(soft) if is_heard(soft) => match <&[i16; SLOT_BITS]>::try_from(soft) {
                Ok(soft) => Some((self.channel.full(soft)?, false)),
                Err(_) => None,
            },
            Slot::Half(soft) if is_heard(soft) => match <&[i16; NDB_BLK_BITS]>::try_from(soft) {
                Ok(soft) => Some(([channel::Frame::LOST, self.channel.half(soft)?], true)),
                Err(_) => None,
            },
            _ => None,
        };
        let Some((decoded, stolen)) = decoded else {
            return self.conceal();
        };
        self.missing = 0;
        let mut frames = decoded.map(|frame| match frame.is_good {
            true => Frame::Good,
            false => Frame::Bad,
        });
        if stolen {
            frames[0] = Frame::Lost;
        }
        Ok(Sound {
            pcm: self.synthesise(&decoded)?,
            frames,
        })
    }

    fn conceal(&mut self) -> Result<Sound> {
        self.missing = self.missing.saturating_add(1);
        // It has to go on even when nobody hears it.
        let mut pcm = self.synthesise(&[channel::Frame::LOST; 2])?;
        if self.missing > MOST_CONCEALED {
            pcm.fill(0);
        }
        Ok(Sound {
            pcm,
            frames: [Frame::Lost; 2],
        })
    }

    fn synthesise(&mut self, frames: &[channel::Frame; 2]) -> Result<[i16; SLOT_SAMPLES]> {
        let mut pcm = [0; SLOT_SAMPLES];
        let (halves, _) = pcm.as_chunks_mut::<FRAME_SAMPLES>();
        for (samples, frame) in halves.iter_mut().zip(frames) {
            *samples = self.speech.decode(frame)?;
        }
        Ok(pcm)
    }
}
