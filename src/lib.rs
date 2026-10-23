#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

//! Mirrored (magic) ring buffer for zero-copy byte I/O.

#[cfg(test)]
extern crate std;

mod error;
mod os;
mod ring_buf;

pub use error::TryReserveError;
pub use ring_buf::RingBuf;
