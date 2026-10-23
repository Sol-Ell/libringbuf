#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

//! Mirrored (magic) ring buffer for zero-copy byte I/O.

#[cfg(test)]
extern crate std;

mod error;

pub use error::TryReserveError;
