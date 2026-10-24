//! Platform-specific mirrored mapping backends.
//!
//! Each backend provides byte-level [`map`] and [`unmap`] primitives plus the
//! platform [`granularity`] and [`current_pid`]. The typed owner of a mapping
//! lives in [`crate::mapping`].

#[cfg(not(any(unix, windows)))]
compile_error!("libringbuf supports Linux, Android, macOS, BSD Unix, and Windows");

#[cfg(unix)]
mod unix;
#[cfg(unix)]
#[allow(unused_imports)] // `current_pid` is only read by the debug fork guard
pub(crate) use unix::{current_pid, granularity, map, unmap};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
#[allow(unused_imports)] // `current_pid` is only read by the debug fork guard
pub(crate) use windows::{current_pid, granularity, map, unmap};
