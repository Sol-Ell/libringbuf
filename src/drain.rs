//! Draining iterator over a range of a [`RingBuf`].

use core::iter::FusedIterator;
use core::mem::{MaybeUninit, needs_drop, size_of};
use core::ops::{Bound, RangeBounds};
use core::ptr;

use crate::RingBuf;

/// An iterator over the elements removed by [`RingBuf::drain`].
///
/// You can take elements from either end. Dropping the iterator drops any
/// removed elements you haven't taken.
pub struct Drain<'a, T> {
    /// Keeps the detached range inside a live mapping and excludes any other
    /// access to the buffer until the iterator is dropped.
    _buf: &'a mut RingBuf<T>,
    /// Base of the mirrored mapping; `front` and `back` index into it.
    ptr: *mut T,
    /// Absolute index of the next element to yield from the front.
    front: usize,
    /// Absolute index one past the next element to yield from the back.
    back: usize,
}

impl<'a, T> Drain<'a, T> {
    /// Creates an iterator over the detached range `front..back` of `buf`.
    ///
    /// [`RingBuf::drain`] performs the detachment and passes the resulting
    /// mapping base and absolute indices here.
    pub(crate) fn new(buf: &'a mut RingBuf<T>, ptr: *mut T, front: usize, back: usize) -> Self {
        Self {
            _buf: buf,
            ptr,
            front,
            back,
        }
    }

    /// Returns the number of elements not yet yielded.
    #[inline]
    fn remaining(&self) -> usize {
        self.back - self.front
    }
}

impl<T> Iterator for Drain<'_, T> {
    type Item = T;

    /// Removes and returns the next element from the front of the range.
    #[allow(clippy::uninit_assumed_init)] // sound for an inhabited ZST; see the SAFETY note below
    #[inline]
    fn next(&mut self) -> Option<T> {
        if self.front == self.back {
            return None;
        }
        let index = self.front;
        self.front += 1;
        let value = if size_of::<T>() == 0 {
            // SAFETY: `front < back` before the increment, so the detached range
            // held at least one element, which proves `T` is inhabited (a safe
            // push or a caller of `set_len` growing the length proved it). Every
            // inhabited zero-sized type has exactly one value, so `assume_init`
            // produces it without touching memory.
            unsafe { MaybeUninit::<T>::uninit().assume_init() }
        } else {
            // SAFETY: `index` is in `front..back`, the detached range inside the
            // live mirrored mapping. That slot holds an initialized element that
            // no other live reference can reach: the buffer's readable length
            // excludes it and `_buf` borrows the buffer exclusively. `ptr::read`
            // moves the value out, so dropping the iterator will not drop it.
            unsafe { self.ptr.add(index).read() }
        };
        Some(value)
    }

    /// Returns the exact number of remaining elements as both hint bounds.
    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.remaining();
        (len, Some(len))
    }
}

impl<T> DoubleEndedIterator for Drain<'_, T> {
    /// Removes and returns the next element from the back of the range.
    #[allow(clippy::uninit_assumed_init)] // sound for an inhabited ZST; see the SAFETY note in `next`
    #[inline]
    fn next_back(&mut self) -> Option<T> {
        if self.front == self.back {
            return None;
        }
        self.back -= 1;
        let index = self.back;
        let value = if size_of::<T>() == 0 {
            // SAFETY: as in `next`, `front < back` before the decrement proved
            // that `T` is inhabited.
            unsafe { MaybeUninit::<T>::uninit().assume_init() }
        } else {
            // SAFETY: as in `next`, `index` is the last unyielded element of the
            // detached range inside the live mirrored mapping.
            unsafe { self.ptr.add(index).read() }
        };
        Some(value)
    }
}

impl<T> ExactSizeIterator for Drain<'_, T> {
    /// Returns the exact number of remaining elements.
    #[inline]
    fn len(&self) -> usize {
        self.remaining()
    }
}

impl<T> FusedIterator for Drain<'_, T> {}

// SAFETY: the only field that suppresses the auto traits is `ptr`, a raw
// pointer into the mirrored mapping of the `RingBuf<T>` that `_buf` exclusively
// borrows for `'a`. Moving the `Drain` to another thread moves that exclusive
// borrow with it, so the detached elements stay reachable by exactly one
// thread; `T: Send` makes yielding or dropping them across threads sound,
// matching `RingBuf<T>`'s `Send` bound. Dropping the iterator still runs on one
// thread and drops or leaks each unyielded element exactly once.
unsafe impl<T: Send> Send for Drain<'_, T> {}

// SAFETY: a shared reference to a `Drain` exposes no element access: every
// iterator method, and `Drop`, requires `&mut self` or ownership. Another
// thread can therefore only observe the borrow and the raw pointer, never the
// elements themselves, so `T: Sync` is sufficient; the bounds match
// `RingBuf<T>`'s and the pointer stays inside the exclusively borrowed ring.
unsafe impl<T: Sync> Sync for Drain<'_, T> {}

impl<T> Drop for Drain<'_, T> {
    fn drop(&mut self) {
        if self.front == self.back || !needs_drop::<T>() {
            return;
        }
        let count = self.back - self.front;
        // SAFETY: `front..back` is the unyielded part of the detached range and
        // lies inside the live mirrored mapping. Every element in it is
        // initialized and owned by this iterator: yielded elements were moved
        // out by `ptr::read`, so each remaining element is dropped exactly once.
        // For a zero-sized `T` the dangling pointer is aligned and the slice
        // never touches memory, while `drop_in_place` still runs the destructor
        // of each zero-sized element.
        unsafe {
            ptr::drop_in_place(ptr::slice_from_raw_parts_mut(
                self.ptr.add(self.front),
                count,
            ));
        }
    }
}

impl<T> RingBuf<T> {
    /// Removes the elements in `range` and yields them from front to back.
    ///
    /// The remaining elements keep their order and the buffer keeps its
    /// capacity. Creating the iterator takes constant time for a range at
    /// either end and can take linear time for a range in the middle.
    ///
    /// Dropping the iterator discards the rest of the range. Forgetting it
    /// can leak elements.
    ///
    /// # Panics
    ///
    /// Panics if the range starts after its end or extends beyond the buffer.
    ///
    /// # Examples
    ///
    /// ```
    /// use libringbuf::RingBuf;
    ///
    /// let mut buf = RingBuf::new();
    /// buf.extend_from_slice(&[1, 2, 3, 4]);
    /// {
    ///     let mut removed = buf.drain(1..3);
    ///     assert_eq!(removed.next(), Some(2));
    /// } // Dropping the iterator also discards 3.
    /// assert_eq!(buf.as_slice(), &[1, 4]);
    /// ```
    pub fn drain<R>(&mut self, range: R) -> Drain<'_, T>
    where
        R: RangeBounds<usize>,
    {
        let len = self.len();
        let start = match range.start_bound() {
            Bound::Included(&index) => index,
            Bound::Excluded(&index) => index
                .checked_add(1)
                .expect("attempted to index slice from after maximum usize"),
            Bound::Unbounded => 0,
        };
        let end = match range.end_bound() {
            Bound::Included(&index) => index
                .checked_add(1)
                .expect("attempted to index slice up to maximum usize"),
            Bound::Excluded(&index) => index,
            Bound::Unbounded => len,
        };
        assert!(
            start <= end,
            "start drain index (is {start}) should be <= end drain index (is {end})"
        );
        assert!(
            end <= len,
            "end drain index (is {end}) should not be greater than buffer length (is {len})"
        );
        let (ptr, front, back) = self.detach_range(start, end);
        Drain::new(self, ptr, front, back)
    }
}
