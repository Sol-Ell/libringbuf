//! Mirrored ring buffer storage, spans, and capacity management.

use core::borrow::{Borrow, BorrowMut};
use core::cmp::Ordering;
use core::fmt;
use core::hash::{Hash, Hasher};
use core::mem::{ManuallyDrop, MaybeUninit, align_of, needs_drop, size_of};
use core::ops::{Deref, DerefMut};
use core::ptr;
use core::ptr::NonNull;
use core::slice;

use crate::TryReserveError;
use crate::mapping::Mapping;
use crate::os::granularity;

/// Half of `isize::MAX`: the hard ceiling on the byte capacity of one mapping
/// view.
///
/// A mirrored mapping reserves two views, so a capacity of at most half of
/// `isize::MAX` keeps every pointer offset within `isize::MAX`.
const MAX_BYTES: usize = isize::MAX as usize / 2;

/// Largest whole number of allocation units that fits in one view.
pub(crate) fn max_aligned_bytes(stride: usize) -> usize {
    (MAX_BYTES / stride) * stride
}

/// A growable, double-ended queue with contiguous access to its elements.
///
/// [`as_slice`](Self::as_slice) returns all elements in front-to-back order
/// as a single slice, even when the data wraps around.
/// [`spare_capacity_mut`](Self::spare_capacity_mut) gives you all unused slots
/// in a single slice.
///
/// [`capacity`](Self::capacity) counts elements and can exceed the requested
/// amount. Zero-sized elements require no allocation and have a capacity of
/// `usize::MAX`.
///
/// Use a buffer only in the process that created it. After `fork()`, the
/// child must create its own buffers.
pub struct RingBuf<T> {
    mapping: Mapping<T>,
    start: usize, // element index
    len: usize,   // elements
}

impl<T> RingBuf<T> {
    /// The size of one element in bytes.
    const SIZE: usize = size_of::<T>();
    /// The alignment of one element in bytes.
    const ALIGN: usize = align_of::<T>();

    /// Creates an empty buffer without allocating.
    ///
    /// Its capacity is zero, or `usize::MAX` for zero-sized elements.
    pub fn new() -> Self {
        Self {
            mapping: Mapping::empty(),
            start: 0,
            len: 0,
        }
    }

    /// Creates an empty buffer with capacity for at least `capacity` elements.
    ///
    /// The actual capacity may be larger. A request of zero is equivalent to
    /// [`new`](Self::new).
    ///
    /// # Panics
    ///
    /// Panics if the request fails. Use [`try_with_capacity`](Self::try_with_capacity)
    /// to handle the error.
    pub fn with_capacity(capacity: usize) -> Self {
        Self::try_with_capacity(capacity).unwrap_or_else(|err| panic!("{err}"))
    }

    /// Tries to create an empty buffer with room for at least `capacity`
    /// elements. A request of zero always succeeds.
    ///
    /// # Errors
    ///
    /// Returns [`TryReserveError`] if the capacity overflows, the element
    /// alignment is unsupported, or the allocation fails.
    pub fn try_with_capacity(capacity: usize) -> Result<Self, TryReserveError> {
        if capacity == 0 || Self::SIZE == 0 {
            // `Mapping::empty` carries `usize::MAX` for zero-sized types.
            return Ok(Self::new());
        }
        let cap = Self::checked_capacity(capacity)?;
        let mapping = Mapping::new(cap)?;
        Ok(Self {
            mapping,
            start: 0,
            len: 0,
        })
    }

    /// Returns the number of readable elements.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns the number of elements the buffer can hold without growing.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.mapping.len()
    }

    /// Returns `true` if the buffer contains no readable elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns `true` if there is no spare capacity.
    ///
    /// A buffer with zero capacity is both empty and full.
    #[inline]
    pub fn is_full(&self) -> bool {
        self.len == self.mapping.len()
    }

    /// Returns the allocation granularity.
    ///
    /// This exists for the test and benchmark suites and is not part of the
    /// documented API.
    #[doc(hidden)]
    pub fn capacity_granularity() -> usize {
        granularity().unwrap_or_else(|err| {
            let err: TryReserveError = err.into();
            panic!("{err}")
        })
    }

    /// Returns all readable elements as one contiguous slice.
    #[inline]
    pub fn as_slice(&self) -> &[T] {
        // SAFETY: `mapping` owns a live `2 * cap * size_of::<T>()` byte
        // mapping, and the invariants `start < cap` and `len <= cap` put the
        // whole span `start .. start + len` inside it (a span crossing `cap`
        // is covered by the second, aliasing view). Every element in the span
        // is initialized; spare slots are only ever exposed as
        // `MaybeUninit`. A zero-capacity buffer has `len == 0`, and a
        // zero-sized element occupies no bytes, so for both the dangling base
        // (non-null and properly aligned for `T`) still satisfies
        // `from_raw_parts` even when a zero-sized buffer has `len > 0`.
        unsafe { slice::from_raw_parts(self.mapping.as_ptr().add(self.start), self.len) }
    }

    /// Returns all readable elements as one contiguous mutable slice.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        // SAFETY: as in `as_slice`, the span lies entirely inside the live
        // mirrored mapping and is initialized. A zero-capacity buffer has
        // `len == 0`, and a zero-sized element occupies no bytes, so a
        // nonzero-length ZST slice over the dangling, aligned base references
        // no memory. `&mut self` guarantees this is the only live reference to
        // those elements.
        unsafe { slice::from_raw_parts_mut(self.mapping.as_ptr().add(self.start), self.len) }
    }

    /// Returns all spare slots as one contiguous slice of `MaybeUninit<T>`.
    ///
    /// The slice has length `capacity() - len()`. Write elements starting at
    /// the first slot, then use [`set_len`](Self::set_len) to include them in
    /// the buffer. The buffer does not drop values left in spare capacity.
    ///
    /// # Examples
    ///
    /// ```
    /// use libringbuf::RingBuf;
    ///
    /// let mut buf = RingBuf::with_capacity(2);
    /// buf.push_back(10);
    /// buf.spare_capacity_mut()[0].write(20);
    /// // SAFETY: Both slots are initialized and the capacity is at least two.
    /// unsafe { buf.set_len(2) };
    /// assert_eq!(buf.as_slice(), &[10, 20]);
    /// ```
    #[inline]
    pub fn spare_capacity_mut(&mut self) -> &mut [MaybeUninit<T>] {
        let spare = self.mapping.len() - self.len;
        let index = self.write_index();
        // SAFETY: `index` is `start + len` reduced modulo `cap`, so it is
        // within `0..cap`; `spare` is `cap - len`, and
        // `index + spare <= start + cap <= 2 * cap`, which is inside the live
        // mirrored mapping. The slots are spare and therefore uninitialized,
        // which is exactly what `MaybeUninit<T>` permits. For a zero-sized
        // `T` the pointer is dangling but aligned and every element is
        // zero-sized, so a slice of any length is valid. `&mut self` makes
        // this the only live reference to the spare region.
        unsafe {
            slice::from_raw_parts_mut(
                self.mapping.as_ptr().add(index).cast::<MaybeUninit<T>>(),
                spare,
            )
        }
    }

    /// Sets the number of elements in the buffer.
    ///
    /// See [`spare_capacity_mut`](Self::spare_capacity_mut) for an example of
    /// adding elements this way. Reducing the length skips destructors and can
    /// leak resources. Use [`truncate`](Self::truncate) to drop removed elements.
    ///
    /// # Safety
    ///
    /// - `new_len` must not exceed [`capacity()`](Self::capacity).
    /// - When growing, every slot in `len()..new_len` must already contain a
    ///   valid, initialized `T`. This also applies to zero-sized types, which
    ///   must have at least one possible value.
    #[inline]
    pub unsafe fn set_len(&mut self, new_len: usize) {
        let cap = self.mapping.len();
        assert!(
            new_len <= cap,
            "cannot set length to {new_len} when capacity is {cap}"
        );
        self.len = new_len;
        if new_len == 0 {
            self.start = 0;
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Returns a reference to the front element, or `None` if the buffer is
    /// empty.
    #[inline]
    pub fn front(&self) -> Option<&T> {
        self.get(0)
    }

    /// Returns a reference to the back element, or `None` if the buffer is
    /// empty.
    #[inline]
    pub fn back(&self) -> Option<&T> {
        let index = self.len.checked_sub(1)?;
        self.get(index)
    }

    /// Returns a mutable reference to the front element, or `None` if the
    /// buffer is empty.
    #[inline]
    pub fn front_mut(&mut self) -> Option<&mut T> {
        self.get_mut(0)
    }

    /// Returns a mutable reference to the back element, or `None` if the buffer
    /// is empty.
    #[inline]
    pub fn back_mut(&mut self) -> Option<&mut T> {
        let index = self.len.checked_sub(1)?;
        self.get_mut(index)
    }

    /// Returns a reference to the element at logical position `index`, or
    /// `None` if `index >= len()`.
    ///
    /// Position zero is the front element; positions increase towards the back.
    #[inline]
    pub fn get(&self, index: usize) -> Option<&T> {
        self.as_slice().get(index)
    }

    /// Returns a mutable reference to the element at logical position `index`,
    /// or `None` if `index >= len()`.
    #[inline]
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.as_mut_slice().get_mut(index)
    }

    /// Returns an iterator over the readable elements in logical order.
    #[inline]
    pub fn iter(&self) -> core::slice::Iter<'_, T> {
        self.as_slice().iter()
    }

    /// Returns an iterator yielding mutable references to the readable
    /// elements in logical order.
    #[inline]
    pub fn iter_mut(&mut self) -> core::slice::IterMut<'_, T> {
        self.as_mut_slice().iter_mut()
    }

    /// Appends `value` to the back of the buffer, growing if it is full.
    ///
    /// # Panics
    ///
    /// Panics if growing fails.
    pub fn push_back(&mut self, value: T) {
        if self.is_full() {
            self.reserve(1);
        }
        self.write_back(value);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Prepends `value` to the front of the buffer, growing if it is full.
    ///
    /// # Panics
    ///
    /// Panics if growing fails.
    pub fn push_front(&mut self, value: T) {
        if self.is_full() {
            self.reserve(1);
        }
        self.write_front(value);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Appends `value` to the back of the buffer, growing if it is full, and
    /// returns a mutable reference to the stored element.
    ///
    /// # Panics
    ///
    /// Panics if growing fails (see [`push_back`](Self::push_back)).
    pub fn push_back_mut(&mut self, value: T) -> &mut T {
        self.push_back(value);
        self.as_mut_slice()
            .last_mut()
            .expect("push_back stores one element")
    }

    /// Prepends `value` to the front of the buffer, growing if it is full, and
    /// returns a mutable reference to the stored element.
    ///
    /// # Panics
    ///
    /// Panics if growing fails (see [`push_front`](Self::push_front)).
    pub fn push_front_mut(&mut self, value: T) -> &mut T {
        self.push_front(value);
        self.as_mut_slice()
            .first_mut()
            .expect("push_front stores one element")
    }

    /// Appends `value` to the back of the buffer, growing if it is full.
    ///
    /// Returns a mutable reference to the stored element. If growing fails, the
    /// buffer is left unchanged and `value` is returned as the error.
    pub fn try_push_back(&mut self, value: T) -> Result<&mut T, T> {
        if self.is_full() {
            if Self::SIZE == 0 {
                // A ZST buffer is full exactly at `len == usize::MAX`, so
                // there is no spare capacity to grow into and the length add
                // would overflow. Report it through the `Result`, as promised,
                // rather than panicking. Only `unsafe set_len` can get here.
                #[cfg(debug_assertions)]
                self.debug_assert_invariants();
                return Err(value);
            }
            if self.try_reserve(1).is_err() {
                #[cfg(debug_assertions)]
                self.debug_assert_invariants();
                return Err(value);
            }
        }
        self.push_back(value);
        Ok(self
            .as_mut_slice()
            .last_mut()
            .expect("try_push_back stores one element"))
    }

    /// Prepends `value` to the front of the buffer, growing if it is full.
    ///
    /// Returns a mutable reference to the stored element. If growing fails, the
    /// buffer is left unchanged and `value` is returned as the error.
    pub fn try_push_front(&mut self, value: T) -> Result<&mut T, T> {
        if self.is_full() {
            if Self::SIZE == 0 {
                // As in `try_push_back`: a full ZST buffer cannot grow and the
                // length add would overflow.
                #[cfg(debug_assertions)]
                self.debug_assert_invariants();
                return Err(value);
            }
            if self.try_reserve(1).is_err() {
                #[cfg(debug_assertions)]
                self.debug_assert_invariants();
                return Err(value);
            }
        }
        self.push_front(value);
        Ok(self
            .as_mut_slice()
            .first_mut()
            .expect("try_push_front stores one element"))
    }

    /// Appends `value` to the back without ever allocating.
    ///
    /// Returns a mutable reference to the stored element, or `value` unchanged
    /// (and the buffer unchanged) if the buffer is full.
    pub fn try_push_back_within_capacity(&mut self, value: T) -> Result<&mut T, T> {
        if self.is_full() {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return Err(value);
        }
        self.push_back(value);
        Ok(self
            .as_mut_slice()
            .last_mut()
            .expect("within-capacity push stores one element"))
    }

    /// Prepends `value` to the front without ever allocating.
    ///
    /// Returns a mutable reference to the stored element, or `value` unchanged
    /// (and the buffer unchanged) if the buffer is full.
    pub fn try_push_front_within_capacity(&mut self, value: T) -> Result<&mut T, T> {
        if self.is_full() {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return Err(value);
        }
        self.push_front(value);
        Ok(self
            .as_mut_slice()
            .first_mut()
            .expect("within-capacity push stores one element"))
    }

    /// Removes and returns the front element, or `None` if the buffer is
    /// empty.
    #[allow(clippy::uninit_assumed_init)] // sound for an inhabited ZST; see the SAFETY note below
    pub fn pop_front(&mut self) -> Option<T> {
        if self.len == 0 {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return None;
        }
        let value = if Self::SIZE == 0 {
            // SAFETY: `len > 0` and `T` is a zero-sized type. A safe push or a
            // caller of `set_len` growing the length proved that `T` is
            // inhabited, and every inhabited zero-sized type has exactly one
            // value, so `assume_init` produces it without touching memory.
            unsafe { MaybeUninit::<T>::uninit().assume_init() }
        } else {
            let index = self.start;
            // SAFETY: `len > 0` implies a live mapping, `start < cap`, and the
            // element at `start` is initialized. `ptr::read` moves it out and
            // leaves the slot spare without running its destructor.
            let value = unsafe { self.mapping.as_ptr().add(index).read() };
            self.start += 1;
            if self.start >= self.mapping.len() {
                self.start -= self.mapping.len();
            }
            value
        };
        self.len -= 1;
        if self.len == 0 {
            self.start = 0;
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        Some(value)
    }

    /// Removes and returns the back element, or `None` if the buffer is empty.
    #[allow(clippy::uninit_assumed_init)] // sound for an inhabited ZST; see `pop_front`
    pub fn pop_back(&mut self) -> Option<T> {
        if self.len == 0 {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return None;
        }
        self.len -= 1;
        let value = if Self::SIZE == 0 {
            // SAFETY: as in `pop_front`; the length before the decrement was
            // non-zero and proves `T` inhabited.
            unsafe { MaybeUninit::<T>::uninit().assume_init() }
        } else {
            let index = self.start + self.len;
            // SAFETY: after the decrement, `index = start + len` is the
            // physical index of the old back element. `start < cap` and
            // `len < cap`, so `index < 2 * cap`, which the mirrored mapping
            // covers, and the mirrored element is initialized. `ptr::read`
            // moves it out without dropping it.
            unsafe { self.mapping.as_ptr().add(index).read() }
        };
        if self.len == 0 {
            self.start = 0;
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        Some(value)
    }

    /// Shortens the buffer to the first `len` readable elements, dropping the
    /// rest.
    ///
    /// Does nothing if `len` is greater than or equal to the current
    /// [`len`](Self::len). The capacity is retained.
    pub fn truncate(&mut self, len: usize) {
        if len >= self.len {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return;
        }
        let old_start = self.start;
        let old_len = self.len;
        self.len = len;
        if len == 0 {
            self.start = 0;
        }
        self.drop_range(old_start + len, old_len - len);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Keeps the last `len` elements, dropping the rest.
    ///
    /// Does nothing if the buffer already contains `len` or fewer elements.
    /// The capacity is retained.
    pub fn truncate_front(&mut self, len: usize) {
        if len >= self.len {
            return;
        }
        let remove = self.len - len;
        drop(self.drain(..remove));
    }

    /// Removes all readable elements, dropping them and keeping the capacity.
    pub fn clear(&mut self) {
        self.truncate(0);
    }

    /// Detaches the logical range `start..end` for [`Drain`](crate::Drain) and
    /// returns the mapping base pointer plus the absolute `[front, back)`
    /// element indices of the detached elements.
    ///
    /// The caller must pass a normalized, in-bounds range (`start <= end <=
    /// len`); [`drain`](Self::drain) validates it before calling this. The
    /// readable length is lowered before returning, so the buffer stays
    /// consistent even if the returned iterator is forgotten.
    ///
    /// A prefix range advances `start`, a suffix range only lowers `len`, and a
    /// middle range rotates the live span left so the detached elements sit at
    /// the now-spare end of the mapping. Zero-sized elements track counts only.
    pub(crate) fn detach_range(&mut self, start: usize, end: usize) -> (*mut T, usize, usize) {
        debug_assert!(start <= end, "drain start must not exceed drain end");
        debug_assert!(end <= self.len, "drain end must not exceed len");
        let base = self.mapping.as_ptr();
        let old_start = self.start;
        let old_len = self.len;
        let count = end - start;
        let (front, back) = if start == 0 {
            // Prefix (or the whole buffer): the drained block is the front of
            // the live span, so advance `start` over it and lower the length.
            // A zero-sized `T` keeps `start` at zero.
            let front = old_start;
            let back = old_start + count;
            if Self::SIZE != 0 && count != 0 {
                let mut new_start = old_start + count;
                if new_start >= self.mapping.len() {
                    new_start -= self.mapping.len();
                }
                self.start = new_start;
            }
            self.len = old_len - count;
            (front, back)
        } else if end == old_len {
            // Suffix: the drained block is the back of the live span, so
            // `start` stays where it is and only the length is lowered.
            let front = old_start + start;
            let back = old_start + old_len;
            self.len = old_len - count;
            (front, back)
        } else {
            // Middle: rotate the tail left so that the live order becomes
            // prefix + tail and the drained block moves to the now-spare end
            // of the mapping. Zero-sized elements have no bytes to move.
            if Self::SIZE != 0 {
                self.as_mut_slice()[start..old_len].rotate_left(count);
            }
            let new_len = old_len - count;
            self.len = new_len;
            (old_start + new_len, old_start + old_len)
        };
        if self.len == 0 {
            self.start = 0;
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        (base, front, back)
    }

    /// Keeps the elements for which `f` returns `true`.
    ///
    /// Visits each element once from front to back, preserving the order of
    /// the remaining elements and the buffer's capacity.
    ///
    /// # Panics
    ///
    /// If `f` or a destructor panics, the buffer may be partially updated.
    pub fn retain<F>(&mut self, mut f: F)
    where
        F: FnMut(&T) -> bool,
    {
        self.retain_mut(|value| f(value));
    }

    /// Like [`retain`](Self::retain), but allows `f` to modify each element
    /// before deciding whether to keep it.
    ///
    /// # Panics
    ///
    /// If `f` or a destructor panics, the buffer may be partially updated.
    pub fn retain_mut<F>(&mut self, mut f: F)
    where
        F: FnMut(&mut T) -> bool,
    {
        let original_len = self.len;
        if original_len == 0 {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return;
        }

        if Self::SIZE == 0 {
            /// Restores the element count on the zero-sized path. Only rejected
            /// values are dropped; the value being examined and the unprocessed
            /// tail stay logically in the buffer if the predicate panics.
            struct ZstRetainGuard<'a, T> {
                buf: &'a mut RingBuf<T>,
                rejected: usize,
                original_len: usize,
            }

            impl<T> Drop for ZstRetainGuard<'_, T> {
                fn drop(&mut self) {
                    self.buf.len = self.original_len - self.rejected;
                    self.buf.start = 0;
                    #[cfg(debug_assertions)]
                    self.buf.debug_assert_invariants();
                }
            }

            let mut guard = ZstRetainGuard {
                buf: self,
                rejected: 0,
                original_len,
            };
            // The guard owns the count while the predicate runs, so a panic
            // cannot make `Drop for RingBuf` drop an element twice.
            guard.buf.len = 0;
            let mut processed = 0;
            while processed < original_len {
                // SAFETY: `T` is zero-sized and the dangling base is aligned,
                // so a reference to it is valid without touching memory. The
                // buffer holds at least one value (`original_len > 0`), which
                // proves `T` is inhabited; every inhabited zero-sized type has
                // exactly one value.
                let value = unsafe { &mut *guard.buf.mapping.as_ptr() };
                let keep = f(value);
                processed += 1;
                if !keep {
                    // Count the rejected value before running its destructor,
                    // so a panicking `Drop` cannot make the guard revisit it.
                    guard.rejected += 1;
                    // SAFETY: as above; the rejected value is dropped exactly
                    // once and is no longer part of the restored count.
                    unsafe { ptr::drop_in_place(guard.buf.mapping.as_ptr()) };
                }
            }
        } else {
            /// Shifts the unchecked tail over the holes and restores `len` when
            /// `retain_mut` leaves early (a panicking predicate or destructor),
            /// so the buffer never observes an element twice. The element being
            /// examined when the predicate panics is part of the unchecked tail
            /// and is shifted, not dropped.
            struct RetainGuard<'a, T> {
                buf: &'a mut RingBuf<T>,
                base: *mut T,
                processed: usize,
                deleted: usize,
                original_len: usize,
            }

            impl<T> Drop for RetainGuard<'_, T> {
                fn drop(&mut self) {
                    let write = self.processed - self.deleted;
                    if self.deleted != 0 {
                        // SAFETY: `processed` is the first unchecked index,
                        // which is the current element if the predicate
                        // panicked, and `write` is the first hole, so
                        // `write < processed`. The spans therefore overlap and
                        // `ptr::copy` acts like `memmove`. Both lie in one
                        // period of the live mirrored mapping and are
                        // initialized, and the move is bitwise, so every
                        // surviving element is owned exactly once.
                        unsafe {
                            ptr::copy(
                                self.base.add(self.processed),
                                self.base.add(write),
                                self.original_len - self.processed,
                            );
                        }
                    }
                    self.buf.len = self.original_len - self.deleted;
                    if self.buf.len == 0 {
                        self.buf.start = 0;
                    }
                    #[cfg(debug_assertions)]
                    self.buf.debug_assert_invariants();
                }
            }

            // SAFETY: `start` is inside the live mapping and `start + len` is
            // at most `2 * cap`, so the whole live span is contiguous at `base`
            // even when it crosses the mirror seam.
            let base = unsafe { self.mapping.as_ptr().add(self.start) };
            // The guard owns the element accounting while the predicate runs.
            // `Drop for RingBuf` must not observe holes or moved-out elements if
            // the predicate panics.
            self.len = 0;
            let mut guard = RetainGuard {
                buf: self,
                base,
                processed: 0,
                deleted: 0,
                original_len,
            };
            while guard.processed < original_len {
                let index = guard.processed;
                // SAFETY: `index < original_len`, so `base + index` is a live
                // initialized element of the contiguous live span (including
                // across the seam). `&mut` is unique here because the predicate
                // only sees this one element.
                let element = unsafe { &mut *guard.base.add(index) };
                let keep = f(element);
                if keep {
                    if guard.deleted != 0 {
                        let write = index - guard.deleted;
                        // SAFETY: `write < index` because at least one earlier
                        // element was deleted, so the single-element source and
                        // destination do not overlap. Both are inside the live
                        // mapping; the destination is a hole, so writing the
                        // moved value there initializes it without dropping
                        // anything. Ownership moves bitwise.
                        unsafe {
                            ptr::copy_nonoverlapping(
                                guard.base.add(index),
                                guard.base.add(write),
                                1,
                            );
                        }
                    }
                    guard.processed += 1;
                } else {
                    // Advance the counters before running the destructor, so a
                    // panicking `Drop` cannot make the guard revisit the value.
                    guard.processed += 1;
                    guard.deleted += 1;
                    // SAFETY: `index` holds a live element owned by the buffer
                    // and it will not be part of the final span, so dropping it
                    // exactly once here is correct. The slot becomes spare.
                    unsafe {
                        ptr::drop_in_place(guard.base.add(index));
                    }
                }
            }
            drop(guard);
        }
    }

    /// Appends clones of the elements in `src` in their original order.
    ///
    /// # Panics
    ///
    /// Panics if the buffer cannot grow. If cloning panics, some elements may
    /// already have been appended.
    #[inline]
    pub fn extend_from_slice(&mut self, src: &[T])
    where
        T: Clone,
    {
        self.reserve(src.len());
        if src.is_empty() {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return;
        }
        if Self::SIZE == 0 {
            // Zero-sized elements occupy no storage, but cloning can still
            // panic and the resulting values must still be owned by the
            // buffer. Publish one logical element per successful clone; the
            // write itself touches no memory.
            for item in src {
                let value = item.clone();
                self.len = self.len.checked_add(1).expect("capacity overflow");
                // SAFETY: `T` is zero-sized, so the dangling mapping pointer is
                // aligned and `write` performs no memory access. Ownership of
                // `value` moves into the logical element, and `Drop` later
                // drops it exactly once.
                unsafe { self.mapping.as_ptr().write(value) };
            }
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return;
        }

        // `reserve` guarantees room for every source element, and the mirror
        // makes the spare region starting at `write_index()` one contiguous
        // span, so the clones can be written directly into that span instead of
        // going through `push_back` (which re-checks capacity and recomputes
        // the index per element). A guard publishes the already-written prefix
        // if a `clone` panics, so those elements stay live instead of leaking.
        let base = self.mapping.as_ptr();
        let index = self.write_index();
        // SAFETY: `reserve` made room for `src.len()` elements, so the slots
        // starting at `write_index()` are spare and uninitialized. `index` is
        // below `cap`, and `index + src.len() <= start + cap <= 2 * cap`; an
        // index at or above `cap` is covered by the second, aliasing mapping
        // view, so the whole span is one contiguous `MaybeUninit` slice.
        let spare = unsafe {
            slice::from_raw_parts_mut(base.add(index).cast::<MaybeUninit<T>>(), src.len())
        };
        // Adds the number of completed writes to `len`, even on unwind.
        struct PublishOnDrop<'a> {
            len: &'a mut usize,
            written: usize,
        }
        impl Drop for PublishOnDrop<'_> {
            fn drop(&mut self) {
                *self.len += self.written;
            }
        }
        let mut published = PublishOnDrop {
            len: &mut self.len,
            written: 0,
        };
        for (slot, item) in spare.iter_mut().zip(src) {
            // Evaluates the clone before touching the slot, so a panicking
            // clone leaves the slot uninitialized and `written` unchanged.
            slot.write(item.clone());
            published.written += 1;
        }
        drop(published);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Prepends clones of the elements in `src` in their original order.
    ///
    /// # Panics
    ///
    /// Panics if the buffer cannot grow. If cloning panics, some elements may
    /// already have been prepended.
    pub fn prepend_from_slice(&mut self, src: &[T])
    where
        T: Clone,
    {
        if src.is_empty() {
            return;
        }
        if Self::SIZE == 0 {
            self.len
                .checked_add(src.len())
                .expect("capacity overflow while prepending");
        }
        self.reserve(src.len());
        for item in src.iter().rev() {
            self.push_front(item.clone());
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Resizes the buffer to `new_len` elements at the back.
    ///
    /// Growing fills new slots with `value`, cloning it as needed. Shrinking
    /// drops elements from the back.
    ///
    /// # Panics
    ///
    /// Panics if the buffer cannot grow. If cloning panics, some new elements
    /// may remain in the buffer.
    pub fn resize(&mut self, new_len: usize, value: T)
    where
        T: Clone,
    {
        if new_len > self.len {
            let additional = new_len - self.len;
            self.reserve(additional);
            // Match `VecDeque`: clones fill every new slot but the last, which
            // takes `value` itself, so only `additional - 1` clones are made.
            for _ in 1..additional {
                self.push_back(value.clone());
            }
            self.push_back(value);
        } else {
            self.truncate(new_len);
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Resizes the buffer to `new_len` elements at the back.
    ///
    /// Growing calls `f` once per new element and appends the results in call
    /// order. Shrinking drops elements from the back without calling `f`.
    ///
    /// # Panics
    ///
    /// Panics if the buffer cannot grow. If `f` panics, some new elements
    /// may remain in the buffer.
    pub fn resize_with<F>(&mut self, new_len: usize, mut f: F)
    where
        F: FnMut() -> T,
    {
        if new_len > self.len {
            self.reserve(new_len - self.len);
            while self.len < new_len {
                self.push_back(f());
            }
        } else {
            self.truncate(new_len);
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Resizes the buffer to `new_len` elements at the front.
    ///
    /// Growing fills new slots with `value`, cloning it as needed. Shrinking
    /// drops elements from the front.
    ///
    /// # Panics
    ///
    /// Panics if the buffer cannot grow. If cloning panics, some new elements
    /// may remain in the buffer.
    pub fn resize_front(&mut self, new_len: usize, value: T)
    where
        T: Clone,
    {
        if new_len <= self.len {
            self.truncate_front(new_len);
            return;
        }
        let additional = new_len - self.len;
        let mut remaining = additional;
        let mut value = Some(value);
        self.resize_front_with(new_len, || {
            remaining -= 1;
            if remaining == 0 {
                value.take().expect("resize_front value is available")
            } else {
                value
                    .as_ref()
                    .expect("resize_front value is available")
                    .clone()
            }
        });
    }

    /// Resizes the buffer to `new_len` elements at the front.
    ///
    /// Growing calls `f` once per new element. The results appear in call order
    /// before the original elements. Shrinking drops elements from the front
    /// without calling `f`.
    ///
    /// # Panics
    ///
    /// Panics if the buffer cannot grow. If `f` panics, some new elements
    /// may remain in the buffer.
    ///
    /// # Examples
    ///
    /// ```
    /// use libringbuf::RingBuf;
    ///
    /// let mut buf = RingBuf::new();
    /// buf.push_back(3);
    /// let mut next = 0;
    /// buf.resize_front_with(3, || {
    ///     next += 1;
    ///     next
    /// });
    /// assert_eq!(buf.as_slice(), &[1, 2, 3]);
    /// ```
    pub fn resize_front_with<F>(&mut self, new_len: usize, mut f: F)
    where
        F: FnMut() -> T,
    {
        if new_len <= self.len {
            self.truncate_front(new_len);
            return;
        }
        let additional = new_len - self.len;

        if Self::SIZE == 0 {
            self.len
                .checked_add(additional)
                .expect("capacity overflow while resizing");
            for _ in 0..additional {
                self.push_front(f());
            }
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return;
        }

        self.reserve(additional);
        let cap = self.mapping.len();
        let start = self.start;
        let new_start = if start >= additional {
            start - additional
        } else {
            start + cap - additional
        };
        let base = self.mapping.as_ptr();

        // Drops the already-written new elements if `f` panics.
        struct DropWritten<T> {
            base: *mut T,
            start: usize,
            written: usize,
            armed: bool,
        }

        impl<T> Drop for DropWritten<T> {
            fn drop(&mut self) {
                if self.armed && self.written != 0 {
                    // SAFETY: the loop wrote `written` initialized values at
                    // `start .. start + written`; they are outside the old live
                    // span and are dropped exactly once here during unwinding.
                    unsafe {
                        ptr::drop_in_place(ptr::slice_from_raw_parts_mut(
                            self.base.add(self.start),
                            self.written,
                        ));
                    }
                }
            }
        }

        let mut guard = DropWritten {
            base,
            start: new_start,
            written: 0,
            armed: true,
        };
        for index in 0..additional {
            let value = f();
            // SAFETY: `reserve` made `len + additional <= cap`, so the
            // `additional` slots immediately before the old front are spare.
            // The span `new_start .. new_start + additional` lies inside the
            // double-view mapping, and each slot is uninitialized until this
            // `write`.
            unsafe {
                base.add(new_start + index).write(value);
            }
            guard.written += 1;
        }
        guard.armed = false;
        self.start = new_start;
        self.len = new_len;
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Returns the elements in `at..len()` as a new buffer, leaving the first
    /// `at` elements in `self`.
    ///
    /// Both buffers preserve the original order.
    ///
    /// # Panics
    ///
    /// Panics if `at > len()` or the new buffer cannot be allocated. In either
    /// case, `self` is unchanged.
    pub fn split_off(&mut self, at: usize) -> Self {
        assert!(
            at <= self.len,
            "cannot split off at {at} from a buffer of length {}",
            self.len
        );
        let tail_len = self.len - at;
        let mut tail = Self::with_capacity(tail_len);
        if tail_len != 0 && Self::SIZE != 0 {
            let physical = self.start + at;
            // SAFETY: `at <= len` and `start < cap` put the source span
            // `physical .. physical + tail_len` (which is the logical tail
            // `at..len`) inside the live mirrored mapping, where every element
            // is initialized. `tail` owns a distinct reservation with capacity
            // at least `tail_len`, and its base starts a writable span of
            // `tail_len` elements. The reservations cannot overlap, so
            // `copy_nonoverlapping` is correct; ownership moves bitwise and no
            // destructor runs. The `Self::SIZE == 0` branch above avoids any
            // pointer arithmetic for zero-sized types.
            unsafe {
                ptr::copy_nonoverlapping(
                    self.mapping.as_ptr().add(physical),
                    tail.mapping.as_ptr(),
                    tail_len,
                );
            }
        }
        self.len = at;
        if at == 0 {
            self.start = 0;
        }
        tail.len = tail_len;
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        #[cfg(debug_assertions)]
        tail.debug_assert_invariants();
        tail
    }

    /// Returns the first `at` elements as a new buffer, leaving the elements
    /// in `at..len()` in `self`.
    ///
    /// Both buffers preserve the original order.
    ///
    /// # Panics
    ///
    /// Panics if `at > len()` or the new buffer cannot be allocated. In either
    /// case, `self` is unchanged.
    pub fn split_off_front(&mut self, at: usize) -> Self {
        assert!(
            at <= self.len,
            "cannot split off the front at {at} from a buffer of length {}",
            self.len
        );
        let head_len = at;
        let mut head = Self::with_capacity(head_len);
        if head_len != 0 && Self::SIZE != 0 {
            // SAFETY: `at <= len` and `start < cap` put the source span
            // `start .. start + head_len` inside the live mirrored mapping,
            // where every element is initialized. `head` owns a distinct
            // reservation with capacity at least `head_len`, and its base
            // starts a writable span of `head_len` elements. The reservations
            // cannot overlap, so `copy_nonoverlapping` is correct; ownership
            // moves bitwise and no destructor runs. The `Self::SIZE == 0`
            // branch above avoids any pointer arithmetic for zero-sized types.
            unsafe {
                ptr::copy_nonoverlapping(
                    self.mapping.as_ptr().add(self.start),
                    head.mapping.as_ptr(),
                    head_len,
                );
            }
            let cap = self.mapping.len();
            let mut new_start = self.start + head_len;
            if new_start >= cap {
                new_start -= cap;
            }
            self.start = new_start;
        }
        self.len -= head_len;
        if self.len == 0 {
            self.start = 0;
        }
        head.len = head_len;
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        #[cfg(debug_assertions)]
        head.debug_assert_invariants();
        head
    }

    /// Moves the elements of `other` to the back of this buffer in order,
    /// leaving `other` empty.
    ///
    /// # Panics
    ///
    /// Panics if the combined length overflows or the buffer cannot grow.
    /// Both buffers are unchanged on failure.
    pub fn append(&mut self, other: &mut Self) {
        let count = other.len;
        if count == 0 {
            #[cfg(debug_assertions)]
            {
                self.debug_assert_invariants();
                other.debug_assert_invariants();
            }
            return;
        }
        self.reserve(count);
        if Self::SIZE == 0 {
            self.len = self
                .len
                .checked_add(count)
                .expect("capacity overflow while appending");
        } else {
            let physical = self.write_index();
            // SAFETY: `reserve` above guarantees capacity for `count` more
            // elements, so `physical .. physical + count` lies inside the live
            // mirrored mapping (the spare region). The source span owned by
            // `other` is the same number of initialized elements inside
            // `other`'s distinct reservation. The two reservations cannot
            // overlap, so `copy_nonoverlapping` is correct; ownership moves
            // bitwise and no destructor runs. The `Self::SIZE == 0` branch
            // above avoids any pointer arithmetic for zero-sized types.
            unsafe {
                ptr::copy_nonoverlapping(
                    other.mapping.as_ptr().add(other.start),
                    self.mapping.as_ptr().add(physical),
                    count,
                );
            }
            self.len += count;
        }
        other.len = 0;
        other.start = 0;
        #[cfg(debug_assertions)]
        {
            self.debug_assert_invariants();
            other.debug_assert_invariants();
        }
    }

    /// Moves the elements of `other` to the front of this buffer in order,
    /// leaving `other` empty.
    ///
    /// # Panics
    ///
    /// Panics if the combined length overflows or the buffer cannot grow.
    /// Both buffers are unchanged on failure.
    pub fn prepend(&mut self, other: &mut Self) {
        let count = other.len;
        if count == 0 {
            return;
        }
        if Self::SIZE == 0 {
            self.len = self
                .len
                .checked_add(count)
                .expect("capacity overflow while prepending");
            other.len = 0;
            other.start = 0;
            #[cfg(debug_assertions)]
            {
                self.debug_assert_invariants();
                other.debug_assert_invariants();
            }
            return;
        }
        self.reserve(count);
        while let Some(value) = other.pop_back() {
            self.push_front(value);
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Inserts `value` at `index`, preserving the order of the other elements.
    ///
    /// Inserting at [`len()`](Self::len) appends the value. Inserting in the
    /// middle can take linear time.
    ///
    /// # Panics
    ///
    /// Panics if `index > len()` or the buffer cannot grow.
    pub fn insert(&mut self, index: usize, value: T) {
        assert!(
            index <= self.len,
            "insertion index (is {index}) should be <= len (is {})",
            self.len
        );
        if self.is_full() {
            self.reserve(1);
        }
        if Self::SIZE == 0 {
            // Every logical position of a zero-sized buffer holds the same
            // value, so an append is indistinguishable from an insertion.
            self.push_back(value);
            return;
        }
        let physical = self.start + index;
        let count = self.len - index;
        // SAFETY: `reserve` above guarantees a spare slot, so `start < cap`
        // and `start + len + 1 <= 2 * cap`: the initialized source span
        // `physical .. physical + count` and the destination span one element
        // later both lie inside the live mirrored mapping. `ptr::copy` is used
        // because the spans overlap; it behaves like `memmove`. The only
        // destination slot that is not also a source slot is the spare write
        // slot at logical `start + len`; when the span crosses the seam its
        // physical index is `start + len - cap`, which is below `start` (the
        // buffer is not full), so it cannot alias a source element that has
        // not been read yet. Ownership moves bitwise and no destructor runs.
        // Zero-sized types took the branch above.
        unsafe {
            let base = self.mapping.as_ptr();
            ptr::copy(base.add(physical), base.add(physical + 1), count);
        }
        // SAFETY: after the shift, `physical` holds the element that used to
        // be at `physical + 1`, or is the spare write slot when `index == len`.
        // Either way it is not a live element any more, so `ptr::write`
        // initializes it without dropping anything. The slot is inside the
        // live mapping and properly aligned.
        unsafe {
            self.mapping.as_ptr().add(physical).write(value);
        }
        self.len += 1;
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Removes and returns the element at `index`, preserving the order of the
    /// remaining elements.
    ///
    /// This can take linear time. If order does not matter, use
    /// [`swap_remove_front`](Self::swap_remove_front) or
    /// [`swap_remove_back`](Self::swap_remove_back) for constant-time removal.
    ///
    /// # Panics
    ///
    /// Panics if `index >= len()`. Use [`try_remove`](Self::try_remove) to
    /// get `None` instead.
    pub fn remove(&mut self, index: usize) -> T {
        assert!(
            index < self.len,
            "removal index (is {index}) should be < len (is {})",
            self.len
        );
        if Self::SIZE == 0 {
            // Every element of a zero-sized buffer is the same value, so
            // removing any logical position matches popping an end.
            return self
                .pop_back()
                .expect("len is non-zero after the bounds check");
        }
        let physical = self.start + index;
        let count = self.len - index - 1;
        // SAFETY: `physical` lies inside the initialized span `start .. start +
        // len` of the live mirrored mapping, so it holds a live element.
        // `ptr::read` moves that element out and leaves the slot spare without
        // running its destructor.
        let value = unsafe { self.mapping.as_ptr().add(physical).read() };
        // SAFETY: the tail source span `physical + 1 .. physical + 1 + count`
        // and its one-earlier destination span are both inside the initialized
        // logical span, so `ptr::copy` may move them as overlapping regions
        // (it behaves like `memmove`). The first source element was already
        // moved out by `read`; the remaining elements are moved bitwise, so
        // each live value still appears once and no destructor runs.
        unsafe {
            let base = self.mapping.as_ptr();
            ptr::copy(base.add(physical + 1), base.add(physical), count);
        }
        self.len -= 1;
        if self.len == 0 {
            self.start = 0;
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        value
    }

    /// Like [`remove`](Self::remove), but returns `None` and leaves the buffer
    /// unchanged if `index` is out of bounds.
    pub fn try_remove(&mut self, index: usize) -> Option<T> {
        if index < self.len {
            Some(self.remove(index))
        } else {
            None
        }
    }

    /// Removes and returns the element at `index`, filling the gap with the
    /// front element.
    ///
    /// This takes constant time and may change the order of the remaining
    /// elements.
    ///
    /// # Panics
    ///
    /// Panics if `index >= len()`. Use
    /// [`try_swap_remove_front`](Self::try_swap_remove_front) to get `None` instead.
    pub fn swap_remove_front(&mut self, index: usize) -> T {
        assert!(
            index < self.len,
            "swap_remove_front index (is {index}) should be < len (is {})",
            self.len
        );
        self.as_mut_slice().swap(index, 0);
        self.pop_front()
            .expect("len is non-zero after the bounds check")
    }

    /// Like [`swap_remove_front`](Self::swap_remove_front), but returns `None`
    /// and leaves the buffer unchanged if `index` is out of bounds.
    pub fn try_swap_remove_front(&mut self, index: usize) -> Option<T> {
        if index < self.len {
            Some(self.swap_remove_front(index))
        } else {
            None
        }
    }

    /// Removes and returns the element at `index`, filling the gap with the
    /// back element.
    ///
    /// This takes constant time and may change the order of the remaining
    /// elements.
    ///
    /// # Panics
    ///
    /// Panics if `index >= len()`. Use
    /// [`try_swap_remove_back`](Self::try_swap_remove_back) to get `None` instead.
    pub fn swap_remove_back(&mut self, index: usize) -> T {
        assert!(
            index < self.len,
            "swap_remove_back index (is {index}) should be < len (is {})",
            self.len
        );
        let last = self.len - 1;
        self.as_mut_slice().swap(index, last);
        self.pop_back()
            .expect("len is non-zero after the bounds check")
    }

    /// Like [`swap_remove_back`](Self::swap_remove_back), but returns `None`
    /// and leaves the buffer unchanged if `index` is out of bounds.
    pub fn try_swap_remove_back(&mut self, index: usize) -> Option<T> {
        if index < self.len {
            Some(self.swap_remove_back(index))
        } else {
            None
        }
    }

    /// Ensures capacity for at least `additional` more elements.
    ///
    /// Does nothing if there is already enough space. Otherwise, the buffer
    /// may reserve extra space for future growth.
    ///
    /// # Panics
    ///
    /// Panics if the request fails. Use [`try_reserve`](Self::try_reserve) to
    /// handle the error.
    pub fn reserve(&mut self, additional: usize) {
        if let Err(err) = self.try_reserve(additional) {
            panic!("{err}");
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Tries to reserve space for at least `additional` more elements.
    /// Like [`reserve`](Self::reserve), this may reserve extra space.
    ///
    /// # Errors
    ///
    /// Returns [`TryReserveError`] if the requested capacity cannot be provided.
    /// The contents and capacity are unchanged on failure.
    pub fn try_reserve(&mut self, additional: usize) -> Result<(), TryReserveError> {
        let result = self.try_reserve_impl(additional, false);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        result
    }

    /// Requests the minimum space needed for `additional` more elements.
    ///
    /// The resulting capacity may still exceed `len() + additional`.
    ///
    /// # Panics
    ///
    /// Panics if the request fails. Use [`try_reserve_exact`](Self::try_reserve_exact)
    /// to handle the error.
    pub fn reserve_exact(&mut self, additional: usize) {
        if let Err(err) = self.try_reserve_exact(additional) {
            panic!("{err}");
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Tries to reserve the minimum space needed for `additional` more elements.
    /// The resulting capacity may still exceed `len() + additional`.
    ///
    /// # Errors
    ///
    /// Returns [`TryReserveError`] if the requested capacity cannot be provided.
    /// The contents and capacity are unchanged on failure.
    pub fn try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError> {
        let result = self.try_reserve_impl(additional, true);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        result
    }

    /// Tries to reduce capacity without going below `min_capacity` or
    /// discarding elements.
    ///
    /// Never increases capacity. The capacity may stay the same.
    pub fn shrink_to(&mut self, min_capacity: usize) {
        let _ = self.try_shrink_to(min_capacity);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Tries to release unused capacity. Some spare capacity may remain.
    pub fn shrink_to_fit(&mut self) {
        self.shrink_to(0);
    }

    /// Consumes the buffer and applies `f` to each element from front to back.
    ///
    /// The result contains the converted elements in the same order. The
    /// conversion may allocate, and the resulting capacity may differ.
    ///
    /// # Panics
    ///
    /// Panics if the result cannot be allocated or if `f` panics.
    ///
    /// # Examples
    ///
    /// ```
    /// use libringbuf::RingBuf;
    ///
    /// let mut buf = RingBuf::new();
    /// buf.extend_from_slice(&[1u8, 2, 3]);
    /// let mapped: RingBuf<u32> = buf.map(u32::from);
    /// assert_eq!(mapped.as_slice(), &[1, 2, 3]);
    /// ```
    pub fn map<U, F>(self, f: F) -> RingBuf<U>
    where
        F: FnMut(T) -> U,
    {
        let s_t = Self::SIZE;
        let s_u = size_of::<U>();
        let old_cap = self.capacity();
        // Byte length of one mirror period. It is zero for a zero-sized `T`
        // (`old_cap` is `usize::MAX` there, but the product is zero) and for a
        // zero-capacity buffer.
        let p = old_cap * s_t;
        let same = s_t == s_u;
        let same_reuse =
            same && (old_cap == 0 || s_t == 0 || align_of::<U>() <= Self::capacity_granularity());
        let relocatable = !same_reuse
            && p > 0
            && s_u > 0
            && p % s_u == 0
            && p / s_u > 0
            && align_of::<U>() <= Self::capacity_granularity()
            && self.len <= p / s_u;
        let out = if same_reuse {
            self.map_in_place(f, old_cap)
        } else if relocatable {
            self.map_in_place(f, p / s_u)
        } else {
            self.map_allocating(f)
        };
        #[cfg(debug_assertions)]
        out.debug_assert_invariants();
        out
    }

    /// Converts the live elements in logical order, reusing the mapping.
    /// Different element sizes require an unwrapped source and destination.
    fn map_in_place<U, F>(mut self, mut f: F, new_cap: usize) -> RingBuf<U>
    where
        F: FnMut(T) -> U,
    {
        if Self::SIZE != size_of::<U>() {
            self.normalize_start();
        }
        let start = self.start;
        let len = self.len;
        let mut t_base = self.mapping.as_ptr();
        let u_base = if new_cap == 0 || size_of::<U>() == 0 {
            NonNull::<U>::dangling().as_ptr()
        } else {
            t_base.cast::<U>()
        };

        if size_of::<U>() > Self::SIZE {
            // Stage the input at the end of the first view so widening can
            // also call `f` from front to back. After reading k inputs, the
            // remaining (len - k) T values and k outputs fit without overlap
            // because together they occupy at most len * size_of::<U>() bytes.
            let shift = self.capacity() - len;
            // SAFETY: normalization placed the source at 0..len. Both ranges
            // fit in the first view and ptr::copy permits overlap. Only the
            // shifted slots are treated as live inputs from here on.
            unsafe {
                let shifted = t_base.add(shift);
                ptr::copy(t_base, shifted, len);
                t_base = shifted;
            }
        }

        let this = ManuallyDrop::new(self);
        // SAFETY: the guard takes sole ownership of the mapping. The old
        // buffer must not run its destructor over the original slots.
        let mapping = unsafe { ptr::read(&this.mapping) };
        let mut guard = MapGuard {
            mapping: Some(mapping),
            t_base,
            u_base,
            offset: start,
            len,
            read: 0,
            written: 0,
        };
        for i in 0..len {
            // SAFETY: the next input is initialized and owned by the guard.
            // Only equal-sized conversions can wrap or involve zero-sized
            // types, in which case the original span is valid throughout.
            let value = unsafe { t_base.add(start + i).read() };
            guard.read = i + 1;
            let mapped = f(value);
            // SAFETY: equal-sized writes reuse the slot just read. Shrinking
            // writes end at or before that slot's end, and widening writes
            // cannot reach the unread suffix staged above. `map` checked U's
            // alignment and the capacity of the destination.
            unsafe { u_base.add(start + i).write(mapped) };
            guard.written = i + 1;
        }
        let mapping = guard
            .mapping
            .take()
            .expect("the map guard owns the mapping");
        RingBuf {
            mapping: mapping.cast_with_cap::<U>(new_cap),
            start,
            len,
        }
    }

    /// Implements the allocation fallback of [`map`](Self::map).
    ///
    /// The source is consumed through its owning iterator, so a panic in `f`
    /// drops the destination prefix with `out` and the source remainder with
    /// the iterator. `with_capacity` panics before any element moves when `U`'s
    /// alignment is unsupported; `self` then drops normally.
    fn map_allocating<U, F>(self, mut f: F) -> RingBuf<U>
    where
        F: FnMut(T) -> U,
    {
        let mut out = RingBuf::<U>::with_capacity(self.len());
        for value in self {
            out.push_back(f(value));
        }
        out
    }

    /// Moves the `len` live `T` values to physical element index zero.
    ///
    /// The live span may wrap the mirror seam. Every move below stays inside
    /// element indices `0..cap` of the first view, so it never relies on the
    /// second view aliasing the first; a copy whose source and destination
    /// overlap uses `ptr::copy` (memmove). The stale source bytes left behind
    /// are abandoned, not dropped, and each logical value ends up at exactly
    /// one destination index.
    fn normalize_start(&mut self) {
        let cap = self.mapping.len();
        let start = self.start;
        let len = self.len;
        if start == 0 || len == 0 {
            return;
        }
        debug_assert!(Self::SIZE != 0);
        let base = self.mapping.as_ptr();
        if start + len <= cap {
            // No wrap: a single overlapping move within the first view.
            // SAFETY: `start + len <= cap`, so both spans lie in the live
            // `cap`-element first view, and `len` initialized values are moved
            // bitwise. `ptr::copy` handles the overlapping ranges.
            unsafe { ptr::copy(base.add(start), base, len) };
            self.start = 0;
            return;
        }
        // The live span is two segments: `A` in `start..cap` (length `a`) and
        // the wrapped head `B` in `0..h`; the logical order is A then B.
        let a = cap - start;
        let h = start + len - cap;
        let free = cap - len;
        if free >= a {
            // Enough free space behind B: move B into its destination first,
            // then copy A down. `B`'s destination ends at or before `start`.
            // SAFETY: `[a, a + h)` and `[0, h)` lie inside the first view and
            // `ptr::copy` handles their overlap. `A`'s destination `[0, a)` is
            // disjoint from `[start, cap)` because `a <= start` here.
            unsafe {
                ptr::copy(base, base.add(a), h);
                ptr::copy_nonoverlapping(base.add(start), base, a);
            }
        } else if free >= h {
            // Enough free space in front of A: move A behind B, move B after
            // it, then shift the now-contiguous pair down to zero.
            // SAFETY: every span below ends at or before `cap`; the first and
            // third copies may overlap and use `ptr::copy`, and `B`'s
            // destination `[len, len + h)` starts at or after its source end.
            unsafe {
                ptr::copy(base.add(start), base.add(h), a);
                ptr::copy_nonoverlapping(base, base.add(len), h);
                ptr::copy(base.add(h), base, len);
            }
        } else if a > h {
            // Not enough free space on either side. Move B just behind the free
            // area, so `[free, cap)` is contiguous B then A, rotate that live
            // slice, then shift it down to zero.
            // SAFETY: `[free, free + h)` ends at `start`, so it cannot clobber
            // A. `[free, cap)` has exactly `len` initialized elements, and the
            // final overlapping copy stays inside the first view.
            unsafe {
                ptr::copy(base, base.add(free), h);
                slice::from_raw_parts_mut(base.add(free), len).rotate_left(h);
                ptr::copy(base.add(free), base, len);
            }
        } else {
            // Symmetric case: move A directly behind B, giving the contiguous
            // range `[0, len)` as B then A, then rotate it into A then B.
            // SAFETY: source and destination spans lie inside the first view,
            // so the overlapping move is a plain memmove. After it, `[0, len)`
            // holds exactly `len` initialized values, which `rotate_right`
            // rearranges bitwise.
            unsafe {
                ptr::copy(base.add(start), base.add(h), a);
                slice::from_raw_parts_mut(base, len).rotate_right(a);
            }
        }
        self.start = 0;
    }

    /// Asserts, in debug builds, that the core state invariants hold.
    ///
    /// This runs after every public mutating method. It checks that the mapping
    /// geometry is valid for `T` and that `start`/`len` are in range.
    #[cfg(debug_assertions)]
    fn debug_assert_invariants(&self) {
        let cap = self.mapping.len();
        if Self::SIZE == 0 {
            debug_assert_eq!(
                cap,
                usize::MAX,
                "zero-sized buffers must report maximum capacity"
            );
            debug_assert_eq!(self.start, 0, "zero-sized buffers must keep start at zero");
        } else if cap == 0 {
            debug_assert_eq!(self.start, 0, "start must be zero when cap is zero");
        } else {
            debug_assert!(self.start < cap, "start must be below capacity");
            let gran = granularity().expect("a live mapping must have a valid granularity");
            let bytes = cap
                .checked_mul(Self::SIZE)
                .expect("capacity bytes must fit in usize");
            debug_assert_eq!(
                bytes % gran,
                0,
                "mapping bytes must be a multiple of the granularity"
            );
        }
        debug_assert!(self.len <= cap, "len must not exceed capacity");
        debug_assert!(
            self.len != 0 || self.start == 0,
            "an empty buffer must have start == 0"
        );
    }

    /// Returns the index at which the next written element is stored.
    #[inline]
    fn write_index(&self) -> usize {
        let cap = self.mapping.len();
        let index = self.start + self.len;
        if index >= cap { index - cap } else { index }
    }

    /// Writes `value` at the back of the buffer, assuming it has spare
    /// capacity, and returns the physical index where it was stored.
    ///
    /// # Panics
    ///
    /// Panics in debug builds if the buffer is full, and if a zero-sized buffer
    /// somehow reaches `len == usize::MAX`.
    fn write_back(&mut self, value: T) -> usize {
        debug_assert!(!self.is_full(), "write_back requires spare capacity");
        let index = self.write_index();
        self.len = self.len.checked_add(1).expect("capacity overflow");
        // SAFETY: the caller guaranteed spare capacity before the increment, so
        // `write_index` is below `cap` and the live mapping covers it. The slot
        // is spare and uninitialized, so `ptr::write` initializes it without
        // reading or dropping the old contents. For a zero-sized `T` the
        // dangling pointer is aligned and `write` performs no memory access.
        unsafe {
            self.mapping.as_ptr().add(index).write(value);
        }
        index
    }

    /// Writes `value` at the front of the buffer, assuming it has spare
    /// capacity, and returns the physical index where it was stored.
    ///
    /// # Panics
    ///
    /// Panics in debug builds if the buffer is full, and if a zero-sized buffer
    /// somehow reaches `len == usize::MAX`.
    fn write_front(&mut self, value: T) -> usize {
        debug_assert!(!self.is_full(), "write_front requires spare capacity");
        if Self::SIZE != 0 {
            let cap = self.mapping.len();
            self.start = if self.start == 0 {
                cap - 1
            } else {
                self.start - 1
            };
        }
        self.len = self.len.checked_add(1).expect("capacity overflow");
        let index = self.start;
        // SAFETY: the caller guaranteed spare capacity, so the capacity is
        // non-zero, the mapping is live, and `start < cap`. Wrapping `start`
        // back by one either stays below `cap` or lands on `cap - 1`, both
        // inside the mapping. The slot is spare and uninitialized, so
        // `ptr::write` initializes it without dropping anything. For a
        // zero-sized `T` the pointer is dangling but aligned and no memory is
        // touched.
        unsafe {
            self.mapping.as_ptr().add(index).write(value);
        }
        index
    }

    /// Drops `count` initialized elements starting at physical index
    /// `physical_start`.
    ///
    /// The caller must have removed the elements from the logical range first
    /// (updating `start`/`len`), so a panicking destructor cannot leave the
    /// buffer observing the same element twice.
    fn drop_range(&mut self, physical_start: usize, count: usize) {
        if count == 0 || !needs_drop::<T>() {
            return;
        }
        // SAFETY: `physical_start .. physical_start + count` is a span of at
        // most one period inside the live `2 * cap * size_of::<T>()` mapping,
        // and every element in it is initialized. `&mut self` makes `self` the
        // only owner, so dropping them exactly once is correct. For a
        // zero-sized `T` the dangling pointer is aligned and the slice never
        // touches memory.
        unsafe {
            ptr::drop_in_place(ptr::slice_from_raw_parts_mut(
                self.mapping.as_ptr().add(physical_start),
                count,
            ));
        }
    }

    /// Copies the `len` readable elements to `dst`, which must point to at
    /// least `len` writable elements in a distinct mapping.
    fn copy_live_to(&self, dst: *mut T) {
        if self.len == 0 {
            return;
        }
        // SAFETY: `start < cap` and the mapping is live, so the offset is
        // inside the first view.
        let src = unsafe { self.mapping.as_ptr().add(self.start) };
        // SAFETY: `src` points to `len` initialized elements owned by this
        // buffer's old mapping and `dst` points to at least `len` elements in
        // the freshly allocated new mapping. The two mappings are distinct
        // reservations, so the regions cannot overlap. Ownership moves
        // bitwise: the old mapping is unmapped without running destructors.
        unsafe {
            ptr::copy_nonoverlapping(src, dst, self.len);
        }
    }

    /// Implements [`try_reserve`](Self::try_reserve) and
    /// [`try_reserve_exact`](Self::try_reserve_exact).
    #[cold]
    #[inline(never)]
    fn try_reserve_impl(&mut self, additional: usize, exact: bool) -> Result<(), TryReserveError> {
        let needed = self
            .len
            .checked_add(additional)
            .ok_or_else(TryReserveError::capacity_overflow)?;
        // For zero-sized types capacity is usize::MAX, so this always succeeds
        // once the length check has passed.
        if needed <= self.mapping.len() {
            return Ok(());
        }
        // A live allocation fits in MAX_BYTES. Near that limit, doubling
        // could reject an otherwise valid request for a few more elements.
        let cap = self.mapping.len();
        let target = if exact || cap * Self::SIZE > MAX_BYTES / 2 {
            needed
        } else {
            (cap * 2).max(needed)
        };
        self.grow_to(target)
    }

    /// Grows the mapping so that it can hold at least `requested` elements.
    ///
    /// The readable elements are copied once, in logical order, and the new
    /// mapping starts at index zero. On failure the old mapping and its
    /// contents are left untouched.
    #[cold]
    #[inline(never)]
    fn grow_to(&mut self, requested: usize) -> Result<(), TryReserveError> {
        let new_cap = Self::checked_capacity(requested)?;
        if new_cap <= self.mapping.len() {
            return Ok(());
        }
        let mapping = Mapping::new(new_cap)?;
        self.copy_live_to(mapping.as_ptr());
        self.mapping = mapping;
        self.start = 0;
        Ok(())
    }

    /// Shrinks the mapping to at least `max(len, min_capacity)` as part of the
    /// best-effort [`shrink_to`](Self::shrink_to) operation.
    ///
    /// On allocation failure the old mapping and its contents are kept.
    #[cold]
    #[inline(never)]
    fn try_shrink_to(&mut self, min_capacity: usize) -> Result<(), TryReserveError> {
        if Self::SIZE == 0 {
            return Ok(());
        }
        let target = if self.len > min_capacity {
            self.len
        } else {
            min_capacity
        };
        if target >= self.mapping.len() {
            return Ok(());
        }
        if target == 0 {
            self.mapping = Mapping::empty();
            self.start = 0;
            return Ok(());
        }
        let new_cap = Self::checked_capacity(target)?;
        if new_cap >= self.mapping.len() {
            return Ok(());
        }
        let mapping = Mapping::new(new_cap)?;
        self.copy_live_to(mapping.as_ptr());
        self.mapping = mapping;
        self.start = 0;
        Ok(())
    }

    /// Returns the greatest common divisor of `a` and `b`.
    const fn gcd(mut a: usize, mut b: usize) -> usize {
        while b != 0 {
            let t = b;
            b = a % b;
            a = t;
        }
        a
    }

    /// Returns the least common multiple of `a` and `b`, or `None` on
    /// overflow. Zero arguments produce zero, matching the arithmetic identity
    /// used to reject zero-sized inputs before they reach here.
    const fn lcm(a: usize, b: usize) -> Option<usize> {
        if a == 0 || b == 0 {
            return Some(0);
        }
        let divisor = Self::gcd(a, b);
        (a / divisor).checked_mul(b)
    }

    /// Returns the number of bytes in one mirror period that is a multiple of
    /// both `granularity` and the element size.
    const fn stride(granularity: usize) -> Option<usize> {
        Self::lcm(granularity, Self::SIZE)
    }

    /// Computes the element capacity that can hold at least `elements` and
    /// whose byte length is a multiple of both the platform granularity and the
    /// element size.
    ///
    /// Rejects over-aligned element types and capacities above the maximum
    /// supported byte length.
    fn checked_capacity(elements: usize) -> Result<usize, TryReserveError> {
        if elements == 0 {
            return Ok(0);
        }
        debug_assert!(Self::SIZE != 0, "zero-sized types never allocate");
        let gran = granularity()?;
        if Self::ALIGN > gran {
            return Err(TryReserveError::unsupported_element());
        }
        let stride = Self::stride(gran).ok_or_else(TryReserveError::capacity_overflow)?;
        let bytes = elements
            .checked_mul(Self::SIZE)
            .ok_or_else(TryReserveError::capacity_overflow)?;
        let max_bytes = max_aligned_bytes(stride);
        if bytes > max_bytes {
            return Err(TryReserveError::capacity_overflow());
        }
        let rounded = bytes
            .div_ceil(stride)
            .checked_mul(stride)
            .ok_or_else(TryReserveError::capacity_overflow)?;
        if rounded > max_bytes {
            return Err(TryReserveError::capacity_overflow());
        }
        Ok(rounded / Self::SIZE)
    }
}

/// Owns the converted prefix and unread suffix during an in-place map.
/// A value passed to the closure belongs to neither range while it runs.
struct MapGuard<T, U> {
    mapping: Option<Mapping<T>>,
    t_base: *mut T,
    u_base: *mut U,
    offset: usize,
    len: usize,
    read: usize,
    written: usize,
}

impl<T, U> Drop for MapGuard<T, U> {
    fn drop(&mut self) {
        if self.mapping.is_some() {
            // SAFETY: the conversion loop maintains two disjoint initialized
            // regions. The mapping remains live until both drops finish.
            unsafe {
                drop_span(self.u_base, self.offset, self.offset + self.written);
                drop_span(self.t_base, self.offset + self.read, self.offset + self.len);
            }
        }
    }
}

/// Drops the initialized `X` values in `start..end`.
///
/// # Safety
///
/// For a non-zero-sized `X`, `base` must point into a live allocation that
/// covers the element offsets `start..end`. Each value in that range must be
/// initialized and owned by the caller exactly once.
unsafe fn drop_span<X>(base: *mut X, start: usize, end: usize) {
    if start >= end || !needs_drop::<X>() {
        return;
    }
    let ptr = if size_of::<X>() == 0 {
        NonNull::<X>::dangling().as_ptr()
    } else {
        // SAFETY: `start < end`, and the caller guarantees `base` covers `end`
        // elements, so this offset is inside the allocation.
        unsafe { base.add(start) }
    };
    // SAFETY: `ptr` points to `end - start` initialized `X` values owned by the
    // caller; for a zero-sized `X` the dangling pointer is aligned and no
    // memory is touched. Dropping them in place leaves the stale bytes outside
    // the logical span alone.
    unsafe {
        ptr::drop_in_place(ptr::slice_from_raw_parts_mut(ptr, end - start));
    }
}

impl<T> Drop for RingBuf<T> {
    fn drop(&mut self) {
        if self.len == 0 || !needs_drop::<T>() {
            return;
        }
        let start = self.start;
        let len = self.len;
        // SAFETY: the `len` elements starting at `start` are initialized and
        // lie inside one period of the live mapping (a span crossing `cap` is
        // covered by the second view). `&mut self` makes this the only owner.
        // `Mapping` is unmapped afterwards, so every element is dropped exactly
        // once. For a zero-sized `T` the dangling pointer is aligned and the
        // slice never touches memory.
        unsafe {
            ptr::drop_in_place(ptr::slice_from_raw_parts_mut(
                self.mapping.as_ptr().add(start),
                len,
            ));
        }
    }
}

impl<T> Default for RingBuf<T> {
    /// Creates an empty buffer with no allocation, same as [`RingBuf::new`].
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone> Clone for RingBuf<T> {
    /// Clones the elements in order. The new buffer may have a different capacity.
    ///
    /// # Panics
    ///
    /// Panics if allocation fails or an element's `clone` panics.
    fn clone(&self) -> Self {
        let mut out = Self::with_capacity(self.len());
        for item in self.iter() {
            out.push_back(item.clone());
        }
        out
    }
}

impl<T: fmt::Debug> fmt::Debug for RingBuf<T> {
    /// Formats the readable elements as a list in logical order.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T: PartialEq> PartialEq for RingBuf<T> {
    /// Compares the readable elements in logical order, ignoring capacity.
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: Eq> Eq for RingBuf<T> {}

impl<T: PartialOrd> PartialOrd for RingBuf<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        self.as_slice().partial_cmp(other.as_slice())
    }
}

impl<T: Ord> Ord for RingBuf<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_slice().cmp(other.as_slice())
    }
}

impl<T: Hash> Hash for RingBuf<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_slice().hash(state);
    }
}

impl<T> AsRef<[T]> for RingBuf<T> {
    fn as_ref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T> AsMut<[T]> for RingBuf<T> {
    fn as_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

impl<T> Borrow<[T]> for RingBuf<T> {
    fn borrow(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T> BorrowMut<[T]> for RingBuf<T> {
    fn borrow_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

impl<T> Deref for RingBuf<T> {
    type Target = [T];

    /// Returns all readable elements as one contiguous slice.
    fn deref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T> DerefMut for RingBuf<T> {
    /// Returns all readable elements as one contiguous mutable slice.
    fn deref_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

impl<T> Extend<T> for RingBuf<T> {
    /// Appends every element yielded by `iter` to the back of the buffer.
    ///
    /// The buffer grows as needed while the iterator is consumed.
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        self.reserve(lower);
        for item in iter {
            self.push_back(item);
        }
    }
}

impl<'a, T: Copy> Extend<&'a T> for RingBuf<T> {
    /// Copies every element referenced by `iter` to the back of the buffer.
    ///
    /// The buffer grows as needed while the iterator is consumed.
    fn extend<I: IntoIterator<Item = &'a T>>(&mut self, iter: I) {
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        self.reserve(lower);
        for item in iter {
            self.push_back(*item);
        }
    }
}

impl<T> FromIterator<T> for RingBuf<T> {
    /// Collects the elements of `iter` into a buffer in logical order.
    ///
    /// The buffer grows as needed while the iterator is consumed.
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        let mut out = Self::with_capacity(lower);
        out.extend(iter);
        out
    }
}

// SAFETY: `RingBuf<T>` owns its mirrored mapping and is the exclusive owner of
// the initialized `T` elements in it. Moving the buffer to another thread moves
// that ownership with it, and no other thread can reach the elements while the
// buffer is moved: shared access requires `&RingBuf<T>` and mutation requires
// `&mut RingBuf<T>`, both of which are excluded by the move. `T: Send` makes it
// sound to transfer the owned elements across threads. The mapping handle holds
// no thread-local state.
unsafe impl<T: Send> Send for RingBuf<T> {}

// SAFETY: a shared reference to a `RingBuf<T>` only exposes shared access to
// the readable elements (`as_slice`, `iter`, `get`, `front`/`back`, and the
// `Deref` target) and to read-only metadata; every mutating method requires
// `&mut self`. Another thread can therefore only observe the elements through
// `&T`, so `T: Sync` makes sharing the buffer across threads sound. The buffer
// has no interior mutability and holds no thread-local state.
unsafe impl<T: Sync> Sync for RingBuf<T> {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes `len` bytes into the spare capacity and publishes them.
    fn fill_spare(b: &mut RingBuf<u8>, len: usize, pat: impl Fn(usize) -> u8) {
        assert!(b.spare_capacity_mut().len() >= len);
        let old_len = b.len();
        for (i, slot) in b.spare_capacity_mut().iter_mut().take(len).enumerate() {
            slot.write(pat(i));
        }
        // SAFETY: exactly `len` spare slots were initialized above.
        unsafe { b.set_len(old_len + len) };
    }

    /// Discards `n` readable elements through the public pop path.
    fn pop_front_n(b: &mut RingBuf<u8>, n: usize) {
        for _ in 0..n {
            assert!(b.pop_front().is_some());
        }
    }

    #[test]
    fn new_is_empty_with_no_mapping() {
        let b = RingBuf::<u8>::new();
        assert_eq!((b.len(), b.capacity()), (0, 0));
        assert!(b.is_empty());
        assert!(b.as_slice().is_empty());
    }

    #[test]
    fn allocated_byte_capacity_is_a_multiple_of_granularity() {
        let g = RingBuf::<u8>::capacity_granularity();
        let b = RingBuf::<u8>::with_capacity(1);
        assert!(b.capacity() >= 1);
        assert_eq!(b.capacity() % g, 0);
        assert_eq!(RingBuf::<u8>::with_capacity(0).capacity(), 0);
    }

    #[test]
    fn try_with_capacity_and_fullness() {
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::try_with_capacity(g).unwrap();
        assert!(!b.is_full());
        let cap = b.capacity();
        assert!(cap >= g);
        fill_spare(&mut b, cap, |_| 42);
        assert!(b.is_full());
        assert!(RingBuf::<u8>::new().is_full()); // len == cap == 0
        assert!(RingBuf::<u8>::try_with_capacity(usize::MAX).is_err());
    }

    #[test]
    fn reserve_exact_and_shrink_to_fit() {
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::new();
        b.reserve_exact(g);
        assert!(b.capacity() >= g);
        b.try_reserve_exact(g).unwrap();
        assert!(b.capacity() >= g);
        let before = b.capacity();
        b.shrink_to_fit();
        assert!(b.capacity() <= before);
        assert!(b.is_empty());
        assert_eq!(b.spare_capacity_mut().len(), b.capacity());
    }

    #[test]
    fn spare_capacity_roundtrip() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        let pat = |i: usize| (i % 251) as u8;
        fill_spare(&mut b, cap, pat);
        assert_eq!(b.len(), cap);
        assert!(b.as_slice().iter().copied().eq((0..cap).map(pat)));
        pop_front_n(&mut b, cap / 2);
        assert_eq!(b.len(), cap - cap / 2);
        assert_eq!(b.as_slice()[0], pat(cap / 2));
    }

    #[test]
    fn as_mut_slice_edits_readable_bytes() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        fill_spare(&mut b, cap, |i| (i % 251) as u8);
        pop_front_n(&mut b, cap / 4);
        b.as_mut_slice()[0] = 0xAA;
        assert_eq!(b.as_slice()[0], 0xAA);
        assert_eq!(b.len(), cap - cap / 4);
    }

    #[test]
    fn wrap_boundary_states() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        let pat = |i: usize| (i % 251) as u8;
        fill_spare(&mut b, cap, pat);
        pop_front_n(&mut b, cap / 2);
        fill_spare(&mut b, cap / 4, pat);
        let expected = (cap / 2..cap).chain(0..cap / 4).map(pat);
        assert_eq!(b.len(), cap - cap / 2 + cap / 4);
        assert!(b.as_slice().iter().copied().eq(expected));
        assert_eq!(b.spare_capacity_mut().len(), cap - b.len());
    }

    #[test]
    fn set_len_past_capacity_panics() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: the call is expected to panic before any length changes.
            unsafe { b.set_len(cap + 1) };
        }));
        assert!(got.is_err());
        assert!(b.is_empty());
        assert_eq!(b.capacity(), cap);
    }

    #[test]
    fn reserve_preserves_contents() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        fill_spare(&mut b, cap, |i| (i % 251) as u8);
        pop_front_n(&mut b, cap / 3);
        let before: std::vec::Vec<u8> = b.as_slice().to_vec();
        b.reserve(cap);
        assert!(b.capacity() >= cap + b.len());
        assert_eq!(b.as_slice(), &before[..]);
    }

    #[test]
    fn growth_copies_wrapped_readable_span() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        fill_spare(&mut b, cap, |i| (i % 251) as u8);
        pop_front_n(&mut b, cap / 2);
        fill_spare(&mut b, cap / 2, |i| (i % 241) as u8);
        let before: std::vec::Vec<u8> = b.as_slice().to_vec();
        b.reserve_exact(cap);
        assert!(b.capacity() >= 2 * cap);
        assert_eq!(b.as_slice(), &before[..]);
    }

    #[test]
    fn try_reserve_overflow_is_an_error() {
        let mut b = RingBuf::<u8>::new();
        let err = b.try_reserve(usize::MAX).unwrap_err();
        assert!(matches!(
            err.kind,
            crate::error::TryReserveErrorKind::CapacityOverflow
        ));
        assert!(b.is_empty());
        assert_eq!(b.capacity(), 0);
    }

    #[test]
    fn reserve_overflow_panics() {
        let mut b = RingBuf::<u8>::new();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.reserve(usize::MAX)));
        assert!(got.is_err());
    }

    #[test]
    fn shrink_to_keeps_contents_and_lower_bound() {
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::with_capacity(4 * g);
        fill_spare(&mut b, g, |i| (i % 251) as u8);
        let before: std::vec::Vec<u8> = b.as_slice().to_vec();
        let cap = b.capacity();
        b.shrink_to(2 * g);
        assert!((2 * g..=cap).contains(&b.capacity()));
        assert_eq!(b.as_slice(), &before[..]);
        let cap = b.capacity();
        b.shrink_to(0);
        assert!((before.len()..=cap).contains(&b.capacity()));
        assert_eq!(b.as_slice(), &before[..]);
    }

    #[test]
    fn shrink_to_preserves_wrapped_contents() {
        let g = RingBuf::<u8>::capacity_granularity();
        let pat = |i: usize| (i % 251) as u8;
        let mut b = RingBuf::<u8>::with_capacity(4 * g);
        let cap = b.capacity();
        fill_spare(&mut b, cap, pat);
        pop_front_n(&mut b, cap - g);
        b.extend_from_slice(&[7, 8]);
        assert!(b.start + b.len > b.capacity(), "readable span must wrap");
        let before: std::vec::Vec<u8> = b.as_slice().to_vec();

        b.shrink_to(0);

        assert!((before.len()..=cap).contains(&b.capacity()));
        assert_eq!(b.len(), g + 2);
        assert_eq!(b.spare_capacity_mut().len(), b.capacity() - b.len());
        assert_eq!(b.as_slice(), &before[..]);
    }

    #[test]
    fn zero_capacity_is_valid() {
        let mut b = RingBuf::<u8>::new();
        // A zero-capacity buffer has no mapping; every data method must still work.
        assert!(b.as_slice().is_empty());
        assert!(b.as_mut_slice().is_empty());
        assert!(b.spare_capacity_mut().is_empty());
        // SAFETY: zero is at most the capacity and publishes no elements.
        unsafe { b.set_len(0) };
        b.reserve(0);
        assert_eq!(b.capacity(), 0);
        assert!(b.is_full());
    }

    #[test]
    fn push_back_pop_front_roundtrip() {
        let mut b = RingBuf::<u8>::new();
        for x in 0..=255u8 {
            b.push_back(x);
        }
        for x in 0..=255u8 {
            assert_eq!(b.pop_front(), Some(x));
        }
        assert!(b.is_empty());
    }

    #[test]
    fn push_front_pop_back_roundtrip() {
        let mut b = RingBuf::<u8>::new();
        for x in 0..=255u8 {
            b.push_front(x);
        }
        for x in 0..=255u8 {
            assert_eq!(b.pop_back(), Some(x));
        }
        assert!(b.is_empty());
    }

    #[test]
    fn queue_wraps() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        for i in 0..cap {
            b.push_back((i % 251) as u8);
        }
        for _ in 0..cap / 2 {
            b.pop_front();
        }
        for i in 0..cap / 2 {
            b.push_back((i % 251) as u8);
        }
        assert_eq!(b.len(), cap);
        let expected = (cap / 2..cap).chain(0..cap / 2).map(|i| (i % 251) as u8);
        assert!(b.iter().copied().eq(expected));
    }

    #[test]
    fn push_grows_and_preserves_order() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        for i in 0..=cap {
            b.push_back((i % 251) as u8);
        }
        assert!(b.capacity() > cap);
        let expected: std::vec::Vec<u8> = (0..=cap).map(|i| (i % 251) as u8).collect();
        assert_eq!(b.as_slice(), &expected[..]);
    }

    #[test]
    fn truncate_and_clear() {
        let mut b = RingBuf::<u8>::new();
        b.extend_from_slice(&[1, 2, 3, 4]);
        b.truncate(2);
        assert_eq!(b.as_slice(), &[1, 2]);
        b.truncate(10);
        assert_eq!(b.as_slice(), &[1, 2]);
        b.truncate(0);
        assert!(b.is_empty());
        b.extend_from_slice(&[5, 6]);
        let cap = b.capacity();
        b.clear();
        assert!(b.is_empty());
        assert_eq!(b.capacity(), cap);
    }

    #[test]
    fn extend_from_slice_handles_growth() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        let src: std::vec::Vec<u8> = (0..cap + 17).map(|i| (i % 251) as u8).collect();
        b.extend_from_slice(&src);
        assert!(b.capacity() >= src.len());
        assert_eq!(b.as_slice(), &src[..]);
    }

    #[test]
    fn extend_from_slice_crosses_the_mirror_boundary() {
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::with_capacity(2 * g);
        let cap = b.capacity();
        b.extend_from_slice(&std::vec![7u8; cap]);

        // After draining half the front and dropping two more from the tail,
        // the append starts at `cap - 2` and runs into the second mapping view.
        b.drain(..cap / 2).for_each(drop);
        let kept = cap - cap / 2 - 2;
        b.truncate(kept);
        assert!(b.start + b.len < cap && b.start + b.len + 4 > cap);

        b.extend_from_slice(&[1, 2, 3, 4]);
        let mut expected = std::vec![7u8; kept];
        expected.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(b.as_slice(), &expected[..]);
    }

    #[test]
    fn pop_front_wraps_start_with_bytes_remaining() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        for i in 0..cap {
            b.push_back((i % 251) as u8);
        }
        pop_front_n(&mut b, cap - 1);
        b.push_back(9);
        let front = ((cap - 1) % 251) as u8;
        assert_eq!(b.as_slice(), &[front, 9]);
        assert_eq!(b.pop_front(), Some(front));
        assert_eq!(b.as_slice(), &[9]);
        b.push_front(8);
        assert_eq!(b.as_slice(), &[8, 9]);
    }

    #[test]
    fn pop_back_after_wrap_preserves_order() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        for i in 0..cap {
            b.push_back((i % 251) as u8);
        }
        pop_front_n(&mut b, cap / 2);
        for i in 0..cap / 2 {
            b.push_back((i % 241) as u8);
        }
        let expected: std::vec::Vec<u8> = (cap / 2..cap)
            .map(|i| (i % 251) as u8)
            .chain((0..cap / 2).map(|i| (i % 241) as u8))
            .collect();
        for x in expected.iter().rev() {
            assert_eq!(b.pop_back(), Some(*x));
        }
        assert!(b.is_empty());
        assert_eq!(b.spare_capacity_mut().len(), cap);
    }

    #[test]
    fn truncate_and_clear_keep_capacity() {
        let mut b = RingBuf::<u8>::with_capacity(4);
        b.extend_from_slice(&[1, 2, 3, 4]);
        pop_front_n(&mut b, 1);
        assert_eq!(b.as_slice(), &[2, 3, 4]);
        let cap = b.capacity();
        b.truncate(2);
        assert_eq!(b.as_slice(), &[2, 3]);
        assert_eq!(b.capacity(), cap);
        b.truncate(0);
        assert!(b.is_empty());
        assert_eq!(b.spare_capacity_mut().len(), cap);
        assert_eq!(b.capacity(), cap);
        b.extend_from_slice(&[5, 6]);
        b.clear();
        assert!(b.is_empty());
        assert_eq!(b.spare_capacity_mut().len(), cap);
        assert_eq!(b.capacity(), cap);
    }

    #[test]
    fn retain_preserves_wrapped_order_and_capacity() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        fill_spare(&mut b, cap, |i| (i % 251) as u8);
        pop_front_n(&mut b, cap / 2);
        fill_spare(&mut b, cap / 2, |i| (i % 241) as u8);
        assert!(b.start + b.len > b.capacity(), "the live span must wrap");
        let before: std::vec::Vec<u8> = b.as_slice().to_vec();

        b.retain(|value| value % 2 == 0);

        let expected: std::vec::Vec<u8> = before.iter().copied().filter(|x| x % 2 == 0).collect();
        assert_eq!(b.capacity(), cap);
        assert_eq!(b.as_slice(), &expected[..]);

        // Appending to the shortened span must not clobber a survivor.
        let kept_len = b.len();
        b.push_back(7);
        assert_eq!(b.len(), kept_len + 1);
        assert_eq!(b.back(), Some(&7));
        assert_eq!(&b.as_slice()[..kept_len], &expected[..]);

        b.retain(|_| false);
        assert!(b.is_empty());
        assert_eq!(b.capacity(), cap);
        assert_eq!(b.spare_capacity_mut().len(), cap);
    }

    #[test]
    fn into_iter_owned_and_double_ended() {
        let mut b = RingBuf::<u8>::new();
        b.extend_from_slice(&[1, 2, 3, 4]);
        let mut it = b.into_iter();
        assert_eq!(it.next(), Some(1));
        assert_eq!(it.next_back(), Some(4));
        assert_eq!(it.len(), 2);
        assert_eq!(it.collect::<std::vec::Vec<_>>(), [2, 3]);
    }

    #[test]
    fn normalize_start_covers_every_span_shape() {
        let mut b = RingBuf::<u64>::with_capacity(32);
        let cap = b.capacity();
        let shapes: [(usize, usize); 6] = [
            (cap / 8, cap / 8),            // free >= a
            (3 * cap / 4, cap / 32),       // free < a, free >= h
            (3 * cap / 4, 3 * (cap / 16)), // free < a, free < h, a > h
            (cap / 4, cap / 2 + cap / 16), // free < a, free < h, a < h
            (cap / 2, cap - cap / 2),      // full
            (3 * cap / 4, 0),              // non-wrapped, start > 0
        ];
        for (kept, pushed) in shapes {
            let start = cap - kept;
            b.clear();
            for i in 0..cap {
                b.push_back(i as u64);
            }
            for _ in 0..start {
                assert!(b.pop_front().is_some());
            }
            for i in 0..pushed {
                b.push_back(10_000 + i as u64);
            }
            assert_eq!((b.start, b.len()), (start, kept + pushed));
            let expected: std::vec::Vec<u64> = (start..cap)
                .map(|x| x as u64)
                .chain((0..pushed).map(|i| 10_000 + i as u64))
                .collect();
            b.normalize_start();
            assert_eq!(b.start, 0, "normalization must reset start");
            assert_eq!(b.as_slice(), &expected[..], "kept={kept} pushed={pushed}");
        }
    }
}
