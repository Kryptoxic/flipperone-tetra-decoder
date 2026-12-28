#!/usr/bin/env python3
"""Golden-vector oracle for M3: run the ORIGINAL TetraEar lower_mac.py (an
osmo-tetra port) over deterministic inputs and dump stage-by-stage outputs.

Usage: PYTHONPATH=<numpy/scipy dir> python3 python_oracle_lower_mac.py --out lower_mac_vectors.json
Every vector records its full input so the Rust tests replay the same call.
"""
import argparse, json, os, sys
import numpy as np

sys.path.insert(0, os.path.expanduser("~/source/repos/syrex1013/TetraEar"))
from tetraear.core import lower_mac as lm  # noqa: E402


class Lcg:
    """Tiny deterministic PRNG so vectors never depend on numpy's RNG stream."""
    def __init__(self, seed): self.s = seed & 0xFFFFFFFFFFFFFFFF
    def next(self):
        self.s = (self.s * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
        return self.s >> 33
    def bits(self, n): return np.array([self.next() & 1 for _ in range(n)], dtype=np.uint8)
    def bits_with_erasures(self, n, every):
        b = self.bits(n)
        for i in range(0, n, every): b[i] = 0xFF
        return b
    def soft(self, n, zero_every=0):
        v = np.array([(self.next() % 255) - 127 for _ in range(n)], dtype=np.int16)
        if zero_every:
            for i in range(0, n, zero_every): v[i] = 0
        return v


def main():
    ap = argparse.ArgumentParser(); ap.add_argument("--out", required=True); a = ap.parse_args()
    rng = Lcg(0x5EED_0003)
    out = {"source": "tetraear/core/lower_mac.py (osmo-tetra port)", "vectors": {}}
    V = out["vectors"]

    # --- CRC-16 -------------------------------------------------------------
    V["crc16"] = []
    for n in (0, 1, 8, 76, 140, 284):
        b = rng.bits(n)
        V["crc16"].append({"bits": b.tolist(), "crc": lm.crc16_ccitt_bits(b)})

    # --- scrambling ---------------------------------------------------------
    V["scramb_get_init"] = []
    for mcc, mnc, colour in ((0, 0, 0), (260, 1, 1), (1023, 16383, 63), (234, 30, 7), (0x3FF + 1, 0x3FFF + 1, 64)):
        V["scramb_get_init"].append({"mcc": mcc, "mnc": mnc, "colour": colour,
                                     "init": lm.tetra_scramb_get_init(mcc, mnc, colour)})
    V["scramb_bits"] = []; V["scramb_soft"] = []
    for init in (lm.SCRAMB_INIT, lm.tetra_scramb_get_init(260, 1, 1), 0xFFFFFFFF, 0x80000001):
        for n in (30, 120, 216, 432):
            b = rng.bits(n)
            V["scramb_bits"].append({"init": init, "bits": b.tolist(), "out": lm.tetra_scramb_bits(init, b).tolist()})
            s = rng.soft(n)
            V["scramb_soft"].append({"init": init, "soft": s.tolist(), "out": lm.tetra_scramb_soft(init, s).tolist()})

    # --- block deinterleave (permutation recorded explicitly) ----------------
    V["block_deinterleave"] = []
    for bt, p in lm.BLOCK_PARAMS.items():
        if not p.interleave_a: continue
        k, a_ = p.type345_bits, p.interleave_a
        idx = np.arange(k, dtype=np.int16)
        V["block_deinterleave"].append({"block": bt.value, "k": k, "a": a_,
                                        "identity_in": idx.tolist(),
                                        "out": lm.block_deinterleave(k, a_, idx).tolist()})

    # --- RCPC depuncturing ---------------------------------------------------
    V["rcpc_depunct"] = []
    cases = [("2_3", 120, 320), ("2_3", 216, 576), ("2_3", 168, 448), ("2_3", 432, 1152),
             ("1_3", 168, 672), ("292_432", 432, 1168), ("148_432", 432, 1776),
             ("112_168", 168, 448), ("72_162", 162, 288), ("38_80", 80, 152)]
    for name, n_in, n_out in cases:
        b = rng.bits(n_in); s = rng.soft(n_in)
        V["rcpc_depunct"].append({"scheme": name, "in_len": n_in, "out_len": n_out,
                                  "hard_in": b.tolist(), "hard_out": lm.tetra_rcpc_depunct(name, b, n_out).tolist(),
                                  "soft_in": s.tolist(), "soft_out": lm.tetra_rcpc_depunct_soft(name, s, n_out).tolist()})

    # --- Viterbi ------------------------------------------------------------
    V["viterbi_cch"] = []
    for sym in (80, 144, 288):
        hard = rng.bits_with_erasures(sym * 4, 7)
        soft = rng.soft(sym * 4, zero_every=11)
        V["viterbi_cch"].append({"sym_count": sym,
                                 "hard_in": hard.tolist(), "hard_out": lm.viterbi_decode_cch(hard, sym).tolist(),
                                 "soft_in": soft.tolist(), "soft_out": lm.viterbi_decode_cch(soft, sym).tolist()})
    V["viterbi_tch"] = []
    for sym in (100, 137):
        hard = rng.bits_with_erasures(sym * 3, 5)
        V["viterbi_tch"].append({"sym_count": sym, "hard_in": hard.tolist(),
                                 "hard_out": lm.viterbi_decode_tch(hard, sym).tolist()})

    # --- AACH access-assign + cdecoder block --------------------------------
    V["decode_access_assign"] = []
    for _ in range(8):
        b = rng.bits(14)
        V["decode_access_assign"].append({"bits": b.tolist(), "dl_usage": lm.decode_access_assign(b)})
    V["build_cdecoder_block"] = []
    b = rng.bits(432); blk = np.frombuffer(lm.build_cdecoder_block(b), dtype=np.int16)
    V["build_cdecoder_block"].append({"type4_hard": b.tolist(), "block": blk.tolist()})
    s = rng.soft(432); blk = np.frombuffer(lm.build_cdecoder_block(s), dtype=np.int16)
    V["build_cdecoder_block"].append({"type4_soft": s.tolist(), "block": blk.tolist()})

    with open(a.out, "w") as f:
        json.dump(out, f, separators=(",", ":"))
    print(f"wrote {a.out}: " + ", ".join(f"{k}={len(v)}" for k, v in V.items()))


if __name__ == "__main__":
    main()
