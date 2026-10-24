//! Typed ownership of a mirrored mapping.
//!
//! [`Mapping<T>`] owns the `2 * cap` byte reservation that backs [`RingBuf<T>`]
//! and stores the capacity in *elements*. Byte sizes are computed only when the
//! mapping is created and dropped, so capacity queries and index arithmetic
//! never divide by `size_of::<T>()`.
//!
//! [`RingBuf<T>`]: crate::RingBuf

use core::mem::size_of;
use core::ptr::NonNull;

use crate::error::AllocError;
use crate::os::{map, unmap};

/// Owns the reservation for one buffer and remembers the element capacity.
///
/// For non-zero-sized `T`, `cap` is the number of elements that fit in one
/// view, and the reservation is `2 * cap * size_of::<T>()` bytes. For a
/// zero-sized `T`, no memory is ever mapped: the base is dangling, `cap` is
/// `usize::MAX`, and dropping the mapping is a no-op.
pub(crate) struct Mapping<T> {
    base: NonNull<T>,
    cap: usize, // elements
    #[cfg(debug_assertions)]
    pid: u32,
}

impl<T> Mapping<T> {
    /// Creates the sentinel used by a buffer that owns no mapped memory.
    ///
    /// The pointer is dangling but aligned for `T`. For a zero-sized `T` the
    /// capacity is `usize::MAX`, matching `Vec`'s zero-sized-type policy; for
    /// every other `T` it is zero.
    pub(crate) fn empty() -> Self {
        let cap = if size_of::<T>() == 0 { usize::MAX } else { 0 };
        Self {
            base: NonNull::dangling(),
            cap,
            #[cfg(debug_assertions)]
            pid: crate::os::current_pid(),
        }
    }

    /// Maps `cap` elements and returns their owner.
    ///
    /// `cap` must be non-zero and, for non-zero-sized `T`, the byte length
    /// `cap * size_of::<T>()` must be a non-zero multiple of the platform
    /// granularity. Ring buffers compute such a capacity before calling this;
    /// the checks in [`map`] reject invalid byte lengths.
    pub(crate) fn new(cap: usize) -> Result<Self, AllocError> {
        debug_assert!(size_of::<T>() != 0, "zero-sized mappings allocate nothing");
        // `RingBuf` checks this product before calling; keep the failure local
        // for direct users of `Mapping` instead of wrapping in release builds.
        let bytes = cap
            .checked_mul(size_of::<T>())
            .ok_or_else(AllocError::unsupported)?;
        let base = map(bytes)?;
        Ok(Self {
            base: base.cast(),
            cap,
            #[cfg(debug_assertions)]
            pid: crate::os::current_pid(),
        })
    }

    /// Returns the base address of the reservation.
    ///
    /// The `cap * size_of::<T>()` bytes at the returned address and the same
    /// number of bytes immediately after them alias the same memory. Callers
    /// must not create references that overlap across the two views.
    #[inline]
    pub(crate) fn as_ptr(&self) -> *mut T {
        self.base.as_ptr()
    }

    /// Returns the capacity of one view, in elements.
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.cap
    }

    /// Asserts, in debug builds, that this mapping belongs to the current
    /// process.
    ///
    /// Zero-capacity and zero-sized buffers own no mapped address space and are
    /// therefore exempt. Release builds compile the check (and its field) out.
    #[inline]
    pub(crate) fn assert_process(&self) {
        #[cfg(debug_assertions)]
        {
            if self.cap == 0 || size_of::<T>() == 0 {
                return;
            }
            assert!(
                self.pid == crate::os::current_pid(),
                "RingBuf memory is being used in a different process; buffers are not fork-safe. Create the buffer after fork."
            );
        }
    }

    /// Corrupts the recorded pid so tests can exercise [`Self::assert_process`].
    #[cfg(all(test, debug_assertions))]
    pub(crate) fn poison_pid_for_test(&mut self) {
        self.pid = crate::os::current_pid().wrapping_add(1);
    }
}

impl<T> Drop for Mapping<T> {
    fn drop(&mut self) {
        let size = size_of::<T>();
        if self.cap == 0 || size == 0 {
            return;
        }
        // `new` checked that `cap * size` fits and `map` checked that the
        // doubled reservation length fits, so this is the exact reservation.
        let bytes = self.cap * size;
        // SAFETY: `base` starts the live `2 * bytes` reservation created by
        // `map` for this mapping, and this `Drop` is the only owner that can
        // release it. No Rust references into the mapping outlive `self`.
        unsafe { unmap(self.base.cast(), bytes * 2) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os::granularity;

    /// A zero-sized type used to check the ZST exemptions.
    struct Zst;

    #[test]
    fn empty_mapping_capacities() {
        assert_eq!(Mapping::<u8>::empty().len(), 0);
        assert_eq!(Mapping::<[u8; 24]>::empty().len(), 0);
        assert_eq!(Mapping::<Zst>::empty().len(), usize::MAX);
    }

    #[test]
    fn two_views_alias_the_same_pages() {
        let cap = granularity().unwrap();
        let m = Mapping::<u8>::new(cap).unwrap();
        assert_eq!(m.len(), cap);
        // SAFETY: `m` owns a live `2 * cap` byte reservation, so both views and
        // the offsets below are inside it.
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
        let m = Mapping::<u8>::new(cap).unwrap();
        // SAFETY: `m` owns a live `cap` byte first view.
        let bytes = unsafe { core::slice::from_raw_parts(m.as_ptr(), cap) };
        assert!(bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn mapping_rejects_invalid_lengths() {
        assert!(Mapping::<u8>::new(0).is_err());
        let g = granularity().unwrap();
        assert!(Mapping::<u8>::new(g + 1).is_err());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn pid_mismatch_panics() {
        let mut m = Mapping::<u8>::new(granularity().unwrap()).unwrap();
        m.poison_pid_for_test();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| m.assert_process()));
        assert!(got.is_err());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn zst_mapping_is_exempt_from_the_pid_check() {
        let mut m = Mapping::<Zst>::empty();
        m.poison_pid_for_test();
        // A poisoned pid must not matter because a ZST owns no mapping.
        m.assert_process();
    }
}
