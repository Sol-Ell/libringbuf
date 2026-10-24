//! Unix mirrored mapping backend.
//!
//! A `Mapping` reserves `2 * cap` bytes of address space and maps a single
//! `cap`-byte shared-memory object into both halves of that reservation, so
//! the two views alias the same physical pages.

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
/// `Mapping` records and checks the pid only in debug builds; the macOS/BSD
/// `shm` backing object also mixes it into the shared-memory name in every
/// build. Linux release builds never call it, hence the `dead_code` allowance.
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

/// Unmaps a reservation created by `Mapping::new`.
fn unmap(base: NonNull<u8>, len: usize) {
    // SAFETY: `base` is the start of a live mapping of `len` bytes owned by
    // the caller. Unmapping it invalidates no Rust references, because
    // `Mapping` only ever hands out raw pointers and its `Drop` runs only
    // after every borrow of `self` has ended.
    unsafe {
        libc::munmap(base.as_ptr().cast(), len);
    }
}

/// A `2 * cap` byte reservation whose two `cap`-byte halves map the same
/// shared-memory object.
///
/// # Aliasing
///
/// `base[0..cap]` and `base[cap..2 * cap]` are two virtual views of the same
/// bytes: a write through either view is immediately visible through the
/// other. The mapping is exclusively owned by this value, and callers must
/// not materialize overlapping `&mut` slices across the two views. The ring
/// buffer only ever exposes one contiguous span at a time, or spans that are
/// disjoint in the logical buffer even though their virtual addresses alias.
pub(crate) struct Mapping {
    base: NonNull<u8>,
    cap: usize,
    #[cfg(debug_assertions)]
    pid: u32,
}

impl Mapping {
    /// Creates the zero-capacity sentinel used by an empty [`ByteRingBuf`].
    ///
    /// It owns no address space; [`Drop`] is a no-op for it. The dangling
    /// pointer is never dereferenced because the buffer's capacity is zero.
    pub(crate) fn empty() -> Self {
        Self {
            base: NonNull::dangling(),
            cap: 0,
            #[cfg(debug_assertions)]
            pid: current_pid(),
        }
    }

    /// Creates a mirrored mapping of `cap` bytes.
    ///
    /// `cap` must be non-zero and a multiple of [`granularity`]. The backing
    /// object is zero-filled by the kernel.
    pub(crate) fn new(cap: usize) -> Result<Self, AllocError> {
        let gran = granularity()?;
        if cap == 0 || cap % gran != 0 {
            return Err(AllocError::os(libc::EINVAL));
        }
        let total = cap.checked_mul(2).ok_or(AllocError::os(libc::EINVAL))?;

        // SAFETY: A fresh anonymous reservation is requested; `total` is
        // checked and the result is compared against `MAP_FAILED` below.
        // The address is only a hint and may be null.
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
            // SAFETY: `raw` (null) is the reservation start and `total` its
            // exact length.
            unsafe {
                libc::munmap(raw, total);
            }
            return Err(AllocError::os(libc::EINVAL));
        };

        let fd = match backing::create(cap) {
            Ok(fd) => fd,
            Err(err) => {
                unmap(base, total);
                return Err(err);
            }
        };

        // SAFETY: `fd` is an open shared-memory object owned by this function
        // and `cap` fits `off_t` for every cap that `mmap` accepted.
        if unsafe { libc::ftruncate(fd, cap as libc::off_t) } == -1 {
            let code = errno();
            unmap(base, total);
            // SAFETY: `fd` is still open and owned by this function.
            unsafe {
                libc::close(fd);
            }
            return Err(AllocError::os(code));
        }

        // SAFETY: `base` is our `2 * cap` reservation and `MAP_FIXED` may only
        // replace mappings we already own there. The first view is exactly
        // `cap` bytes, matching the backing object's truncated size.
        let first = unsafe {
            libc::mmap(
                base.as_ptr().cast(),
                cap,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_FIXED,
                fd,
                0,
            )
        };
        if first == libc::MAP_FAILED {
            let code = errno();
            unmap(base, total);
            // SAFETY: `fd` is still open and owned by this function.
            unsafe {
                libc::close(fd);
            }
            return Err(AllocError::os(code));
        }

        // SAFETY: `base.add(cap)` is the second, page-aligned half of our
        // reservation. `MAP_FIXED` again cannot clobber another owner's pages.
        let second = unsafe {
            libc::mmap(
                base.as_ptr().add(cap).cast(),
                cap,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_FIXED,
                fd,
                0,
            )
        };
        if second == libc::MAP_FAILED {
            let code = errno();
            unmap(base, total);
            // SAFETY: `fd` is still open and owned by this function.
            unsafe {
                libc::close(fd);
            }
            return Err(AllocError::os(code));
        }

        // SAFETY: `fd` is open and owned by this function; the mappings keep
        // the object alive after the descriptor is closed.
        unsafe {
            libc::close(fd);
        }

        #[cfg(debug_assertions)]
        let pid = current_pid();
        Ok(Self {
            base,
            cap,
            #[cfg(debug_assertions)]
            pid,
        })
    }

    /// Returns the base address of the reservation.
    ///
    /// The `cap` bytes at the returned address and the `cap` bytes at
    /// `base.add(cap)` alias the same memory. Callers must not create
    /// references that overlap across the two views.
    pub(crate) fn as_ptr(&self) -> *mut u8 {
        self.base.as_ptr()
    }

    /// Returns the capacity of one view, in bytes.
    pub(crate) fn len(&self) -> usize {
        self.cap
    }

    /// Panics if this mapping is being used from a process other than the
    /// one that created it.
    #[cfg(debug_assertions)]
    pub(crate) fn assert_process(&self) {
        assert!(
            self.pid == current_pid(),
            "ByteRingBuf memory is being used in a different process; buffers are not fork-safe. Create the buffer after fork."
        );
    }

    /// Corrupts the recorded pid so tests can exercise [`Self::assert_process`].
    #[cfg(all(test, debug_assertions))]
    pub(crate) fn poison_pid_for_test(&mut self) {
        self.pid = current_pid().wrapping_add(1);
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        if self.cap == 0 {
            return;
        }
        // `cap * 2` was checked when the mapping was created, so the length
        // here matches the original reservation exactly.
        unmap(self.base, self.cap * 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn granularity_is_a_power_of_two() {
        let g = granularity().unwrap();
        assert!(g.is_power_of_two(), "granularity {g}");
    }

    #[test]
    fn two_views_alias_the_same_pages() {
        let cap = granularity().unwrap();
        let m = Mapping::new(cap).unwrap();
        assert_eq!(m.len(), cap);
        unsafe {
            *m.as_ptr() = 0xAB;
            assert_eq!(*m.as_ptr().add(cap), 0xAB);
            *m.as_ptr().add(cap + 3) = 0xCD;
            assert_eq!(*m.as_ptr().add(3), 0xCD);
        }
    }

    #[test]
    fn mapping_is_zeroed() {
        let cap = granularity().unwrap();
        let m = Mapping::new(cap).unwrap();
        let bytes = unsafe { core::slice::from_raw_parts(m.as_ptr(), cap) };
        assert!(bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn mapping_rejects_invalid_lengths() {
        assert!(Mapping::new(0).is_err());
        let g = granularity().unwrap();
        assert!(Mapping::new(g + 1).is_err());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn pid_mismatch_panics() {
        let mut m = Mapping::new(granularity().unwrap()).unwrap();
        m.poison_pid_for_test();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| m.assert_process()));
        assert!(got.is_err());
    }
}
