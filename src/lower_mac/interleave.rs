// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Contains code derived from osmo-tetra (`tetra_interleave.c`),
// (C) 2011 Harald Welte <laforge@gnumonks.org>
// Ported to Rust and modified in 2026. See NOTICE.md.
// Ported from Rust-TETRA-Decoder 12780f6, src/lower_mac/interleave.rs.

//! Block (de)interleaving (EN 300 392-2 §8.2.4; osmo-tetra `tetra_interleave.c`).
//!
//! Interleaving spreads the type-3 bits of a block across the whole burst so a
//! fading dip damages many *independent* positions of the convolutional code
//! rather than one contiguous run it could never repair. TETRA uses the
//! *block* interleaver of §8.2.4.1 for phase modulation: for a block of `K`
//! bits and a block-specific parameter `a`,
//!
//! ```text
//! k(i) = 1 + ((a * i) mod K)      for i = 1 .. K
//! ```
//!
//! and the interleaver writes input bit `i` to output position `k(i)`. The
//! deinterleaver runs the same index function in the other direction, reading
//! input position `k(i)` into output position `i`. osmo-tetra
//! `tetra_interleave.c`:
//!
//! ```c
//! void block_interleave(uint32_t K, uint32_t a, const uint8_t *in, uint8_t *out)
//! {   for (i = 1; i <= K; i++) { uint32_t k = block_interl_func(K, a, i);
//!         out[k-1] = in[i-1]; } }
//!
//! void block_deinterleave(uint32_t K, uint32_t a, const uint8_t *in, uint8_t *out)
//! {   for (i = 1; i <= K; i++) { uint32_t k = block_interl_func(K, a, i);
//!         out[i-1] = in[k-1]; } }
//! ```
//!
//! `block_deinterleave()` in `tetraear/core/lower_mac.py` is the same loop.
//!
//! `(K, a)` per block type (§8.2.4.1, and [`crate::lower_mac::BLOCK_PARAMS`]):
//!
//! | Block | `K` | `a` |
//! |-------|-----|-----|
//! | SB1 | 120 | 11 |
//! | SB2 / NDB | 216 | 101 |
//! | SCH/HU | 168 | 13 |
//! | SCH/F | 432 | 103 |
//! | AACH (BBK) | 30 | *not interleaved* |
//!
//! Every listed `a` is coprime with its `K`, so `k(i)` is a bijection on
//! `1..=K` and the two directions are exact inverses.
//!
//! The functions are generic over the element type so the same code serves the
//! hard (`u8`) and soft (`i16`) paths — interleaving only moves values around,
//! it never interprets them.

/// The block interleaving index function of EN 300 392-2 §8.2.4.1:
/// `k(i) = 1 + ((a · i) mod K)`, 1-based in both `i` and the result.
///
/// osmo-tetra `block_interl_func()`. Returns `1` when `k == 0`, which is the
/// degenerate "no interleaving configured" case rather than a real block.
#[must_use]
pub fn block_interl_func(k: usize, a: u32, i: usize) -> usize {
    if k == 0 {
        return 1;
    }
    1 + ((a as usize).wrapping_mul(i) % k)
}

/// Deinterleaves `k` values: `out[i - 1] = data[k(i) - 1]` for `i = 1..=k`.
///
/// Exact port of osmo-tetra's `block_deinterleave()` and of
/// `block_deinterleave()` in `lower_mac.py`. Converts type-4 bits back to
/// type-3 bits.
///
/// Returns an empty vector when `data` holds fewer than `k` values — the block
/// is unrecoverable and the lower MAC must not panic on a truncated burst.
/// Callers in this crate always pass exactly `k` values.
///
/// ```
/// use tetra::lower_mac::interleave::block_deinterleave;
/// // K = 5, a = 2: k(i) = 1 + (2i mod 5) = 3, 5, 2, 4, 1.
/// let data = [10u8, 20, 30, 40, 50];
/// assert_eq!(block_deinterleave(5, 2, &data), vec![30, 50, 20, 40, 10]);
/// ```
#[must_use]
pub fn block_deinterleave<T: Copy>(k: usize, a: u32, data: &[T]) -> Vec<T> {
    if data.len() < k {
        return Vec::new();
    }
    (1..=k)
        .map(|i| data[block_interl_func(k, a, i) - 1])
        .collect()
}

/// Allocation-free [`block_deinterleave`].
///
/// Writes `k` values into `out`. Returns `false` (leaving `out` untouched) if
/// either slice is shorter than `k`.
#[must_use]
pub fn block_deinterleave_into<T: Copy>(k: usize, a: u32, data: &[T], out: &mut [T]) -> bool {
    if data.len() < k || out.len() < k {
        return false;
    }
    for i in 1..=k {
        out[i - 1] = data[block_interl_func(k, a, i) - 1];
    }
    true
}

/// Interleaves `k` values: `out[k(i) - 1] = data[i - 1]` for `i = 1..=k`.
///
/// Exact port of osmo-tetra's `block_interleave()`; the inverse of
/// [`block_deinterleave`] whenever `a` and `k` are coprime (which every
/// `(K, a)` pair in [`crate::lower_mac::BLOCK_PARAMS`] is). Converts type-3
/// bits to type-4 bits, i.e. this is the encoder side, present so tests can
/// build round-trip vectors.
///
/// Returns an empty vector when `data` holds fewer than `k` values. If `a` and
/// `k` were *not* coprime some output positions would never be written; they
/// keep the corresponding input value rather than being left undefined as they
/// would be in C.
#[must_use]
pub fn block_interleave<T: Copy>(k: usize, a: u32, data: &[T]) -> Vec<T> {
    if data.len() < k {
        return Vec::new();
    }
    let mut out = data[..k].to_vec();
    for i in 1..=k {
        out[block_interl_func(k, a, i) - 1] = data[i - 1];
    }
    out
}

/// Allocation-free [`block_interleave`].
///
/// Writes `k` values into `out`. Returns `false` (leaving `out` untouched) if
/// either slice is shorter than `k`. Unlike [`block_interleave`], positions the
/// index function never reaches keep whatever `out` already held.
#[must_use]
pub fn block_interleave_into<T: Copy>(k: usize, a: u32, data: &[T], out: &mut [T]) -> bool {
    if data.len() < k || out.len() < k {
        return false;
    }
    for i in 1..=k {
        out[block_interl_func(k, a, i) - 1] = data[i - 1];
    }
    true
}

#[cfg(test)]
#[path = "../../tests/unit/lower_mac/interleave/tests.rs"]
mod tests;
