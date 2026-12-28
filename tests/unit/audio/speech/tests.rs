// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/audio/speech/tests.rs.
use super::*;

const PITCH: usize = 64; // 125 Hz

/// A buzzy vowel: a pulse train through two resonances, plus codec-like noise.
fn vowel(length: usize, peak: f32) -> Vec<i16> {
    let mut noise = 1_u32;
    let mut out = vec![0.0_f32; length];
    for n in 2..length {
        noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let hiss = (noise >> 16) as f32 / 65_536.0 - 0.5;
        let pulse = if n % PITCH == 0 { 1.0 } else { 0.0 };
        out[n] = pulse + 0.05 * hiss + 1.6 * out[n - 1] - 0.81 * out[n - 2];
    }
    scaled(&out, peak)
}

/// White noise, whose spectrum is as bright as a fricative's.
fn fricative(length: usize, peak: f32) -> Vec<i16> {
    let mut noise = 7_u32;
    let mut last = 0.0;
    let out: Vec<f32> = (0..length)
        .map(|_| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = (noise >> 16) as f32 / 65_536.0 - 0.5;
            let y = x - 0.6 * last;
            last = x;
            y
        })
        .collect();
    scaled(&out, peak)
}

fn scaled(signal: &[f32], peak: f32) -> Vec<i16> {
    let max = signal.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
    signal
        .iter()
        .map(|x| (x / max * peak * 32_767.0) as i16)
        .collect()
}

fn enhance(pcm: &[i16], stages: SpeechProcessing) -> Vec<f32> {
    let mut out = Vec::new();
    SpeechEnhancer::new().process(pcm, stages, &mut out);
    assert_eq!(out.len(), 2 * pcm.len());
    out.iter().map(|&x| f32::from(x) / 32_768.0).collect()
}

fn rms(signal: &[f32]) -> f32 {
    (energy(signal) / signal.len() as f32).sqrt()
}

/// RMS of what lies at `hz` ± 20 Hz in 16 kHz audio.
fn tone_level(signal: &[f32], hz: f32) -> f32 {
    let mut total = 0.0;
    for step in -2..=2_i16 {
        let w = std::f32::consts::TAU * (hz + 10.0 * f32::from(step)) / 16_000.0;
        let (mut re, mut im) = (0.0, 0.0);
        for (n, x) in signal.iter().enumerate() {
            let (sin, cos) = (w * n as f32).sin_cos();
            re += x * cos;
            im += x * sin;
        }
        total += (re * re + im * im) / (signal.len() as f32).powi(2);
    }
    total.sqrt()
}

/// Mean level between `from` and `to` hertz.
fn band_level(signal: &[f32], from: u16, to: u16) -> f32 {
    let points: Vec<f32> = (from..to)
        .step_by(50)
        .map(|hz| tone_level(signal, f32::from(hz)))
        .collect();
    rms(&points)
}

fn only(set: impl FnOnce(&mut SpeechProcessing)) -> SpeechProcessing {
    let mut stages = SpeechProcessing::OFF;
    set(&mut stages);
    stages
}

#[test]
fn with_every_stage_off_speech_is_only_interpolated() {
    let pcm = vowel(8_000, 0.3);
    let out = enhance(&pcm, SpeechProcessing::OFF);
    // Every second sample is the decoder's own, after the filter's delay.
    let delay = FIR_TAPS / 2;
    for (n, &decoded) in pcm[..7_900].iter().enumerate() {
        let played = out[2 * n + delay] * 32_768.0;
        assert!((played - f32::from(decoded)).abs() <= 1.0, "sample {n}");
    }
    assert!(band_level(&out, 4_600, 7_000) < 0.003 * band_level(&out, 300, 3_000));
}

#[test]
fn clean_up_lowers_the_noise_between_harmonics() {
    let pcm = vowel(8_000, 0.3);
    let ratio = |stages| {
        let out = enhance(&pcm, stages);
        let settled = &out[4_000..];
        // Midway between the 8th to 11th harmonics of 125 Hz, against them.
        let between = [1_062.5, 1_187.5, 1_312.5].map(|hz| tone_level(settled, hz));
        let on = [1_000.0, 1_125.0, 1_250.0].map(|hz| tone_level(settled, hz));
        rms(&between) / rms(&on)
    };
    let raw = ratio(SpeechProcessing::OFF);
    let clean = ratio(only(|s| s.clean_up = true));
    assert!(clean < 0.8 * raw, "{clean} against {raw}");
}

#[test]
fn clean_up_keeps_the_loudness() {
    let pcm = vowel(8_000, 0.3);
    let raw = rms(&enhance(&pcm, SpeechProcessing::OFF));
    let clean = rms(&enhance(&pcm, only(|s| s.clean_up = true)));
    assert!((clean / raw - 1.0).abs() < 0.1, "{clean} against {raw}");
}

#[test]
fn quiet_and_loud_talkers_end_up_alike_without_clipping() {
    let stages = only(|s| s.level = true);
    // Within the 18 dB of gain there is: a quieter one would stay quieter.
    let quiet = enhance(&vowel(32_000, 0.1), stages);
    let loud = enhance(&vowel(32_000, 0.95), stages);
    let settled = |out: &[f32]| rms(&out[48_000..]);
    let difference = settled(&loud) / settled(&quiet);
    assert!((0.8..1.25).contains(&difference), "{difference}");
    assert!(loud.iter().all(|x| x.abs() < 0.95));
}

#[test]
fn a_pause_is_not_turned_up() {
    let mut pcm = vowel(16_000, 0.3);
    pcm.extend(fricative(16_000, 0.001));
    let raw = enhance(&pcm, SpeechProcessing::OFF);
    let level = enhance(&pcm, only(|s| s.level = true));
    let gain = |from: usize| rms(&level[from..from + 4_000]) / rms(&raw[from..from + 4_000]);
    assert!((gain(60_000) / gain(26_000) - 1.0).abs() < 0.3);
}

#[test]
fn upscaling_adds_a_high_band_that_follows_the_sound() {
    let stages = only(|s| s.extend = true);
    let share = |pcm: &[i16]| {
        let out = enhance(pcm, stages);
        band_level(&out[4_000..], 4_600, 6_800) / band_level(&out[4_000..], 2_500, 3_600)
    };
    let hiss = share(&fricative(8_000, 0.3));
    let voice = share(&vowel(8_000, 0.3));
    assert!((0.3..1.0).contains(&hiss), "fricative {hiss}");
    assert!(voice < 0.3 * hiss, "vowel {voice} against fricative {hiss}");
}

#[test]
fn upscaling_leaves_the_real_speech_alone() {
    let pcm = vowel(8_000, 0.3);
    let raw = enhance(&pcm, SpeechProcessing::OFF);
    let wide = enhance(&pcm, only(|s| s.extend = true));
    let difference: Vec<f32> = raw.iter().zip(&wide).map(|(a, b)| a - b).collect();
    assert!(band_level(&difference, 300, 3_500) < 0.01 * band_level(&raw, 300, 3_500));
}

#[test]
fn output_does_not_depend_on_how_whole_frames_are_grouped() {
    let pcm = vowel(4_800, 0.3);
    let mut whole = Vec::new();
    SpeechEnhancer::new().process(&pcm, SpeechProcessing::default(), &mut whole);
    let mut pieces = Vec::new();
    let mut enhancer = SpeechEnhancer::new();
    for block in pcm.chunks(240) {
        enhancer.process(block, SpeechProcessing::default(), &mut pieces);
    }
    assert_eq!(whole, pieces);
}

#[test]
fn a_reset_enhancer_is_as_new() {
    let pcm = vowel(960, 0.3);
    let mut enhancer = SpeechEnhancer::new();
    let mut first = Vec::new();
    enhancer.process(&pcm, SpeechProcessing::default(), &mut first);
    enhancer.process(
        &fricative(960, 0.9),
        SpeechProcessing::default(),
        &mut Vec::new(),
    );
    enhancer.reset();
    let mut again = Vec::new();
    enhancer.process(&pcm, SpeechProcessing::default(), &mut again);
    assert_eq!(first, again);
}

#[test]
fn hostile_input_stays_bounded_and_decays_to_silence() {
    let mut pcm: Vec<i16> = (0..4_001)
        .map(|n| if n % 2 == 0 { i16::MIN } else { i16::MAX })
        .collect();
    pcm.extend(vec![i16::MIN; 4_000]);
    pcm.extend(vec![0; 8_000]);
    let out = enhance(&pcm, SpeechProcessing::default());
    assert!(out[31_000..].iter().all(|&x| x == 0.0));
}
