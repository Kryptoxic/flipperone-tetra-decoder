// Ported from Rust-TETRA-Decoder 12780f6, tests/audio_wav.rs.
//! Black-box coverage of `audio::wav::WavRecorder` through its public API
//! only.
//!
//! `src/audio/wav.rs`'s own inline suite (14 tests) already covers this
//! ground extensively, including hand-picked amplitude/RMS figures. This
//! file is an independent black-box confirmation with its own scratch
//! directory (`support::scratch::Scratch`, since `wav.rs`'s own `ScratchDir` is
//! `pub(crate)` and unreachable from here), its own PCM generator, and one
//! genuinely new angle: raw-byte RIFF header inspection (not merely reading
//! back through `hound`, which would not catch a header field `hound`
//! itself doesn't surface) plus a multi-write streaming accumulation case.

mod support;

use support::scratch::Scratch;
use tetra::audio::wav::{ClipOutcome, SilentClipPolicy, WAV_SAMPLE_RATE, WavRecorder};

/// Deterministic xorshift32, independent of every other test file's copy.
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(seed | 1)
    }

    fn next_i16(&mut self) -> i16 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 & 0xFFFF) as i16
    }
}

// ---------------------------------------------------------------------------
// Raw-byte RIFF header inspection, not just a `hound` reread.
// ---------------------------------------------------------------------------

#[test]
fn wav_file_has_a_byte_exact_riff_header_for_8k_mono_16_bit() {
    let scratch = Scratch::new("wav_riff_header");
    let path = scratch.path().join("voice.wav");

    let mut rng = Rng::new(0xDEC0_DE01);
    let mut recorder = WavRecorder::create(&path, SilentClipPolicy::KeepAll).expect("recorder");
    let samples: Vec<i16> = (0..500).map(|_| rng.next_i16()).collect();
    recorder.write(&samples).expect("write");
    recorder.finish().expect("finish");

    let bytes = std::fs::read(&path).expect("read wav file");
    // Canonical 44-byte PCM WAV header.
    assert_eq!(&bytes[0..4], b"RIFF");
    let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    assert_eq!(riff_size as usize, bytes.len() - 8, "RIFF chunk size field");
    assert_eq!(&bytes[8..12], b"WAVE");
    assert_eq!(&bytes[12..16], b"fmt ");
    let fmt_size = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
    assert_eq!(fmt_size, 16, "canonical PCM fmt chunk is 16 bytes");
    let audio_format = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
    assert_eq!(audio_format, 1, "PCM integer format");
    let channels = u16::from_le_bytes(bytes[22..24].try_into().unwrap());
    assert_eq!(channels, 1, "mono");
    let sample_rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    assert_eq!(sample_rate, WAV_SAMPLE_RATE);
    assert_eq!(sample_rate, 8_000);
    let byte_rate = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
    assert_eq!(
        byte_rate,
        sample_rate * u32::from(channels) * 2,
        "byte rate"
    );
    let block_align = u16::from_le_bytes(bytes[32..34].try_into().unwrap());
    assert_eq!(block_align, channels * 2, "block align (16-bit mono)");
    let bits_per_sample = u16::from_le_bytes(bytes[34..36].try_into().unwrap());
    assert_eq!(bits_per_sample, 16);
    assert_eq!(&bytes[36..40], b"data");
    let data_size = u32::from_le_bytes(bytes[40..44].try_into().unwrap());
    assert_eq!(data_size as usize, samples.len() * 2, "data chunk size");

    // The PCM payload itself, byte for byte.
    let expected_payload: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    assert_eq!(&bytes[44..], &expected_payload[..]);
}

// ---------------------------------------------------------------------------
// Multi-write streaming accumulation.
// ---------------------------------------------------------------------------

#[test]
fn multiple_writes_accumulate_samples_and_peak_correctly() {
    let scratch = Scratch::new("wav_multi_write");
    let path = scratch.path().join("voice.wav");

    let mut recorder = WavRecorder::create(&path, SilentClipPolicy::KeepAll).expect("recorder");
    let block_a = [100i16; 50];
    let block_b = [-500i16; 50];
    let block_c = [0i16; 50];

    recorder.write(&block_a).expect("write a");
    assert_eq!(recorder.samples(), 50);
    recorder.write(&block_b).expect("write b");
    assert_eq!(recorder.samples(), 100);
    recorder.write(&block_c).expect("write c");
    assert_eq!(recorder.samples(), 150);

    let summary = recorder.finish().expect("finish");
    assert_eq!(summary.samples, 150);
    assert_eq!(summary.outcome, ClipOutcome::Saved);
    // Peak across all three writes is 500 (from block_b), not 100.
    assert!(
        (summary.peak - 500.0 / 32_768.0).abs() < 1e-6,
        "peak={}",
        summary.peak
    );

    let mut reader = hound::WavReader::open(&path).expect("reread");
    let read_samples: Vec<i16> = reader
        .samples::<i16>()
        .collect::<std::result::Result<Vec<_>, _>>()
        .expect("decode samples");
    let mut expected = block_a.to_vec();
    expected.extend_from_slice(&block_b);
    expected.extend_from_slice(&block_c);
    assert_eq!(read_samples, expected, "writes must concatenate in order");
}

// ---------------------------------------------------------------------------
// Silent-clip policy: DeleteSilent vs KeepAll, black-box confirmation.
// ---------------------------------------------------------------------------

#[test]
fn delete_silent_policy_removes_an_all_zero_recording() {
    let scratch = Scratch::new("wav_delete_silent");
    let path = scratch.path().join("silent.wav");

    let mut recorder =
        WavRecorder::create(&path, SilentClipPolicy::DeleteSilent).expect("recorder");
    recorder.write(&[0i16; 1000]).expect("write silence");
    let summary = recorder.finish().expect("finish");

    assert_eq!(summary.outcome, ClipOutcome::DeletedSilent);
    assert!(!summary.has_audio());
    assert!(!path.exists(), "silent recording must be deleted from disk");
}

#[test]
fn keep_all_policy_preserves_an_all_zero_recording() {
    let scratch = Scratch::new("wav_keep_all");
    let path = scratch.path().join("silent.wav");

    let mut recorder = WavRecorder::create(&path, SilentClipPolicy::KeepAll).expect("recorder");
    recorder.write(&[0i16; 1000]).expect("write silence");
    let summary = recorder.finish().expect("finish");

    assert_eq!(summary.outcome, ClipOutcome::Saved);
    assert!(!summary.has_audio());
    assert!(
        path.exists(),
        "KeepAll must preserve even an all-silent recording"
    );

    let bytes = std::fs::read(&path).expect("read");
    assert_eq!(bytes.len(), 44 + 2000, "44-byte header + 1000 i16 samples");
}

#[test]
fn a_single_audible_sample_among_silence_still_saves_under_delete_silent() {
    let scratch = Scratch::new("wav_one_loud_sample");
    let path = scratch.path().join("voice.wav");

    let mut recorder =
        WavRecorder::create(&path, SilentClipPolicy::DeleteSilent).expect("recorder");
    let mut block = vec![0i16; 2000];
    block[999] = -1; // the smallest possible non-zero magnitude
    recorder.write(&block).expect("write");
    let summary = recorder.finish().expect("finish");

    assert_eq!(summary.outcome, ClipOutcome::Saved);
    assert!(summary.has_audio());
    assert!(path.exists());
}
