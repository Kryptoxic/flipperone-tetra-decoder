#!/usr/bin/env python3
"""Flattens `oracle.py`'s JSON output into the compact, line-per-record text
format `conv_golden.txt` ships in (and `tests/lower_mac_conv.rs` reads).

One record per line, space-separated fields, comma-separated number lists:

    DEPUNCT     <scheme> <out_len> <in> <out>
    DEPUNCTSOFT <scheme> <out_len> <in> <out>
    VITCCH      <n> <soft:0|1> <in> <out>
    VITTCH      <n> <in> <out>
    TABLE       <name> <flattened values>
    PUNCT       <scheme> <t> <period> <p table> <i_func(1..500)>

Usage: python3 json_to_golden_txt.py <in.json> <out.txt>
"""

import json
import sys


def nums(xs):
    return ",".join(str(int(x)) for x in xs)


def flatten(rows):
    return [x for row in rows for x in row]


def main():
    data = json.load(open(sys.argv[1]))
    lines = []

    for r in data["depunct"]:
        lines.append(f"DEPUNCT {r['scheme']} {r['out_len']} {nums(r['in'])} {nums(r['out'])}")
    for r in data["depunct_soft"]:
        lines.append(f"DEPUNCTSOFT {r['scheme']} {r['out_len']} {nums(r['in'])} {nums(r['out'])}")
    for r in data["viterbi_cch"]:
        lines.append(f"VITCCH {r['n']} {1 if r['soft'] else 0} {nums(r['in'])} {nums(r['out'])}")
    for r in data["viterbi_tch"]:
        lines.append(f"VITTCH {r['n']} {nums(r['in'])} {nums(r['out'])}")

    tables = data["tables"]
    for name in (
        "cch_next_output",
        "cch_next_state",
        "tch_next_output",
        "tch_next_state",
        "p_rate2_3",
        "p_rate1_3",
        "p_rate8_12",
        "p_rate8_18",
        "p_rate8_17",
    ):
        rows = tables[name]
        values = flatten(rows) if rows and isinstance(rows[0], list) else rows
        lines.append(f"TABLE {name} {nums(values)}")

    for scheme, p in tables["punct"].items():
        lines.append(
            f"PUNCT {scheme} {p['t']} {p['period']} {nums(p['p'])} {nums(p['i'])}"
        )

    open(sys.argv[2], "w").write("\n".join(lines) + "\n")
    print(f"wrote {len(lines)} records to {sys.argv[2]}")


if __name__ == "__main__":
    main()
