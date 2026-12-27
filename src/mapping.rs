//! Typed ownership of a mirrored mapping.
//!
//! [`Mapping<T>`] owns the `2 * cap` byte reservation that backs [`RingBuf<T>`]
//! and stores the capacity in *elements*. Byte sizes are computed only when the
//! mapping is created and dropped, so capacity queries and index arithmetic
//! never divide by `size_of::<T>()`.
//!
//! [`RingBuf<T>`]: crate::RingBuf

use core::mem::{ManuallyDrop, size_of};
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
}

impl<T> Mapping<T> {
    /// Creates the sentinel used by a buffer that owns no mapped memory.
    ///
    /// The pointer is dangling but aligned for `T`. For a zero-sized `T` the
    /// capacity is `usize::MAX`, matching `Vec`'s zero-sized-type policy; for
    /// every other `T` it is zero.
    pub(crate) const fn empty() -> Self {
        let cap = if size_of::<T>() == 0 { usize::MAX } else { 0 };
        Self {
            base: NonNull::dangling(),
            cap,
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
    pub(crate) const fn len(&self) -> usize {
        self.cap
    }

    /// Reinterprets this mapping as a reservation of `cap` `U` elements.
    ///
    /// The reservation itself is unchanged: the byte length and (for
    /// non-zero-sized types) the base address are kept, so dropping the returned
    /// mapping releases exactly the same memory. For non-zero-sized `T` and `U`
    /// this requires `cap * size_of::<U>()` to equal `self.cap * size_of::<T>()`;
    /// zero-capacity and zero-sized mappings use a dangling, properly aligned
    /// pointer instead.
    ///
    /// A cast cannot change zero-sizedness: the two types must both be
    /// zero-sized or both be non-zero-sized. A zero-sized cast must also keep
    /// the same element capacity, because there is no byte length or base
    /// address to compare.
    ///
    /// # Panics
    ///
    /// Panics if the cast would change zero-sizedness, if a zero-sized cast
    /// changes the element capacity, or if the byte length of a non-zero-sized
    /// reservation would change. Any of those means a caller computed a
    /// capacity for the wrong element size; reusing the mapping would leak or
    /// unmap the wrong length.
    pub(crate) fn cast_with_cap<U>(self, cap: usize) -> Mapping<U> {
        let t_zst = size_of::<T>() == 0;
        let u_zst = size_of::<U>() == 0;
        assert_eq!(
            t_zst, u_zst,
            "an in-place cast must preserve zero-sizedness"
        );
        if u_zst {
            assert_eq!(
                cap, self.cap,
                "a zero-sized cast must keep the element capacity"
            );
        } else {
            assert_eq!(
                cap * size_of::<U>(),
                self.cap * size_of::<T>(),
                "an in-place cast must keep the mapping's byte length"
            );
        }
        // Move the source out without running its `Drop` (which would unmap).
        let this = ManuallyDrop::new(self);
        let base = if cap == 0 || size_of::<U>() == 0 {
            NonNull::<U>::dangling()
        } else {
            this.base.cast::<U>()
        };
        Mapping { base, cap }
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

    /// A zero-sized type with a nontrivial alignment requirement.
    #[repr(align(64))]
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
    fn cast_with_cap_keeps_the_reservation() {
        let cap = granularity().unwrap() / 2; // `cap` u16 elements fill one page.
        let m = Mapping::<u16>::new(cap).unwrap();
        let base = m.as_ptr();
        let m = m.cast_with_cap::<u32>(cap / 2);
        assert_eq!(m.len(), cap / 2);
        assert_eq!(m.as_ptr().cast::<u16>(), base);
        // Dropping `m` unmaps the same `2 * granularity` bytes it started with.
    }

    #[test]
    fn cast_with_cap_keeps_empty_and_zst_mappings_aligned() {
        let empty = Mapping::<u8>::empty().cast_with_cap::<u64>(0);
        assert_eq!(empty.len(), 0);
        assert!(empty.as_ptr().is_aligned());
        let zst = Mapping::<Zst>::empty().cast_with_cap::<Zst>(usize::MAX);
        assert_eq!(zst.len(), usize::MAX);
        assert!(zst.as_ptr().is_aligned());
    }

    #[test]
    fn mapping_rejects_invalid_lengths() {
        assert!(Mapping::<u8>::new(0).is_err());
        let g = granularity().unwrap();
        assert!(Mapping::<u8>::new(g + 1).is_err());
        // An unchecked multiplication would wrap back to a valid page size.
        assert!(Mapping::<u64>::new(usize::MAX / 8 + 1 + g / 8).is_err());
    }

    #[test]
    #[should_panic]
    fn cast_with_cap_rejects_a_zst_to_non_zst_cast() {
        let _ = Mapping::<Zst>::empty().cast_with_cap::<u64>(0);
    }

    #[test]
    fn cast_with_cap_rejects_a_non_zst_to_zst_cast() {
        // Check both the source and destination capacities so that a
        // capacity mismatch alone cannot explain both failures.
        for cap in [0, usize::MAX] {
            let m = Mapping::<u64>::empty();
            assert!(std::panic::catch_unwind(|| m.cast_with_cap::<Zst>(cap)).is_err());
        }
    }

    #[test]
    #[should_panic]
    fn cast_with_cap_rejects_a_zst_capacity_change() {
        let _ = Mapping::<Zst>::empty().cast_with_cap::<Zst>(0);
    }

    #[test]
    fn cast_with_cap_rejects_a_change_in_byte_length() {
        let m = Mapping::<u8>::new(granularity().unwrap()).unwrap();
        assert!(std::panic::catch_unwind(|| m.cast_with_cap::<u16>(0)).is_err());
    }
}
