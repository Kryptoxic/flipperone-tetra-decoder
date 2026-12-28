//! The optional elements at the end of layer 3 messages: EN 300 392-2 annex E.1.1 and E.2.1.
//!
//! After the mandatory fields comes the O-bit: are there optional elements at all? Then, for each
//! element of type 2 that the message defines, a P-bit and the element if the P-bit is 1. Then an
//! M-bit before each element of type 3 or 4, which tells its own name and length, and a last M-bit
//! of 0. Messages of the MLE have no elements of type 3 and 4, and no M-bit.

use super::bits::{BitReader, Short};

/// What a message defines as one of its elements of type 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// So many bits.
    Bits(usize),
    /// The type of an address in 2 bits, then the address: 24 bits for type 1, 48 for type 2. There
    /// is no P-bit between them.
    Party,
}

/// An element of type 3 or 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Element<'a> {
    /// What it is. The meaning depends on the protocol.
    pub id: u8,
    /// Its contents.
    pub bits: &'a [u8],
}

/// The optional part of a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Optional<'a> {
    /// The elements of type 2, in the order they were asked for.
    pub fields: Vec<Option<&'a [u8]>>,
    /// The elements of types 3 and 4, unknown ones included.
    pub elements: Vec<Element<'a>>,
    /// The message ended too early, or made no sense. What is here came before that.
    pub truncated: bool,
}

impl<'a> Optional<'a> {
    /// Reads the O-bit, the elements of type 2, and those of types 3 and 4.
    pub fn read(r: &mut BitReader<'a>, fields: &[Field]) -> Self {
        let mut found = Self::default();
        let result = found
            .read_fields(r, fields)
            .and_then(|any| if any { found.read_elements(r) } else { Ok(()) });
        found.truncated = result.is_err();
        found
    }

    /// Reads the O-bit and the elements of type 2, and no further.
    pub fn without_m_bit(r: &mut BitReader<'a>, fields: &[Field]) -> Self {
        let mut found = Self::default();
        found.truncated = found.read_fields(r, fields).is_err();
        found
    }

    /// The bits of a field, if it is there.
    #[must_use]
    pub fn field(&self, index: usize) -> Option<BitReader<'a>> {
        self.fields
            .get(index)
            .copied()
            .flatten()
            .map(BitReader::new)
    }

    /// The value of a field of up to 32 bits, if it is there.
    #[must_use]
    pub fn value(&self, index: usize) -> Option<u32> {
        self.field(index)
            .and_then(|mut field| field.take(field.left()).ok())
    }

    /// The first element with this name.
    #[must_use]
    pub fn element(&self, id: u8) -> Option<BitReader<'a>> {
        self.elements
            .iter()
            .find(|element| element.id == id)
            .map(|element| BitReader::new(element.bits))
    }

    /// Returns the O-bit.
    fn read_fields(&mut self, r: &mut BitReader<'a>, fields: &[Field]) -> Result<bool, Short> {
        self.fields = vec![None; fields.len()];
        if !r.flag()? {
            return Ok(false);
        }
        for (place, field) in self.fields.iter_mut().zip(fields) {
            if !r.flag()? {
                continue;
            }
            let len = match field {
                Field::Bits(len) => *len,
                Field::Party => match r.clone().take(2)? {
                    1 => 2 + 24,
                    2 => 2 + 48,
                    // Table 14.39 does not allow the others here, and tells no length.
                    _ => return Err(Short),
                },
            };
            *place = Some(r.slice(len)?);
        }
        Ok(true)
    }

    fn read_elements(&mut self, r: &mut BitReader<'a>) -> Result<(), Short> {
        // Every round takes 17 bits or more, so this ends.
        while r.flag()? {
            let id = r.small(4)?;
            let len = r.take(11)? as usize;
            if len == 0 {
                // Reserved. Where the next element begins is anyone's guess.
                return Err(Short);
            }
            let bits = r.slice(len)?;
            self.elements.push(Element { id, bits });
        }
        Ok(())
    }
}
