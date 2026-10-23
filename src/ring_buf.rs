//! Mirrored ring buffer storage, spans, and capacity management.

use core::ptr::NonNull;
use core::slice;

use crate::TryReserveError;
use crate::os::{Mapping, granularity};

/// Half of `isize::MAX`: the hard ceiling on the capacity of one mapping view.
///
/// A mirrored mapping reserves two views, so a capacity of at most half of
/// `isize::MAX` keeps every pointer offset within `isize::MAX`. The effective
/// limit for a platform is this value rounded down to its granularity, which
/// is what [`RingBuf::round_up`] enforces.
const MAX_CAPACITY: usize = isize::MAX as usize / 2;

/// A growable byte ring buffer backed by a twice-mapped region of memory.
///
/// The readable bytes are always exposed as one contiguous slice through
/// [`as_slice`](Self::as_slice), even when the logical region crosses the end
/// of the buffer, because the backing memory is mapped twice. Likewise,
/// [`writable`](Self::writable) always exposes all spare capacity as one
/// contiguous mutable slice.
///
/// Capacity is either zero or a multiple of the platform granularity returned
/// by [`capacity_granularity`](Self::capacity_granularity); constructors and
/// growth round requests up to that granularity. A newly created buffer
/// allocates nothing unless its capacity is non-zero.
///
/// A buffer must be created and used in the same process. Debug builds record
/// the creating process id and panic when data is accessed from another
/// process; release builds omit that check.
pub struct RingBuf {
    mapping: Option<Mapping>,
    start: usize,
    len: usize,
    cap: usize,
}

// SAFETY: `RingBuf` uniquely owns its mapping, and every mutation requires
// `&mut self`, so moving it to another thread moves the only owner of the
// backing memory. The mapping contains no thread-affine state.
unsafe impl Send for RingBuf {}

// SAFETY: `&RingBuf` only exposes reads of initialized bytes (`as_slice`) and
// metadata (`len`, `capacity`, `is_empty`, `is_full`, `capacity_granularity`);
// all writes and all state changes require `&mut self`. Sharing the buffer
// between threads therefore cannot produce unsynchronized writes or data
// races without `&mut RingBuf`, which the borrow checker already excludes.
unsafe impl Sync for RingBuf {}

impl RingBuf {
    /// Creates an empty `RingBuf` with capacity zero and no allocation.
    #[allow(clippy::new_without_default)] // `Default` arrives with the collection traits in Task 7.
    pub fn new() -> Self {
        Self {
            mapping: None,
            start: 0,
            len: 0,
            cap: 0,
        }
    }

    /// Creates an empty `RingBuf` with capacity for at least `capacity` bytes.
    ///
    /// The capacity is rounded up to a multiple of
    /// [`capacity_granularity`](Self::capacity_granularity); a `capacity` of
    /// zero performs no allocation.
    ///
    /// # Panics
    ///
    /// Panics if the requested capacity overflows the maximum supported
    /// capacity or if the operating system refuses the mapping.
    pub fn with_capacity(capacity: usize) -> Self {
        Self::try_with_capacity(capacity).unwrap_or_else(|err| panic!("{err}"))
    }

    /// Creates an empty `RingBuf` with capacity for at least `capacity` bytes.
    ///
    /// This is the fallible form of [`with_capacity`](Self::with_capacity).
    /// A `capacity` of zero performs no allocation and cannot fail.
    pub fn try_with_capacity(capacity: usize) -> Result<Self, TryReserveError> {
        if capacity == 0 {
            return Ok(Self::new());
        }
        let gran = granularity()?;
        let cap = Self::round_up(capacity, gran)?;
        let mapping = Mapping::new(cap)?;
        Ok(Self {
            mapping: Some(mapping),
            start: 0,
            len: 0,
            cap,
        })
    }

    /// Returns the number of readable bytes.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns the total number of bytes the buffer can hold.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.cap
    }

    /// Returns `true` if the buffer contains no readable bytes.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns `true` if the number of readable bytes equals the capacity.
    ///
    /// An empty zero-capacity buffer is considered full, matching the
    /// `len == capacity` definition used by `VecDeque`.
    #[inline]
    pub fn is_full(&self) -> bool {
        self.len == self.cap
    }

    /// Returns the allocation granularity used for mirrored mappings.
    ///
    /// Capacities are always zero or a multiple of this value. It is queried
    /// from the operating system (the page size on Unix, the allocation
    /// granularity on Windows) and cached after the first call.
    ///
    /// # Panics
    ///
    /// Panics if the operating system reports an invalid (non-positive or
    /// non-power-of-two) granularity, which supported platforms do not do.
    pub fn capacity_granularity() -> usize {
        granularity().unwrap_or_else(|err| {
            let err: TryReserveError = err.into();
            panic!("{err}")
        })
    }

    /// Returns all readable bytes as one contiguous slice.
    ///
    /// The slice is empty when [`is_empty`](Self::is_empty) is true.
    pub fn as_slice(&self) -> &[u8] {
        self.assert_process();
        let start = self.start;
        let len = self.len;
        match self.mapping.as_ref() {
            // SAFETY: `mapping` owns a live `2 * cap` byte mapping, and the
            // invariants `start < cap` and `len <= cap` put the whole span
            // `start .. start + len` inside it (a span crossing `cap` is
            // covered by the second, aliasing view). Every byte is
            // initialized: the kernel zeroes the backing object and only
            // `&mut` methods ever write to it.
            Some(mapping) => unsafe { slice::from_raw_parts(mapping.as_ptr().add(start), len) },
            // No mapping exists exactly when the capacity is zero, so there
            // are no readable bytes and the empty slice is correct.
            None => &[],
        }
    }

    /// Returns all readable bytes as one contiguous mutable slice.
    ///
    /// The slice is empty when [`is_empty`](Self::is_empty) is true.
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        self.assert_process();
        let start = self.start;
        let len = self.len;
        match self.mapping.as_mut() {
            // SAFETY: as in `as_slice`, the span lies entirely inside the
            // live mirrored mapping and is initialized. `&mut self` guarantees
            // this is the only live reference to those bytes.
            Some(mapping) => unsafe { slice::from_raw_parts_mut(mapping.as_ptr().add(start), len) },
            // SAFETY: a dangling, properly aligned pointer with length zero is
            // a valid empty slice; it is never dereferenced.
            None => unsafe { slice::from_raw_parts_mut(NonNull::<u8>::dangling().as_ptr(), 0) },
        }
    }

    /// Returns all spare capacity as one contiguous mutable slice.
    ///
    /// The slice is empty when the buffer [`is_full`](Self::is_full). Bytes
    /// written into it remain unreadable until they are made visible with
    /// [`commit`](Self::commit).
    pub fn writable(&mut self) -> &mut [u8] {
        self.assert_process();
        let index = self.write_index();
        let spare = self.cap - self.len;
        match self.mapping.as_mut() {
            // SAFETY: `index` is `start + len` reduced modulo `cap`, so it is
            // within `0..cap`; `spare` is `cap - len`, and
            // `index + spare <= start + cap <= 2 * cap`, which is inside the
            // live mirrored mapping. The bytes are initialized and `&mut
            // self` makes this the only live reference.
            Some(mapping) => unsafe {
                slice::from_raw_parts_mut(mapping.as_ptr().add(index), spare)
            },
            // SAFETY: see `as_mut_slice`; with no mapping the capacity is zero
            // and therefore the spare capacity is zero.
            None => unsafe { slice::from_raw_parts_mut(NonNull::<u8>::dangling().as_ptr(), 0) },
        }
    }

    /// Makes the first `n` bytes written through [`writable`](Self::writable)
    /// readable.
    ///
    /// # Panics
    ///
    /// Panics if `n` is greater than the spare capacity at the time of the
    /// call.
    pub fn commit(&mut self, n: usize) {
        self.assert_process();
        let spare = self.cap - self.len;
        assert!(
            n <= spare,
            "cannot commit {n} bytes when only {spare} spare bytes remain"
        );
        self.len += n;
    }

    /// Discards the first `n` readable bytes without moving any data.
    ///
    /// # Panics
    ///
    /// Panics if `n` is greater than [`len`](Self::len).
    pub fn consume(&mut self, n: usize) {
        self.assert_process();
        assert!(
            n <= self.len,
            "cannot consume {n} bytes from a buffer holding {} bytes",
            self.len
        );
        self.start += n;
        if self.start >= self.cap {
            self.start -= self.cap;
        }
        self.len -= n;
        if self.len == 0 {
            self.start = 0;
        }
    }

    /// Ensures capacity for at least `additional` more bytes.
    ///
    /// May reserve more than requested. Does nothing if the capacity is
    /// already sufficient.
    ///
    /// # Panics
    ///
    /// Panics if the request overflows the maximum supported capacity or if
    /// the operating system refuses the new mapping. The previous contents and
    /// capacity are preserved on failure.
    pub fn reserve(&mut self, additional: usize) {
        if let Err(err) = self.try_reserve(additional) {
            panic!("{err}");
        }
    }

    /// Ensures capacity for at least `additional` more bytes, returning an
    /// error instead of panicking.
    ///
    /// May reserve more than requested. Does nothing if the capacity is
    /// already sufficient. On failure the previous contents and capacity are
    /// unchanged.
    pub fn try_reserve(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.assert_process();
        self.try_reserve_impl(additional, false)
    }

    /// Ensures capacity for at least `additional` more bytes, asking for the
    /// minimum capacity required.
    ///
    /// Granularity rounding may still make the resulting capacity larger than
    /// `len + additional`.
    ///
    /// # Panics
    ///
    /// Panics if the request overflows the maximum supported capacity or if
    /// the operating system refuses the new mapping. The previous contents and
    /// capacity are preserved on failure.
    pub fn reserve_exact(&mut self, additional: usize) {
        if let Err(err) = self.try_reserve_exact(additional) {
            panic!("{err}");
        }
    }

    /// Ensures capacity for at least `additional` more bytes, asking for the
    /// minimum capacity required and returning an error instead of panicking.
    ///
    /// Granularity rounding may still make the resulting capacity larger than
    /// `len + additional`. On failure the previous contents and capacity are
    /// unchanged.
    pub fn try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.assert_process();
        self.try_reserve_impl(additional, true)
    }

    /// Shrinks the capacity to at least `max(len, min_capacity)`, rounded up
    /// to the granularity.
    ///
    /// Shrinking is best effort: if the buffer is already at or below the
    /// requested bound, or the operating system refuses the new mapping, the
    /// current capacity is kept and the contents are unchanged.
    pub fn shrink_to(&mut self, min_capacity: usize) {
        self.assert_process();
        let _ = self.try_shrink_to(min_capacity);
    }

    /// Shrinks the capacity as much as possible while keeping all readable
    /// bytes.
    ///
    /// This is equivalent to `shrink_to(0)` and, like it, is best effort.
    pub fn shrink_to_fit(&mut self) {
        self.shrink_to(0);
    }

    /// Asserts, in debug builds, that the mapping belongs to the current
    /// process.
    ///
    /// A zero-capacity buffer has no mapping and is not checked. Release
    /// builds compile this check out entirely.
    #[inline]
    fn assert_process(&self) {
        #[cfg(debug_assertions)]
        if let Some(mapping) = &self.mapping {
            mapping.assert_process();
        }
    }

    /// Returns the index at which the next written byte is stored.
    #[inline]
    fn write_index(&self) -> usize {
        let index = self.start + self.len;
        if index >= self.cap {
            index - self.cap
        } else {
            index
        }
    }

    /// Rounds `n` up to a multiple of `granularity`, rejecting capacities
    /// above the maximum supported value.
    fn round_up(n: usize, granularity: usize) -> Result<usize, TryReserveError> {
        debug_assert!(
            granularity > 0 && granularity.is_power_of_two(),
            "granularity must be a positive power of two"
        );
        let max = (MAX_CAPACITY / granularity) * granularity;
        if n > max {
            return Err(TryReserveError::capacity_overflow());
        }
        let rounded = n
            .checked_add(granularity - 1)
            .ok_or_else(TryReserveError::capacity_overflow)?;
        Ok((rounded / granularity) * granularity)
    }

    /// Grows the mapping so that it can hold at least `requested` bytes,
    /// rounded up to the granularity.
    ///
    /// The readable bytes are copied once, in logical order, and the new
    /// mapping starts at index zero. On failure the old mapping and its
    /// contents are left untouched.
    fn grow_to(&mut self, requested: usize) -> Result<(), TryReserveError> {
        let gran = granularity()?;
        let new_cap = Self::round_up(requested, gran)?;
        if new_cap <= self.cap {
            return Ok(());
        }
        let mapping = Mapping::new(new_cap)?;
        self.copy_readable_to(mapping.as_ptr());
        self.mapping = Some(mapping);
        self.start = 0;
        self.cap = new_cap;
        Ok(())
    }

    /// Shrinks the mapping to at least `max(len, min_capacity)`, rounded up to
    /// the granularity, as part of the best-effort [`shrink_to`] operation.
    ///
    /// On allocation failure the old mapping and its contents are kept.
    fn try_shrink_to(&mut self, min_capacity: usize) -> Result<(), TryReserveError> {
        let target = if self.len > min_capacity {
            self.len
        } else {
            min_capacity
        };
        if target >= self.cap {
            return Ok(());
        }
        if target == 0 {
            self.mapping = None;
            self.start = 0;
            self.cap = 0;
            return Ok(());
        }
        let gran = granularity()?;
        let new_cap = Self::round_up(target, gran)?;
        if new_cap >= self.cap {
            return Ok(());
        }
        let mapping = Mapping::new(new_cap)?;
        self.copy_readable_to(mapping.as_ptr());
        self.mapping = Some(mapping);
        self.start = 0;
        self.cap = new_cap;
        Ok(())
    }

    /// Copies the `len` readable bytes to `dst`, which must point to at least
    /// `len` writable bytes in a distinct allocation.
    fn copy_readable_to(&self, dst: *mut u8) {
        if self.len == 0 {
            return;
        }
        let src = self.as_slice().as_ptr();
        // SAFETY: `src` points to `len` initialized bytes owned by this
        // buffer's old mapping and `dst` points to at least `len` bytes in the
        // freshly allocated new mapping. The two mappings are distinct
        // allocations, so the regions cannot overlap.
        unsafe {
            core::ptr::copy_nonoverlapping(src, dst, self.len);
        }
    }

    /// Implements [`try_reserve`] and [`try_reserve_exact`].
    fn try_reserve_impl(&mut self, additional: usize, exact: bool) -> Result<(), TryReserveError> {
        let needed = self
            .len
            .checked_add(additional)
            .ok_or_else(TryReserveError::capacity_overflow)?;
        if needed <= self.cap {
            return Ok(());
        }
        let target = if exact {
            needed
        } else {
            // Saturating never wraps; a saturated target is rejected by
            // `round_up` as a capacity overflow.
            self.cap.saturating_mul(2).max(needed)
        };
        self.grow_to(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_is_empty_with_no_mapping() {
        let b = RingBuf::new();
        assert_eq!((b.len(), b.capacity()), (0, 0));
        assert!(b.is_empty());
        assert!(b.as_slice().is_empty());
    }

    #[test]
    fn with_capacity_rounds_to_granularity() {
        let g = RingBuf::capacity_granularity();
        let b = RingBuf::with_capacity(1);
        assert_eq!(b.capacity(), g);
        assert_eq!(b.capacity() % g, 0);
        assert_eq!(RingBuf::with_capacity(0).capacity(), 0);
    }

    #[test]
    fn try_with_capacity_and_fullness() {
        let g = RingBuf::capacity_granularity();
        let mut b = RingBuf::try_with_capacity(g).unwrap();
        assert!(!b.is_full());
        b.commit(g);
        assert!(b.is_full());
        assert!(RingBuf::new().is_full()); // len == cap == 0
        assert!(RingBuf::try_with_capacity(usize::MAX).is_err());
    }

    #[test]
    fn reserve_exact_and_shrink_to_fit() {
        let g = RingBuf::capacity_granularity();
        let mut b = RingBuf::new();
        b.reserve_exact(g);
        assert!(b.capacity() >= g);
        b.try_reserve_exact(g).unwrap();
        assert!(b.capacity() >= g);
        b.shrink_to_fit();
        assert_eq!(b.capacity(), 0);
    }

    #[test]
    fn is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<RingBuf>();
    }

    #[test]
    fn writable_commit_consume_roundtrip() {
        let g = RingBuf::capacity_granularity();
        let mut b = RingBuf::with_capacity(g);
        let pat = |i: usize| (i % 251) as u8;
        for (i, slot) in b.writable().iter_mut().enumerate() {
            *slot = pat(i);
        }
        b.commit(g);
        assert_eq!(b.len(), g);
        assert!(b.as_slice().iter().copied().eq((0..g).map(pat)));
        b.consume(g / 2);
        assert_eq!(b.len(), g - g / 2);
        assert_eq!(b.as_slice()[0], pat(g / 2));
    }

    #[test]
    fn as_mut_slice_edits_readable_bytes() {
        let g = RingBuf::capacity_granularity();
        let mut b = RingBuf::with_capacity(g);
        for (i, slot) in b.writable().iter_mut().enumerate() {
            *slot = (i % 251) as u8;
        }
        b.commit(g);
        b.consume(g / 4);
        b.as_mut_slice()[0] = 0xAA;
        assert_eq!(b.as_slice()[0], 0xAA);
        assert_eq!(b.len(), g - g / 4);
    }

    #[test]
    fn wrap_boundary_states() {
        let g = RingBuf::capacity_granularity();
        let mut b = RingBuf::with_capacity(g);
        let pat = |i: usize| (i % 251) as u8;
        for (i, slot) in b.writable().iter_mut().enumerate() {
            *slot = pat(i);
        }
        b.commit(g);
        b.consume(g / 2);
        b.commit(g / 4); // len = 3g/4, start = g/2, start + len = 5g/4 > g
        assert_eq!(b.len(), 3 * g / 4);
        let s = b.as_slice();
        assert_eq!(s.len(), 3 * g / 4);
        assert_eq!(s[0], pat(g / 2));
        assert_eq!(s[g / 2 - 1], pat(g - 1));
        assert_eq!(b.writable().len(), g / 4);
    }

    #[test]
    fn commit_past_spare_capacity_panics() {
        let g = RingBuf::capacity_granularity();
        let mut b = RingBuf::with_capacity(g);
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.commit(g + 1)));
        assert!(got.is_err());
    }

    #[test]
    fn consume_past_len_panics() {
        let b = RingBuf::new();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut b = b;
            b.consume(1);
        }));
        assert!(got.is_err());
    }

    #[test]
    fn reserve_preserves_contents_and_resets_start() {
        let g = RingBuf::capacity_granularity();
        let mut b = RingBuf::with_capacity(g);
        for (i, slot) in b.writable().iter_mut().enumerate() {
            *slot = (i % 251) as u8;
        }
        b.commit(g);
        b.consume(g / 3);
        let before: std::vec::Vec<u8> = b.as_slice().to_vec();
        b.reserve(g);
        assert!(b.capacity() >= g + b.len());
        assert_eq!(b.as_slice(), &before[..]);
    }

    #[test]
    fn growth_copies_wrapped_readable_span() {
        let g = RingBuf::capacity_granularity();
        let mut b = RingBuf::with_capacity(g);
        for (i, slot) in b.writable().iter_mut().enumerate() {
            *slot = (i % 251) as u8;
        }
        b.commit(g);
        b.consume(g / 2);
        for (i, slot) in b.writable().iter_mut().enumerate() {
            *slot = (i % 241) as u8;
        }
        b.commit(g / 2); // full with start = g/2: the readable span wraps
        let before: std::vec::Vec<u8> = b.as_slice().to_vec();
        b.reserve_exact(g);
        assert!(b.capacity() >= 2 * g);
        assert_eq!(b.as_slice(), &before[..]);
    }

    #[test]
    fn try_reserve_overflow_is_an_error() {
        let mut b = RingBuf::new();
        let err = b.try_reserve(usize::MAX).unwrap_err();
        assert_eq!(std::format!("{err}"), "capacity overflow");
    }

    #[test]
    fn reserve_overflow_panics() {
        let mut b = RingBuf::new();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.reserve(usize::MAX)));
        assert!(got.is_err());
    }

    #[test]
    fn shrink_to_keeps_contents_and_lower_bound() {
        let g = RingBuf::capacity_granularity();
        let mut b = RingBuf::with_capacity(4 * g);
        for (i, slot) in b.writable().iter_mut().take(g).enumerate() {
            *slot = (i % 251) as u8;
        }
        b.commit(g);
        let before: std::vec::Vec<u8> = b.as_slice().to_vec();
        b.shrink_to(2 * g);
        assert!(b.capacity() >= 2 * g && b.capacity() < 4 * g);
        assert_eq!(b.as_slice(), &before[..]);
        b.shrink_to(0);
        assert!(b.capacity() >= g && b.capacity() < 4 * g);
        assert_eq!(b.as_slice(), &before[..]);
    }

    #[test]
    fn zero_capacity_is_valid() {
        let mut b = RingBuf::new();
        assert!(b.writable().is_empty());
        b.commit(0);
        b.consume(0);
        b.reserve(0);
        assert_eq!(b.capacity(), 0);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_pid_misuse_panics() {
        let mut b = RingBuf::with_capacity(RingBuf::capacity_granularity());
        b.mapping.as_mut().unwrap().poison_pid_for_test();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.as_slice()));
        assert!(got.is_err());
    }
}
