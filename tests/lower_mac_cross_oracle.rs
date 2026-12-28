// Ported from Rust-TETRA-Decoder 12780f6, tests/lower_mac_cross_oracle.rs.
//! The real-Python cross-oracle for `lower_mac::channels::LowerMacDecoder`.
//!
//! Two phases, split across two tests because the real Python reference and
//! `numpy` are not at hand everywhere:
//!
//! * [`generate_cross_oracle_fixtures`] (`#[ignore]`) deterministically
//!   builds a handful of bursts covering every `decode_burst` shape, decodes
//!   each with the Rust `LowerMacDecoder`, and writes three files per burst under
//!   `tests/fixtures/m3/bursts/`:
//!   - `<name>.bits` — the 510-bit burst, one ASCII digit per hard bit
//!     (`0`/`1`, `x` = erasure), in exactly the format
//!     `tests/fixtures/m3/python_oracle_decode_burst.py` reads;
//!   - `<name>.meta` — the training sequence name and the `--state
//!     mcc,mnc,colour` (or `none`) that script needs;
//!   - `<name>.rust.json` — the Rust decode result, in the **same JSON
//!     shape** `python_oracle_decode_burst.py` emits, so the two are
//!     directly comparable once a `.python.json` sibling exists.
//! * [`rust_matches_python_decode_burst`] (normal test, always runs) requires
//!   all of [`EXPECTED_FIXTURES`]' four sidecars (`.bits`/`.meta`/
//!   `.rust.json`/`.python.json`) to exist — a missing `.python.json` is a
//!   hard failure, not a skip. For each fixture it re-parses `.bits`/`.meta`
//!   and runs a **fresh** `LowerMacDecoder::decode_burst`, so a real decoder
//!   regression actually shows up here rather than being masked by the
//!   committed `.rust.json` snapshot; it then asserts that live decode
//!   equals the committed snapshot (catching a stale fixture) *and* compares
//!   it against `.python.json` (catching a decoder/oracle disagreement).
//!
//! # A pinned, documented divergence: `norm1_erasures`
//!
//! Confirmed against the real Python oracle: 7 of the 8 fixtures agree
//! bit-exactly, field by field. [`ERASURE_QUIRK_FIXTURES`] names the one that
//! does not — by design, not by omission — and
//! [`assert_erasure_quirk_divergence`] documents and pins exactly what
//! diverges and why, rather than either asserting equality (which is false)
//! or silently excluding the fixture (which would hide the finding). See
//! that function's doc comment for the root cause.
//!
//! Regenerate the fixtures with:
//! ```text
//! cargo test --test lower_mac_cross_oracle -- --ignored generate_cross_oracle_fixtures
//! ```
//! then, per burst, produce the sidecar with the real Python reference:
//! ```text
//! PYTHONPATH=~/.cache/rusty-tetraear/pyref \
//!   python3 tests/fixtures/m3/python_oracle_decode_burst.py \
//!   tests/fixtures/m3/bursts/<name>.bits --train <TRAIN> \
//!   [--state mcc,mnc,colour] --out tests/fixtures/m3/bursts/<name>.python.json
//! ```

mod common;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tetra::lower_mac::channels::{LowerMacDecoder, Usage, decode_access_assign};
use tetra::lower_mac::encode::{
    AACH_TYPE1_BITS, HALF_SLOT_TYPE1_BITS, NormalBurstPayload, SCH_F_TYPE1_BITS,
    encode_normal_burst, encode_sync_burst, sb1_type1_with_identity,
};
use tetra::lower_mac::scramble::scramb_get_init;
use tetra::lower_mac::{
    Bits, HARD_ERASURE, LowerMacBlock, NDB_BBK1_BITS, NDB_BBK1_OFFSET, NDB_BBK2_BITS,
    NDB_BBK2_OFFSET, NDB_BLK_BITS, NDB_BLK1_OFFSET, NDB_BLK2_OFFSET, TrainSeq,
};
use tetra::phy::burst::BITS_PER_SLOT;

fn bursts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/m3/bursts")
}

/// Deterministic xorshift32, independent of every other test file's copy.
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(seed | 1)
    }

    fn next_u32(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn bits(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| (self.next_u32() & 1) as u8).collect()
    }
}

fn fixed<const N: usize>(rng: &mut Rng) -> [u8; N] {
    let v = rng.bits(N);
    let mut out = [0u8; N];
    out.copy_from_slice(&v);
    out
}

/// An AACH type-1 payload with header `01` (field 1 is the usage marker).
fn aach(dl_usage: u8) -> [u8; AACH_TYPE1_BITS] {
    let mut bits = [0u8; AACH_TYPE1_BITS];
    bits[1] = 1;
    for i in 0..6 {
        bits[2 + i] = (dl_usage >> (5 - i)) & 1;
    }
    bits
}

// ---------------------------------------------------------------------------
// Phase A: the (ignored) generator
// ---------------------------------------------------------------------------

/// One fixture burst to generate: its file stem, training sequence, the
/// pre-seeded network identity (`None` for a sync burst, which learns its
/// own), and the encoded slot bits.
struct Fixture {
    name: &'static str,
    train_seq: TrainSeq,
    train_name: &'static str,
    state: Option<(u16, u16, u8)>,
    bits: Bits,
}

/// MCC 234 (UK) / MNC 30 / colour 7 — "network A", shared by every non-sync
/// fixture below (so a single `--state` seeds all of them).
const NETWORK_A: (u16, u16, u8) = (234, 30, 7);
/// A second, clearly different identity for the two sync bursts.
const NETWORK_B: (u16, u16, u8) = (901, 1, 42);

fn build_fixtures() -> Vec<Fixture> {
    let mut fixtures = Vec::new();
    let seed_a = scramb_get_init(NETWORK_A.0, NETWORK_A.1, NETWORK_A.2);

    // 1. Sync burst, network A.
    {
        let mut rng = Rng::new(0xC0FF_EE01);
        let sb1 = sb1_type1_with_identity(NETWORK_A.2, NETWORK_A.0, NETWORK_A.1, &fixed(&mut rng));
        let sb2: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
        let burst = encode_sync_burst(&sb1, &aach(2), &sb2, NETWORK_A.0, NETWORK_A.1, NETWORK_A.2)
            .expect("encode sync_a");
        fixtures.push(Fixture {
            name: "sync_a",
            train_seq: TrainSeq::Sync,
            train_name: "SYNC",
            state: None,
            bits: Bits::Hard(burst.to_vec()),
        });
    }

    // 2. Sync burst, network B (a different identity entirely).
    {
        let mut rng = Rng::new(0xC0FF_EE02);
        let sb1 = sb1_type1_with_identity(NETWORK_B.2, NETWORK_B.0, NETWORK_B.1, &fixed(&mut rng));
        let sb2: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
        let burst = encode_sync_burst(&sb1, &aach(1), &sb2, NETWORK_B.0, NETWORK_B.1, NETWORK_B.2)
            .expect("encode sync_b");
        fixtures.push(Fixture {
            name: "sync_b",
            train_seq: TrainSeq::Sync,
            train_name: "SYNC",
            state: None,
            bits: Bits::Hard(burst.to_vec()),
        });
    }

    // 3. Norm1 (Full), dl_usage = 3: the non-traffic side of the boundary.
    {
        let mut rng = Rng::new(0xC0FF_EE03);
        let schf: [u8; SCH_F_TYPE1_BITS] = fixed(&mut rng);
        let burst = encode_normal_burst(
            NormalBurstPayload::Full { schf_type1: &schf },
            &aach(3),
            seed_a,
        )
        .expect("encode norm1_usage_low");
        fixtures.push(Fixture {
            name: "norm1_usage_low",
            train_seq: TrainSeq::Norm1,
            train_name: "NORM_1",
            state: Some(NETWORK_A),
            bits: Bits::Hard(burst.to_vec()),
        });
    }

    // 4. Norm1 (Full), dl_usage = 4: the traffic side of the boundary.
    {
        let mut rng = Rng::new(0xC0FF_EE04);
        let schf: [u8; SCH_F_TYPE1_BITS] = fixed(&mut rng);
        let burst = encode_normal_burst(
            NormalBurstPayload::Full { schf_type1: &schf },
            &aach(4),
            seed_a,
        )
        .expect("encode norm1_usage_high");
        fixtures.push(Fixture {
            name: "norm1_usage_high",
            train_seq: TrainSeq::Norm1,
            train_name: "NORM_1",
            state: Some(NETWORK_A),
            bits: Bits::Hard(burst.to_vec()),
        });
    }

    // 5. Norm2 (Split), clean.
    {
        let mut rng = Rng::new(0xC0FF_EE05);
        let a: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
        let b: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
        let burst = encode_normal_burst(
            NormalBurstPayload::Split {
                blk1_type1: &a,
                blk2_type1: &b,
            },
            &aach(1),
            seed_a,
        )
        .expect("encode norm2_split");
        fixtures.push(Fixture {
            name: "norm2_split",
            train_seq: TrainSeq::Norm2,
            train_name: "NORM_2",
            state: Some(NETWORK_A),
            bits: Bits::Hard(burst.to_vec()),
        });
    }

    // 6. Norm1 (Full) with 3 injected RCPC bit errors in the SCH/F payload
    //    (well clear of the AACH/training-sequence fields).
    {
        let mut rng = Rng::new(0xC0FF_EE06);
        let schf: [u8; SCH_F_TYPE1_BITS] = fixed(&mut rng);
        let mut burst = encode_normal_burst(
            NormalBurstPayload::Full { schf_type1: &schf },
            &aach(9),
            seed_a,
        )
        .expect("encode norm1_rcpc_errors");
        for &offset in &[5usize, 90, 180] {
            burst[NDB_BLK1_OFFSET + offset] ^= 1;
        }
        fixtures.push(Fixture {
            name: "norm1_rcpc_errors",
            train_seq: TrainSeq::Norm1,
            train_name: "NORM_1",
            state: Some(NETWORK_A),
            bits: Bits::Hard(burst.to_vec()),
        });
    }

    // 7. Norm1 (Full) with an erasure ('x' / 0xFF) sprinkle in the SCH/F
    //    payload. NOTE (see the report): the real Python `decode_burst`
    //    promotes its whole bit array to `int16` the moment any value is
    //    outside {0, 1} (`if np.any((bits != 0) & (bits != 1))`), which turns
    //    0xFF into the *soft* value +255 — a confident "0" bit, not an
    //    erasure. Rust's `Bits::Hard` treats 0xFF as a genuine erasure
    //    ([`HARD_ERASURE`]) throughout. This fixture is expected to
    //    demonstrate that documented divergence once its `.python.json`
    //    sidecar exists, not to agree.
    {
        let mut rng = Rng::new(0xC0FF_EE07);
        let schf: [u8; SCH_F_TYPE1_BITS] = fixed(&mut rng);
        let mut burst = encode_normal_burst(
            NormalBurstPayload::Full { schf_type1: &schf },
            &aach(1),
            seed_a,
        )
        .expect("encode norm1_erasures");
        for &offset in &[10usize, 50, 130, 200] {
            burst[NDB_BLK1_OFFSET + offset] = HARD_ERASURE;
        }
        fixtures.push(Fixture {
            name: "norm1_erasures",
            train_seq: TrainSeq::Norm1,
            train_name: "NORM_1",
            state: Some(NETWORK_A),
            bits: Bits::Hard(burst.to_vec()),
        });
    }

    // 8. Norm2 (Split) with 2 injected bit errors in block 1 only.
    {
        let mut rng = Rng::new(0xC0FF_EE08);
        let a: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
        let b: [u8; HALF_SLOT_TYPE1_BITS] = fixed(&mut rng);
        let mut burst = encode_normal_burst(
            NormalBurstPayload::Split {
                blk1_type1: &a,
                blk2_type1: &b,
            },
            &aach(7),
            seed_a,
        )
        .expect("encode norm2_rcpc_errors");
        burst[NDB_BLK1_OFFSET + 4] ^= 1;
        burst[NDB_BLK1_OFFSET + 88] ^= 1;
        fixtures.push(Fixture {
            name: "norm2_rcpc_errors",
            train_seq: TrainSeq::Norm2,
            train_name: "NORM_2",
            state: Some(NETWORK_A),
            bits: Bits::Hard(burst.to_vec()),
        });
    }

    fixtures
}

/// `Bits::Hard` -> the `.bits` file's ASCII form: `0`/`1`, `x` for
/// [`HARD_ERASURE`] — exactly what `python_oracle_decode_burst.py` parses.
fn bits_to_ascii(bits: &Bits) -> String {
    let Bits::Hard(v) = bits else {
        panic!("cross-oracle fixtures are hard-bit only");
    };
    v.iter()
        .map(|&b| match b {
            HARD_ERASURE => 'x',
            0 => '0',
            _ => '1',
        })
        .collect()
}

fn state_string(state: Option<(u16, u16, u8)>) -> String {
    match state {
        None => "none".to_owned(),
        Some((mcc, mnc, colour)) => format!("{mcc},{mnc},{colour}"),
    }
}

/// The `.bits` file's ASCII form -> [`Bits::Hard`], the exact inverse of
/// [`bits_to_ascii`]: `0`/`1` map to the literal bit, `x` maps to
/// [`HARD_ERASURE`]. Any other non-whitespace character means the fixture is
/// malformed, so this panics rather than silently miscounting bits (which
/// would desync every downstream on-air offset).
fn ascii_to_bits(text: &str) -> Bits {
    let bits: Vec<u8> = text
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            'x' => HARD_ERASURE,
            '0' => 0,
            '1' => 1,
            other => panic!("malformed .bits character {other:?}"),
        })
        .collect();
    Bits::Hard(bits)
}

/// Parses a `.meta` file's `train=` / `state=` lines back into a
/// [`TrainSeq`] (plus the raw train name string, for the JSON `"train"`
/// field) and the optional pre-seeded `(mcc, mnc, colour)` identity — the
/// exact inverse of the text [`generate_cross_oracle_fixtures`] writes.
fn parse_meta(path: &Path) -> (TrainSeq, String, Option<(u16, u16, u8)>) {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));

    let mut train_name: Option<String> = None;
    let mut state: Option<Option<(u16, u16, u8)>> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("train=") {
            train_name = Some(rest.to_owned());
        } else if let Some(rest) = line.strip_prefix("state=") {
            state = Some(if rest == "none" {
                None
            } else {
                let parts: Vec<&str> = rest.split(',').collect();
                assert_eq!(
                    parts.len(),
                    3,
                    "{}: malformed state line {rest:?}",
                    path.display()
                );
                Some((
                    parts[0]
                        .parse()
                        .unwrap_or_else(|e| panic!("{}: mcc {e}", path.display())),
                    parts[1]
                        .parse()
                        .unwrap_or_else(|e| panic!("{}: mnc {e}", path.display())),
                    parts[2]
                        .parse()
                        .unwrap_or_else(|e| panic!("{}: colour {e}", path.display())),
                ))
            });
        }
    }

    let train_name =
        train_name.unwrap_or_else(|| panic!("{}: missing train= line", path.display()));
    let train_seq = match train_name.as_str() {
        "SYNC" => TrainSeq::Sync,
        "NORM_1" => TrainSeq::Norm1,
        "NORM_2" => TrainSeq::Norm2,
        other => panic!("{}: unknown train name {other:?}", path.display()),
    };
    let state = state.unwrap_or_else(|| panic!("{}: missing state= line", path.display()));

    (train_seq, train_name, state)
}

/// The reference puts the slot use into the blocks, by marker alone. Here
/// `lower_mac::downlink` decides on it, so it is added for the comparison.
fn block_to_json(block: &LowerMacBlock, marker: Option<u8>) -> Value {
    let is_traffic = marker.is_some_and(|marker| marker > 3);
    let kind = block.block_type.python_name();
    let extra = match (block.extra, marker) {
        (
            Some(tetra::lower_mac::BlockExtra::NetworkIdentity {
                colour_code,
                mcc,
                mnc,
            }),
            _,
        ) => json!({
            "colour_code": colour_code,
            "mcc": mcc,
            "mnc": mnc,
        }),
        (None, Some(marker)) if kind == "BBK" => json!({ "dl_usage": marker }),
        _ => Value::Null,
    };
    json!({
        "block_type": kind,
        "blk_num": block.blk_num,
        "type1_bits": block.type1_bits,
        "crc_ok": block.crc_ok,
        "scrambling_code": block.scrambling_code,
        "is_traffic": is_traffic,
        "type4_bits": block.type4_bits.to_hard(),
        "extra": extra,
    })
}

/// The whole-decode JSON shape `python_oracle_decode_burst.py` writes.
fn decode_to_json(
    train_name: &str,
    state_after: (Option<u16>, Option<u16>, Option<u8>, Option<u32>),
    blocks: &[LowerMacBlock],
) -> Value {
    let marker = (train_name != "SYNC").then(|| {
        let bits = blocks[0].type1_bits.as_deref().expect("a clean AACH");
        match decode_access_assign(bits).expect("14 bits") {
            Usage::Unallocated => 0,
            Usage::AssignedControl => 1,
            Usage::CommonControl => 2,
            Usage::CommonAndAssignedControl => 3,
            Usage::Traffic(marker) => marker,
        }
    });
    json!({
        "train": train_name,
        "soft": false,
        "state_after": {
            "mcc": state_after.0,
            "mnc": state_after.1,
            "colour_code": state_after.2,
            "scramb_init": state_after.3,
        },
        "blocks": blocks.iter().map(|block| block_to_json(block, marker)).collect::<Vec<_>>(),
    })
}

#[test]
#[ignore = "generator: writes tests/fixtures/m3/bursts/*.{bits,meta,rust.json}; run with --ignored"]
fn generate_cross_oracle_fixtures() {
    let dir = bursts_dir();
    std::fs::create_dir_all(&dir).expect("create bursts dir");

    for fixture in build_fixtures() {
        assert_eq!(fixture.bits.len(), BITS_PER_SLOT, "{}", fixture.name);

        let mut decoder = LowerMacDecoder::new();
        if let Some((mcc, mnc, colour)) = fixture.state {
            decoder.set_network_identity(mcc, mnc, colour);
        }
        let blocks = decoder.decode_burst(&fixture.bits, fixture.train_seq);

        let bits_path = dir.join(format!("{}.bits", fixture.name));
        std::fs::write(&bits_path, bits_to_ascii(&fixture.bits)).expect("write .bits");

        let meta_path = dir.join(format!("{}.meta", fixture.name));
        let meta = format!(
            "train={}\nstate={}\n",
            fixture.train_name,
            state_string(fixture.state)
        );
        std::fs::write(&meta_path, meta).expect("write .meta");

        let json = decode_to_json(
            fixture.train_name,
            (
                decoder.mcc(),
                decoder.mnc(),
                decoder.colour_code(),
                decoder.scramb_init(),
            ),
            &blocks,
        );
        let json_path = dir.join(format!("{}.rust.json", fixture.name));
        std::fs::write(&json_path, serde_json::to_string(&json).expect("serialize"))
            .expect("write .rust.json");

        eprintln!(
            "{}: train={} blocks={} -> {}",
            fixture.name,
            fixture.train_name,
            blocks.len(),
            blocks
                .iter()
                .map(|b| format!("{}(crc_ok={})", b.block_type.python_name(), b.crc_ok))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    eprintln!(
        "wrote {} fixture(s) to {}",
        build_fixtures().len(),
        dir.display()
    );
}

// ---------------------------------------------------------------------------
// Phase B: the real comparison, skipping bursts with no `.python.json` yet
// ---------------------------------------------------------------------------

/// The fields that are compared, bit-exact. The files also have the input for ETSI's channel decoder, which is
/// `type4_bits` in another arrangement.
const COMPARISON_FIELDS: [&str; 8] = [
    "block_type",
    "blk_num",
    "type1_bits",
    "crc_ok",
    "scrambling_code",
    "is_traffic",
    "type4_bits",
    "extra",
];

/// Fixtures with a **documented, expected** Rust/Python divergence, handled
/// by [`assert_erasure_quirk_divergence`] instead of strict field equality.
/// See that function's doc comment for why.
const ERASURE_QUIRK_FIXTURES: &[&str] = &["norm1_erasures"];

/// Compares every field in [`COMPARISON_FIELDS`], bit-exact.
fn assert_blocks_match(name: &str, rust: &Value, python: &Value) {
    let rust_blocks = rust["blocks"].as_array().expect("rust blocks array");
    let python_blocks = python["blocks"].as_array().expect("python blocks array");
    assert_eq!(
        rust_blocks.len(),
        python_blocks.len(),
        "{name}: different number of decoded blocks"
    );
    for (i, (r, p)) in rust_blocks.iter().zip(python_blocks).enumerate() {
        for field in COMPARISON_FIELDS {
            assert_eq!(
                r[field], p[field],
                "{name}: block {i} field {field:?} disagrees (rust={:?}, python={:?})",
                r[field], p[field]
            );
        }
    }
}

/// Positions of every `x` (erasure) character in a `.bits` file, 0-based.
fn erasure_positions(bits_path: &Path) -> Vec<usize> {
    let text = std::fs::read_to_string(bits_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", bits_path.display()));
    text.trim()
        .char_indices()
        .filter(|&(_, c)| c == 'x')
        .map(|(i, _)| i)
        .collect()
}

/// The slot-bit ranges (`start`, `len`) a decoded block of `block_type` /
/// `blk_num` was assembled from, on a **normal downlink** burst (the only
/// shape any current or future [`ERASURE_QUIRK_FIXTURES`] entry uses). `BBK`
/// is split in two (EN 300 392-2 table 9.7: the AACH straddles the training
/// sequence); `SCH_F` likewise spans both half-slot fields; an `NDB` half
/// slot is whichever single field its `blk_num` (1 or 2) names.
fn block_bit_ranges(block_type: &str, blk_num: u64) -> Vec<(usize, usize)> {
    match (block_type, blk_num) {
        ("BBK", _) => vec![
            (NDB_BBK1_OFFSET, NDB_BBK1_BITS),
            (NDB_BBK2_OFFSET, NDB_BBK2_BITS),
        ],
        ("SCH_F", _) => vec![
            (NDB_BLK1_OFFSET, NDB_BLK_BITS),
            (NDB_BLK2_OFFSET, NDB_BLK_BITS),
        ],
        ("NDB", 1) => vec![(NDB_BLK1_OFFSET, NDB_BLK_BITS)],
        ("NDB", 2) => vec![(NDB_BLK2_OFFSET, NDB_BLK_BITS)],
        _ => Vec::new(),
    }
}

/// The transmitted type-1 payload a `--ignored generate_cross_oracle_fixtures`
/// run is *known* to have encoded into an erasure-quirk fixture's affected
/// block — re-derived independently, from the same deterministic seed
/// [`build_fixtures`] uses, rather than trusted out of either JSON sidecar.
fn known_payload(name: &str) -> Option<Vec<u8>> {
    match name {
        // Fixture 7 in `build_fixtures`: `Rng::new(0xC0FF_EE07)`'s one and
        // only draw is the `SCH_F_TYPE1_BITS`-bit `schf` payload.
        "norm1_erasures" => {
            let mut rng = Rng::new(0xC0FF_EE07);
            let schf: [u8; SCH_F_TYPE1_BITS] = fixed(&mut rng);
            Some(schf.to_vec())
        }
        _ => None,
    }
}

/// Pins the **documented, expected** divergence on an
/// [`ERASURE_QUIRK_FIXTURES`] entry instead of asserting field-by-field
/// equality (which the real Python oracle run confirms is false here).
///
/// # Root cause
///
/// `lower_mac.py`'s `LowerMacDecoder.decode_burst` promotes its *whole*
/// input array to `int16` the moment any value falls outside `{0, 1}`:
///
/// ```text
/// if np.any((bits != 0) & (bits != 1)):
///     bits = bits.astype(np.int16, copy=False)
/// ```
///
/// An `0xFF` hard-bit erasure survives that cast as the plain integer
/// `255`. Every soft-bit consumer downstream (`tetra_scramb_soft`,
/// `viterbi_decode_cch`'s soft branch, …) reads **positive = confidently
/// `0`**, so a value of `255` is not an erasure to any of them — it is read
/// as the single most confident possible `0` bit. The Python reference
/// therefore silently *loses* every erasure the instant one appears
/// anywhere in what it otherwise treats as a "hard" burst, corrupting the
/// affected block's decode (here: the SCH/F block's CRC-16 fails).
///
/// Rust's [`Bits::Hard`] has no such promotion: `0xFF` is
/// [`tetra::lower_mac::HARD_ERASURE`] throughout the whole chain
/// (depuncturing, the Viterbi metric, …), which is exactly **osmo-tetra**'s
/// own hard-decision convention (`tetra_rcpc_depunct()` fills every
/// not-yet-received position with `0xFF`, and the C Viterbi implementation's
/// metric skips it). So on this one point Rust deliberately follows the C
/// oracle rather than the Python one — see the module docs in
/// `src/lower_mac/mod.rs` ("Hard bits — `u8`").
fn assert_erasure_quirk_divergence(name: &str, dir: &Path, rust: &Value, python: &Value) {
    let erasures = erasure_positions(&dir.join(format!("{name}.bits")));
    assert!(
        !erasures.is_empty(),
        "{name} is listed in ERASURE_QUIRK_FIXTURES but its .bits has no 'x'"
    );

    let rust_blocks = rust["blocks"].as_array().expect("rust blocks array");
    let python_blocks = python["blocks"].as_array().expect("python blocks array");
    assert_eq!(
        rust_blocks.len(),
        python_blocks.len(),
        "{name}: different number of decoded blocks"
    );

    let mut affected_blocks = 0usize;
    for (i, (r, p)) in rust_blocks.iter().zip(python_blocks).enumerate() {
        let block_type = r["block_type"].as_str().expect("block_type is a string");
        let blk_num = r["blk_num"].as_u64().expect("blk_num is an integer");
        let ranges = block_bit_ranges(block_type, blk_num);
        let is_affected = ranges.iter().any(|&(start, len)| {
            erasures
                .iter()
                .any(|&pos| pos >= start && pos < start + len)
        });

        if !is_affected {
            // Verified from the fixture itself (not assumed): no erasure
            // lands inside this block's on-air bits, so it carries no part
            // of the quirk and must still agree on every field, exactly
            // like every non-quirk burst.
            for field in COMPARISON_FIELDS {
                assert_eq!(
                    r[field], p[field],
                    "{name}: block {i} ({block_type}) has no erasures in its own range \
                     but field {field:?} disagrees anyway (rust={:?}, python={:?})",
                    r[field], p[field]
                );
            }
            continue;
        }

        affected_blocks += 1;
        let python_crc_ok = p["crc_ok"].as_bool().expect("crc_ok is a bool");
        let rust_crc_ok = r["crc_ok"].as_bool().expect("crc_ok is a bool");
        assert!(
            !python_crc_ok,
            "{name}: block {i} ({block_type}): expected the documented Python-side \
             crc_ok=false (0xFF promoted to a confident soft '0' corrupts the decode); \
             got crc_ok=true — either the quirk stopped reproducing or this fixture no \
             longer belongs in ERASURE_QUIRK_FIXTURES"
        );
        assert!(
            rust_crc_ok,
            "{name}: block {i} ({block_type}): expected Rust to still recover crc_ok=true \
             (0xFF treated as a genuine erasure, per osmo-tetra's hard-bit convention)"
        );

        // Rust's decoded payload must be the actual transmitted payload, not
        // merely "whatever crc_ok=true happens to report" — checked against
        // an independent re-derivation, not the stored JSON.
        if let Some(expected) = known_payload(name) {
            let rust_type1: Vec<u8> = r["type1_bits"]
                .as_array()
                .unwrap_or_else(|| panic!("{name}: block {i} has no type1_bits"))
                .iter()
                .map(|v| v.as_u64().expect("bit is 0/1") as u8)
                .collect();
            assert_eq!(
                rust_type1, expected,
                "{name}: block {i} ({block_type}) Rust's type1 doesn't match the known \
                 transmitted payload"
            );
        }
    }
    assert!(
        affected_blocks > 0,
        "{name} is listed in ERASURE_QUIRK_FIXTURES but no decoded block's on-air range \
         contains any of its erasure positions {erasures:?}"
    );
}

/// The exact 8 fixture names [`build_fixtures`] produces. Every one of them
/// must end up either compared (bit-exact) or pinned (a documented
/// divergence) below — a missing `.python.json` (or any other sidecar) is a
/// hard test failure, not a silent skip, so this suite cannot regress back
/// into "vacuously green" once the full fixture set exists.
const EXPECTED_FIXTURES: [&str; 8] = [
    "sync_a",
    "sync_b",
    "norm1_usage_low",
    "norm1_usage_high",
    "norm2_split",
    "norm1_rcpc_errors",
    "norm1_erasures",
    "norm2_rcpc_errors",
];

#[test]
fn rust_matches_python_decode_burst() {
    let dir = bursts_dir();
    assert!(
        dir.is_dir(),
        "{} does not exist; run `cargo test --test lower_mac_cross_oracle -- --ignored \
         generate_cross_oracle_fixtures` first",
        dir.display()
    );

    let mut compared = 0usize;
    let mut pinned = 0usize;
    for &name in &EXPECTED_FIXTURES {
        let bits_path = dir.join(format!("{name}.bits"));
        let meta_path = dir.join(format!("{name}.meta"));
        let rust_snapshot_path = dir.join(format!("{name}.rust.json"));
        let python_path = dir.join(format!("{name}.python.json"));
        for path in [&bits_path, &meta_path, &rust_snapshot_path, &python_path] {
            assert!(
                path.exists(),
                "{name}: missing fixture sidecar {} — every one of EXPECTED_FIXTURES needs a \
                 full .bits/.meta/.rust.json/.python.json set before this test can pass; \
                 regenerate with --ignored generate_cross_oracle_fixtures and produce the \
                 .python.json with the real Python reference (see this file's module docs)",
                path.display()
            );
        }

        // Live decode: parse the on-air bits and seed state straight from
        // the committed .bits/.meta, independent of whatever the committed
        // .rust.json snapshot claims. This is what actually exercises
        // `LowerMacDecoder` here — a real decoder regression (wrong block
        // concatenation order, wrong is_traffic threshold, ...) changes this
        // live decode and so cannot hide behind a stale snapshot.
        let bits_text = std::fs::read_to_string(&bits_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", bits_path.display()));
        let bits = ascii_to_bits(&bits_text);
        let (train_seq, train_name, state) = parse_meta(&meta_path);

        let mut decoder = LowerMacDecoder::new();
        if let Some((mcc, mnc, colour)) = state {
            decoder.set_network_identity(mcc, mnc, colour);
        }
        let blocks = decoder.decode_burst(&bits, train_seq);
        let live_json = decode_to_json(
            &train_name,
            (
                decoder.mcc(),
                decoder.mnc(),
                decoder.colour_code(),
                decoder.scramb_init(),
            ),
            &blocks,
        );

        // Snapshot-drift check: the live decode must still equal the
        // committed .rust.json exactly. This is independent of the oracle
        // comparison below — it catches the fixture going stale relative to
        // the decoder even in a hypothetical case where both still happen to
        // agree with Python.
        let rust_snapshot_text = std::fs::read_to_string(&rust_snapshot_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", rust_snapshot_path.display()));
        let rust_snapshot: Value =
            serde_json::from_str(&rust_snapshot_text).expect("parse .rust.json");
        assert_eq!(
            live_json, rust_snapshot,
            "{name}: a fresh live decode of the committed .bits/.meta disagrees with the \
             committed .rust.json snapshot — either the decoder regressed or the snapshot is \
             stale; regenerate with --ignored generate_cross_oracle_fixtures if the live \
             decode is the one that's correct"
        );

        let python_text = std::fs::read_to_string(&python_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", python_path.display()));
        let python_json: Value = serde_json::from_str(&python_text).expect("parse .python.json");

        if ERASURE_QUIRK_FIXTURES.contains(&name) {
            assert_erasure_quirk_divergence(name, &dir, &live_json, &python_json);
            pinned += 1;
        } else {
            assert_blocks_match(name, &live_json, &python_json);
            compared += 1;
        }
    }

    assert_eq!(
        compared + pinned,
        EXPECTED_FIXTURES.len(),
        "expected every EXPECTED_FIXTURES entry to be either compared or pinned"
    );
    eprintln!(
        "compared {compared} burst(s) bit-exactly (live decode), pinned {pinned} documented \
         divergence(s) against the Python oracle"
    );
}
