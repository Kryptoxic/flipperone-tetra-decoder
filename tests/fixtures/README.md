# Fixtures

Golden vectors and small synthetic signals. **Nothing here may come from a real network.** Every file is described
below, or in a README in its own directory: what it is, where it came from, and how to make it again.

<!-- Ported from Rust-TETRA-Decoder 12780f6, tests/fixtures/README.md. -->
## `tone_c8_n1024.cs16`

A synthetic complex-exponential ("tone") IQ capture in raw `cs16` format
(interleaved `I, Q` signed 16-bit little-endian, no header — see
`src/sdr/samples.rs` for the exact `SampleFormat::Cs16` scaling:
`x / 32768.0`).

- **Samples:** 1024 complex samples (4096 bytes = 4 KiB).
- **Tone:** 8 complete cycles over the 1024 samples, amplitude `0.5` of full
  scale (`i16::MAX = 32767`).
- **Formula** (`n` in `0..1024`):
  ```text
  phase = 2*pi * 8 * n / 1024
  i[n]  = round(0.5 * 32767 * cos(phase))   // i16, little-endian
  q[n]  = round(0.5 * 32767 * sin(phase))   // i16, little-endian
  ```
  Rounding is `f64::round` (half away from zero).
- **Regeneration:** produced by a short throwaway Rust program implementing
  the formula above verbatim and writing the interleaved `i.to_le_bytes()` /
  `q.to_le_bytes()` pairs to stdout; there is no committed generator because
  the formula is the complete specification and the file never needs to
  change. `tests/sdr_seam.rs` / `tests/sdr_file.rs` recompute the same
  formula in Rust to derive expected values rather than embedding magic
  numbers, so the fixture and its assertions cannot silently drift apart.
- **Why a tone, not noise:** a deterministic complex exponential makes a
  mis-scaled, DC-biased, or I/Q-swapped conversion immediately obvious —
  every sample must land at magnitude `0.5` (within one `cs16` LSB) on the
  unit circle at the expected phase, rather than merely "looks like noise
  either way".
- **No SDR-specific framing:** the file is raw samples only, exactly as
  `FileSource` expects — no header, no metadata. Sample rate (2,048,000 Hz)
  and center frequency, where a test needs them, are supplied via
  `FileSourceConfig`/device args at open time, matching how a real headerless
  `.cs16` capture is replayed.
