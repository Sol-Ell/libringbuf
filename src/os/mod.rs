//! Platform-specific mirrored mapping backends.
//!
//! Each backend provides byte-level [`map`] and [`unmap`] primitives plus the
//! platform [`granularity`]. The typed owner of a mapping lives in
//! [`crate::mapping`].

#[cfg(not(any(unix, windows)))]
compile_error!("libringbuf supports Linux, Android, macOS, BSD Unix, and Windows");

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{granularity, map, unmap};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{granularity, map, unmap};
