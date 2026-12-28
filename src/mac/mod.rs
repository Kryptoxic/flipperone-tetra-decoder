//! The messages of the protocol, as data.
//!
//! Belongs here: parsers for MAC PDUs, fragments, LLC, MLE, MM, CMCE, SDS and location, and
//! labels for the kind of encryption. Of state, only what puts a message together that came in
//! pieces.
//! Does not belong here: what the messages mean for calls and radios, and decryption of any kind.
//!
//! The order of the layers, from the block to the message: [`pdu`], [`reassembly`], [`llc`],
//! [`mle`], and then [`mm`] or [`cmce`].

pub mod bits;
pub mod broadcast;
pub mod cmce;
pub mod elements;
pub mod llc;
pub mod location;
pub mod mle;
pub mod mm;
pub mod operators;
pub mod pdu;
pub mod reassembly;
pub mod sds;
pub mod security;
pub mod subscriber;
pub mod text;
