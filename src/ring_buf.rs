//! Mirrored ring buffer storage, spans, and capacity management.

use core::fmt;
use core::ops::{Deref, DerefMut};
use core::ptr::NonNull;
use core::slice;

use crate::IntoIter;
use crate::TryReserveError;
use crate::os::{Mapping, granularity};

/// Half of `isize::MAX`: the hard ceiling on the capacity of one mapping view.
///
/// A mirrored mapping reserves two views, so a capacity of at most half of
/// `isize::MAX` keeps every pointer offset within `isize::MAX`. The effective
/// limit for a platform is this value rounded down to its granularity, which
/// is what [`ByteRingBuf::round_up`] enforces.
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
pub struct ByteRingBuf {
    mapping: Option<Mapping>,
    start: usize,
    len: usize,
    cap: usize,
}

// SAFETY: `ByteRingBuf` uniquely owns its mapping, and every mutation requires
// `&mut self`, so moving it to another thread moves the only owner of the
// backing memory. The mapping contains no thread-affine state.
unsafe impl Send for ByteRingBuf {}

// SAFETY: `&ByteRingBuf` only exposes reads of initialized bytes (`as_slice`) and
// metadata (`len`, `capacity`, `is_empty`, `is_full`, `capacity_granularity`);
// all writes and all state changes require `&mut self`. Sharing the buffer
// between threads therefore cannot produce unsynchronized writes or data
// races without `&mut ByteRingBuf`, which the borrow checker already excludes.
unsafe impl Sync for ByteRingBuf {}

impl ByteRingBuf {
    /// Creates an empty `ByteRingBuf` with capacity zero and no allocation.
    pub fn new() -> Self {
        Self {
            mapping: None,
            start: 0,
            len: 0,
            cap: 0,
        }
    }

    /// Creates an empty `ByteRingBuf` with capacity for at least `capacity` bytes.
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

    /// Creates an empty `ByteRingBuf` with capacity for at least `capacity` bytes.
    ///
    /// This is the fallible form of [`with_capacity`](Self::with_capacity).
    /// A `capacity` of zero performs no allocation and cannot fail.
    ///
    /// # Errors
    ///
    /// Returns [`TryReserveError`] if `capacity` overflows the maximum
    /// supported capacity or if the operating system cannot provide the
    /// mirrored mapping (including unsupported platforms).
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
    #[inline]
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
    #[inline]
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

    /// Returns an iterator over the readable bytes in logical order.
    #[inline]
    pub fn iter(&self) -> slice::Iter<'_, u8> {
        self.as_slice().iter()
    }

    /// Returns a mutable iterator over the readable bytes in logical order.
    #[inline]
    pub fn iter_mut(&mut self) -> slice::IterMut<'_, u8> {
        self.as_mut_slice().iter_mut()
    }

    /// Returns a reference to the front byte, or `None` if the buffer is
    /// empty.
    #[inline]
    pub fn front(&self) -> Option<&u8> {
        self.assert_process();
        let index = self.get_index(0)?;
        // SAFETY: `get_index` only returns an index for a readable byte, so the
        // buffer has a live mapping and `index < cap`. The reference borrows
        // `self`, which keeps the mapping alive.
        Some(unsafe { &*self.base_ptr().add(index) })
    }

    /// Returns a reference to the back byte, or `None` if the buffer is empty.
    #[inline]
    pub fn back(&self) -> Option<&u8> {
        self.assert_process();
        let index = self.get_index(self.len.checked_sub(1)?)?;
        // SAFETY: as in `front`; `get_index` guarantees a readable byte in the
        // live mapping.
        Some(unsafe { &*self.base_ptr().add(index) })
    }

    /// Returns a mutable reference to the front byte, or `None` if the buffer
    /// is empty.
    #[inline]
    pub fn front_mut(&mut self) -> Option<&mut u8> {
        self.assert_process();
        let index = self.get_index(0)?;
        // SAFETY: `get_index` only returns an index for a readable byte in the
        // live mapping. `&mut self` makes this the only live reference to it.
        Some(unsafe { &mut *self.base_ptr().add(index) })
    }

    /// Returns a mutable reference to the back byte, or `None` if the buffer is
    /// empty.
    #[inline]
    pub fn back_mut(&mut self) -> Option<&mut u8> {
        self.assert_process();
        let index = self.get_index(self.len.checked_sub(1)?)?;
        // SAFETY: as in `front_mut`; `get_index` guarantees a readable byte in
        // the live mapping and `&mut self` is exclusive.
        Some(unsafe { &mut *self.base_ptr().add(index) })
    }

    /// Returns a reference to the byte at `index`, or `None` if `index` is
    /// greater than or equal to [`len`](Self::len).
    #[inline]
    pub fn get(&self, index: usize) -> Option<&u8> {
        self.assert_process();
        let index = self.get_index(index)?;
        // SAFETY: `get_index` guarantees the byte is readable and lives inside
        // the mapping owned by `self`.
        Some(unsafe { &*self.base_ptr().add(index) })
    }

    /// Returns a mutable reference to the byte at `index`, or `None` if `index`
    /// is greater than or equal to [`len`](Self::len).
    #[inline]
    pub fn get_mut(&mut self, index: usize) -> Option<&mut u8> {
        self.assert_process();
        let index = self.get_index(index)?;
        // SAFETY: `get_index` guarantees the byte is readable and lives inside
        // the mapping owned by `self`; `&mut self` is exclusive.
        Some(unsafe { &mut *self.base_ptr().add(index) })
    }

    /// Returns all spare capacity as one contiguous mutable slice.
    ///
    /// The slice is empty when the buffer [`is_full`](Self::is_full). Bytes
    /// written into it remain unreadable until they are made visible with
    /// [`commit`](Self::commit).
    #[inline]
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
    #[inline]
    pub fn commit(&mut self, n: usize) {
        self.assert_process();
        let spare = self.cap - self.len;
        assert!(
            n <= spare,
            "cannot commit {n} bytes when only {spare} spare bytes remain"
        );
        self.len += n;
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Discards the first `n` readable bytes without moving any data.
    ///
    /// # Panics
    ///
    /// Panics if `n` is greater than [`len`](Self::len).
    #[inline]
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
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Appends `value` to the back of the buffer, growing if it is full.
    ///
    /// # Panics
    ///
    /// Panics if growing overflows the maximum supported capacity or if the
    /// operating system refuses the new mapping.
    pub fn push_back(&mut self, value: u8) {
        self.assert_process();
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
    /// Panics if growing overflows the maximum supported capacity or if the
    /// operating system refuses the new mapping.
    pub fn push_front(&mut self, value: u8) {
        self.assert_process();
        if self.is_full() {
            self.reserve(1);
        }
        self.write_front(value);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Appends `value` to the back of the buffer and returns a mutable
    /// reference to the stored byte, growing if the buffer is full.
    ///
    /// # Panics
    ///
    /// Panics if growing overflows the maximum supported capacity or if the
    /// operating system refuses the new mapping.
    pub fn push_back_mut(&mut self, value: u8) -> &mut u8 {
        self.assert_process();
        if self.is_full() {
            self.reserve(1);
        }
        // `write_back` runs the debug invariant check before returning the
        // borrow, so the check cannot be repeated here.
        self.write_back(value)
    }

    /// Prepends `value` to the front of the buffer and returns a mutable
    /// reference to the stored byte, growing if the buffer is full.
    ///
    /// # Panics
    ///
    /// Panics if growing overflows the maximum supported capacity or if the
    /// operating system refuses the new mapping.
    pub fn push_front_mut(&mut self, value: u8) -> &mut u8 {
        self.assert_process();
        if self.is_full() {
            self.reserve(1);
        }
        // `write_front` runs the debug invariant check before returning the
        // borrow, so the check cannot be repeated here.
        self.write_front(value)
    }

    /// Removes and returns the front byte, or `None` if the buffer is empty.
    pub fn pop_front(&mut self) -> Option<u8> {
        self.assert_process();
        if self.len == 0 {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return None;
        }
        let index = self.start;
        // SAFETY: `len > 0` implies a live mapping, and `start < cap`; the byte
        // is initialized.
        let value = unsafe { *self.base_ptr().add(index) };
        self.start += 1;
        if self.start >= self.cap {
            self.start -= self.cap;
        }
        self.len -= 1;
        if self.len == 0 {
            self.start = 0;
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        Some(value)
    }

    /// Removes and returns the back byte, or `None` if the buffer is empty.
    pub fn pop_back(&mut self) -> Option<u8> {
        self.assert_process();
        if self.len == 0 {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return None;
        }
        self.len -= 1;
        let index = self.start + self.len;
        // SAFETY: after the decrement, `index = start + len` is the physical
        // index of the old back byte. `start < cap` and `len < cap`, so
        // `index < 2 * cap`, which the mirrored mapping covers, and the
        // mirrored byte is initialized.
        let value = unsafe { *self.base_ptr().add(index) };
        if self.len == 0 {
            self.start = 0;
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        Some(value)
    }

    /// Appends `value` to the back of the buffer, growing if needed, and
    /// returns a mutable reference to the stored byte.
    ///
    /// Returns `Err(value)` if growing fails, leaving the buffer unchanged.
    ///
    /// # Errors
    ///
    /// Returns `Err(value)` if the capacity needed for the push overflows the
    /// maximum supported capacity or the operating system refuses the new
    /// mapping. In that case the buffer contents and capacity are unchanged.
    pub fn try_push_back(&mut self, value: u8) -> Result<&mut u8, u8> {
        self.assert_process();
        if self.is_full() && self.try_reserve(1).is_err() {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return Err(value);
        }
        Ok(self.write_back(value))
    }

    /// Prepends `value` to the front of the buffer, growing if needed, and
    /// returns a mutable reference to the stored byte.
    ///
    /// Returns `Err(value)` if growing fails, leaving the buffer unchanged.
    ///
    /// # Errors
    ///
    /// Returns `Err(value)` if the capacity needed for the push overflows the
    /// maximum supported capacity or the operating system refuses the new
    /// mapping. In that case the buffer contents and capacity are unchanged.
    pub fn try_push_front(&mut self, value: u8) -> Result<&mut u8, u8> {
        self.assert_process();
        if self.is_full() && self.try_reserve(1).is_err() {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return Err(value);
        }
        Ok(self.write_front(value))
    }

    /// Appends `value` to the back of the buffer without growing and returns a
    /// mutable reference to the stored byte.
    ///
    /// Returns `Err(value)` if the buffer is full. This never allocates and
    /// never changes [`capacity`](Self::capacity).
    ///
    /// # Errors
    ///
    /// Returns `Err(value)` when [`is_full`](Self::is_full) is true; the
    /// buffer is left unchanged.
    pub fn try_push_back_within_capacity(&mut self, value: u8) -> Result<&mut u8, u8> {
        self.assert_process();
        if self.is_full() {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return Err(value);
        }
        Ok(self.write_back(value))
    }

    /// Prepends `value` to the front of the buffer without growing and returns
    /// a mutable reference to the stored byte.
    ///
    /// Returns `Err(value)` if the buffer is full. This never allocates and
    /// never changes [`capacity`](Self::capacity).
    ///
    /// # Errors
    ///
    /// Returns `Err(value)` when [`is_full`](Self::is_full) is true; the
    /// buffer is left unchanged.
    pub fn try_push_front_within_capacity(&mut self, value: u8) -> Result<&mut u8, u8> {
        self.assert_process();
        if self.is_full() {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return Err(value);
        }
        Ok(self.write_front(value))
    }

    /// Appends every byte in `src` to the back of the buffer, growing if
    /// needed.
    ///
    /// # Panics
    ///
    /// Panics if growing overflows the maximum supported capacity or if the
    /// operating system refuses the new mapping.
    pub fn extend_from_slice(&mut self, src: &[u8]) {
        self.assert_process();
        self.reserve(src.len());
        self.writable()[..src.len()].copy_from_slice(src);
        self.commit(src.len());
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Shortens the buffer to the first `len` readable bytes.
    ///
    /// Does nothing if `len` is greater than or equal to the current
    /// [`len`](Self::len). The mapping and capacity are retained. When `len` is
    /// zero the buffer becomes empty and `start` is reset to zero.
    pub fn truncate(&mut self, len: usize) {
        self.assert_process();
        if len < self.len {
            self.len = len;
            if self.len == 0 {
                self.start = 0;
            }
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Removes all readable bytes, keeping the mapping and capacity.
    pub fn clear(&mut self) {
        self.assert_process();
        self.len = 0;
        self.start = 0;
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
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
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Ensures capacity for at least `additional` more bytes, returning an
    /// error instead of panicking.
    ///
    /// May reserve more than requested. Does nothing if the capacity is
    /// already sufficient. On failure the previous contents and capacity are
    /// unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`TryReserveError`] if the requested capacity overflows the
    /// maximum supported capacity or if the operating system cannot provide
    /// the new mapping.
    pub fn try_reserve(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.assert_process();
        let result = self.try_reserve_impl(additional, false);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        result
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
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Ensures capacity for at least `additional` more bytes, asking for the
    /// minimum capacity required and returning an error instead of panicking.
    ///
    /// Granularity rounding may still make the resulting capacity larger than
    /// `len + additional`. On failure the previous contents and capacity are
    /// unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`TryReserveError`] if the requested capacity overflows the
    /// maximum supported capacity or if the operating system cannot provide
    /// the new mapping.
    pub fn try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.assert_process();
        let result = self.try_reserve_impl(additional, true);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        result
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
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Shrinks the capacity as much as possible while keeping all readable
    /// bytes.
    ///
    /// This is equivalent to `shrink_to(0)` and, like it, is best effort.
    pub fn shrink_to_fit(&mut self) {
        self.shrink_to(0);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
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

    /// Asserts, in debug builds, that the core state invariants hold.
    ///
    /// This runs after every public mutating method. The `push_*_mut` methods
    /// cannot call it while returning their borrow, so [`write_back`] and
    /// [`write_front`] run it before handing the slot back.
    /// It checks that a mapping exists exactly when the capacity is non-zero,
    /// that the capacity is a granularity multiple, and that `start`/`len` are
    /// in range.
    #[cfg(debug_assertions)]
    fn debug_assert_invariants(&self) {
        debug_assert_eq!(
            self.mapping.is_some(),
            self.cap > 0,
            "mapping presence must match a non-zero capacity"
        );
        if self.cap == 0 {
            debug_assert_eq!(self.start, 0, "start must be zero when cap is zero");
        } else {
            debug_assert!(self.start < self.cap, "start must be below capacity");
            let gran = granularity().expect("a live mapping must have a valid granularity");
            debug_assert_eq!(
                self.cap % gran,
                0,
                "capacity must be a multiple of the granularity"
            );
        }
        debug_assert!(self.len <= self.cap, "len must not exceed capacity");
        debug_assert!(
            self.len != 0 || self.start == 0,
            "an empty buffer must have start == 0"
        );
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

    /// Returns the base pointer of the backing mapping.
    ///
    /// Callers must keep every offset within `0..2 * cap` and may only
    /// dereference the pointer when a mapping exists, which is exactly when the
    /// capacity is non-zero.
    #[inline]
    fn base_ptr(&self) -> *mut u8 {
        match &self.mapping {
            Some(mapping) => mapping.as_ptr(),
            None => NonNull::<u8>::dangling().as_ptr(),
        }
    }

    /// Returns the physical offset of the readable byte at logical `index`.
    ///
    /// Returns `None` when `index` is greater than or equal to `len`.
    #[inline]
    fn get_index(&self, index: usize) -> Option<usize> {
        if index >= self.len {
            return None;
        }
        let offset = self.start + index;
        // `start < cap` and `index < len <= cap`, so the sum is below `2 * cap`
        // and needs at most this one wrap.
        Some(if offset >= self.cap {
            offset - self.cap
        } else {
            offset
        })
    }

    /// Writes `value` at the back of the buffer, assuming it has spare
    /// capacity, and returns a mutable reference to the stored byte.
    ///
    /// # Panics
    ///
    /// Panics in debug builds if the buffer is full.
    fn write_back(&mut self, value: u8) -> &mut u8 {
        debug_assert!(!self.is_full(), "write_back requires spare capacity");
        let index = self.write_index();
        self.len += 1;
        // SAFETY: the caller guaranteed spare capacity before the increment, so
        // `write_index` is below `cap` and the live mapping covers it. The
        // mapping is alive because a non-full buffer with spare capacity has a
        // non-zero capacity. `&mut self` makes this the only live reference.
        let slot = unsafe { &mut *self.base_ptr().add(index) };
        *slot = value;
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        slot
    }

    /// Writes `value` at the front of the buffer, assuming it has spare
    /// capacity, and returns a mutable reference to the stored byte.
    ///
    /// # Panics
    ///
    /// Panics in debug builds if the buffer is full.
    fn write_front(&mut self, value: u8) -> &mut u8 {
        debug_assert!(!self.is_full(), "write_front requires spare capacity");
        self.start = if self.start == 0 {
            self.cap - 1
        } else {
            self.start - 1
        };
        self.len += 1;
        let index = self.start;
        // SAFETY: the caller guaranteed spare capacity, so the capacity is
        // non-zero, the mapping is live, and `start < cap`. Wrapping `start`
        // back by one either stays below `cap` or lands on `cap - 1`, both
        // inside the mapping. `&mut self` makes this the only live reference.
        let slot = unsafe { &mut *self.base_ptr().add(index) };
        *slot = value;
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        slot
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
    #[cold]
    #[inline(never)]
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
    #[cold]
    #[inline(never)]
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
    #[cold]
    #[inline(never)]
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

/// Creates an empty buffer with capacity zero and no allocation.
impl Default for ByteRingBuf {
    fn default() -> Self {
        Self::new()
    }
}

/// Formats the readable bytes as a list, like `VecDeque<u8>`.
impl fmt::Debug for ByteRingBuf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// Clones the readable bytes into a new buffer.
///
/// The new capacity is rounded up from [`len`](ByteRingBuf::len), so it is not
/// necessarily the source capacity. Like `VecDeque::clone`, this panics if
/// the allocation for the new mapping fails.
impl Clone for ByteRingBuf {
    fn clone(&self) -> Self {
        let mut out = Self::with_capacity(self.len());
        out.extend_from_slice(self.as_slice());
        out
    }
}

/// Compares the readable bytes, ignoring capacity.
impl PartialEq for ByteRingBuf {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for ByteRingBuf {}

/// Dereferences to exactly the readable bytes, so slice indexing and methods
/// work directly on the buffer.
impl Deref for ByteRingBuf {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

/// Dereferences mutably to exactly the readable bytes.
impl DerefMut for ByteRingBuf {
    fn deref_mut(&mut self) -> &mut [u8] {
        self.as_mut_slice()
    }
}

/// Appends every byte from the iterator to the back of the buffer.
///
/// Reserves the iterator's lower size hint before pushing; the buffer may
/// still grow beyond that while extending. Panics if growing fails.
impl Extend<u8> for ByteRingBuf {
    fn extend<I: IntoIterator<Item = u8>>(&mut self, iter: I) {
        let iter = iter.into_iter();
        self.reserve(iter.size_hint().0);
        for value in iter {
            self.push_back(value);
        }
    }
}

/// Appends a copy of every byte from the iterator to the back of the buffer.
///
/// Delegates to [`Extend<u8>`] after copying the bytes.
impl<'a> Extend<&'a u8> for ByteRingBuf {
    fn extend<I: IntoIterator<Item = &'a u8>>(&mut self, iter: I) {
        self.extend(iter.into_iter().copied());
    }
}

/// Collects bytes into a buffer, starting empty and extending it in order.
///
/// The buffer grows as needed and panics if growing fails.
impl FromIterator<u8> for ByteRingBuf {
    fn from_iter<I: IntoIterator<Item = u8>>(iter: I) -> Self {
        let mut out = Self::new();
        out.extend(iter);
        out
    }
}

/// Consumes the buffer and yields its readable bytes as owned [`IntoIter`].
impl IntoIterator for ByteRingBuf {
    type Item = u8;
    type IntoIter = IntoIter;

    fn into_iter(self) -> IntoIter {
        IntoIter::new(self)
    }
}

/// Iterates over the readable bytes by shared reference.
impl<'a> IntoIterator for &'a ByteRingBuf {
    type Item = &'a u8;
    type IntoIter = slice::Iter<'a, u8>;

    fn into_iter(self) -> slice::Iter<'a, u8> {
        self.iter()
    }
}

/// Iterates over the readable bytes by mutable reference.
impl<'a> IntoIterator for &'a mut ByteRingBuf {
    type Item = &'a mut u8;
    type IntoIter = slice::IterMut<'a, u8>;

    fn into_iter(self) -> slice::IterMut<'a, u8> {
        self.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_is_empty_with_no_mapping() {
        let b = ByteRingBuf::new();
        assert_eq!((b.len(), b.capacity()), (0, 0));
        assert!(b.is_empty());
        assert!(b.as_slice().is_empty());
    }

    #[test]
    fn with_capacity_rounds_to_granularity() {
        let g = ByteRingBuf::capacity_granularity();
        let b = ByteRingBuf::with_capacity(1);
        assert_eq!(b.capacity(), g);
        assert_eq!(b.capacity() % g, 0);
        assert_eq!(ByteRingBuf::with_capacity(0).capacity(), 0);
    }

    #[test]
    fn try_with_capacity_and_fullness() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::try_with_capacity(g).unwrap();
        assert!(!b.is_full());
        b.commit(g);
        assert!(b.is_full());
        assert!(ByteRingBuf::new().is_full()); // len == cap == 0
        assert!(ByteRingBuf::try_with_capacity(usize::MAX).is_err());
    }

    #[test]
    fn reserve_exact_and_shrink_to_fit() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::new();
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
        assert_send_sync::<ByteRingBuf>();
    }

    #[test]
    fn writable_commit_consume_roundtrip() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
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
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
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
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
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
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.commit(g + 1)));
        assert!(got.is_err());
    }

    #[test]
    fn consume_past_len_panics() {
        let b = ByteRingBuf::new();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut b = b;
            b.consume(1);
        }));
        assert!(got.is_err());
    }

    #[test]
    fn reserve_preserves_contents_and_resets_start() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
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
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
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
        let mut b = ByteRingBuf::new();
        let err = b.try_reserve(usize::MAX).unwrap_err();
        assert_eq!(std::format!("{err}"), "capacity overflow");
    }

    #[test]
    fn reserve_overflow_panics() {
        let mut b = ByteRingBuf::new();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.reserve(usize::MAX)));
        assert!(got.is_err());
    }

    #[test]
    fn shrink_to_keeps_contents_and_lower_bound() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(4 * g);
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
    fn shrink_to_preserves_wrapped_contents() {
        let g = ByteRingBuf::capacity_granularity();
        let cap = 4 * g;
        let pat = |i: usize| (i % 251) as u8;
        let mut b = ByteRingBuf::with_capacity(cap);
        for (i, slot) in b.writable().iter_mut().enumerate() {
            *slot = pat(i);
        }
        b.commit(cap);
        b.consume(3 * g);
        b.extend_from_slice(&[7, 8]);
        assert!(b.start + b.len > b.capacity(), "readable span must wrap");
        let before: std::vec::Vec<u8> = b.as_slice().to_vec();

        b.shrink_to(0);

        assert_eq!(b.capacity(), 2 * g);
        assert_eq!(b.len(), g + 2);
        assert_eq!(b.start, 0);
        assert_eq!(b.as_slice(), &before[..]);
    }

    #[test]
    fn zero_capacity_is_valid() {
        let mut b = ByteRingBuf::new();
        // A zero-capacity buffer has no mapping, so the debug pid check has
        // nothing to assert; every data method must still work.
        assert!(b.as_slice().is_empty());
        assert!(b.as_mut_slice().is_empty());
        assert!(b.writable().is_empty());
        b.commit(0);
        b.consume(0);
        b.reserve(0);
        assert_eq!(b.capacity(), 0);
        assert!(b.is_full());
    }

    #[test]
    fn push_back_pop_front_roundtrip() {
        let mut b = ByteRingBuf::new();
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
        let mut b = ByteRingBuf::new();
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
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        for i in 0..g {
            b.push_back((i % 251) as u8);
        }
        for _ in 0..g / 2 {
            b.pop_front();
        }
        for i in 0..g / 2 {
            b.push_back((i % 251) as u8);
        }
        assert_eq!(b.len(), g);
        let expected = ((g / 2) % 251) as u8;
        assert_eq!(b.front(), Some(&expected));
    }

    #[test]
    fn push_grows_and_preserves_order() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        for i in 0..=g {
            b.push_back((i % 251) as u8);
        }
        assert!(b.capacity() > g);
        let expected: std::vec::Vec<u8> = (0..=g).map(|i| (i % 251) as u8).collect();
        assert_eq!(b.as_slice(), &expected[..]);
    }

    #[test]
    fn within_capacity_never_grows() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        for i in 0..g {
            b.push_back((i % 251) as u8);
        }
        let cap = b.capacity();
        assert_eq!(b.try_push_back_within_capacity(7), Err(7));
        assert_eq!(b.capacity(), cap);
        assert_eq!(b.len(), g);
        assert_eq!(b.try_push_front_within_capacity(8), Err(8));
        assert_eq!(b.capacity(), cap);
    }

    #[test]
    fn try_push_grows_when_needed() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        for i in 0..g {
            b.push_back((i % 251) as u8);
        }
        let old = b.capacity();
        let r = b.try_push_back(42).unwrap();
        assert_eq!(*r, 42);
        assert!(b.capacity() >= old);
        assert_eq!(b.back(), Some(&42));
    }

    #[test]
    fn front_back_get_and_mut() {
        let mut b = ByteRingBuf::new();
        b.extend_from_slice(&[1, 2, 3]);
        assert_eq!(b.front(), Some(&1));
        assert_eq!(b.back(), Some(&3));
        assert_eq!(b.get(1), Some(&2));
        assert_eq!(b.get(3), None);
        *b.front_mut().unwrap() = 9;
        *b.get_mut(1).unwrap() = 8;
        assert_eq!(b.as_slice(), &[9, 8, 3]);
        assert_eq!(b.pop_back(), Some(3));
        assert_eq!(b.pop_front(), Some(9));
    }

    #[test]
    fn truncate_and_clear() {
        let mut b = ByteRingBuf::new();
        b.extend_from_slice(&[1, 2, 3, 4]);
        b.truncate(2);
        assert_eq!(b.as_slice(), &[1, 2]);
        b.truncate(10);
        assert_eq!(b.as_slice(), &[1, 2]);
        b.truncate(0);
        assert!(b.is_empty());
        b.extend_from_slice(&[5, 6]);
        b.clear();
        assert!(b.is_empty());
        assert!(b.capacity() >= 2); // clear keeps capacity
    }

    #[test]
    fn extend_from_slice_handles_growth() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        let src: std::vec::Vec<u8> = (0..g + 17).map(|i| (i % 251) as u8).collect();
        b.extend_from_slice(&src);
        assert!(b.capacity() >= src.len());
        assert_eq!(b.as_slice(), &src[..]);
    }

    #[test]
    fn push_mut_variants_return_and_write_slots() {
        let mut b = ByteRingBuf::new();
        *b.push_back_mut(1) = 11;
        *b.push_front_mut(2) = 22;
        assert_eq!(b.as_slice(), &[22, 11]);
        assert_eq!(*b.back_mut().unwrap(), 11);
        *b.back_mut().unwrap() = 12;
        assert_eq!(b.as_slice(), &[22, 12]);
    }

    #[test]
    fn try_push_front_and_within_capacity_success() {
        let mut b = ByteRingBuf::new();
        assert_eq!(b.try_push_front_within_capacity(1), Err(1));
        assert_eq!(b.capacity(), 0);
        *b.try_push_front(2).unwrap() = 20;
        *b.try_push_back(3).unwrap() = 30;
        assert_eq!(b.as_slice(), &[20, 30]);
        let cap = b.capacity();
        *b.try_push_back_within_capacity(4).unwrap() = 40;
        *b.try_push_front_within_capacity(5).unwrap() = 50;
        assert_eq!(b.capacity(), cap); // within-capacity successes do not grow
        assert_eq!(b.as_slice(), &[50, 20, 30, 40]);
    }

    #[test]
    fn empty_ends_return_none() {
        let mut b = ByteRingBuf::new();
        assert_eq!(b.front(), None);
        assert_eq!(b.back(), None);
        assert_eq!(b.get(0), None);
        assert!(b.front_mut().is_none());
        assert!(b.back_mut().is_none());
        assert!(b.get_mut(0).is_none());
        assert_eq!(b.pop_front(), None);
        assert_eq!(b.pop_back(), None);
        b.extend_from_slice(&[]);
        assert_eq!(b.capacity(), 0);
    }

    #[test]
    fn get_and_back_after_wrap() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        for i in 0..g {
            b.push_back((i % 251) as u8);
        }
        for _ in 0..g / 2 {
            b.pop_front();
        }
        for i in 0..g / 2 {
            b.push_back((i % 241) as u8);
        }
        assert_eq!(b.len(), g);
        assert_eq!(b.get(0), b.front());
        assert_eq!(b.get(g - 1), b.back());
        assert_eq!(b.get(g), None);
        assert_eq!(b.front(), Some(&(((g / 2) % 251) as u8)));
        assert_eq!(b.back(), Some(&(((g / 2 - 1) % 241) as u8)));
    }

    #[test]
    fn pop_front_wraps_start_with_bytes_remaining() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        for i in 0..g {
            b.push_back((i % 251) as u8);
        }
        for _ in 0..g - 1 {
            b.pop_front();
        }
        // start == g - 1, len == 1; the back push wraps write_index to 0.
        b.push_back(9);
        let front = ((g - 1) % 251) as u8;
        assert_eq!(b.as_slice(), &[front, 9]);
        assert_eq!(b.pop_front(), Some(front));
        assert_eq!(b.start, 0); // wrapped from g to 0, not normalized
        assert_eq!(b.as_slice(), &[9]);
    }

    #[test]
    fn pop_back_after_wrap_preserves_order() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        for i in 0..g {
            b.push_back((i % 251) as u8);
        }
        for _ in 0..g / 2 {
            b.pop_front();
        }
        for i in 0..g / 2 {
            b.push_back((i % 241) as u8);
        }
        let expected: std::vec::Vec<u8> = (g / 2..g)
            .map(|i| (i % 251) as u8)
            .chain((0..g / 2).map(|i| (i % 241) as u8))
            .collect();
        for x in expected.iter().rev() {
            assert_eq!(b.pop_back(), Some(*x));
        }
        assert!(b.is_empty());
        assert_eq!(b.start, 0);
    }

    #[test]
    fn truncate_and_clear_keep_capacity_and_reset_start() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        b.extend_from_slice(&[1, 2, 3, 4]);
        b.consume(1);
        assert_eq!(b.as_slice(), &[2, 3, 4]);
        let cap = b.capacity();
        b.truncate(2);
        assert_eq!(b.as_slice(), &[2, 3]);
        assert_eq!(b.start, 1); // truncate keeps start unless it empties
        assert_eq!(b.capacity(), cap);
        b.truncate(0);
        assert_eq!(b.start, 0);
        assert_eq!(b.capacity(), cap);
        b.extend_from_slice(&[5, 6]);
        b.clear();
        assert!(b.is_empty());
        assert_eq!(b.start, 0);
        assert_eq!(b.capacity(), cap);
    }

    #[test]
    fn iter_and_iter_mut() {
        let mut b = ByteRingBuf::new();
        b.extend_from_slice(&[1, 2, 3]);
        assert!(b.iter().copied().eq([1, 2, 3]));
        for x in b.iter_mut() {
            *x += 10;
        }
        assert_eq!(b.as_slice(), &[11, 12, 13]);
    }

    #[test]
    fn into_iter_owned_and_double_ended() {
        let mut b = ByteRingBuf::new();
        b.extend_from_slice(&[1, 2, 3, 4]);
        let mut it = b.into_iter();
        assert_eq!(it.next(), Some(1));
        assert_eq!(it.next_back(), Some(4));
        assert_eq!(it.len(), 2);
        assert_eq!(it.collect::<std::vec::Vec<_>>(), [2, 3]);
    }

    #[test]
    fn extend_and_from_iter() {
        let mut b = ByteRingBuf::new();
        b.extend([1, 2]);
        b.extend([&3, &4]);
        let c: ByteRingBuf = [5u8, 6].into_iter().collect();
        assert_eq!(b.as_slice(), &[1, 2, 3, 4]);
        assert_eq!(c.as_slice(), &[5, 6]);
    }

    #[test]
    fn clone_and_eq() {
        let mut b = ByteRingBuf::new();
        b.extend_from_slice(&[1, 2, 3]);
        let c = b.clone();
        assert_eq!(b, c);
        assert_eq!(c.as_slice(), &[1, 2, 3]);
    }

    #[test]
    fn debug_is_a_list() {
        let mut b = ByteRingBuf::new();
        b.extend_from_slice(&[1, 2]);
        assert_eq!(std::format!("{b:?}"), "[1, 2]");
    }

    #[test]
    fn into_iterator_by_ref() {
        let mut b = ByteRingBuf::new();
        b.extend_from_slice(&[1, 2, 3]);
        assert_eq!(
            (&b).into_iter().copied().collect::<std::vec::Vec<_>>(),
            [1, 2, 3]
        );
        for x in &mut b {
            *x += 1;
        }
        assert_eq!(b.as_slice(), &[2, 3, 4]);
    }

    #[test]
    fn default_is_empty() {
        assert!(ByteRingBuf::default().is_empty());
    }

    #[test]
    fn deref_and_index() {
        let mut b = ByteRingBuf::new();
        b.extend_from_slice(&[10, 20, 30]);
        assert_eq!(b[1], 20);
        assert_eq!(&b[..2], &[10, 20]);
        assert_eq!(b.len(), 3); // inherent method wins over slice's
    }

    #[test]
    fn deref_mut_mutates_readable_bytes() {
        let mut b = ByteRingBuf::new();
        b.extend_from_slice(&[1, 2, 3]);
        b[1] = 20;
        let slice: &mut [u8] = &mut b;
        slice[0] = 10;
        slice[2] = 30;
        assert_eq!(b.as_slice(), &[10, 20, 30]);
    }

    #[test]
    fn iter_on_empty_buffer_is_empty() {
        let b = ByteRingBuf::new();
        assert_eq!(b.iter().next(), None);
        assert_eq!(b.iter().len(), 0);
        let mut b = ByteRingBuf::new();
        assert!(b.iter_mut().next().is_none());
    }

    #[test]
    fn iter_mut_over_wrapped_span() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        for i in 0..g {
            b.push_back((i % 251) as u8);
        }
        for _ in 0..g / 2 {
            b.pop_front();
        }
        b.extend_from_slice(&[1, 2]);
        assert!(b.start + b.len > b.capacity()); // readable span wraps
        let before: std::vec::Vec<u8> = b.as_slice().to_vec();
        for x in b.iter_mut() {
            *x = x.wrapping_add(1);
        }
        let expected: std::vec::Vec<u8> = before.iter().map(|x| x.wrapping_add(1)).collect();
        assert_eq!(b.as_slice(), &expected[..]);
    }

    #[test]
    fn deref_exposes_readable_bytes_across_wrap() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        for i in 0..g {
            b.push_back((i % 251) as u8);
        }
        for _ in 0..g / 2 {
            b.pop_front();
        }
        b.extend_from_slice(&[9, 8]);
        let expected: std::vec::Vec<u8> =
            (g / 2..g).map(|i| (i % 251) as u8).chain([9, 8]).collect();
        assert_eq!(&b[..], &expected[..]);
        assert_eq!(b[g / 2], 9);
        assert_eq!(&b[..3], &expected[..3]);
        assert!(b.starts_with(&expected[..2])); // slice method through `Deref`
        assert_eq!(b.len(), expected.len());
    }

    #[test]
    fn clone_copies_contents_and_rounds_capacity() {
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(4 * g);
        b.extend_from_slice(&[1, 2, 3]);
        let c = b.clone();
        assert_eq!(c.as_slice(), &[1, 2, 3]);
        assert_eq!(b, c);
        assert!(c.capacity() >= c.len());
        assert!(c.capacity() < b.capacity());
    }

    #[test]
    fn clone_and_default_of_empty_are_zero_capacity() {
        let b = ByteRingBuf::new();
        let c = b.clone();
        assert!(c.is_empty());
        assert_eq!(c.capacity(), 0);
        let d = ByteRingBuf::default();
        assert!(d.is_empty());
        assert_eq!(d.capacity(), 0);
    }

    #[test]
    fn eq_compares_only_contents() {
        let g = ByteRingBuf::capacity_granularity();
        let mut a = ByteRingBuf::with_capacity(4 * g);
        let mut b = ByteRingBuf::new();
        a.extend_from_slice(&[1, 2, 3]);
        b.extend_from_slice(&[1, 2, 3]);
        assert_eq!(a, b);
        assert_ne!(a.capacity(), b.capacity());
        b.push_back(4);
        assert_ne!(a, b);
    }

    #[test]
    fn debug_of_empty_and_wrapped() {
        assert_eq!(std::format!("{:?}", ByteRingBuf::new()), "[]");
        let g = ByteRingBuf::capacity_granularity();
        let mut b = ByteRingBuf::with_capacity(g);
        for i in 0..g {
            b.push_back((i % 251) as u8);
        }
        for _ in 0..g / 2 {
            b.pop_front();
        }
        b.extend_from_slice(&[7]);
        let expected: std::vec::Vec<u8> = (g / 2..g).map(|i| (i % 251) as u8).chain([7]).collect();
        assert_eq!(std::format!("{b:?}"), std::format!("{expected:?}"));
    }

    #[test]
    fn extend_reserves_lower_size_hint() {
        let mut b = ByteRingBuf::new();
        let items: std::vec::Vec<u8> = (0..17).map(|i| i as u8).collect();
        b.extend(items.iter().copied());
        assert!(b.capacity() >= items.len());
        assert_eq!(b.as_slice(), &items[..]);
    }

    #[test]
    fn from_iter_empty_is_empty_and_unallocated() {
        let b: ByteRingBuf = core::iter::empty::<u8>().collect();
        assert!(b.is_empty());
        assert_eq!(b.capacity(), 0);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_pid_misuse_panics() {
        let mut b = ByteRingBuf::with_capacity(ByteRingBuf::capacity_granularity());
        b.mapping.as_mut().unwrap().poison_pid_for_test();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.as_slice()));
        assert!(got.is_err());
    }
}
