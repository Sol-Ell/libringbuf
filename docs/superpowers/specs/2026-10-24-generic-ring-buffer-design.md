# `libringbuf` — generic `RingBuf<T>` design

**Status:** proposed
**Date:** 2026-10-24
**Supersedes:** the generic non-goal, the byte-only public API, and the
zero-initialization/layout sections of
`2026-10-23-mirrored-ring-buffer-design.md`. The mirrored-mapping concept, OS
backends, fork constraint, aliasing argument, and error-path discipline in that
document still apply except where amended below.

## 1. Intent

Generalize the mirrored ring buffer from bytes to any `T`, including
zero-sized types and types with destructors, while keeping the two properties
that motivated the crate:

1. **One contiguous readable span.** `as_slice()` returns every readable
   element as one `&[T]`, even when the logical region crosses the mirror
   boundary.
2. **A four-word container.** `size_of::<RingBuf<T>>()` is four machine words in
   release builds (five in debug builds because of the fork guard), for every
   `T`.

The write side changes shape. The byte-specific safe `writable()`/`commit()`
pair is removed: it only works because every byte is a valid value. The generic
replacement is the `Vec`-style `spare_capacity_mut()` plus
`unsafe set_len(new_len)`. For `RingBuf<u8>`, the `bytes` feature provides
`Buf`/`BufMut`, which cover the same zero-copy write path without keeping a
second byte-only API in the core.

The public surface follows `Vec`/`VecDeque` naming and includes their commonly
used inspection and manipulation methods (`drain`, `retain`, `retain_mut`,
`resize`, `resize_with`, `split_off`, `append`, `insert`, `remove`,
`swap_remove_front`, `swap_remove_back`), plus `map`, which reuses the mapping
when the source and target layouts allow and otherwise allocates a new ring.
Slice methods remain available through `Deref`/`DerefMut`.

`bytes` and `serde` support become optional features. The core crate has no
dependencies and remains `no_std`.

## 2. Goals

- `RingBuf<T>` for arbitrary `T: Sized`, including `T` with `Drop` and ZSTs.
- `as_slice()` / `as_mut_slice()` / `spare_capacity_mut()` are each one
  contiguous span and branchless in optimized builds (apart from the
  debug-only process check).
- Release layout is exactly four words for every `T`.
- `Vec`/`VecDeque`-shaped safe API: `new`, `with_capacity`, `len`, `capacity`,
  `push_back`, `push_front`, `pop_front`, `pop_back`, `front`, `back`, `get`,
  `as_slice`, `iter`, `truncate`, `clear`, `reserve`, `shrink_to`, `drain`,
  `retain`, `retain_mut`, `resize`, `resize_with`, `split_off`, `append`,
  `insert`, `remove`, `swap_remove_front`, `swap_remove_back`, `Extend`,
  `FromIterator`, `Clone`, `Debug`, `PartialEq`, `Deref`. Slice-level
  operations (`contains`, `sort*`, `dedup*`, `rotate_*`, `binary_search*`,
  `windows`, `chunks`, ...) work through `Deref`/`DerefMut` and are not
  reimplemented.
- `spare_capacity_mut() -> &mut [MaybeUninit<T>]` plus `unsafe set_len(new_len)`
  as the bulk-initialization path, matching `Vec`.
- `map<U, F>(self, f) -> RingBuf<U>`: same-sized `T`/`U` reuse the mirrored
  mapping in place; any other layout (or an incompatible alignment) allocates a
  new ring and moves the mapped elements. Fallible mapping remains
  `into_iter().map(f).collect::<Result<RingBuf<U>, E>>()`, and std's in-place
  collect specialization does not extend to third-party collections.
- Correct ownership for `T: !Copy`: every live element is dropped exactly once;
  pops move out; growth/shrink move elements without running destructors.
- ZSTs behave like `Vec<ZST>`: `capacity() == usize::MAX`, no mapping, pushes
  never allocate or fail.
- Optional `bytes` feature: `Buf`/`BufMut` for `RingBuf<u8>` only, fixed
  capacity, never grows behind the caller.
- Optional `serde` feature: sequence `Serialize`/`Deserialize` for
  `RingBuf<T: Serialize>` / `RingBuf<T: Deserialize>`, `no_std`, no `alloc`.
- Keep the existing OS backends, fork guard, and best-effort shrink semantics.

## 3. Non-goals

- Concurrent producers/consumers, split handles, or cross-process sharing.
- Fork support (unchanged: create the buffer after the fork).
- `VecDeque` operations deliberately left out: `splice`, `extract_if`,
  `make_contiguous`, `as_slices`. Slice-level operations (`rotate_*`, `sort*`,
  `dedup*`, `binary_search*`, `contains`, `windows`, ...) are reachable through
  `Deref`/`DerefMut` and are not reimplemented.
- A grow-only unsafe length API. `set_len` matches `Vec::set_len`, including
  allowing a shrinking `new_len` without dropping; the abandoned elements leak,
  exactly as they do in `Vec`. `truncate`/`clear`/`drain` are the dropping
  forms.
- A separate fallible in-place map. `map` is infallible: on a layout mismatch it
  allocates. Fallible mapping uses
  `into_iter().map(f).collect::<Result<RingBuf<U>, E>>()`. A mid-conversion
  error in a fallible in-place map would leave a mixed `T`/`U` buffer with no
  way to restore the input, so it is deliberately not provided.
- Making `bytes` or `serde` default features.
- A `ByteRingBuf` compatibility alias. No code depends on the old name; it is
  removed.
- Bare metal, wasm, or targets without a usable virtual-memory primitive.

## 4. Anti-goals

- Returning a two-span read or write API.
- Exposing uninitialized memory as `&[T]` or `&mut [T]`.
- A container size that grows with `T`, `T`'s alignment, or `T`'s destructor.
- A safe API that relies on the kernel's zero-fill to make a nonzero `T` valid.
- Double drops, leaks on normal operations, or element destructors observing an
  unmapped/half-torn-down buffer.
- Growth copying bytes without moving ownership exactly once.
- Adding a runtime division or an extra load to `as_slice`, `len`, or `is_full`.
- A `Drain` that leaves the ring inconsistent if it is forgotten or dropped
  mid-iteration.
- A `map` that can double-drop the in-flight element or leak a mapping on panic.
- A README that reads like the internal design notebook instead of user
  documentation.

## 5. Constraints

- Rust edition 2024, stable only, MSRV 1.85.
- `#![no_std]` core; `core`, plus `libc`/`windows-sys` on their platforms.
- No core dependencies. `bytes >= 1.12` and `serde >= 1.0` are optional,
  `default-features = false`.
- The mirrored mapping is `2 * cap_bytes` of address space whose two
  `cap_bytes` halves alias the same backing object.
- Capacity is expressed in **elements** everywhere in the public API.
- Element storage is uninitialized from Rust's point of view. The kernel still
  zero-fills the backing object, but the implementation must not rely on zero
  being a valid `T`.
- `align_of::<T>() <= capacity_granularity()` is required for any nonzero
  capacity. Rust guarantees `size_of::<T>()` is a multiple of `align_of::<T>()`.
- ZSTs never allocate and never touch the mapping.
- Public names match `Vec`/`VecDeque` where the behavior matches; the deliberate
  deviations (`is_full`, `map`, `capacity_granularity`) are documented. Where
  behavior differs subtly (`set_len` shrinking leaks like `Vec`, `map` reuses
  the mapping only when the layouts allow), the method docs say so.
- Debug builds keep the per-data-access pid assertion for non-ZST buffers that
  own a mapping; release builds compile it out, and zero-capacity/ZST buffers
  are exempt because they own no mapped address space.

## 6. Approaches considered

### 6.1 Write side

- **A. `Vec`-style spare capacity — chosen.** `spare_capacity_mut()` exposes
  every spare slot as one `&mut [MaybeUninit<T>]`; `unsafe set_len(new_len)`
  publishes the initialized prefix (and, like `Vec::set_len`, can also shrink
  without dropping). Safe `push`/`extend` build on the same primitive. `BufMut`
  for `RingBuf<u8>` is a thin wrapper over it. Precedent:
  `Vec::spare_capacity_mut` + `Vec::set_len`, and `BufMut::chunk_mut` +
  `BufMut::advance_mut`.
- **B. Strictly safe core — rejected.** Only `push_*`/`extend`/`as_mut_slice`.
  This removes all unsafe surface, but the core can no longer fill a reader's
  destination in place, and generic `T` has no `BufMut` equivalent. It makes
  the optional `bytes` feature the only way to do the crate's defining write.
- **C. Keep `writable`/`commit` for `RingBuf<u8>` — rejected.** It duplicates
  `BufMut`, fragments the API between element types, and cannot be made sound
  for arbitrary `T` without becoming option A anyway.

### 6.2 Element-capacity storage

- **A. `Mapping<T>` stores a typed base and element count — chosen.** The
  private storage is `NonNull<T>` + `cap` in elements; byte sizes are computed
  only on allocation and drop. Capacity checks, `is_full`, and index math need
  no division. `NonNull::<T>::dangling()` gives the empty sentinel for free.
- **B. Byte mapping plus `cap_bytes / size_of::<T>()` — rejected.** Simpler OS
  layer, but introduces a division by a per-monomorphization constant on every
  capacity query. LLVM strength-reduces it, yet it is still extra work in
  `push`/`pop`, and the brief was to avoid a measurable regression.
- **C. Store both byte and element capacity — rejected.** Five words.

### 6.3 ZST policy

- **A. `Vec`-like infinite capacity — chosen.** `capacity() == usize::MAX`,
  `is_full()` is false in practice, `reserve`/`shrink` are no-ops, no mapping is
  created. `Vec<()>` behaves this way and users expect it.
- **B. Reject ZSTs at construction — rejected.** The brief explicitly includes
  ZSTs.
- **C. Capacity zero, pushes silently do nothing — rejected.** Violates
  `len <= capacity` or silently loses values.

### 6.4 Optional integrations

- `bytes`: `Buf`/`BufMut` for `RingBuf<u8>` only, `required-features = ["bytes"]`
  on the comparative benchmarks.
- `serde`: a plain sequence, length known up front. No byte-specialized format;
  users who want compact `u8` encoding can use `serde_bytes` at the field level.
- Default features are empty. Byte I/O users opt into `features = ["bytes"]`.

## 7. Public API

```rust
pub struct RingBuf<T> { /* private */ }

impl<T> RingBuf<T> {
    pub fn new() -> Self;
    pub fn with_capacity(capacity: usize) -> Self;
    pub fn try_with_capacity(capacity: usize) -> Result<Self, TryReserveError>;

    pub fn len(&self) -> usize;
    pub fn capacity(&self) -> usize;
    pub fn is_empty(&self) -> bool;
    pub fn is_full(&self) -> bool;
    pub fn capacity_granularity() -> usize;      // bytes; ZST buffers never allocate

    pub fn as_slice(&self) -> &[T];
    pub fn as_mut_slice(&mut self) -> &mut [T];
    pub fn spare_capacity_mut(&mut self) -> &mut [MaybeUninit<T>];
    pub unsafe fn set_len(&mut self, new_len: usize);

    pub fn front(&self) -> Option<&T>;
    pub fn back(&self) -> Option<&T>;
    pub fn front_mut(&mut self) -> Option<&mut T>;
    pub fn back_mut(&mut self) -> Option<&mut T>;
    pub fn get(&self, index: usize) -> Option<&T>;
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T>;

    pub fn push_back(&mut self, value: T);
    pub fn push_front(&mut self, value: T);
    pub fn push_back_mut(&mut self, value: T) -> &mut T;
    pub fn push_front_mut(&mut self, value: T) -> &mut T;
    pub fn pop_front(&mut self) -> Option<T>;
    pub fn pop_back(&mut self) -> Option<T>;

    pub fn try_push_back(&mut self, value: T) -> Result<&mut T, T>;
    pub fn try_push_front(&mut self, value: T) -> Result<&mut T, T>;
    pub fn try_push_back_within_capacity(&mut self, value: T) -> Result<&mut T, T>;
    pub fn try_push_front_within_capacity(&mut self, value: T) -> Result<&mut T, T>;

    pub fn extend_from_slice(&mut self, src: &[T]) where T: Clone;
    pub fn truncate(&mut self, len: usize);
    pub fn clear(&mut self);
    pub fn drain<R>(&mut self, range: R) -> Drain<'_, T>
    where R: core::ops::RangeBounds<usize>;
    pub fn retain<F>(&mut self, f: F) where F: FnMut(&T) -> bool;
    pub fn retain_mut<F>(&mut self, f: F) where F: FnMut(&mut T) -> bool;
    pub fn resize(&mut self, new_len: usize, value: T) where T: Clone;
    pub fn resize_with<F>(&mut self, new_len: usize, f: F) where F: FnMut() -> T;

    pub fn split_off(&mut self, at: usize) -> Self;
    pub fn append(&mut self, other: &mut Self);
    pub fn insert(&mut self, index: usize, value: T);
    pub fn remove(&mut self, index: usize) -> T;
    pub fn try_remove(&mut self, index: usize) -> Option<T>;
    pub fn swap_remove_front(&mut self, index: usize) -> T;
    pub fn try_swap_remove_front(&mut self, index: usize) -> Option<T>;
    pub fn swap_remove_back(&mut self, index: usize) -> T;
    pub fn try_swap_remove_back(&mut self, index: usize) -> Option<T>;

    pub fn map<U, F>(self, f: F) -> RingBuf<U>
    where F: FnMut(T) -> U;

    pub fn reserve(&mut self, additional: usize);
    pub fn try_reserve(&mut self, additional: usize) -> Result<(), TryReserveError>;
    pub fn reserve_exact(&mut self, additional: usize);
    pub fn try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError>;
    pub fn shrink_to(&mut self, min_capacity: usize);
    pub fn shrink_to_fit(&mut self);

    pub fn iter(&self) -> core::slice::Iter<'_, T>;
    pub fn iter_mut(&mut self) -> core::slice::IterMut<'_, T>;
}

pub struct Drain<'a, T> { /* borrows the buffer and the detached range */ }

impl<T> Iterator for Drain<'_, T> { type Item = T; /* ... */ }
impl<T> DoubleEndedIterator for Drain<'_, T> { /* ... */ }
impl<T> ExactSizeIterator for Drain<'_, T> { /* ... */ }
impl<T> core::iter::FusedIterator for Drain<'_, T> {}
impl<T> Drop for Drain<'_, T> { /* drops unyielded elements */ }
```

Semantics notes:

- `spare_capacity_mut` returns **all** spare slots as one contiguous slice,
  length `capacity() - len()`. For a full non-ZST buffer it is empty. The caller
  may initialize any prefix and then call `set_len`. Initializing slots without
  publishing them leaves them unpublished; overwriting them later is fine
  because they are `MaybeUninit`.
- `set_len(new_len)` is the `Vec` primitive and panics if
  `new_len > capacity()`. Growing requires the first `new_len - len` spare slots
  to hold initialized `T` values (for a ZST, the caller must know `T` is
  inhabited when `new_len > len`). Shrinking does not drop the abandoned
  elements; they leak, exactly as they do with `Vec::set_len`. `truncate`,
  `clear`, and `drain` are the dropping forms.
- `drain(range)` matches `VecDeque::drain`: it validates the range, detaches
  exactly those elements, and yields them in logical order; `next_back` yields
  from the back. The buffer's `len` is reduced immediately, so it is consistent
  even if the iterator is forgotten (forgetting leaks the unyielded elements,
  like `Vec`'s `Drain`); dropping the iterator drops whatever was not yielded.
  Prefix and suffix drains are O(1) (advance `start` or lower `len`); a middle
  drain is O(n) (one in-place rotation moves the tail left and leaves the
  drained elements in the now-spare end of the mapping).
- `truncate`, `clear`, `drain`, `retain`/`retain_mut`, `resize` on shrink, and
  dropping the buffer all drop the affected live elements exactly once. `pop_*`
  and `remove` move the element out and do not drop it.
- `retain`/`retain_mut` preserve order and drop rejected elements. On panic they
  behave like `Vec::retain_mut`: kept elements and unprocessed elements remain
  in order, rejected elements are dropped, and no element is dropped twice.
- `resize` clones `value` for growth and drops the tail on shrink;
  `resize_with` calls the generator once per new element. Both leave the buffer
  consistent if a clone or generator panics.
- `split_off(at)` moves the `at..len` tail into a new `RingBuf<T>` (capacity
  rounded up), leaves `self` holding `0..at`, and panics if `at > len`. The
  allocation happens before any mutation, and the tail is moved bitwise, not
  cloned or dropped.
- `append(other)` reserves first, then moves every element out of `other` into
  `self`; `other` keeps its capacity and becomes empty. A failed reservation
  leaves both buffers unchanged. The borrow checker excludes
  `self.append(&mut self)`.
- `insert`/`remove` are the `VecDeque` middle operations: O(n) element moves,
  out-of-bounds panic, and `insert` grows when full. `swap_remove_front` and
  `swap_remove_back` are O(1): they swap the target with that end and pop it
  (`swap_remove_back` is `Vec::swap_remove`). The `try_remove`,
  `try_swap_remove_front`, and `try_swap_remove_back` forms return `None` for
  `index >= len` and leave the buffer unchanged; the panicking forms remain for
  the checked-index API.
- `map` maps every element and consumes the ring. It has three paths:
  1. **same size** with a compatible alignment: reinterpret the mapping,
     preserving capacity, `start`, and the mapping;
  2. **different size, relocatable**: when the old period
     `P = capacity * size_of::<T>()` is nonzero and divisible by
     `size_of::<U>()`, `align_of::<U>() <= capacity_granularity()`, and
     `len <= P / size_of::<U>()`, reuse the backing object, normalize `start` to
     zero, and relocate every element in place (front-to-back compaction when
     shrinking, back-to-front expansion when growing). The new capacity is
     `P / size_of::<U>()`; `start` becomes zero;
  3. **fallback**: allocate a new ring with capacity `len()` and push the mapped
     elements.
  It panics on allocation failure, or for an over-aligned `U` with elements.
  A panic in `f` drops the converted `U` side (prefix when shrinking, suffix
  when growing) and the unconverted `T` side exactly once in every path; the
  `T` moved into `f` is owned and dropped by `f`. Fallible mapping is
  `into_iter().map(f).collect::<Result<RingBuf<U>, E>>()` (allocating); there is
  deliberately no fallible in-place variant, because a mid-conversion error
  cannot restore the source.
- Pushing grows exactly when full; `_within_capacity` never allocates;
  `try_*` leaves the buffer unchanged and returns the value on failure.
- `extend_from_slice` clones, matching `Vec::extend_from_slice`'s `T: Clone`
  bound. `Vec`-style byte copies are available through `BufMut` for
  `RingBuf<u8>`.
- Slice-level operations are available through `Deref`/`DerefMut`:
  `contains`, `starts_with`, `sort*`, `sort_unstable*`, `dedup*`,
  `rotate_left`/`rotate_right`, `reverse`, `binary_search*`,
  `partition_point`, `windows`, `chunks`, `split_at`, `fill`, and so on. They
  cannot change `len`, so they preserve every ring invariant.
- `capacity_granularity()` still reports the OS byte granularity; for ZSTs no
  allocation happens and the value is informational.

Trait impls:

```rust
impl<T> Default for RingBuf<T>;                       // new()
impl<T: Clone> Clone for RingBuf<T>;                  // panics only on allocation failure
impl<T: fmt::Debug> fmt::Debug for RingBuf<T>;        // debug_list of elements
impl<T: PartialEq> PartialEq for RingBuf<T>;
impl<T: Eq> Eq for RingBuf<T>;
impl<T> Deref for RingBuf<T> { type Target = [T]; }   // as_slice()
impl<T> DerefMut for RingBuf<T>;                      // as_mut_slice()
impl<T> Extend<T> for RingBuf<T>;
impl<'a, T: Copy> Extend<&'a T> for RingBuf<T>;
impl<T> FromIterator<T> for RingBuf<T>;
impl<T> IntoIterator for RingBuf<T>;                  // IntoIter<T>
impl<'a, T> IntoIterator for &'a RingBuf<T>;          // slice::Iter<'a, T>
impl<'a, T> IntoIterator for &'a mut RingBuf<T>;      // slice::IterMut<'a, T>
unsafe impl<T: Send> Send for RingBuf<T>;
unsafe impl<T: Sync> Sync for RingBuf<T>;
```

`IntoIter<T>` keeps the current structure (`buf: RingBuf<T>`), implements
`Iterator<Item = T>`, `DoubleEndedIterator`, `ExactSizeIterator`, and
`FusedIterator`, and inherits `Send`/`Sync` from `RingBuf<T>`.

`Drain<'a, T>` is a new exported type (`pub use drain::Drain`). It implements
`Iterator<Item = T>`, `DoubleEndedIterator`, `ExactSizeIterator`,
`FusedIterator`, and `Drop`. It is deliberately **not** `#[must_use]`:
dropping the iterator is the meaningful operation that removes the range and
drops the unyielded elements, so `buf.drain(..n);` is a valid way to discard a
prefix without a warning (matching `VecDeque::Drain`). It is `Send` when
`T: Send` and `Sync` when `T: Sync`; the only non-auto field is a raw pointer
into the ring it exclusively borrows, so the bounds match `RingBuf<T>`'s.

Optional integrations:

```rust
#[cfg(feature = "bytes")]
impl bytes::Buf for RingBuf<u8>;
#[cfg(feature = "bytes")]
unsafe impl bytes::BufMut for RingBuf<u8>;

#[cfg(feature = "serde")]
impl<T: serde::Serialize> serde::Serialize for RingBuf<T>;
#[cfg(feature = "serde")]
impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for RingBuf<T>;
```

## 8. Layout and invariants

```rust
// private
pub(crate) struct Mapping<T> {
    base: NonNull<T>,
    cap: usize,                         // elements
    #[cfg(debug_assertions)]
    pid: u32,
}

pub struct RingBuf<T> {
    mapping: Mapping<T>,
    start: usize,                       // element index
    len: usize,                         // elements
}
```

Release size: `2 * usize` for `Mapping<T>` + `2 * usize` = four words, for
every `T`, including ZSTs. Debug adds the pid word. No `PhantomData` is needed:
`NonNull<T>` carries variance and the `Drop` impl constrains dropck.

For non-ZST `T`:

1. `cap == mapping.len()` is the element capacity; `cap == 0` means the empty
   sentinel with no mapped address space.
2. If `cap > 0`, the mapping owns `2 * cap * size_of::<T>()` bytes; the byte
   capacity `cap * size_of::<T>()` is a multiple of both
   `capacity_granularity()` and `size_of::<T>()`; the base address is aligned
   to `align_of::<T>()`.
3. `start < cap`, `len <= cap`.
4. `len == 0` implies `start == 0` (normalized).
5. The `len` elements starting at `start` are initialized `T` values. The
   `cap - len` spare slots are `MaybeUninit<T>` from Rust's point of view.
6. The extent `start .. start + len` lies in `0 .. 2 * cap`; a span crossing
   `cap` is covered by the second, aliasing view.
7. `cap * size_of::<T>() <= MAX_BYTES`, where
   `MAX_BYTES = isize::MAX as usize / 2`; all offsets stay within `isize::MAX`.

Operations that abandon live slots without dropping (`set_len` shrinking, and
the detached range while a `Drain` is alive) may leave initialized bytes in the
spare region. They are never viewed as `T` again: a later write overwrites them
without a drop, and `spare_capacity_mut` exposes them only as
`MaybeUninit<T>`. This is the same leak-on-purpose contract as `Vec::set_len`.

For ZST `T`: `cap == usize::MAX`, `start == 0`, no mapping, and `len` is the
only state. `capacity()` is `usize::MAX`, `is_full()` is `len == usize::MAX`,
`reserve`/`shrink` are no-ops, and `as_slice`/`spare_capacity_mut` build slices
from a dangling, properly aligned pointer (a zero-sized slice never dereferences
memory). The debug pid check is skipped for ZST buffers as well as for
zero-capacity ones: they own no mapped address space, so fork cannot affect
them.

## 9. Capacity arithmetic

Let `S = size_of::<T>()`, `A = align_of::<T>()`, and `G = gran`.

- ZST (`S == 0`): capacity is `usize::MAX`; no other arithmetic applies.
- Alignment: for non-ZST `T`, if `A > G`, any nonzero capacity request fails
  with `TryReserveError` (`UnsupportedElement`). Zero-capacity construction
  still succeeds, because a dangling `NonNull<T>` is aligned and no memory is
  mapped. ZSTs bypass the alignment check entirely: they never allocate, so a
  ZST with `A > G` still gets `capacity() == usize::MAX`.
- Byte capacity must be a multiple of both `G` and `S`, so the mapping period is
  `stride = lcm(G, S)`. Element capacity is `cap_bytes / S`.
  - `u8` (`S = 1`): `stride = G`; capacity rounds exactly as today.
  - Power-of-two `S <= G`: `stride = G`; no extra rounding.
  - `S` dividing `G`: `stride = G`.
  - Example: `S = 24`, `G = 4096` -> `stride = 12288`, so capacities are
    multiples of 512 elements and a one-element request reserves three pages.
  - Example: `S = 9000`, `G = 4096` -> `stride = 4_608_000`; a one-element
    request reserves about 4.4 MiB. This is the cost of keeping an element from
    straddling the mirror seam. It is documented; types whose size shares a
    large power-of-two factor with `G` are cheap.
- Requested elements -> requested bytes via checked multiply; round up to
  `stride`; reject `> max_bytes` where `max_bytes = MAX_BYTES / stride * stride`;
  then divide by `S` (exact, because the result is a multiple of `S`).
  `MAX_BYTES` is `isize::MAX as usize / 2`, rounded down to `stride`.
- `lcm`, `gcd`, rounding, and the max-bytes computation are `const fn` /
  checked helpers. `S`, `A`, and the `S == 0` / `S == 1` / power-of-two cases
  are per-monomorphization constants; the trivial branches disappear under
  optimization.
- Growth doubles element capacity (saturating) and takes `max(doubled, needed)`.
  `reserve_exact` uses `needed`. `shrink_to` targets `max(len, min_capacity)`
  and is best effort; if rounding would not reduce the mapping, it keeps the
  current one.
- Zero requested capacity always means no allocation, including
  `with_capacity(0)` and `shrink_to(0)` on an empty buffer.

`TryReserveError` gains one private kind, `UnsupportedElement`, displayed as an
element-alignment explanation. Existing `CapacityOverflow`, `Allocation`, and
platform `Unsupported` kinds are unchanged.

## 10. Mirror and element placement

`cap_bytes = cap * S` is a multiple of `S`, so no element straddles the seam at
virtual offset `cap_bytes`: element `i` occupies
`[i*S, (i+1)*S)` entirely inside view 1 for `i < cap`, and entirely inside
view 2 for `i >= cap`.

Because `cap_bytes` is also a multiple of `G`, both views start at
`G`-aligned addresses. Since `A <= G` and `cap_bytes` is a multiple of `S`
(hence of `A`), both views are `A`-aligned. This is what lets the storage use
`NonNull<T>` and typed pointer arithmetic.

The readable and free regions are disjoint in physical element positions and
each has at most `cap` elements, so a contiguous virtual span of at most `cap`
elements never contains the same physical element twice. `as_slice`,
`as_mut_slice`, and `spare_capacity_mut` rely on this.

## 11. Initialization, writes, and drops

### 11.1 Storage and initialization

The backing object is zero-filled by the kernel, but that fact grants nothing
for `T`. Live elements are written through:

- `push_back` / `push_front`: `ptr::write` into a spare slot, then increment
  `len` (and adjust `start` for front pushes).
- `set_len(new_len)` after `spare_capacity_mut`: the caller has written `T`
  values into the newly exposed slots with `ptr::write`/`write`; a growing call
  publishes exactly `old_len .. new_len`.
- `extend_from_slice` / `Extend` / `FromIterator`: repeated safe pushes.
- `drain`: `ptr::read` from the detached range as it is yielded.
- `split_off` / `append` / `insert` / `remove` / `swap_remove_*`: bitwise moves
  with `ptr::copy_nonoverlapping` (distinct mappings) or overlapping
  `ptr::copy` (within the mirrored span). No destructor runs for a moved
  element.
- Growth and shrink: `ptr::copy_nonoverlapping` of `len` elements into the new
  mapping. This is a bitwise move of possibly non-`Copy` values; the old
  mapping is unmapped without running any destructors, so ownership moves
  exactly once.
- `as_mut_slice` / `get_mut` / `iter_mut` only expose initialized live
  elements.

Spare slots are never exposed as `&[T]` or `&mut [T]`; only as
`&mut [MaybeUninit<T>]`.

### 11.2 Drops

- `pop_front` / `pop_back` / `remove` / `swap_remove_front` /
  `swap_remove_back`: `ptr::read` the element, then update `start`/`len`. The
  slot becomes spare and is not dropped.
- `drain(range)`: the range is detached and `len` is reduced before any element
  is yielded; `Drain::drop` drops whatever was not yielded, and unyielded
  elements are leaked if the iterator is forgotten.
- `truncate(new_len)`: drop the tail `old_len - new_len` elements.
- `clear`: drop all live elements.
- `retain` / `retain_mut`: rejected elements are dropped during compaction;
  kept and unprocessed elements stay owned by the buffer.
- `resize` shrinking: drops the truncated tail; `resize` growth clones.
- `set_len` shrinking: abandoned elements are **not** dropped; they leak, as with
  `Vec::set_len`.
- `split_off` / `append`: elements move between buffers; no drop runs.
- `map`: on the in-place path, each `T` is moved into `f` and each returned `U`
  is written into the same slot; on the allocating path, `f`'s results are
  pushed into a new ring. The guard drops neither converted `T` nor `U`: `f`
  owns each `T` it receives and drops it unless it moves it into `U`. A panic
  drops the converted `U` side and unconverted `T` side exactly once on both
  paths.
- `Drop for RingBuf<T>`: drop the `len` live elements, then `Mapping<T>` drops
  (unmaps) the reservation.
- `Clone`: clones element by element into a fresh buffer; if a clone panics, the
  partially built buffer's `Drop` cleans up.
- Elements in spare slots are `MaybeUninit` and are never dropped.

Panic safety: `truncate`, `clear`, and `drain` update `start`/`len` **before**
running destructors, using a raw pointer/slice captured beforehand. `retain`
uses a `FillGapOnDrop`-style guard that shifts the unprocessed tail over the
holes and restores `len` during unwinding. `map` uses a partial-conversion
guard (see §11.5). If a destructor or predicate panics, the buffer stays
consistent and no element is dropped twice; remaining elements may leak,
matching `Vec`'s behavior during a panicking drop. `Drop for Mapping<T>` only
unmaps and never runs user code except through `RingBuf`'s drop.

Drop of a live span uses one
`core::ptr::drop_in_place` on a contiguous `&mut [T]` (the span is one period,
so each element appears once). For ZSTs the same code path uses a dangling,
aligned pointer and a zero-sized slice. When `needs_drop::<T>()` is false the
call is compiled out entirely.

### 11.3 ZST specifics

ZSTs have no memory to move or read. `pop_*`, `remove`, and `swap_remove_*`
return `MaybeUninit::<T>::uninit().assume_init()` while the logical length is
nonzero. `len > 0` is reachable two ways: a safe insert/push, which proves `T`
inhabited, and `unsafe set_len` growing the length, whose contract requires the
caller to ensure `T` is inhabited. Every inhabited ZST has exactly one value, so
the `assume_init` is sound after either path; an uninhabited type cannot reach
`len > 0` through any safe path (there is no value to push, `Extend` has nothing
to yield, and deserialization cannot produce one), and a caller that uses
`set_len` to do so violates its safety contract. Dropping a ZST slice is the
standard `Vec<ZST>` pattern. `start` stays zero for ZSTs;
`spare_capacity_mut` returns a slice of length `usize::MAX - len` over a
dangling pointer, which is valid for zero-sized elements.

### 11.4 Drain

`drain(range)` never shifts the buffer per yielded element. It first detaches
the range:

- prefix (`0..n`): advance `start` and subtract `n` from `len`;
- suffix (`n..len`): lower `len`;
- middle (`r0..r1`): rotate `as_mut_slice()[r0..len]` left by `r1 - r0`, so the
  live order becomes prefix + tail and the drained elements sit at the now-spare
  end of the mapping; then lower `len`.

The detached elements stay in the mapping but outside `0..len`. The `Drain`
iterator reads them with `ptr::read` from the saved physical positions; this is
safe because it holds `&mut RingBuf<T>`, so nothing else can observe or
overwrite the spare region. Dropping the iterator drops the unyielded elements
in place. Forgetting it leaks those elements, but `len` and the live order are
already correct. Prefix and suffix drains are O(1); a middle drain is O(n)
because of the rotation. ZST drains track counts only.

### 11.5 `map`

`map<U, F>(self, f)` is the only operation that changes the element type. Let
`P = capacity() * size_of::<T>()` be the existing mirror period in bytes and
`S = size_of::<U>()`. There are three paths.

**1. Same-size reinterpretation.** If `size_of::<T>() == S` and either the
capacity is zero, `T` or `U` is a ZST, or `align_of::<U>() <= G`, the mapping is
reused with no data movement: the mapping is moved out of `self` through
`ManuallyDrop`, each `T` is read, mapped, and written back as a `U` in the same
slot, and the mapping is cast to `Mapping<U>` with the same capacity. `start`,
`len`, and capacity are preserved. A guard tracks the converted `U` prefix, the
single in-flight uninitialized slot, and the unconverted `T` suffix; on panic it
drops both sides exactly once and unmaps. A zero-capacity sentinel is cast to
`NonNull::<U>::dangling()`; a both-ZST conversion uses counts only.

**2. Different-size relocation.** Otherwise, if `P > 0`, `S > 0`,
`P % S == 0`, `P / S > 0`, `align_of::<U>() <= G`, and `len <= P / S`, the same
backing object is reused and the elements are relocated in place. First
normalize `start` to zero using the `VecDeque::make_contiguous` segmentation,
so every move stays in element indices `0..cap` of view 1 and never depends on
the second-view alias. With `a = cap - start` (tail segment), `h = start + len -
cap` (wrapped head segment), and `free = cap - len`:

- if the live span does not wrap (`start + len <= cap`), move
  `[start, start + len)` to zero with one overlapping `ptr::copy`;
- otherwise, if `free >= a`, move the head to `[a, a + h)` and then the tail to
  `[0, a)`; else if `free >= h`, move the tail to `[h, h + a)`, the head to
  `[len, len + h)`, and finally the contiguous `[h, len + h)` down to zero; else
  if `a > h`, move the head to `[free, free + h)`, rotate the live
  `[free, cap)` left by `h`, and move it down to zero; else move the tail to
  `[h, h + a)` and rotate the live `[0, len)` right by `a`.

A single `ptr::copy(base.add(start), base, len)` is not enough for a wrapped
span: the destination `[0, len)` aliases the source's second-view portion, so a
forward memmove overwrites wrapped head elements before they are read. In every
case above, the stale source bytes are abandoned without drops.

Then `start = 0` and:

- if `S < size_of::<T>()`: compact front-to-back, reading `T` at `i * S_T` and
  writing `U` at `i * S`; writes trail reads;
- if `S > size_of::<T>()`: expand back-to-front, reading `T` at `i * S_T` and
  writing `U` at `i * S`. Because `len * S <= P`, the destination stays inside
  one period and never crosses the seam.

The new capacity is `P / S`, `start` becomes zero, and `len` is unchanged. The
mapping's byte length is unchanged, so `Mapping::cast_with_cap<U>(P / S)` only
changes the element capacity and the pointer type. The guard's split point
follows the direction: the converted side is the `U` prefix for a shrink and the
`U` suffix for a grow; the in-flight slot is uninitialized; the unconverted side
is the opposite `T` region. On panic the guard drops the converted `U`
elements, skips the hole, drops the unconverted `T` elements, and unmaps. When
`len == 0`, no copy or loop runs; the mapping is cast with capacity `P / S`.

**3. Allocation fallback.** Otherwise, a new `RingBuf<U>` is allocated with
capacity `len()` and each element is mapped and pushed into it; `self` is
consumed. This is the only path when `P % S != 0`, when the new elements do not
fit (`len > P / S`), when `align_of::<U>() > G`, or for a ZST/non-ZST
transition. A panic in `f` drops the source remainder and the destination
prefix. If `U` cannot be allocated at all (over-aligned, with at least one
element), the usual allocation panic occurs; a zero-element source returns an
empty ring.

Path 1 preserves capacity and `start`; path 2 changes `start` to zero and sets
capacity to `P / S` (which grows when `U` is smaller and shrinks when `U` is
larger, subject to `len <= P / S`); path 3 uses capacity rounded up from `len`.

The relocation path is only possible because the old mirror period is a
multiple of the new element size. If it is not, the second view's element grid
is offset and the mirror period itself must change (a remap of the backing
object, not a reuse). If the new elements do not fit in the old period, a larger
backing object is required. Alignment above `G` cannot be satisfied by the
existing page-aligned base.

This is the useful part of the historical `Vec::map_in_place` (deprecated in
Rust 1.3, removed in 1.4), extended with relocation and a fallback. It is worth
the unsafe code because std's in-place collect specialization cannot reuse a
third-party collection's mapping; without `map`, a same-size or divisible-period
conversion would cost a second mmap/shm allocation. A fallible in-place map is
deliberately not provided: an error in the middle of the conversion leaves a
mixed `T`/`U` buffer that cannot be restored.

## 12. Hot path and branches

The only branch in `as_slice` today is the `len == 0` early return, which
returns `&[]`. It is unnecessary: `Mapping::empty()` stores
`NonNull::<T>::dangling()`, which is non-null and properly aligned, so
`slice::from_raw_parts(base.add(start), 0)` is valid for a zero-capacity
buffer, and for a non-empty buffer the span is valid by the invariants. LLVM
already if-converts the check to `test` + `cmov`; deleting it leaves a single
`lea` (verified with a standalone probe at `-O`). `as_mut_slice`,
`spare_capacity_mut`, and `as_slice` therefore share one branchless shape.

`capacity()` and `is_full()` read the stored element count; there is no
division. `write_index` is a conditional subtract (compiles to `cmov`), not a
modulo. `push`/`pop` retain their semantic full/empty checks, and the panic
paths are cold. `needs_drop::<T>()` branches fold away. The debug pid check in
`assert_process()` is compiled out in release.

The added manipulation surface is O(n) exactly where std is O(n): middle
`insert`/`remove`, `retain`, shrink-to-tail, a middle `drain` (one rotation),
`split_off`/`append` moves, and `map` (in-place reinterpretation or relocation).
Prefix/suffix `drain` and `swap_remove_*` are O(1). None of these sits on the
byte read/write path, and none changes the shape of `as_slice`/`push`/`pop`.

The performance target: the `RingBuf<u8>` benchmark suite must be within noise
of the current `ByteRingBuf`, and a generic struct's push/pop must remain
competitive with `VecDeque<T>`. Benchmarks are the acceptance evidence, not an
assumption.

## 13. Optional `bytes` support

`RingBuf<u8>` implements:

- `Buf`: `remaining() = len()`, `chunk() = as_slice()`, `advance(cnt)` asserts
  and calls `drain(..cnt)` (dropping the returned iterator).
- `BufMut` (unsafe impl): `remaining_mut() = capacity() - len()`,
  `chunk_mut()` is the whole spare region as one `UninitSlice` built from
  `spare_capacity_mut()`, `advance_mut(cnt)` calls the inherent unsafe
  `set_len(len + cnt)`. The buffer never grows: `remaining_mut` is the fixed
  spare capacity, never `usize::MAX`.

The existing `Buf`/`BufMut` tests move behind `#[cfg(feature = "bytes")]`.
`chunk_mut()` is empty and `set_len(len)` works on a zero-capacity buffer.

## 14. Optional `serde` support

- `Serialize` for `RingBuf<T: Serialize>`: `serialize_seq(Some(self.len()))`,
  then one `serialize_element` per readable element in logical order.
- `Deserialize<'de>` for `RingBuf<T: Deserialize<'de>>`: a `Visitor` with
  `visit_seq`; each element is inserted with `try_push_back`, and a
  `TryReserveError` is mapped to `E::custom`. The sequence hint is clamped
  (e.g. 4096 elements) and used only as a best-effort `try_reserve`, so an
  attacker-controlled hint cannot force a giant mapping; growth remains
  doubling.
- No `alloc`, no `serde` derive, no `serde_bytes` dependency. `u8` rings
  serialize as a sequence of integers; users wanting a byte blob can use
  `serde_bytes` around the field or a wrapper.
- Empty and ZST rings serialize as empty/n-element sequences respectively.

## 15. Feature and manifest changes

```toml
[features]
default = []
bytes = ["dep:bytes"]
serde = ["dep:serde"]

[dependencies]
bytes = { version = "1.12", optional = true, default-features = false }
serde = { version = "1.0", optional = true, default-features = false }
# libc / windows-sys as today

[[bench]]
name = "ring_buf"
harness = false
required-features = ["bytes"]
```

- `lib.rs` gates `mod buf` on `bytes` and `mod serde_impl` on `serde`, and
  exports `RingBuf`, `Drain`, `IntoIter`, and `TryReserveError`.
- `cargo test` with no features covers the core; CI runs the matrix
  `--no-default-features`, `--features bytes`, `--features serde`, and
  `--all-features` (plus the existing platform/MSRV checks).
- The old byte-only `ByteRingBuf` name and its `writable`/`commit` methods are
  deleted. README, crate docs, and the old spec are updated; the old spec's
  "not generic" non-goal is removed or marked superseded.

## 16. OS layer refactor

The current `os::Mapping` owns the reservation and the debug pid. It becomes a
pair of byte-level functions:

```rust
pub(crate) fn map(bytes: usize) -> Result<NonNull<u8>, AllocError>;
pub(crate) unsafe fn unmap(base: NonNull<u8>, bytes: usize);
pub(crate) fn granularity() -> Result<usize, AllocError>;
pub(crate) fn current_pid() -> u32;
```

`Mapping<T>` in the storage module owns `base: NonNull<T>`, `cap` (elements),
and the debug pid; its `new` computes `bytes = cap * size_of::<T>()`, calls
`map`, and casts; its `Drop` calls `unmap(base.cast(), 2 * bytes)` unless the
capacity is zero or `T` is a ZST; `assert_process` is a no-op when the capacity
is zero or `T` is a ZST, and otherwise compares the pid exactly as today. It
also provides `cast_with_cap<U>(self, cap) -> Mapping<U>` for `map`'s reuse
paths. It asserts (for non-ZST types) that `cap * size_of::<U>()` equals
`self.cap * size_of::<T>()`, casts the pointer, stores the new element capacity,
and keeps the pid; the source is wrapped in `ManuallyDrop` so no drop runs. When
the new capacity is zero or `U` is a ZST, the cast uses
`NonNull::<U>::dangling()` so the empty sentinel is correctly aligned for the
new element type.

The Unix/Windows backends keep their existing mmap/section/placeholder logic and
error-path guards; only the ownership wrapper moves. The `send`/`sync` and
fork-guard tests move with it; the fork test gains a ZST case that poisons the
pid and asserts no panic.

## 17. Safety argument

- **Initialization:** only `len` elements are ever viewed as `T`; spare is
  `MaybeUninit<T>`; the kernel's zero-fill is never treated as a value.
- **Aliasing:** live and spare regions are disjoint in physical element
  positions; each slice covers at most one period; `&self`/`&mut self` prevents
  simultaneous read and write views. The two virtual views alias by design, but
  no single slice contains a physical element twice.
- **Unmap:** every mapping is owned by exactly one `Mapping<T>`; growth/shrink
  replaces it only while `&mut self` is held and after the move; failed
  allocation leaves the old mapping untouched.
- **Ownership:** each live element is dropped or moved exactly once; growth
  bitwise-moves and abandons the old mapping without drops; destructive methods
  update indices before dropping for panic safety. `Drain` modifies `len` before
  yielding; `retain` and `map` use guards that restore a valid state and drop
  only the correct side of their split point.
- **ZST:** no memory is read or written. A safe push/insert proves inhabitedness;
  `unsafe set_len` carries an explicit inhabitedness obligation when it grows;
  no safe path can make `len > 0` for an uninhabited type.
- **Alignment:** nonzero capacity requires `align_of::<T>() <= granularity`;
  otherwise allocation fails before any reference is created. Empty buffers use
  `NonNull::<T>::dangling()`.
- **Integer safety:** all element/byte products, lcm, round-up, and doubling are
  checked; capacities are capped at `isize::MAX / 2` bytes so every pointer
  offset stays within `isize::MAX`.
- **Fork:** unchanged for mapped buffers; debug-only pid assertion; zero-capacity
  and ZST buffers are exempt; release pays nothing.
- **Unsafe surface:** the OS map/unmap functions and typed slice creation, the
  single public unsafe `set_len`, the `BufMut` impl, and the internal guards for
  `Drain`, `retain`, and `map`. Every unsafe block gets a `// SAFETY:` comment
  naming the invariant it uses.

## 18. Testing and verification

1. **Layout:** `size_of::<RingBuf<u8>>()`, `<u64>`, a 24-byte struct, `()`, and
   `[u8; 65536]` all equal four words in release; debug is five.
2. **Differential model:** the existing randomized `VecDeque` model runs over
   `u8` and a small `PartialEq + Debug + Clone` struct; operations include
   push/pop both ends, insert/remove/swap_remove, drain, retain, resize,
   split_off/append, reserve, shrink, truncate, clear, extend.
3. **Drop accounting:** a counting type proves pop/remove move (no drop), drain
   (yielded, unyielded, dropped iterator, forgotten iterator), retain, truncate,
   clear, resize shrink, split_off/append, and buffer drop each drop exactly
   once; growth/shrink run no destructors; `set_len` shrinking leaks without
   dropping; a panicking clone/predicate/destructor does not double-drop.
4. **ZST:** `capacity() == usize::MAX`, `with_capacity` never allocates,
   push/pop/drain/drop counts, `as_slice().len()`, reserve/shrink no-ops,
   `set_len` growth on an inhabited ZST, and a poisoned pid not panicking for a
   ZST buffer.
5. **Element geometry:** 24-byte and 3-byte element types round capacity per
   `lcm`, contents survive wrap/growth; a 9000-byte type is accepted only when
   alignment allows; an over-aligned type is rejected on allocation but `new()`
   and empty `as_slice()` work.
6. **Spare API:** fill `spare_capacity_mut`, `set_len`, verify contents, spare
   length, empty/full behavior, panic past spare, `set_len` shrink semantics,
   and ZST spare length plus `set_len` length accounting.
7. **Drain:** whole/prefix/suffix/middle/inclusive/empty ranges, `next_back`,
   `ExactSizeIterator`, partial consumption then drop, `mem::forget`, invalid
   range panics, middle drain content and O(n) result, ZST drain. The buffer
   must be indistinguishable from `VecDeque` afterwards.
8. **`map`:** same-size in-place success (including a wrapped ring) preserves
   capacity and `start`; shrink relocation (e.g. 16-byte→8-byte) grows capacity,
   sets `start` to zero, and preserves order; grow relocation (8-byte→16-byte)
   shrinks capacity and preserves order when `len <= P / S`; fallback when
   `P % S != 0`, when the new elements do not fit, when sizes differ across
   ZST/non-ZST, and when the source is empty with a non-divisible period;
   empty divisible-period reuse preserves a nonzero capacity; a wrapped source
   is normalized to `start == 0`; over-aligned `U` panics for a non-empty mapped
   ring and yields an empty ring for a zero-element source; panic in `f` drops
   the converted `U` side and unconverted `T` side exactly once on the
   same-size, shrink, grow, and fallback paths; fallible mapping via
   `into_iter().map(f).collect::<Result<RingBuf<U>, E>>()`.
9. **Vec/VecDeque parity:** split_off/append/insert/remove/swap_remove_front/
   swap_remove_back/retain/resize match `VecDeque` behavior on a wrapped buffer,
   including panics and capacity retention; slice methods reached through
   `Deref`/`DerefMut` (`contains`, `sort*`, `dedup*`, `rotate_*`,
   `binary_search*`) work on wrapped rings.
10. **Empty/branchless paths:** zero-capacity `as_slice`, `as_mut_slice`,
    `spare_capacity_mut`, `front/back/get` on empty; `BufMut::chunk_mut` empty.
11. **Features:** `bytes` tests (existing suite, fixed capacity, never grows),
    `serde` round-trip for u8, struct, ZST, empty, and a malformed/huge hint;
    feature-off `cargo check` and tests.
12. **Perf:** capture the u8 baseline from the pre-change commit on the same
    machine (the repo has no stored baseline), rerun the current u8 benchmarks
    under `--features bytes`, and compare; add a struct push/pop comparison
    against `VecDeque<T>`. Verify `as_slice` still compiles to a single `lea` in
    a release probe.
13. **Existing checks:** leak test, valgrind/Docker matrix, MSRV 1.85,
    macOS/Windows cross-checks, clippy and fmt. Docker is unavailable in this
    workspace, so the valgrind/Docker/native-platform runs stay authored in CI,
    as in the previous pass.

## 19. Documentation changes

- README: keep it end-user documentation, not the owner's project notebook:
  - title and one-sentence pitch;
  - an introduction that briefly covers the mirrored-mapping idea, the
    `start`/`len` implementation, the difference from `VecDeque` (including the
    panicking removals and their `try_*` forms), and the main benefits and
    drawbacks;
  - install line and feature flags (`bytes`, `serde`, both default-off);
  - a generic quick-start example that compiles under default features;
  - the user-facing capacity/alignment/ZST rules, fork restriction, platform
    support, MSRV, and license;
  - a developer-documentation note saying the `docs/superpowers/` design and
    plan notes are for maintainers, are not part of the public API, and may
    change without notice.
  Do not include the byte I/O, serde, `map`, API-highlights, "Why", or threads
  sections; the feature table may still name `bytes` and `serde`. Remove owner
  notes and implementation minutiae. No badge row is required when there is no
  remote or published crate. Verify doctests under default features and
  `--all-features`.
- Old spec (`2026-10-23-...`): mark the generic non-goal, the byte-only API,
  and the zero-init-as-valid-`T` argument as superseded by this document.
- Crate docs/examples: rustdoc for `RingBuf`, `Drain`, `map`, and `set_len`; a
  byte example with `features = ["bytes"]`, a generic struct example, and a
  `serde` round-trip snippet.

## 20. Left to the builder

- Exact module split (`storage.rs` vs keeping `Mapping<T>` in `ring_buf.rs`).
- Name of the private error kind (`UnsupportedElement` is a placeholder).
- The serde hint clamp value and whether to pre-reserve at all.
- Exact benchmark additions and the noise threshold for "no regression".
- Whether `extend_from_slice` should take `T: Clone` or also offer a `T: Copy`
  fast path (the safe API is the same either way).
- Exact `Drain` internals: saved base/indices vs raw parts, the rotation helper,
  and whether `Drain` also implements `AsRef`/`Debug` (only the std trait set is
  required).
- The `retain` guard shape (adapt `Vec`'s `FillGapOnDrop`) and whether
  `retain`/`retain_mut` share one internal routine.
- The `map` guard shape (`ManuallyDrop` mapping + split-point state) for the
  same-size prefix, shrink prefix, and grow suffix conversions, and the exact
  order of dropping the unconverted `T` side on panic; the allocating fallback
  can reuse the `IntoIter` loop.
- The `map` reuse predicate (`S_T == S_U`, or `P % S_U == 0 && len <= P / S_U`)
  and how `Mapping::cast_with_cap` asserts the byte length is unchanged.
- README badge names/workflow files and the docs.rs metadata.
