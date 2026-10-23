//! Platform-specific mirrored mapping backends.

// `Mapping` is consumed by `RingBuf` in a later task; until then nothing in the
// crate references this module's items.
#![allow(dead_code)]

#[cfg(not(any(unix, windows)))]
compile_error!("libringbuf supports Linux, Android, macOS, BSD Unix, and Windows");

#[cfg(unix)]
mod unix;
#[cfg(unix)]
#[allow(unused_imports)] // Consumed by `RingBuf` in a later task.
pub(crate) use unix::{Mapping, current_pid, granularity};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
#[allow(unused_imports)] // Consumed by `RingBuf` in a later task.
pub(crate) use windows::{Mapping, current_pid, granularity};
