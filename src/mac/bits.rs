//! Reads fields out of a string of bits.
//!
//! TETRA sends the most significant bit of every field first (EN 300 392-2 annex E.1.1). There is no
//! other order, and so no argument to choose one.

/// The bits ended before the field did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Short;

/// Reads one field after the other. Each byte of the input is one bit.
#[derive(Debug, Clone)]
pub struct BitReader<'a> {
    bits: &'a [u8],
}

impl<'a> BitReader<'a> {
    /// Starts at the first bit.
    #[must_use]
    pub const fn new(bits: &'a [u8]) -> Self {
        Self { bits }
    }

    /// The next `len` bits as they are.
    ///
    /// # Errors
    ///
    /// If fewer are left. They stay unread.
    pub fn slice(&mut self, len: usize) -> Result<&'a [u8], Short> {
        let (field, rest) = self.bits.split_at_checked(len).ok_or(Short)?;
        self.bits = rest;
        Ok(field)
    }

    /// The next `len` bits as a number. Of more than 32 bits, the last 32 count.
    ///
    /// # Errors
    ///
    /// If fewer are left. They stay unread.
    pub fn take(&mut self, len: usize) -> Result<u32, Short> {
        self.slice(len).map(number)
    }

    /// The next `len` bits, of which there are at most 8, as a number.
    ///
    /// # Errors
    ///
    /// If fewer are left. They stay unread.
    pub fn small(&mut self, len: usize) -> Result<u8, Short> {
        debug_assert!(len <= 8);
        self.take(len).map(|value| value as u8)
    }

    /// The next bit.
    ///
    /// # Errors
    ///
    /// If there is none.
    pub fn flag(&mut self) -> Result<bool, Short> {
        self.take(1).map(|bit| bit == 1)
    }

    /// How many bits are left.
    #[must_use]
    pub const fn left(&self) -> usize {
        self.bits.len()
    }

    /// Everything that was not read yet.
    #[must_use]
    pub const fn rest(&self) -> &'a [u8] {
        self.bits
    }
}

/// Bits as a number, highest first.
#[must_use]
pub fn number(bits: &[u8]) -> u32 {
    bits.iter()
        .fold(0, |value, &bit| (value << 1) | u32::from(bit & 1))
}

/// Whole octets, highest bit first. Bits after the last whole one are left out.
#[must_use]
pub fn octets(bits: &[u8]) -> Vec<u8> {
    bits.as_chunks::<8>()
        .0
        .iter()
        .map(|octet| number(octet) as u8)
        .collect()
}
