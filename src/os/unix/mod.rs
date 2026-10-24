//! Unix mirrored mapping backend.
//!
//! [`map`] reserves `2 * bytes` bytes of address space and maps a single
//! `bytes`-byte shared-memory object into both halves of that reservation, so
//! the two views alias the same physical pages. [`unmap`] releases such a
//! reservation.

use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::error::AllocError;

#[cfg(any(target_os = "linux", target_os = "android"))]
mod memfd;
#[cfg(any(target_os = "linux", target_os = "android"))]
use memfd as backing;

#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
mod shm;
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
use shm as backing;

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
)))]
compile_error!(
    "libringbuf supports Linux, Android, macOS, FreeBSD, NetBSD, OpenBSD, and DragonFly BSD"
);

/// Cached page size; 0 means "not queried yet".
static PAGE_SIZE: AtomicUsize = AtomicUsize::new(0);

/// Returns the allocation granularity for mirrored mappings.
///
/// This is the OS page size, queried once with `sysconf(_SC_PAGESIZE)` and
/// cached. A non-positive or non-power-of-two result is rejected as
/// [`AllocError::Unsupported`], because the second view must begin at a
/// page-aligned address.
pub(crate) fn granularity() -> Result<usize, AllocError> {
    let cached = PAGE_SIZE.load(Ordering::Relaxed);
    if cached != 0 {
        return Ok(cached);
    }

    // SAFETY: `sysconf` has no preconditions and `_SC_PAGESIZE` is a valid
    // query on every supported Unix target.
    let raw = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let valid = usize::try_from(raw)
        .ok()
        .filter(|&page_size| page_size.is_power_of_two());
    match valid {
        Some(page_size) => {
            // A racing thread queries the same constant; whoever stores first
            // wins and both callers observe the same value.
            match PAGE_SIZE.compare_exchange(0, page_size, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => Ok(page_size),
                Err(existing) => Ok(existing),
            }
        }
        None => Err(AllocError::unsupported()),
    }
}

/// Returns the current process id.
///
/// [`crate::mapping::Mapping`] records and checks the pid only in debug builds;
/// the macOS/BSD `shm` backing object also mixes it into the shared-memory name
/// in every build. Linux release builds never call it, hence the `dead_code`
/// allowance.
#[allow(dead_code)]
pub(crate) fn current_pid() -> u32 {
    // SAFETY: `getpid` has no preconditions.
    unsafe { libc::getpid() as u32 }
}

/// Reads the calling thread's errno value.
///
/// Must be called immediately after the failing libc call, before any other
/// libc function can overwrite it. The accessor differs by C library: Linux
/// and DragonFly expose `__errno_location`, Android/NetBSD/OpenBSD expose
/// `__errno`, and Apple/FreeBSD expose `__error`.
#[cfg(any(target_os = "linux", target_os = "dragonfly"))]
fn errno() -> i32 {
    // SAFETY: `__errno_location` returns a valid pointer to the thread's errno.
    unsafe { *libc::__errno_location() }
}

/// Reads the calling thread's errno value.
///
/// Must be called immediately after the failing libc call, before any other
/// libc function can overwrite it.
#[cfg(any(target_os = "android", target_os = "netbsd", target_os = "openbsd"))]
fn errno() -> i32 {
    // SAFETY: `__errno` returns a valid pointer to the thread's errno.
    unsafe { *libc::__errno() }
}

/// Reads the calling thread's errno value.
///
/// Must be called immediately after the failing libc call, before any other
/// libc function can overwrite it.
#[cfg(any(target_os = "macos", target_os = "freebsd"))]
fn errno() -> i32 {
    // SAFETY: `__error` returns a valid pointer to the thread's errno.
    unsafe { *libc::__error() }
}

/// Releases a reservation created by [`map`].
///
/// `bytes` is the full length of the reservation, i.e. twice the length of one
/// view.
///
/// # Safety
///
/// `base` must be the pointer returned by a successful [`map`] call with a view
/// length of `bytes / 2`, that reservation must still be live, and it must not
/// be released more than once. No Rust reference into the mapping may outlive
/// the call.
pub(crate) unsafe fn unmap(base: NonNull<u8>, bytes: usize) {
    // SAFETY: the caller guarantees that `base` starts a live `bytes`-byte
    // reservation created by `map`.
    unsafe {
        libc::munmap(base.as_ptr().cast(), bytes);
    }
}

/// Reserves `2 * bytes` bytes and maps one `bytes`-byte shared-memory object
/// into both halves.
///
/// `bytes` must be non-zero and a multiple of [`granularity`]. The backing
/// object is zero-filled by the kernel. The caller owns the returned
/// reservation and must eventually pass it to [`unmap`].
pub(crate) fn map(bytes: usize) -> Result<NonNull<u8>, AllocError> {
    let gran = granularity()?;
    if bytes == 0 || bytes % gran != 0 {
        return Err(AllocError::os(libc::EINVAL));
    }
    let total = bytes.checked_mul(2).ok_or(AllocError::os(libc::EINVAL))?;

    // SAFETY: A fresh anonymous reservation is requested; `total` is checked
    // and the result is compared against `MAP_FAILED` below. The address is
    // only a hint and may be null.
    let raw = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            total,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if raw == libc::MAP_FAILED {
        return Err(AllocError::os(errno()));
    }
    let Some(base) = NonNull::new(raw.cast::<u8>()) else {
        // A successful mmap at address 0 is still ours to release.
        // SAFETY: `raw` (null) is the reservation start and `total` its exact
        // length.
        unsafe {
            libc::munmap(raw, total);
        }
        return Err(AllocError::os(libc::EINVAL));
    };

    let fd = match backing::create(bytes) {
        Ok(fd) => fd,
        Err(err) => {
            // SAFETY: `base` is the live reservation created above.
            unsafe { unmap(base, total) };
            return Err(err);
        }
    };

    // SAFETY: `fd` is an open shared-memory object owned by this function and
    // `bytes` fits `off_t` for every length that `mmap` accepted.
    if unsafe { libc::ftruncate(fd, bytes as libc::off_t) } == -1 {
        let code = errno();
        // SAFETY: `base` is the live reservation created above.
        unsafe { unmap(base, total) };
        // SAFETY: `fd` is still open and owned by this function.
        unsafe {
            libc::close(fd);
        }
        return Err(AllocError::os(code));
    }

    // SAFETY: `base` is our `2 * bytes` reservation and `MAP_FIXED` may only
    // replace mappings we already own there. The first view is exactly `bytes`
    // bytes, matching the backing object's truncated size.
    let first = unsafe {
        libc::mmap(
            base.as_ptr().cast(),
            bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED | libc::MAP_FIXED,
            fd,
            0,
        )
    };
    if first == libc::MAP_FAILED {
        let code = errno();
        // SAFETY: `base` is the live reservation created above.
        unsafe { unmap(base, total) };
        // SAFETY: `fd` is still open and owned by this function.
        unsafe {
            libc::close(fd);
        }
        return Err(AllocError::os(code));
    }

    // SAFETY: `base.add(bytes)` is the second, page-aligned half of our
    // reservation. `MAP_FIXED` again cannot clobber another owner's pages.
    let second = unsafe {
        libc::mmap(
            base.as_ptr().add(bytes).cast(),
            bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED | libc::MAP_FIXED,
            fd,
            0,
        )
    };
    if second == libc::MAP_FAILED {
        let code = errno();
        // SAFETY: `base` is the live reservation created above.
        unsafe { unmap(base, total) };
        // SAFETY: `fd` is still open and owned by this function.
        unsafe {
            libc::close(fd);
        }
        return Err(AllocError::os(code));
    }

    // SAFETY: `fd` is open and owned by this function; the mappings keep the
    // object alive after the descriptor is closed.
    unsafe {
        libc::close(fd);
    }

    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn granularity_is_a_power_of_two() {
        let g = granularity().unwrap();
        assert!(g.is_power_of_two(), "granularity {g}");
    }
}
