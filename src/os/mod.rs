//! Platform-specific mirrored mapping backends.

#[cfg(not(any(unix, windows)))]
compile_error!("libringbuf supports Linux, Android, macOS, BSD Unix, and Windows");

#[cfg(unix)]
mod unix;
// Re-exported as part of the os module surface; nothing outside the backend
// uses `current_pid` yet.
#[cfg(unix)]
#[allow(unused_imports)]
pub(crate) use unix::current_pid;
#[cfg(unix)]
pub(crate) use unix::{Mapping, granularity};

#[cfg(windows)]
mod windows;
// Re-exported as part of the os module surface; nothing outside the backend
// uses `current_pid` yet.
#[cfg(windows)]
#[allow(unused_imports)]
pub(crate) use windows::current_pid;
#[cfg(windows)]
pub(crate) use windows::{Mapping, granularity};
