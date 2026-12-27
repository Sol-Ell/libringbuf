#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]
#![doc = include_str!("../README.md")]

#[cfg(feature = "bytes")]
extern crate alloc;
#[cfg(any(test, feature = "std"))]
extern crate std;

#[cfg(feature = "bytes")]
mod buf_impl;
mod drain;
mod error;
mod into_iter;
#[cfg(feature = "std")]
mod io_impl;
mod mapping;
mod os;
mod ring_buf;
#[cfg(feature = "serde")]
mod serde_impl;
#[cfg(feature = "zeroize")]
mod zeroize_impl;

pub use drain::Drain;
pub use error::{TryPushError, TryReserveError, TryReserveErrorKind};
pub use into_iter::IntoIter;
pub use ring_buf::RingBuf;
