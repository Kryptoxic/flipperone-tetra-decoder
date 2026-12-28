"""Run the unmodified TetraEar Python lower_mac RCPC/Viterbi functions and emit
golden vectors as JSON, for differential testing against the Rust port.

Usage: python3 oracle.py <out.json>   (run from anywhere; paths are relative
to this file and to a clone of the reference in the directory named below).
"""

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import npshim

np = npshim.install()
REFERENCE_ROOT = os.path.expanduser("~/source/repos/syrex1013/TetraEar")
sys.path.insert(0, REFERENCE_ROOT)

import importlib.util

spec = importlib.util.spec_from_file_location(
    "lm", os.path.join(REFERENCE_ROOT, "tetraear/core/lower_mac.py")
)
lm = importlib.util.module_from_spec(spec)
sys.modules["lm"] = lm
spec.loader.exec_module(lm)


class Lcg:
    def __init__(self, seed):
        self.s = seed & 0xFFFFFFFFFFFFFFFF

    def next(self):
        self.s = (self.s * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
        return self.s

    def bits(self, n):
        return [(self.next() >> 33) & 1 for _ in range(n)]

    def bytes_mod(self, n, m):
        return [(self.next() >> 33) % m for _ in range(n)]


SCHEMES = [
    ("2_3", 80, 120, 4),
    ("1_3", 80, 240, 4),
    ("292_432", 292, 432, 4),
    ("148_432", 148, 432, 4),
    ("112_168", 112, 168, 3),
    ("72_162", 72, 162, 3),
    ("38_80", 38, 80, 3),
]

out = {"depunct": [], "depunct_soft": [], "viterbi_cch": [], "viterbi_tch": []}

rng = Lcg(0xABCDEF0123456789)

for name, t2, t3, rate in SCHEMES:
    mother_len = t2 * rate
    # hard depuncture with a pseudo-random type-3 block containing erasures
    data = [[0, 1, 0xFF][v] for v in rng.bytes_mod(t3, 3)]
    arr = np.array(data, dtype=np.uint8)
    res = lm.tetra_rcpc_depunct(name, arr, mother_len)
    out["depunct"].append({"scheme": name, "in": data, "out_len": mother_len, "out": res.tolist()})

    # soft depuncture
    sdata = [v - 128 for v in rng.bytes_mod(t3, 256)]
    sarr = np.array(sdata, dtype=np.int16)
    sres = lm.tetra_rcpc_depunct_soft(name, sarr, mother_len)
    out["depunct_soft"].append(
        {"scheme": name, "in": sdata, "out_len": mother_len, "out": sres.tolist()}
    )

    # a short out_len that exercises the 0 < k <= out_len guard
    res2 = lm.tetra_rcpc_depunct(name, arr, 7)
    out["depunct"].append({"scheme": name, "in": data, "out_len": 7, "out": res2.tolist()})

# Viterbi CCH: random hard type-3 depunctured blocks (with erasures)
for n in (10, 80, 144, 288):
    data = [[0, 1, 0xFF][v] for v in rng.bytes_mod(n * 4, 3)]
    arr = np.array(data, dtype=np.uint8)
    res = lm.viterbi_decode_cch(arr, n)
    out["viterbi_cch"].append({"n": n, "in": data, "out": res.tolist(), "soft": False})

# Viterbi CCH soft path (int16 input takes the `else` branch of the dtype check)
for n in (10, 80, 144):
    data = [v - 128 for v in rng.bytes_mod(n * 4, 256)]
    arr = np.array(data, dtype=np.int16)
    res = lm.viterbi_decode_cch(arr, n)
    out["viterbi_cch"].append({"n": n, "in": data, "out": res.tolist(), "soft": True})

# Viterbi TCH
for n in (10, 112, 137):
    data = [[0, 1, 0xFF][v] for v in rng.bytes_mod(n * 3, 3)]
    arr = np.array(data, dtype=np.uint8)
    res = lm.viterbi_decode_tch(arr, n)
    out["viterbi_tch"].append({"n": n, "in": data, "out": res.tolist()})

# Trellis tables straight from the reference module.
out["tables"] = {
    "cch_next_output": lm.CONV_CCH_NEXT_OUTPUT.tolist(),
    "cch_next_state": lm.CONV_CCH_NEXT_STATE.tolist(),
    "tch_next_output": lm.CONV_TCH_NEXT_OUTPUT.tolist(),
    "tch_next_state": lm.CONV_TCH_NEXT_STATE.tolist(),
    "p_rate2_3": lm.P_RATE2_3,
    "p_rate1_3": lm.P_RATE1_3,
    "p_rate8_12": lm.P_RATE8_12,
    "p_rate8_18": lm.P_RATE8_18,
    "p_rate8_17": lm.P_RATE8_17,
    "punct": {
        k: {"t": v.t, "period": v.period, "p": v.p, "i": [v.i_func(j) for j in range(1, 500)]}
        for k, v in lm.PUNCTURERS.items()
    },
}

json.dump(out, open(sys.argv[1], "w"))
print("wrote", sys.argv[1])
