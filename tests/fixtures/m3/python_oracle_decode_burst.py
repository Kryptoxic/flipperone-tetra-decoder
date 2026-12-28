#!/usr/bin/env python3
"""Cross-oracle for M3 phase B: run the ORIGINAL LowerMacDecoder.decode_burst
over a 510-bit burst (typically one ENCODED by the Rust side) and dump what
the Python decodes, so Rust-encode → Python-decode → compare-with-Rust-decode
closes the loop even though the Python has no encoder of its own.

Usage: python_oracle_decode_burst.py <burst-file> --train SYNC|NORM_1|NORM_2
                                     [--soft] [--state mcc,mnc,colour] --out <json>
<burst-file>: one ASCII digit per hard bit (0/1, 'x' = erasure 0xFF), or with
--soft one signed integer per line. --state pre-seeds the decoder's scrambling
code as if an SB1 with that MCC/MNC/colour had already been decoded (needed
for NORM_* bursts); without it the Python leaves non-SB1 blocks undecoded.
"""
import argparse, json, os, sys
import numpy as np

sys.path.insert(0, os.path.expanduser("~/source/repos/syrex1013/TetraEar"))
from tetraear.core import lower_mac as lm  # noqa: E402


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("burst"); ap.add_argument("--train", required=True)
    ap.add_argument("--soft", action="store_true"); ap.add_argument("--state", default=None)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()

    text = open(a.burst).read().split()
    if a.soft:
        bits = np.array([int(t) for t in text], dtype=np.int16)
    else:
        s = "".join(text)
        bits = np.array([0xFF if c == "x" else int(c) for c in s], dtype=np.uint8)

    dec = lm.LowerMacDecoder()
    if a.state:
        mcc, mnc, colour = (int(v) for v in a.state.split(","))
        dec.mcc, dec.mnc, dec.colour_code = mcc, mnc, colour
        dec.scramb_init = lm.tetra_scramb_get_init(mcc, mnc, colour)

    blocks = dec.decode_burst(bits, lm.TrainSeq[a.train])
    out = {"train": a.train, "soft": a.soft, "state_after": {
               "mcc": dec.mcc, "mnc": dec.mnc, "colour_code": dec.colour_code,
               "scramb_init": dec.scramb_init},
           "blocks": []}
    for b in blocks:
        out["blocks"].append({
            "block_type": b.block_type.value, "blk_num": b.blk_num,
            "type1_bits": None if b.type1_bits is None else [int(v) for v in b.type1_bits],
            "crc_ok": bool(b.crc_ok), "scrambling_code": int(b.scrambling_code),
            "is_traffic": bool(b.is_traffic),
            "type4_bits": [int(v) for v in b.type4_bits],
            "codec_input": None if b.codec_input is None
                           else np.frombuffer(b.codec_input, dtype=np.int16).tolist(),
            "extra": b.extra})
    with open(a.out, "w") as f:
        json.dump(out, f, separators=(",", ":"))
    print(f"{len(blocks)} blocks -> {a.out}: " + ", ".join(
        f"{b.block_type.value}(crc_ok={b.crc_ok})" for b in blocks))


if __name__ == "__main__":
    main()
