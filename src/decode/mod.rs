//! From bursts to messages, and what is known about cells, carriers and calls.
//!
//! Belongs here: the chain through the layers below, and the state it needs.
//! Does not belong here: threads, clocks, files and devices.
//!
//! [`carrier`] turns the bursts of a carrier into blocks with a time, [`reader`] turns those into
//! messages, and [`session`] keeps track of cells, slots and calls.

pub mod call;
pub mod carrier;
pub mod reader;
pub mod reference;
pub mod session;
