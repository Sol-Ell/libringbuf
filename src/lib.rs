#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

//! Mirrored (magic) ring buffer for zero-copy byte I/O.

#[cfg(test)]
extern crate std;

mod buf;
mod error;
mod into_iter;
mod os;
mod ring_buf;

pub use error::TryReserveError;
pub use into_iter::IntoIter;
pub use ring_buf::RingBuf;
