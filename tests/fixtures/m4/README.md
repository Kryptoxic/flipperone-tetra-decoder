# Vectors of the old message parsers

From `Rust-TETRA-Decoder` 12780f6, `tests/fixtures/m4`. They record what the first program, in Python, made of made-up
input: random bits from a fixed seed, and PDUs assembled by hand. Nothing in them was ever on the air.

They are **not** a reference for the standard. The old parsers guessed in many places. `tests/mac_golden.rs` runs every
input through the parsers here, and explains each kind of difference.
