// Ported from Rust-TETRA-Decoder 12780f6, src/phy/frequency.rs.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The tables were written anew from ETSI TS 100 392-15 V1.5.1.

//! TETRA carrier-number → RF-frequency mapping (frequency plan).
//!
//! This module turns the decoded broadcast frequency-plan bit-fields (frequency
//! band, main carrier number, frequency offset, duplex spacing and the reverse-
//! operation flag) into concrete downlink / uplink RF frequencies in hertz. It
//! is the numeric core call following relies on: a wrong result here
//! retunes the receiver to the wrong place and it hears nothing.
//!
//! # What this implements (spec references)
//!
//! **ETSI EN 300 392-2, clause 5.5** ("Definition of transmission and reception
//! frequencies") defines the RF carrier grid. A receiver listens to the *base-
//! station transmit* frequency, i.e. the **downlink**:
//!
//! ```text
//! downlink_Hz = frequency_band * 100 MHz          (100 MHz band base)
//!             + carrier_number * 25 kHz            (25 kHz channel raster)
//!             + offset(frequency_offset)           (fractional raster offset)
//! ```
//!
//! * `frequency_band` (4 bits) selects the band base: `band * 100 MHz` for 1 to 9, and nothing for
//!   the others (TS 100 392-15 table 1).
//! * `carrier_number` (12 bits) counts 25 kHz steps above the band base.
//! * `frequency_offset` (2 bits) adds a sub-raster shift, EN 300 392-2 §5.5 /
//!   Table (frequency offset): `{0 → 0 Hz, 1 → +6.25 kHz, 2 → −6.25 kHz,
//!   3 → +12.5 kHz}`.
//!
//! The **uplink** (mobile-station transmit) is separated from the downlink by a
//! band-dependent *duplex spacing*:
//!
//! ```text
//! uplink_Hz = downlink_Hz − duplex_spacing   (normal operation)
//! uplink_Hz = downlink_Hz + duplex_spacing   (reverse operation)
//! ```
//!
//! In normal operation the uplink is *below* the downlink (EN 300 392-2 §5.5);
//! the `reverse_operation` flag (1 bit) swaps the sense. The duplex-spacing
//! value itself is not given by a formula — it is a per-band lookup table. The
//! table is ETSI TS 100 392-15, table 2, which EN 300 392-2 §5.5 refers to.
//!
//! # Layering
//!
//! `phy` is pure and depends on nothing above it (`docs/PLAN.md`
//! section 3.3). Accordingly this module takes
//! **primitive integer bit-field values**, never a `mac`/`decode` struct. The
//! app-layer trunk controller decodes the SYSINFO / channel-allocation elements
//! and feeds the integers in.
//!
//! # Robustness
//!
//! Every entry point returns [`Option`] and **never panics**. Out-of-range
//! bit-fields (a `frequency_band > 15`, `carrier > 4095`, `offset > 3`,
//! `duplex_spacing > 7`), reserved duplex-spacing table cells, and any
//! computation that would yield a negative frequency all return [`None`] rather
//! than a garbage number.

/// Largest valid `frequency_band` value — the field is 4 bits. EN 300 392-2 §5.5.
pub const FREQUENCY_BAND_MAX: u8 = 0x0F;

/// Largest valid `carrier` (main carrier number) value — the field is 12 bits.
/// EN 300 392-2 §5.5 / §21 (broadcast).
pub const CARRIER_MAX: u16 = 0x0FFF;

/// Largest valid `offset` (frequency offset) value — the field is 2 bits.
pub const OFFSET_MAX: u8 = 0x03;

/// Largest valid `duplex_spacing` value — the field is 3 bits.
pub const DUPLEX_SPACING_MAX: u8 = 0x07;

/// Width of one 100 MHz frequency band, in hertz (the band-base multiplier).
/// EN 300 392-2 §5.5.
pub const BAND_STEP_HZ: u64 = 100_000_000;

/// TETRA channel raster (carrier spacing), in hertz. EN 300 392-2 §5.5 / §5.1.
pub const CARRIER_STEP_HZ: u64 = 25_000;

/// Frequency-offset table, indexed by the 2-bit `frequency_offset` field, in Hz.
///
/// EN 300 392-2 §5.5 (frequency offset).
const OFFSET_HZ: [i32; 4] = [0, 6_250, -6_250, 12_500];

/// Duplex spacing in kHz: TS 100 392-15 V1.5.1 table 2, a line for each frequency band from 1 to 9,
/// a column for each duplex spacing code. `None` is reserved. Code 7 means that the spacing is
/// defined by other means, which is as good as reserved here.
const DUPLEX_SPACING_KHZ: [[Option<u32>; 8]; 9] = {
    const NO: Option<u32> = None;
    const fn khz(value: u32) -> Option<u32> {
        Some(value)
    }
    [
        [khz(1_600), khz(4_500), khz(0), NO, NO, NO, NO, NO],
        [khz(10_000), NO, khz(0), NO, NO, NO, NO, NO],
        [
            khz(10_000),
            khz(36_000),
            khz(0),
            khz(8_000),
            khz(18_000),
            NO,
            NO,
            NO,
        ],
        [
            khz(10_000),
            khz(7_000),
            khz(0),
            khz(8_000),
            khz(5_000),
            khz(9_500),
            NO,
            NO,
        ],
        [khz(10_000), NO, khz(0), NO, NO, NO, NO, NO],
        [khz(10_000), NO, khz(0), NO, khz(30_000), NO, NO, NO],
        [NO, NO, khz(0), NO, khz(30_000), NO, NO, NO],
        [NO, khz(45_000), khz(0), khz(18_000), NO, NO, NO, NO],
        [
            NO,
            khz(45_000),
            khz(0),
            khz(18_000),
            khz(39_000),
            NO,
            NO,
            NO,
        ],
    ]
};

/// Which link to compute.
///
/// [`Link::Downlink`] is the base-station transmit frequency — the one a
/// passive receiver tunes to in order to listen. [`Link::Uplink`] is the
/// mobile-station transmit frequency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Link {
    /// Base-station transmit (what a receiver listens to).
    Downlink,
    /// Mobile-station transmit.
    Uplink,
}

/// Decoded frequency-plan inputs — primitive broadcast bit-field values.
///
/// These are exactly the integers a trunk controller decodes from the SYSINFO
/// broadcast and the channel-allocation element (EN 300 392-2 §18/§21). No
/// `mac`/`decode` type is referenced here, keeping the `phy` layer pure (see the
/// module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrequencyPlan {
    /// 4-bit frequency band; the 100 MHz band base is `frequency_band * 100 MHz`.
    pub frequency_band: u8,
    /// 12-bit main carrier number; counts 25 kHz steps above the band base.
    pub carrier: u16,
    /// 2-bit frequency offset; see [`offset_hz`].
    pub offset: u8,
    /// 3-bit duplex-spacing code; resolves to a band-dependent spacing.
    pub duplex_spacing: u8,
    /// Reverse-operation flag: when set, the uplink is *above* the downlink.
    pub reverse_operation: bool,
}

impl FrequencyPlan {
    /// Builds a plan from the decoded bit-field values.
    ///
    /// This does not validate ranges; validation happens (and returns [`None`])
    /// when a frequency is requested. That keeps a `FrequencyPlan` a plain,
    /// cheap value object.
    #[must_use]
    pub const fn new(
        frequency_band: u8,
        carrier: u16,
        offset: u8,
        duplex_spacing: u8,
        reverse_operation: bool,
    ) -> Self {
        Self {
            frequency_band,
            carrier,
            offset,
            duplex_spacing,
            reverse_operation,
        }
    }

    /// RF frequency in hertz for `link`, per EN 300 392-2 §5.5.
    ///
    /// Returns [`None`] if any field is out of its bit-field range, if the
    /// duplex-spacing table cell is reserved (only relevant for
    /// [`Link::Uplink`]), or if the result would be negative.
    #[must_use]
    pub fn frequency_hz(&self, link: Link) -> Option<f64> {
        let downlink = self.downlink_hz_i64()?;
        let value = match link {
            Link::Downlink => downlink,
            Link::Uplink => {
                let spacing = i64::from(self.duplex_spacing_hz_checked()?);
                if self.reverse_operation {
                    downlink + spacing
                } else {
                    downlink - spacing
                }
            }
        };
        if value < 0 {
            return None;
        }
        Some(value as f64)
    }

    /// Downlink (base-station transmit) frequency in hertz — the tune target.
    ///
    /// Convenience for `self.frequency_hz(Link::Downlink)`.
    #[must_use]
    pub fn downlink_hz(&self) -> Option<f64> {
        self.frequency_hz(Link::Downlink)
    }

    /// Uplink (mobile-station transmit) frequency in hertz.
    ///
    /// Convenience for `self.frequency_hz(Link::Uplink)`.
    #[must_use]
    pub fn uplink_hz(&self) -> Option<f64> {
        self.frequency_hz(Link::Uplink)
    }

    /// Downlink frequency as an exact integer, or `None` on bad/negative input.
    fn downlink_hz_i64(&self) -> Option<i64> {
        if self.carrier > CARRIER_MAX {
            return None;
        }
        let base = i64::try_from(band_base_hz(self.frequency_band)?).ok()?;
        let offset = i64::from(offset_hz(self.offset)?);
        let raster = i64::from(self.carrier) * i64::try_from(CARRIER_STEP_HZ).ok()?;
        let freq = base + raster + offset;
        if freq < 0 { None } else { Some(freq) }
    }

    /// This plan's duplex spacing in Hz, or `None` if reserved / out of range.
    fn duplex_spacing_hz_checked(&self) -> Option<u32> {
        duplex_spacing_hz(self.frequency_band, self.duplex_spacing)
    }
}

/// The 100 MHz band base for a 4-bit `frequency_band`, in hertz.
///
/// TS 100 392-15 table 1 defines the bands 1 to 9. Returns [`None`] for any other.
#[must_use]
pub fn band_base_hz(frequency_band: u8) -> Option<u64> {
    (1..=9)
        .contains(&frequency_band)
        .then(|| u64::from(frequency_band) * BAND_STEP_HZ)
}

/// The sub-raster frequency offset for a 2-bit `offset` code, in hertz.
///
/// EN 300 392-2 §5.5: `{0 → 0, 1 → +6250, 2 → −6250, 3 → +12500}` Hz. Returns
/// [`None`] if `offset > `[`OFFSET_MAX`].
#[must_use]
pub fn offset_hz(offset: u8) -> Option<i32> {
    OFFSET_HZ.get(offset as usize).copied()
}

/// The duplex spacing for a `(frequency_band, duplex_spacing)` pair, in hertz.
///
/// Returns [`None`] if the band is not defined or the code is reserved in it (TS 100 392-15
/// table 2). Code 2 is a defined spacing of `0`.
#[must_use]
pub fn duplex_spacing_hz(frequency_band: u8, duplex_spacing: u8) -> Option<u32> {
    let row = DUPLEX_SPACING_KHZ.get(usize::from(frequency_band).checked_sub(1)?)?;
    let khz = (*row.get(usize::from(duplex_spacing))?)?;
    Some(khz * 1_000)
}

#[cfg(test)]
#[path = "../../tests/unit/phy/frequency/tests.rs"]
mod tests;
