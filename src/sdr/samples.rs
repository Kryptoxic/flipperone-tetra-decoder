// Ported from Rust-TETRA-Decoder 12780f6, src/sdr/samples.rs.
//! IQ sample-format conversion and normalization.
//!
//! Every SDR backend delivers a different native sample format; the rest of the
//! application (`dsp`, `phy`, …) only ever sees `Complex<f32>` normalized to the
//! nominal range `[-1.0, 1.0]`. This module owns that conversion so file replay
//! and hardware backends share exactly one code path — and one set of unit
//! tests.
//!
//! # Layout
//!
//! All formats are **interleaved** `I, Q, I, Q, …` (one complex sample is two
//! consecutive scalars, in-phase first) and, for the multi-byte formats,
//! **little-endian**. This matches librtlsdr, libairspy, SoapySDR's `CS16`/
//! `CF32` stream formats, and the `.cs8`/`.cs16`/`.cf32` files the Python
//! original writes.
//!
//! # Scaling
//!
//! | Format | Native range | Formula | Resulting range |
//! |--------|--------------|---------|-----------------|
//! | [`Cu8`](crate::sdr::SampleFormat::Cu8)  | `0..=255`             | `(x - 127.5) / 127.5` | `[-1.0, 1.0]` (exact at both ends) |
//! | [`Cs8`](crate::sdr::SampleFormat::Cs8)  | `-128..=127`          | `x / 128.0`           | `[-1.0, 0.9921875]` |
//! | [`Cs16`](crate::sdr::SampleFormat::Cs16)| `-32768..=32767`      | `x / 32768.0`         | `[-1.0, 0.999969…]` |
//! | [`Cf32`](crate::sdr::SampleFormat::Cf32)| already normalized    | identity              | producer-defined |
//!
//! Two deliberate conventions, both documented because they differ:
//!
//! * **`Cu8` uses the 127.5 offset/scale**, not `128.0`. This is bit-for-bit
//!   what `pyrtlsdr`'s `read_samples()` does in the Python original
//!   (`tetraear/signal/capture.py`), so RTL-SDR amplitudes in this port match
//!   the reference implementation's and captured golden vectors stay valid.
//! * **Signed formats use a power-of-two divisor** (Q7 / Q15 full scale).
//!   That keeps the scale factor exactly representable in binary floating point
//!   (so the conversion is a single exact multiply, no rounding bias) and keeps
//!   the result inside `[-1.0, 1.0]` without a clamp in the hot loop — `-128`
//!   maps to exactly `-1.0` rather than overflowing it, which a `/127.0` scale
//!   would do.
//!
//! [`Cf32`](crate::sdr::SampleFormat::Cf32) is passed through untouched: it is
//! defined as *already* normalized, and clamping would silently corrupt a
//! deliberately over-unity test vector. Producers of `cf32` are responsible for
//! their own scaling.
//!
//! # Partial samples
//!
//! The byte-oriented entry point [`bytes_to_complex`] converts whole samples
//! only; a trailing partial sample (fewer than
//! [`SampleFormat::bytes_per_sample`](crate::sdr::SampleFormat::bytes_per_sample)
//! bytes) is **not** consumed and not reported. Callers that read from a stream
//! must carry those bytes over to the next buffer — see
//! [`bytes_consumed`](fn.bytes_consumed.html).

use num_complex::Complex;

use crate::sdr::SampleFormat;

/// DC offset subtracted from unsigned 8-bit samples before scaling.
///
/// Mid-scale of an unsigned 8-bit ADC lies *between* 127 and 128; using the
/// half-integer midpoint keeps the conversion symmetric about zero.
pub const CU8_OFFSET: f32 = 127.5;

/// Reciprocal full-scale factor for [`SampleFormat::Cu8`] (`1.0 / 127.5`).
pub const CU8_SCALE: f32 = 1.0 / CU8_OFFSET;

/// Reciprocal full-scale factor for [`SampleFormat::Cs8`] (`1.0 / 128.0`, Q7).
pub const CS8_SCALE: f32 = 1.0 / 128.0;

/// Reciprocal full-scale factor for [`SampleFormat::Cs16`] (`1.0 / 32768.0`, Q15).
pub const CS16_SCALE: f32 = 1.0 / 32768.0;

/// Number of bytes [`bytes_to_complex`] consumed to produce `samples` samples.
///
/// Convenience for stream readers that must retain a trailing partial sample:
/// `let used = bytes_consumed(format, n); buf.copy_within(used.., 0);`
#[must_use]
pub const fn bytes_consumed(format: SampleFormat, samples: usize) -> usize {
    samples * format.bytes_per_sample()
}

/// Convert a raw byte buffer in `format` into normalized `Complex<f32>`.
///
/// Writes `min(out.len(), bytes.len() / format.bytes_per_sample())` samples to
/// the front of `out` and returns that count. Any trailing bytes that do not
/// form a complete sample are ignored (see the module docs on partial samples).
///
/// This is the entry point for backends whose driver hands back an opaque byte
/// buffer (librtlsdr's `rtlsdr_read_sync`, a file read). Backends holding a
/// typed native buffer should call the matching `*_slice_to_complex` helper
/// instead and skip the byte-reassembly work.
pub fn bytes_to_complex(format: SampleFormat, bytes: &[u8], out: &mut [Complex<f32>]) -> usize {
    match format {
        SampleFormat::Cu8 => cu8_to_complex(bytes, out),
        SampleFormat::Cs8 => cs8_to_complex(bytes, out),
        SampleFormat::Cs16 => cs16_le_to_complex(bytes, out),
        SampleFormat::Cf32 => cf32_le_to_complex(bytes, out),
    }
}

/// Convert interleaved unsigned 8-bit IQ bytes: `(x - 127.5) / 127.5`.
pub fn cu8_to_complex(bytes: &[u8], out: &mut [Complex<f32>]) -> usize {
    let n = out.len().min(bytes.len() / 2);
    let (pairs, _partial) = bytes.as_chunks::<2>();
    for (dst, pair) in out[..n].iter_mut().zip(pairs) {
        *dst = Complex::new(
            (f32::from(pair[0]) - CU8_OFFSET) * CU8_SCALE,
            (f32::from(pair[1]) - CU8_OFFSET) * CU8_SCALE,
        );
    }
    n
}

/// Convert interleaved signed 8-bit IQ bytes: `x / 128.0`.
pub fn cs8_to_complex(bytes: &[u8], out: &mut [Complex<f32>]) -> usize {
    let n = out.len().min(bytes.len() / 2);
    let (pairs, _partial) = bytes.as_chunks::<2>();
    for (dst, pair) in out[..n].iter_mut().zip(pairs) {
        // `i8::from_le_bytes` reinterprets the raw code as signed without an
        // `as` cast, which keeps the sign handling explicit at the boundary.
        *dst = Complex::new(
            f32::from(i8::from_le_bytes([pair[0]])) * CS8_SCALE,
            f32::from(i8::from_le_bytes([pair[1]])) * CS8_SCALE,
        );
    }
    n
}

/// Convert interleaved signed 16-bit little-endian IQ bytes: `x / 32768.0`.
pub fn cs16_le_to_complex(bytes: &[u8], out: &mut [Complex<f32>]) -> usize {
    let n = out.len().min(bytes.len() / 4);
    let (quads, _partial) = bytes.as_chunks::<4>();
    for (dst, quad) in out[..n].iter_mut().zip(quads) {
        let i = i16::from_le_bytes([quad[0], quad[1]]);
        let q = i16::from_le_bytes([quad[2], quad[3]]);
        *dst = Complex::new(f32::from(i) * CS16_SCALE, f32::from(q) * CS16_SCALE);
    }
    n
}

/// Convert interleaved 32-bit little-endian float IQ bytes (identity scaling).
pub fn cf32_le_to_complex(bytes: &[u8], out: &mut [Complex<f32>]) -> usize {
    let n = out.len().min(bytes.len() / 8);
    let (octs, _partial) = bytes.as_chunks::<8>();
    for (dst, oct) in out[..n].iter_mut().zip(octs) {
        let i = f32::from_le_bytes([oct[0], oct[1], oct[2], oct[3]]);
        let q = f32::from_le_bytes([oct[4], oct[5], oct[6], oct[7]]);
        *dst = Complex::new(i, q);
    }
    n
}

/// Convert an interleaved `u8` slice (native driver buffer) to `Complex<f32>`.
///
/// Identical scaling to [`cu8_to_complex`]; provided so a backend that already
/// has a typed slice — e.g. one built with `std::slice::from_raw_parts` around
/// a librtlsdr callback buffer — does not have to round-trip through bytes.
pub fn cu8_slice_to_complex(src: &[u8], out: &mut [Complex<f32>]) -> usize {
    cu8_to_complex(src, out)
}

/// Convert an interleaved `i8` slice (native driver buffer) to `Complex<f32>`.
///
/// Scaling matches [`cs8_to_complex`]. Typical caller: the Airspy backend in
/// `AIRSPY_SAMPLE_TYPE_INT8_IQ` mode.
pub fn cs8_slice_to_complex(src: &[i8], out: &mut [Complex<f32>]) -> usize {
    let n = out.len().min(src.len() / 2);
    let (pairs, _partial) = src.as_chunks::<2>();
    for (dst, pair) in out[..n].iter_mut().zip(pairs) {
        *dst = Complex::new(
            f32::from(pair[0]) * CS8_SCALE,
            f32::from(pair[1]) * CS8_SCALE,
        );
    }
    n
}

/// Convert an interleaved `i16` slice (native driver buffer) to `Complex<f32>`.
///
/// Scaling matches [`cs16_le_to_complex`], but takes host-endian `i16` values
/// as the driver produced them — no byte swapping is performed. Typical
/// callers: Airspy `INT16_IQ` mode and SoapySDR's `CS16` stream format.
pub fn cs16_slice_to_complex(src: &[i16], out: &mut [Complex<f32>]) -> usize {
    let n = out.len().min(src.len() / 2);
    let (pairs, _partial) = src.as_chunks::<2>();
    for (dst, pair) in out[..n].iter_mut().zip(pairs) {
        *dst = Complex::new(
            f32::from(pair[0]) * CS16_SCALE,
            f32::from(pair[1]) * CS16_SCALE,
        );
    }
    n
}

/// Convert an interleaved `f32` slice (native driver buffer) to `Complex<f32>`.
///
/// Identity scaling, as for [`cf32_le_to_complex`]. Typical callers: Airspy
/// `FLOAT32_IQ` mode and SoapySDR's `CF32` stream format.
pub fn cf32_slice_to_complex(src: &[f32], out: &mut [Complex<f32>]) -> usize {
    let n = out.len().min(src.len() / 2);
    let (pairs, _partial) = src.as_chunks::<2>();
    for (dst, pair) in out[..n].iter_mut().zip(pairs) {
        *dst = Complex::new(pair[0], pair[1]);
    }
    n
}

#[cfg(test)]
#[path = "../../tests/unit/sdr/samples/tests.rs"]
mod tests;
