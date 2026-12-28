// Ported from Rust-TETRA-Decoder 12780f6, tests/common/m3_vectors.rs.
//! Shared, typed loader for `tests/fixtures/m3/lower_mac_vectors.json` — the
//! M3 (lower MAC / FEC) golden-vector oracle produced by driving the
//! original Python `tetraear/core/lower_mac.py` (see that fixture's own
//! README for provenance and the hard/soft bit conventions).
//!
//! Only the categories the M3 suites currently consume are modeled as typed
//! structs (`crc16`, `scramb_get_init`, `scramb_bits`, `scramb_soft`,
//! `block_deinterleave`, `decode_access_assign`, `rcpc_depunct`,
//! `viterbi_cch`, `viterbi_tch`); Serde ignores JSON object fields that have
//! no matching struct field, so this loader compiles and works regardless of
//! what else the fixture contains (e.g. `build_cdecoder_block`, the input
//! for a program of ETSI's that is not used here).
//!
//! This module is shared, general-purpose fixture-loading infrastructure:
//! each `tests/lower_mac_*.rs` file declares its own `mod common;` and links
//! its own copy of this file, but only reads the categories/fields *that*
//! suite needs. Per-binary dead-code analysis would otherwise flag whichever
//! struct fields and `M3Vectors` accessors a given test binary doesn't
//! happen to call, which is every one of them from at least one binary's
//! point of view — hence the blanket allow below, rather than piecemeal
//! per-field annotations that would just have to be re-added every time a
//! new M3 suite starts consuming a category the others don't.
#![allow(
    dead_code,
    reason = "shared loader; each consumer uses a different subset of categories/fields"
)]

use serde::Deserialize;

/// One `crc16` vector: `crc16_ccitt_bits(bits) == crc`.
#[derive(Debug, Clone, Deserialize)]
pub struct Crc16Vector {
    pub bits: Vec<u8>,
    pub crc: u16,
}

/// One `scramb_get_init` vector: `scramb_get_init(mcc, mnc, colour) == init`.
#[derive(Debug, Clone, Deserialize)]
pub struct ScrambGetInitVector {
    pub mcc: u16,
    pub mnc: u16,
    pub colour: u8,
    pub init: u32,
}

/// One `scramb_bits` vector: `scrambled_bits(init, bits) == out`.
#[derive(Debug, Clone, Deserialize)]
pub struct ScrambBitsVector {
    pub init: u32,
    pub bits: Vec<u8>,
    pub out: Vec<u8>,
}

/// One `scramb_soft` vector: `scrambled_soft(init, soft) == out`.
#[derive(Debug, Clone, Deserialize)]
pub struct ScrambSoftVector {
    pub init: u32,
    pub soft: Vec<i16>,
    pub out: Vec<i16>,
}

/// One `block_deinterleave` vector: an identity ramp `0..k` through
/// `block_deinterleave(k, a, identity_in) == out`, i.e. `out` **is** the
/// recorded permutation `k(i)` for that `(k, a)` pair.
#[derive(Debug, Clone, Deserialize)]
pub struct BlockDeinterleaveVector {
    /// The Python `BlockType` name (`"SB1"`, `"SCH_HU"`, …) — compare against
    /// [`tetra::lower_mac::BlockType::python_name`].
    pub block: String,
    pub k: usize,
    pub a: u32,
    pub identity_in: Vec<u32>,
    pub out: Vec<u32>,
}

/// One `decode_access_assign` vector: the raw 14-bit AACH field the Python
/// shortcut reads with **no** RM(30,14) decoding, plus the downlink-usage
/// value it derives from those bits (`None` when the header marks "no usage
/// marker" — see `tests/fixtures/m3/README.md`).
#[derive(Debug, Clone, Deserialize)]
pub struct DecodeAccessAssignVector {
    pub bits: Vec<u8>,
    pub dl_usage: Option<u8>,
}

/// One `rcpc_depunct` vector: `scheme` names a
/// `tetra::lower_mac::conv::PunctureScheme` (via `PunctureScheme::from_name`).
/// Both a hard and a soft depuncturing case are recorded for the same
/// `(scheme, in_len, out_len)`.
#[derive(Debug, Clone, Deserialize)]
pub struct RcpcDepunctVector {
    pub scheme: String,
    pub in_len: usize,
    pub out_len: usize,
    pub hard_in: Vec<u8>,
    pub hard_out: Vec<u8>,
    pub soft_in: Vec<i16>,
    pub soft_out: Vec<i16>,
}

/// One `viterbi_cch` vector: hard and soft decodes of the same `sym_count`,
/// each with its own recorded input/output (not assumed equal, though on
/// these confidently-signed vectors they agree).
#[derive(Debug, Clone, Deserialize)]
pub struct ViterbiCchVector {
    pub sym_count: usize,
    pub hard_in: Vec<u8>,
    pub hard_out: Vec<u8>,
    pub soft_in: Vec<i16>,
    pub soft_out: Vec<u8>,
}

/// One `viterbi_tch` vector — hard-only; the Python original has no TCH soft
/// path (see `src/lower_mac/conv.rs`'s module docs).
#[derive(Debug, Clone, Deserialize)]
pub struct ViterbiTchVector {
    pub sym_count: usize,
    pub hard_in: Vec<u8>,
    pub hard_out: Vec<u8>,
}

#[derive(Debug, Deserialize)]
struct Vectors {
    #[serde(default)]
    crc16: Vec<Crc16Vector>,
    #[serde(default)]
    scramb_get_init: Vec<ScrambGetInitVector>,
    #[serde(default)]
    scramb_bits: Vec<ScrambBitsVector>,
    #[serde(default)]
    scramb_soft: Vec<ScrambSoftVector>,
    #[serde(default)]
    block_deinterleave: Vec<BlockDeinterleaveVector>,
    #[serde(default)]
    decode_access_assign: Vec<DecodeAccessAssignVector>,
    #[serde(default)]
    rcpc_depunct: Vec<RcpcDepunctVector>,
    #[serde(default)]
    viterbi_cch: Vec<ViterbiCchVector>,
    #[serde(default)]
    viterbi_tch: Vec<ViterbiTchVector>,
}

#[derive(Debug, Deserialize)]
struct Root {
    vectors: Vectors,
}

/// Loaded, typed golden vectors from `tests/fixtures/m3/lower_mac_vectors.json`.
#[derive(Debug)]
pub struct M3Vectors {
    vectors: Vectors,
}

impl M3Vectors {
    /// Loads and parses the fixture.
    ///
    /// Panics (via `expect`) on any I/O or parse failure — a missing or
    /// malformed golden-vector fixture is a hard test-setup error, not
    /// something any M3 suite should degrade gracefully from.
    #[must_use]
    pub fn load() -> Self {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/m3/lower_mac_vectors.json");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let root: Root =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
        Self {
            vectors: root.vectors,
        }
    }

    #[must_use]
    pub fn crc16(&self) -> &[Crc16Vector] {
        &self.vectors.crc16
    }

    #[must_use]
    pub fn scramb_get_init(&self) -> &[ScrambGetInitVector] {
        &self.vectors.scramb_get_init
    }

    #[must_use]
    pub fn scramb_bits(&self) -> &[ScrambBitsVector] {
        &self.vectors.scramb_bits
    }

    #[must_use]
    pub fn scramb_soft(&self) -> &[ScrambSoftVector] {
        &self.vectors.scramb_soft
    }

    #[must_use]
    pub fn block_deinterleave(&self) -> &[BlockDeinterleaveVector] {
        &self.vectors.block_deinterleave
    }

    #[must_use]
    pub fn decode_access_assign(&self) -> &[DecodeAccessAssignVector] {
        &self.vectors.decode_access_assign
    }

    #[must_use]
    pub fn rcpc_depunct(&self) -> &[RcpcDepunctVector] {
        &self.vectors.rcpc_depunct
    }

    #[must_use]
    pub fn viterbi_cch(&self) -> &[ViterbiCchVector] {
        &self.vectors.viterbi_cch
    }

    #[must_use]
    pub fn viterbi_tch(&self) -> &[ViterbiTchVector] {
        &self.vectors.viterbi_tch
    }
}
