# Generic `RingBuf<T>` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the byte-only `ByteRingBuf` with a four-word, mirrored `RingBuf<T>` supporting arbitrary `T` (including ZSTs and `Drop` types), the Vec/VecDeque manipulation surface, branchless `as_slice`, `map` with in-place reuse, and optional `bytes`/`serde` integrations, with an end-user README.

**Architecture:** `Mapping<T>` owns a typed view of the `2 * cap_bytes` mirrored reservation and stores capacity in elements; `RingBuf<T>` adds `start`/`len` in elements. All element I/O is `MaybeUninit`-based; live elements are dropped exactly once; growth moves values bitwise into a new mapping. `Drain` detaches a range by advancing `start`, lowering `len`, or one in-place rotation. `map` reinterprets the mapping for a same-sized `U` and falls back to a new ring otherwise.

**Tech Stack:** Rust edition 2024, MSRV 1.85, `no_std` core, `libc`/`windows-sys` backends, optional `bytes` 1.12 and `serde` 1.0 (both `default-features = false`), `criterion` 0.7 dev-dependency.

**Spec:** `docs/superpowers/specs/2026-10-24-generic-ring-buffer-design.md`

## Global Constraints

- Rust edition 2024, stable only, MSRV 1.85; no nightly features.
- `#![no_std]` core; tests/benches use `std`.
- No core dependencies. `bytes = { version = "1.12", optional = true, default-features = false }`, `serde = { version = "1", optional = true, default-features = false }`; features `bytes` and `serde` are default-off.
- Release layout: `size_of::<RingBuf<T>>() == 4 * size_of::<usize>()` for every `T`; debug adds the pid word (5 words).
- Public capacity is in **elements**. Non-ZST capacity rounds the backing bytes to `lcm(capacity_granularity, size_of::<T>())`; `align_of::<T>() <= capacity_granularity()` is required for nonzero capacity.
- ZST semantics: `capacity() == usize::MAX`, no mapping, `reserve`/`shrink` no-ops, pushes never allocate.
- Only `len` elements are ever viewed as `T`; spare is `&mut [MaybeUninit<T>]`; kernel zero-fill is not treated as a value.
- `as_slice`, `as_mut_slice`, and `spare_capacity_mut` are branchless in release apart from the debug-only pid check.
- Every live element is dropped or moved exactly once. Growth/shrink, `split_off`, and `append` move values without drops; `set_len` shrinking leaks without dropping.
- Public names follow `Vec`/`VecDeque`; deliberate deviations are documented (`is_full`, `map`, `capacity_granularity`).
- Every unsafe block has a `// SAFETY:` comment. `#![deny(unsafe_op_in_unsafe_fn)]` stays.
- README is end-user documentation, not the design notebook; docs stay `no_std`-compatible and doctests pass with default features and with `--all-features`.

## Review Focus

- **Odd-sized or over-aligned `T`:** capacity must round to a multiple of `lcm(G, S)` so no element straddles the mirror seam, and `align_of::<T>() > G` must fail allocation with a clear error while `new()`/empty `as_slice()` still work.
- **Non-`Copy` values:** growth, shrink, `split_off`, `append`, `drain`, `retain`, `insert`/`remove`, and `map` must move or drop each value exactly once, including when the ring wraps the seam.
- **Wrapped ring (`start` near cap):** every new operation must preserve logical order and contiguous slices; middle `drain`, `insert`/`remove`, `split_off`, and `map` (both paths) are the likely failures.
- **ZSTs:** `capacity() == usize::MAX`, drop counts for ZSTs with `Drop`, `set_len` growth requiring inhabitedness, and `map` between two ZSTs plus ZST/non-ZST fallback.
- **Feature-off builds and doctests:** with default features (no `bytes`, no `serde`), the README examples, `cargo test --no-default-features`, and `cargo doc` must all pass; feature-gated code must not leak into the core.

---

### Task 0: Baseline and design commit

**Files:**
- Commit: `docs/superpowers/specs/2026-10-24-generic-ring-buffer-design.md`

**Interfaces:**
- Consumes: nothing.
- Produces: a recorded `pre-generic` benchmark baseline and a clean commit point.

- [ ] **Step 1: Commit the approved design document and this plan**

```bash
git add docs/superpowers/specs/2026-10-24-generic-ring-buffer-design.md \
        docs/superpowers/plans/2026-10-24-generic-ring-buffer.md
git commit -m "docs: add generic RingBuf<T> design and plan"
```

- [ ] **Step 2: Capture the pre-change benchmark baseline**

```bash
cargo bench --locked --bench ring_buf -- --quick --save-baseline pre-generic
```

Expected: criterion completes and writes `target/criterion` data. Do this before any source edit; the repo stores no baseline.

- [ ] **Step 3: Capture the pre-change test baseline**

```bash
cargo test --locked
```

Expected: the existing byte-only suite passes. Keep the command output for the final comparison.

---

### Task 1: Generic storage core

**Files:**
- Create: `src/mapping.rs`
- Modify: `src/os/mod.rs`, `src/os/unix/mod.rs`, `src/os/windows.rs`
- Rewrite: `src/ring_buf.rs` (keep the file name and `RingBuf<T>` there; move only storage into `mapping.rs`)
- Modify: `src/error.rs`, `src/lib.rs`, `src/into_iter.rs`, `src/buf.rs`
- Modify: `tests/size.rs`, `tests/leak.rs`, `tests/model.rs`
- Create: `tests/geometry.rs`, `tests/zst.rs`, `tests/drop.rs`, `tests/spare.rs`
- Modify: `benches/ring_buf.rs` (type/method renames only; generic benches are Task 9)

**Interfaces:**
- Consumes: none.
- Produces:
  - `pub struct RingBuf<T> { /* private */ }` with `new`, `with_capacity`, `try_with_capacity`, `len`, `capacity`, `is_empty`, `is_full`, `capacity_granularity`, `as_slice`, `as_mut_slice`, `spare_capacity_mut`, `unsafe set_len`, `push_back`, `push_front`, `pop_front`, `pop_back`, `truncate`, `clear`, `extend_from_slice`, `reserve`, `try_reserve`, `reserve_exact`, `try_reserve_exact`, `shrink_to`, `shrink_to_fit`.
  - `pub struct IntoIter<T>` with `new`, `Iterator`, `DoubleEndedIterator`, `ExactSizeIterator`, `FusedIterator`.
  - `pub(crate) struct Mapping<T>` with `empty`, `new`, `as_ptr`, `len`, `assert_process`, `Drop`; `pub(crate) unsafe fn drop_front(&mut self, n: usize)` for the byte wrapper. (`cast` is added in Task 5.)
  - `os::{map, unmap, granularity, current_pid}`.

- [ ] **Step 1: Write the layout test**

Replace `tests/size.rs` with:

```rust
//! Layout checks for the public container.

use core::mem::size_of;
use libringbuf::RingBuf;

#[test]
#[cfg(not(debug_assertions))]
fn layout_is_four_words_for_every_t() {
    const W: usize = size_of::<usize>();
    assert_eq!(size_of::<RingBuf<u8>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<u64>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<[u8; 24]>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<()>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<[u8; 65536]>>(), 4 * W);
}

#[test]
#[cfg(debug_assertions)]
fn debug_layout_adds_the_pid_word() {
    assert_eq!(
        size_of::<RingBuf<u8>>(),
        5 * size_of::<usize>()
    );
}
```

- [ ] **Step 2: Write the geometry tests**

Create `tests/geometry.rs`:

```rust
//! Element-capacity rounding and alignment.

use core::mem::{align_of, size_of};

use libringbuf::RingBuf;

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

fn lcm(a: usize, b: usize) -> usize {
    a / gcd(a, b) * b
}

fn expected_bytes<T>(requested: usize) -> usize {
    let g = RingBuf::<T>::capacity_granularity();
    let stride = lcm(g, size_of::<T>());
    (requested * size_of::<T>()).div_ceil(stride) * stride
}

fn check<T>(requested: usize) {
    let b = RingBuf::<T>::with_capacity(requested);
    assert!(b.capacity() >= requested);
    assert_eq!(b.capacity() * size_of::<T>(), expected_bytes::<T>(requested));
    assert_eq!(b.len(), 0);
    assert!(b.as_slice().is_empty());
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Three([u8; 3]);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct TwentyFour([u8; 24]);

#[test]
fn rounds_to_lcm_of_granularity_and_element_size() {
    check::<u8>(1);
    check::<u64>(1);
    check::<Three>(1);
    check::<Three>(7);
    check::<TwentyFour>(1);
    check::<TwentyFour>(513);
    check::<[u8; 8192]>(1);
}

#[repr(align(65536))]
struct OverAligned([u8; 65536]);

#[test]
fn over_aligned_types_fail_only_when_allocating() {
    let g = RingBuf::<OverAligned>::capacity_granularity();
    assert!(RingBuf::<OverAligned>::new().as_slice().is_empty());
    assert!(RingBuf::<OverAligned>::new().as_mut_slice().is_empty());
    let result = RingBuf::<OverAligned>::try_with_capacity(1);
    if align_of::<OverAligned>() > g {
        assert!(result.is_err());
    } else {
        assert!(result.is_ok());
    }
}

#[test]
fn wrapped_odd_sized_elements_survive_growth() {
    let g = RingBuf::<Three>::capacity_granularity();
    let mut b = RingBuf::<Three>::with_capacity(1);
    assert!(b.capacity() >= g); // 3-byte stride rounds to 3 * g bytes = g elements
    for i in 0..b.capacity() {
        b.push_back(Three([i as u8, (i >> 8) as u8, 0xEE]));
    }
    for _ in 0..g / 2 {
        b.pop_front();
    }
    for i in 0..g / 2 {
        b.push_back(Three([0xAA, i as u8, 0xBB]));
    }
    let before: std::vec::Vec<Three> = b.as_slice().to_vec();
    b.reserve(1);
    assert_eq!(b.as_slice(), &before[..]);
}
```

- [ ] **Step 3: Write the spare-capacity and `set_len` tests**

Create `tests/spare.rs`:

```rust
use libringbuf::RingBuf;

#[test]
fn spare_capacity_mut_publishes_the_written_prefix() {
    let mut b = RingBuf::<u32>::with_capacity(4);
    let spare = b.spare_capacity_mut();
    assert!(spare.len() >= 4);
    for (i, slot) in spare.iter_mut().take(3).enumerate() {
        slot.write(i as u32);
    }
    unsafe { b.set_len(3) };
    assert_eq!(b.as_slice(), &[0, 1, 2]);
    assert_eq!(b.spare_capacity_mut().len(), b.capacity() - 3);
}

#[test]
fn set_len_shrinking_leaks_without_dropping() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct D(Arc<AtomicUsize>);
    impl Drop for D {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for _ in 0..4 {
        b.push_back(D(drops.clone()));
    }
    unsafe { b.set_len(1) };
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    drop(b);
    assert_eq!(drops.load(Ordering::SeqCst), 1); // the other three leaked
}

#[test]
#[should_panic]
fn set_len_past_capacity_panics() {
    let mut b = RingBuf::<u8>::with_capacity(1);
    unsafe { b.set_len(b.capacity() + 1) };
}
```

- [ ] **Step 4: Write the ZST tests**

Create `tests/zst.rs`:

```rust
//! Zero-sized element semantics.

use core::cell::Cell;

use libringbuf::RingBuf;

thread_local! {
    static DROPS: Cell<usize> = const { Cell::new(0) };
}

struct Zst;

impl Drop for Zst {
    fn drop(&mut self) {
        DROPS.with(|d| d.set(d.get() + 1));
    }
}

fn drops() -> usize {
    DROPS.with(Cell::get)
}

#[test]
fn zst_capacity_is_max_and_never_allocates() {
    let b = RingBuf::<Zst>::with_capacity(1_000_000);
    assert_eq!(b.capacity(), usize::MAX);
    assert_eq!(b.len(), 0);
    assert!(b.as_slice().is_empty());
}

#[test]
fn zst_push_pop_truncate_and_drop_counts() {
    assert_eq!(drops(), 0);
    let mut b = RingBuf::<Zst>::new();
    b.push_back(Zst);
    b.push_front(Zst);
    assert_eq!(b.len(), 2);
    drop(b.pop_front());
    assert_eq!(drops(), 1);
    b.truncate(0);
    assert_eq!(drops(), 2);
    assert_eq!(b.len(), 0);
}

#[test]
fn zst_set_len_growth_on_an_inhabited_type() {
    let mut b = RingBuf::<Zst>::new();
    unsafe { b.set_len(3) };
    assert_eq!(b.len(), 3);
    drop(b.pop_front());
    assert_eq!(drops(), 1);
    drop(b);
    assert_eq!(drops(), 3);
}
```

Note: `drain` is added in Task 3; in Task 3 change the truncate call to `b.drain(..)` and keep the same drop count.

- [ ] **Step 5: Write the core drop-accounting tests**

Create `tests/drop.rs`:

```rust
//! Drop accounting for the core operations.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libringbuf::RingBuf;

#[derive(Clone)]
struct D(u32, Arc<AtomicUsize>);

impl Drop for D {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

fn counter() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(0))
}

#[test]
fn pop_moves_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    b.push_back(D(1, n.clone()));
    b.push_back(D(2, n.clone()));
    let value = b.pop_front().unwrap();
    assert_eq!(n.load(Ordering::SeqCst), 0);
    drop(value);
    assert_eq!(n.load(Ordering::SeqCst), 1);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 2);
}

#[test]
fn truncate_clear_and_buffer_drop_drop_once() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..8 {
        b.push_back(D(i, n.clone()));
    }
    b.truncate(3);
    assert_eq!(n.load(Ordering::SeqCst), 5);
    b.clear();
    assert_eq!(n.load(Ordering::SeqCst), 8);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 8);
}

#[test]
fn growth_and_shrink_move_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..100 {
        b.push_back(D(i, n.clone()));
    }
    assert!(b.capacity() >= 100);
    assert_eq!(n.load(Ordering::SeqCst), 0);
    b.shrink_to_fit();
    assert_eq!(n.load(Ordering::SeqCst), 0);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 100);
}
```

- [ ] **Step 6: Run the new tests and confirm they fail**

```bash
cargo test --locked --test size --test geometry --test zst --test drop --test spare
```

Expected: compile failures (`RingBuf` not found, methods missing).

- [ ] **Step 7: Implement the OS byte functions and `Mapping<T>`**

In `src/os/unix/mod.rs` and `src/os/windows.rs`, replace the `Mapping` struct with:

```rust
pub(crate) fn map(bytes: usize) -> Result<core::ptr::NonNull<u8>, AllocError>;
pub(crate) unsafe fn unmap(base: core::ptr::NonNull<u8>, bytes: usize);
```

Keep `granularity()` and `current_pid()` exactly as they are. Move the Unix alias/zero-fill/mapping-invalid-length tests to `src/mapping.rs` and express them through `Mapping<u8>`. Add a debug-only `poison_pid_for_test` case for `Mapping<u8>` (panics on access) and for `Mapping<Zst>` (does not panic, because ZSTs have no mapping), and keep the `unmap`/fd leak tests green.

Create `src/mapping.rs`:

```rust
pub(crate) struct Mapping<T> {
    base: NonNull<T>,
    cap: usize, // elements
    #[cfg(debug_assertions)]
    pid: u32,
}

impl<T> Mapping<T> {
    pub(crate) fn empty() -> Self;                 // dangling, cap = usize::MAX for ZST else 0
    pub(crate) fn new(cap: usize) -> Result<Self, AllocError>;
    pub(crate) fn as_ptr(&self) -> *mut T;
    pub(crate) fn len(&self) -> usize;
    pub(crate) fn cast<U>(self) -> Mapping<U>;      // used in Task 5
    pub(crate) fn assert_process(&self);
}

impl<T> Drop for Mapping<T> { /* unmap 2 * cap * size_of::<T>() unless cap == 0 or T is ZST */ }
```

`new` computes `bytes = cap * size_of::<T>()`, calls `map`, casts the pointer to `NonNull<T>`. `assert_process` returns early for `cap == 0` or `size_of::<T>() == 0`; otherwise compares the stored pid as today.

- [ ] **Step 8: Add `UnsupportedElement` to the error type**

In `src/error.rs`, add a private kind and display text:

```rust
TryReserveErrorKind::UnsupportedElement
// Display: "element alignment exceeds the platform's mapping granularity"
```

Expose a `pub(crate) const fn unsupported_element() -> Self`. Keep the public error type opaque.

- [ ] **Step 9: Implement the generic `RingBuf<T>` core**

In `src/ring_buf.rs`, replace the public type and its core methods. Follow the spec sections 8–11:

- fields: `mapping: Mapping<T>`, `start: usize`, `len: usize`.
- `SIZE`, `ALIGN` associated consts; `const fn gcd`, `const fn lcm` (checked), `stride()`.
- `try_with_capacity(n)`: zero -> `new`; ZST -> empty with `capacity() == usize::MAX`; reject `ALIGN > granularity()` with `unsupported_element()`; checked `n * SIZE`; round bytes up to `lcm(G, SIZE)`; check `MAX_BYTES = isize::MAX / 2`; element cap = rounded_bytes / SIZE; `Mapping::new`.
- `as_slice`/`as_mut_slice`: no `len == 0` branch; use `slice::from_raw_parts(self.mapping.as_ptr().add(self.start), self.len)`. The empty sentinel is aligned.
- `spare_capacity_mut`: `capacity - len` over `MaybeUninit<T>` at `write_index()`.
- `set_len(new_len)`: assert `new_len <= capacity`; if growing, caller owns initialization; update `len`; if shrinking to zero, reset `start`; debug invariants.
- `push_back`/`push_front`/`pop_front`/`pop_back`, `write_index`, `drop_live`/`drop_range`, `Drop`.
- `reserve`/`try_reserve`/`reserve_exact`/`try_reserve_exact`, `grow_to` (`#[cold]`, `#[inline(never)]`), `shrink_to`/`shrink_to_fit`.
- `truncate`, `clear`, `extend_from_slice`.
- `pub(crate) fn drop_front(&mut self, n: usize)` for the temporary byte wrapper; drops n front elements, advances `start`, lowers `len`.

ZST handling: `capacity() == usize::MAX`, `start == 0`, no memory access on push/pop; `pop_*` returns `MaybeUninit::uninit().assume_init()` when `len > 0`.

- [ ] **Step 10: Port `src/into_iter.rs` and `src/buf.rs`**

`src/into_iter.rs`: make `IntoIter<T> { buf: RingBuf<T> }` generic; keep the existing iterator trait impls and tests with `RingBuf<u8>`. Implement `IntoIterator for RingBuf<T>` here (the `&`/`&mut` impls come in Task 6).

`src/buf.rs`: replace `ByteRingBuf` with `RingBuf<u8>`; `chunk_mut` uses `spare_capacity_mut`; `advance_mut(cnt)` calls `unsafe { self.set_len(self.len() + cnt) }`; `Buf::advance(cnt)` calls `self.drop_front(cnt)`. Port the existing tests: `commit(n)` -> `set_len`, `consume(n)` -> `advance(n)`, `writable()` -> `spare_capacity_mut()`.

- [ ] **Step 11: Port the existing tests and bench names**

- `tests/model.rs`: add `use libringbuf::RingBuf; type ByteRingBuf = RingBuf<u8>;` (test-local alias), replace `writable`/`commit` with `spare_capacity_mut`/`set_len`, and replace `consume(n)` with a `for _ in 0..n { b.pop_front(); }` loop so the default test suite does not depend on the optional `bytes` feature.
- `tests/leak.rs`: same local alias; add a ZST loop asserting `/proc/self/maps` stays flat for `RingBuf::<()>::with_capacity(...)`.
- `benches/ring_buf.rs`: same local alias; replace `writable`/`commit` with `spare_capacity_mut`/`set_len`; replace `consume` with `advance`.
- `src/ring_buf.rs` inline tests: keep the geometry/push/pop/reserve/shrink tests by renaming the type; delete `writable`/`commit`-specific tests and replace them with the `spare_capacity_mut`/`set_len` equivalents. Keep the internal-access tests (`b.start`, `b.len`).
- `src/lib.rs`: export `RingBuf` and generic `IntoIter`; remove `ByteRingBuf`.

- [ ] **Step 12: Run the full task test suite**

```bash
cargo test --locked
```

Expected: all core, model, leak, size, geometry, ZST, drop, and `bytes` tests pass.

- [ ] **Step 13: Commit**

```bash
git add src tests benches Cargo.toml
git commit -m "refactor: replace ByteRingBuf with generic RingBuf<T> storage"
```

---

### Task 2: Inspection and manipulation surface

**Files:**
- Modify: `src/ring_buf.rs`
- Modify: `tests/model.rs`, `tests/drop.rs`
- Create: `tests/surface.rs`

**Interfaces:**
- Consumes: Task 1 `RingBuf<T>` core.
- Produces: `front`, `back`, `front_mut`, `back_mut`, `get`, `get_mut`, `iter`, `iter_mut`, `push_back_mut`, `push_front_mut`, `try_push_back`, `try_push_front`, `try_push_back_within_capacity`, `try_push_front_within_capacity`, `resize`, `resize_with`, `split_off`, `append`, `insert`, `remove`, `swap_remove_front`, `swap_remove_back`.

- [ ] **Step 1: Write failing surface tests**

Create `tests/surface.rs` with tests covering, at minimum:

```rust
use libringbuf::RingBuf;

#[test]
fn front_back_get_and_iter_follow_logical_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1, 2, 3, 4]);
    b.pop_front();
    b.push_back(5);
    assert_eq!(b.front(), Some(&2));
    assert_eq!(b.back(), Some(&5));
    assert_eq!(b.get(2), Some(&4));
    assert_eq!(b.get(4), None);
    assert_eq!(b.iter().copied().collect::<Vec<_>>(), vec![2, 3, 4, 5]);
    *b.get_mut(0).unwrap() = 20;
    assert_eq!(b.front(), Some(&20));
}

#[test]
fn try_push_and_within_capacity_variants() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::with_capacity(g);
    for i in 0..g {
        b.push_back(i as u8);
    }
    assert_eq!(b.len(), g);
    assert_eq!(b.try_push_back_within_capacity(9), Err(9));
    assert_eq!(b.try_push_front_within_capacity(8), Err(8));
    assert_eq!(b.len(), g);
    assert_eq!(b.capacity(), g);
    assert_eq!(*b.try_push_back(9).unwrap(), 9);
    assert!(b.capacity() >= g);
    assert_eq!(*b.try_push_front(8).unwrap(), 8);
}

#[test]
fn resize_and_resize_with_match_vecdeque() {
    let mut b = RingBuf::<u8>::new();
    b.resize(3, 7);
    assert_eq!(b.as_slice(), &[7, 7, 7]);
    b.resize(1, 9);
    assert_eq!(b.as_slice(), &[7]);
    b.resize_with(4, || 1);
    assert_eq!(b.as_slice(), &[7, 1, 1, 1]);
}

#[test]
fn split_off_and_append_preserve_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[0, 1, 2, 3, 4]);
    let mut tail = b.split_off(2);
    assert_eq!(b.as_slice(), &[0, 1]);
    assert_eq!(tail.as_slice(), &[2, 3, 4]);
    b.append(&mut tail);
    assert_eq!(b.as_slice(), &[0, 1, 2, 3, 4]);
    assert!(tail.is_empty());
}

#[test]
fn insert_remove_and_swap_remove_match_vecdeque() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[0, 1, 2, 3, 4, 5, 6, 7]);
    for _ in 0..3 {
        b.pop_front();
    } // [3, 4, 5, 6, 7]
    b.insert(2, 99); // [3, 4, 99, 5, 6, 7]
    assert_eq!(b.remove(2), 99); // [3, 4, 5, 6, 7]
    assert_eq!(b.swap_remove_front(0), 3); // [4, 5, 6, 7]
    assert_eq!(b.swap_remove_back(0), 4); // [7, 5, 6]
    assert_eq!(b.as_slice(), &[7, 5, 6]);
}
```

- [ ] **Step 2: Run the tests to confirm failure**

```bash
cargo test --locked --test surface
```

Expected: missing methods.

- [ ] **Step 3: Implement the methods in `src/ring_buf.rs`**

Follow spec §7 and the capacity/growth rules:

- `front`/`back`/`get`: `Option<&T>` via `get_index`; mutable variants via `&mut self`.
- `iter`/`iter_mut`: slice iterators over `as_slice`/`as_mut_slice`.
- `try_push_*`: grow on full for `try_push_*`; `_within_capacity` never allocates; return `Err(value)` unchanged on failure.
- `push_*_mut`: grow when full, write, return `&mut T`.
- `resize`: `new_len > len` pushes clones; `new_len < len` truncates (drops).
- `resize_with`: calls the generator per new element.
- `split_off(at)`: allocate the new ring first; move the tail bitwise into it; set `self.len = at` (reset `start` if empty). ZST: adjust lengths only.
- `append(other)`: reserve first; move `other`'s live span into `self`'s spare; update both lengths.
- `insert(index, value)`: bounds check, grow if full, shift the tail right with overlapping `ptr::copy`, write, increment `len`.
- `remove(index)`: bounds check, `ptr::read`, shift the tail left, decrement `len`.
- `swap_remove_front`/`swap_remove_back`: `ptr::swap` with the end, then pop that end.
- Keep `#[inline]` on hot accessors; mark copy-heavy helpers as ordinary functions.
- Add `debug_assert_invariants` after mutating public methods.

- [ ] **Step 4: Extend the differential model and drop tests**

In `tests/model.rs`, add operations for `front`, `back`, `get`, `resize`, `resize_with`, `split_off`/`append`, `insert`, `remove`, `swap_remove_front`, `swap_remove_back`, and `try_push_*`. Compare against `VecDeque` after each operation.

In `tests/drop.rs`, add exactly-once checks for `split_off`/`append`, `insert`/`remove`, `swap_remove_*`, `resize` (grow and shrink), and a wrapped-ring insert/remove.

- [ ] **Step 5: Run the task tests**

```bash
cargo test --locked --test surface --test model --test drop
```

Expected: PASS. Fix any model divergence before continuing.

- [ ] **Step 6: Commit**

```bash
git add src/ring_buf.rs tests
git commit -m "feat: add Vec/VecDeque inspection and manipulation methods"
```

---

### Task 3: `Drain`

**Files:**
- Create: `src/drain.rs`
- Modify: `src/ring_buf.rs`, `src/lib.rs`, `src/buf.rs`
- Modify: `tests/model.rs`, `tests/zst.rs`
- Create: `tests/drain.rs`

**Interfaces:**
- Consumes: Task 1 core, Task 2 `remove`/insertions.
- Produces: `pub struct Drain<'a, T>`; `pub fn drain<R: RangeBounds<usize>>(&mut self, range: R) -> Drain<'_, T>`; `pub use drain::Drain`.

- [ ] **Step 1: Write failing drain tests**

Create `tests/drain.rs` with at least:

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libringbuf::RingBuf;

fn ring() -> RingBuf<u8> {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[0, 1, 2, 3, 4]);
    b
}

#[test]
fn drain_prefix_suffix_middle_inclusive_and_empty() {
    let mut b = ring();
    assert_eq!(b.drain(0..2).collect::<Vec<_>>(), vec![0, 1]);
    assert_eq!(b.as_slice(), &[2, 3, 4]);

    let mut b = ring();
    assert_eq!(b.drain(3..5).collect::<Vec<_>>(), vec![3, 4]);
    assert_eq!(b.as_slice(), &[0, 1, 2]);

    let mut b = ring();
    assert_eq!(b.drain(1..3).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(b.as_slice(), &[0, 3, 4]);

    let mut b = ring();
    assert_eq!(b.drain(1..=2).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(b.as_slice(), &[0, 3, 4]);

    let mut b = ring();
    assert_eq!(b.drain(2..2).collect::<Vec<_>>(), Vec::<u8>::new());
    assert_eq!(b.as_slice(), &[0, 1, 2, 3, 4]);
}

#[test]
fn drain_is_double_ended_and_exact_size() {
    let mut b = ring();
    let mut d = b.drain(1..4);
    assert_eq!(d.len(), 3);
    assert_eq!(d.next_back(), Some(3));
    assert_eq!(d.len(), 2);
    assert_eq!(d.next(), Some(1));
    assert_eq!(d.collect::<Vec<_>>(), vec![2]);
    assert_eq!(b.as_slice(), &[0, 4]);
}

struct D(u8, Arc<AtomicUsize>);

impl Drop for D {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn drain_partial_consumption_drops_the_rest() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(D(i, drops.clone()));
    }
    let mut d = b.drain(2..5);
    let first = d.next().unwrap();
    assert_eq!(first.0, 2);
    drop(first);
    drop(d);
    assert_eq!(drops.load(Ordering::SeqCst), 3); // yielded 1 + unyielded 2
    assert_eq!(b.len(), 3);
    let ids: Vec<u8> = b.iter().map(|d| d.0).collect();
    assert_eq!(ids, [0, 1, 5]);
}

#[test]
fn forgotten_drain_leaks_but_keeps_the_buffer_consistent() {
    let mut b = RingBuf::<u8>::new();
    b.extend_from_slice(&[0, 1, 2, 3]);
    let d = b.drain(1..3);
    std::mem::forget(d);
    assert_eq!(b.as_slice(), &[0, 3]);
}

#[test]
fn middle_drain_on_a_wrapped_ring_preserves_order() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::with_capacity(g);
    b.extend_from_slice(&vec![0u8; g]);
    for _ in 0..g / 2 {
        b.pop_front();
    }
    b.extend_from_slice(&vec![1u8; g / 2]); // wrapped
    let removed: Vec<u8> = b.drain(g / 4..3 * g / 4).collect();
    assert_eq!(removed.len(), g / 2);
    assert_eq!(b.len(), g / 2);
    assert_eq!(b.as_slice()[0], 0);
    assert_eq!(b.as_slice()[g / 2 - 1], 1);
}
```

- [ ] **Step 2: Run to confirm failure**

```bash
cargo test --locked --test drain
```

Expected: `drain` missing.

- [ ] **Step 3: Implement `Drain` and `RingBuf::drain`**

Create `src/drain.rs` with the design in spec §11.4:

- `Drain<'a, T>` stores `&'a mut RingBuf<T>`, the base pointer, and `front`/`back` absolute indices of the detached range.
- `drain` normalizes the range; panics on `start > end` or `end > len`.
- Prefix `0..n`: advance `start`, lower `len`.
- Suffix `n..len`: lower `len`.
- Middle `r0..r1`: `self.as_mut_slice()[r0..len].rotate_left(r1 - r0)`, then lower `len`; the detached block is at `[start + new_len, start + old_len)`.
- If the resulting `len == 0`, normalize `start = 0` after saving the detached base/indices.
- `next`/`next_back`: `ptr::read` from the detached block; ZST: `assume_init`.
- `Drop`: drop the unyielded detached elements in place; no ring index changes are needed.
- Trait impls: `Iterator`, `DoubleEndedIterator`, `ExactSizeIterator`, `FusedIterator`; no `#[must_use]`.
- `lib.rs`: `pub use drain::Drain;`.
- `src/buf.rs`: `Buf::advance` uses `drain(..cnt)` (drop the temporary) instead of `drop_front`; remove `drop_front` if unused.
- Extend `tests/model.rs` with drain operations; update `tests/zst.rs` to use `drain(..)`.

- [ ] **Step 4: Run the task tests**

```bash
cargo test --locked --test drain --test model --test zst --test drop
cargo test --locked --lib buf
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src tests
git commit -m "feat: add Drain and rename consume to drain"
```

---

### Task 4: `retain` and `retain_mut`

**Files:**
- Modify: `src/ring_buf.rs`
- Create: `tests/retain.rs`

**Interfaces:**
- Consumes: Task 1 core, Task 2 ordering.
- Produces: `pub fn retain<F: FnMut(&T) -> bool>`, `pub fn retain_mut<F: FnMut(&mut T) -> bool>`.

- [ ] **Step 1: Write failing retain tests**

Create `tests/retain.rs` with at least:

```rust
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libringbuf::RingBuf;

#[test]
fn retain_preserves_order_and_drops_rejected() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[0, 1, 2, 3, 4, 5]);
    b.retain(|x| x % 2 == 0);
    assert_eq!(b.as_slice(), &[0, 2, 4]);
}

#[test]
fn retain_mut_can_modify_kept_values() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1, 2, 3]);
    b.retain_mut(|x| {
        *x *= 10;
        *x != 20
    });
    assert_eq!(b.as_slice(), &[10, 30]);
}

struct D(u8, Arc<AtomicUsize>);

impl Drop for D {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn retain_matches_vec_on_a_panicking_predicate() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(D(i, drops.clone()));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        b.retain(|d| {
            if d.0 == 3 {
                panic!("stop");
            }
            d.0 % 2 == 0
        });
    }));
    assert!(result.is_err());
    let ids: Vec<u8> = b.iter().map(|d| d.0).collect();
    assert_eq!(ids, [0, 2, 3, 4, 5]); // kept + unprocessed; current 3 stays
    assert_eq!(b.len(), 5);
    assert_eq!(drops.load(Ordering::SeqCst), 1); // rejected 1 only
    drop(b);
    assert_eq!(drops.load(Ordering::SeqCst), 6);
}

#[test]
fn retain_on_a_wrapped_ring_and_with_drop_types() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::with_capacity(g);
    b.extend_from_slice(&vec![0u8; g]);
    for _ in 0..g / 2 {
        b.pop_front();
    }
    b.extend_from_slice(&vec![1u8; g / 2]); // wrapped
    b.retain(|x| *x == 1);
    assert_eq!(b.len(), g / 2);
    assert!(b.as_slice().iter().all(|&x| x == 1));

    let drops = Arc::new(AtomicUsize::new(0));
    let mut d = RingBuf::new();
    for i in 0..8 {
        d.push_back(D(i, drops.clone()));
    }
    d.retain(|x| x.0 % 3 == 0);
    let ids: Vec<u8> = d.iter().map(|x| x.0).collect();
    assert_eq!(ids, [0, 3, 6]);
    assert_eq!(drops.load(Ordering::SeqCst), 5);
    drop(d);
    assert_eq!(drops.load(Ordering::SeqCst), 8);
}
```

Also add a `RingBuf<Zst>` retain test with a thread-local `Drop` counter (keep all, drop all, and a panicking predicate), plus a middle-of-ring `retain` on a wrapped buffer.

- [ ] **Step 2: Run to confirm failure**

```bash
cargo test --locked --test retain
```

Expected: missing methods.

- [ ] **Step 3: Implement retain**

In `src/ring_buf.rs`, adapt `Vec::retain_mut`'s `FillGapOnDrop` algorithm to the contiguous live span:

- operate on `self.as_mut_slice()` / raw pointer at `start`;
- `read`/`write`/drop as in `Vec`, with the guard restoring `len` and shifting the unchecked tail over the holes on panic;
- `retain` calls `retain_mut(|x| f(x))`;
- ZST path: count/drop without memory access;
- `debug_assert_invariants` after.

- [ ] **Step 4: Run the task tests**

```bash
cargo test --locked --test retain --test drop
```

Expected: PASS, including the panic comparison.

- [ ] **Step 5: Commit**

```bash
git add src/ring_buf.rs tests/retain.rs tests/drop.rs
git commit -m "feat: add retain and retain_mut"
```

---

### Task 5: `map`

**Files:**
- Modify: `src/mapping.rs`, `src/ring_buf.rs`
- Create: `tests/map.rs`

**Interfaces:**
- Consumes: Task 1 `Mapping<T>`/core, Task 2 iteration.
- Produces: `pub fn map<U, F>(self, f: F) -> RingBuf<U> where F: FnMut(T) -> U;` and `pub(crate) fn Mapping<T>::cast_with_cap<U>(self, cap: usize) -> Mapping<U>`.

- [ ] **Step 1: Write failing map tests**

Create `tests/map.rs` with at least:

```rust
use core::mem::align_of;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libringbuf::RingBuf;

#[test]
fn same_size_reuses_the_mapping_and_capacity() {
    let mut b = RingBuf::<u32>::with_capacity(8);
    for i in 0..8u32 {
        b.push_back(i);
    }
    let cap = b.capacity();
    let out = b.map(|x| x.to_le_bytes());
    assert_eq!(out.capacity(), cap);
    assert_eq!(out.len(), 8);
    assert_eq!(&out.as_slice()[3], &3u32.to_le_bytes());
}

#[test]
fn empty_mapping_casts_to_an_aligned_u() {
    let b = RingBuf::<[u8; 8]>::new();
    let out = b.map(u64::from_ne_bytes);
    assert!(out.is_empty());
    assert_eq!(out.capacity(), 0);
}

#[test]
fn wrapped_same_size_maps_in_place() {
    let cap = RingBuf::<u32>::with_capacity(1).capacity();
    let mut b = RingBuf::<u32>::with_capacity(1);
    for i in 0..cap as u32 {
        b.push_back(i);
    }
    for _ in 0..cap / 2 {
        b.pop_front();
    }
    for i in 0..(cap / 2) as u32 {
        b.push_back(1000 + i);
    }
    let out = b.map(|x| x.to_le_bytes());
    assert_eq!(out.len(), cap);
    assert_eq!(u32::from_le_bytes(out.as_slice()[0]), cap as u32 / 2);
}

#[test]
fn different_sizes_allocate_and_preserve_order() {
    let mut b = RingBuf::<u8>::new();
    b.extend_from_slice(&[1, 2, 3, 4]);
    let out: RingBuf<u32> = b.map(|x| x as u32 + 100);
    assert_eq!(out.as_slice(), &[101, 102, 103, 104]);
    assert!(out.capacity() >= 4);
}

#[test]
fn empty_different_size_map_returns_empty() {
    let b = RingBuf::<u8>::new();
    let out: RingBuf<u64> = b.map(u64::from);
    assert!(out.is_empty());
    assert_eq!(out.capacity(), 0);
}

#[test]
fn shrink_relocation_grows_capacity_and_normalizes_start() {
    let old_cap = RingBuf::<[u64; 2]>::with_capacity(1).capacity();
    let mut b = RingBuf::<[u64; 2]>::with_capacity(1);
    for i in 0..old_cap {
        b.push_back([i as u64, 1000 + i as u64]);
    }
    for _ in 0..old_cap / 2 {
        b.pop_front();
    }
    for i in 0..old_cap / 2 {
        b.push_back([i as u64, 2000 + i as u64]);
    }
    let len = b.len();
    let out = b.map(|x| x[0] + x[1]);
    assert_eq!(out.len(), len);
    assert_eq!(out.capacity(), old_cap * 2);
    assert_eq!(
        out.as_slice()[0],
        (old_cap / 2) as u64 + 1000 + (old_cap / 2) as u64
    );
    assert_eq!(
        out.as_slice()[len - 1],
        (old_cap / 2 - 1) as u64 + 2000 + (old_cap / 2 - 1) as u64
    );
}

#[test]
fn grow_relocation_shrinks_capacity_when_elements_fit() {
    let cap_t = RingBuf::<u64>::with_capacity(1).capacity();
    let cap_u = cap_t / 2;
    let n = cap_u / 4;
    let mut b = RingBuf::<u64>::with_capacity(1);
    for i in 0..cap_t {
        b.push_back(i as u64);
    }
    for _ in 0..cap_t - n {
        b.pop_front();
    }
    for i in 0..n {
        b.push_back(10_000 + i as u64);
    }
    // start = cap_t - n, len = 2n, so start + len > cap_t.
    let len = b.len();
    let expected: Vec<[u64; 2]> = (cap_t - n..cap_t)
        .map(|x| [x as u64, 0])
        .chain((0..n).map(|i| [10_000 + i as u64, 0]))
        .collect();
    let out = b.map(|x| [x, 0]);
    assert_eq!(out.len(), len);
    assert_eq!(out.capacity(), cap_u);
    assert_eq!(out.as_slice(), &expected[..]);
}

#[test]
fn grow_falls_back_when_elements_do_not_fit() {
    let cap_t = RingBuf::<u64>::with_capacity(1).capacity();
    let mut b = RingBuf::<u64>::with_capacity(1);
    for i in 0..cap_t {
        b.push_back(i as u64);
    }
    let len = b.len();
    let out = b.map(|x| [x, 0]);
    assert_eq!(out.len(), len);
    assert!(out.capacity() >= len); // P / 16 is only cap_t / 2
    assert_eq!(out.as_slice()[0], [0, 0]);
    assert_eq!(out.as_slice()[len - 1], [(len - 1) as u64, 0]);
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Three([u8; 3]);

#[test]
fn non_divisible_period_falls_back() {
    let mut b = RingBuf::<u32>::with_capacity(1);
    let old_cap = b.capacity();
    for i in 0..10 {
        b.push_back(i);
    }
    let out: RingBuf<Three> = b.map(|x| Three([x as u8, (x >> 8) as u8, 0xEE]));
    assert_eq!(out.len(), 10);
    assert_eq!(out.as_slice()[9], Three([9, 0, 0xEE]));
    assert!(out.capacity() >= 10);
    assert_ne!(out.capacity(), old_cap); // fallback, not P / 3
}

#[test]
fn empty_divisible_period_resizes_capacity() {
    let old_cap = RingBuf::<u64>::with_capacity(1).capacity();
    let b = RingBuf::<u64>::with_capacity(1);
    let out: RingBuf<u32> = b.map(|x| x as u32);
    assert!(out.is_empty());
    assert_eq!(out.capacity(), old_cap * 2);
}

#[test]
fn empty_non_divisible_period_falls_back_to_empty() {
    let b = RingBuf::<u64>::with_capacity(1);
    let out: RingBuf<Three> = b.map(|x| Three([x as u8, 0, 0]));
    assert!(out.is_empty());
    assert_eq!(out.capacity(), 0);
}

thread_local! {
    static S16_DROPS: Cell<usize> = const { Cell::new(0) };
    static S8_DROPS: Cell<usize> = const { Cell::new(0) };
}

struct S16([u64; 2]);

impl Drop for S16 {
    fn drop(&mut self) {
        S16_DROPS.with(|d| d.set(d.get() + 1));
    }
}

struct S8(u64);

impl Drop for S8 {
    fn drop(&mut self) {
        S8_DROPS.with(|d| d.set(d.get() + 1));
    }
}

#[test]
fn shrink_relocation_panic_drops_both_sides_once() {
    S16_DROPS.with(|d| d.set(0));
    S8_DROPS.with(|d| d.set(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(S16([i, i]));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = b.map::<S8, _>(|x| {
            if x.0[0] == 3 {
                panic!("stop");
            }
            S8(x.0[0])
        });
    }));
    assert!(result.is_err());
    // Every S16 reaches the closure: converted 0,1,2, current 3, guard suffix 4,5.
    assert_eq!(S16_DROPS.with(Cell::get), 6);
    assert_eq!(S8_DROPS.with(Cell::get), 3); // converted prefix 0,1,2
}

#[test]
fn grow_relocation_panic_drops_both_sides_once() {
    S16_DROPS.with(|d| d.set(0));
    S8_DROPS.with(|d| d.set(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(S8(i));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = b.map::<S16, _>(|x| {
            if x.0 == 3 {
                panic!("stop");
            }
            S16([x.0, 0])
        });
    }));
    assert!(result.is_err());
    // Every S8 reaches the closure: converted tail 5,4, current 3, guard prefix 0,1,2.
    assert_eq!(S8_DROPS.with(Cell::get), 6);
    assert_eq!(S16_DROPS.with(Cell::get), 2); // converted suffix 4,5
}

struct T(u8, Arc<AtomicUsize>);

impl Drop for T {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

struct U(u8, Arc<AtomicUsize>);

impl Drop for U {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn success_moves_non_copy_drop_types_once() {
    let t_drops = Arc::new(AtomicUsize::new(0));
    let u_drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..4 {
        b.push_back(T(i, t_drops.clone()));
    }
    let out = b.map(|t| U(t.0, u_drops.clone()));
    // The closure owns each T; it drops T at the end of the call.
    assert_eq!(t_drops.load(Ordering::SeqCst), 4);
    assert_eq!(u_drops.load(Ordering::SeqCst), 0);
    drop(out);
    assert_eq!(t_drops.load(Ordering::SeqCst), 4);
    assert_eq!(u_drops.load(Ordering::SeqCst), 4);
}

#[test]
fn panic_in_the_in_place_path_drops_both_sides_once() {
    let t_drops = Arc::new(AtomicUsize::new(0));
    let u_drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(T(i, t_drops.clone()));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = b.map::<U, _>(|t| {
            let i = t.0;
            if i == 3 {
                panic!("stop");
            }
            U(i, u_drops.clone())
        });
    }));
    assert!(result.is_err());
    // Every T reaches the closure: converted 0,1,2, current 3, guard suffix 4,5.
    assert_eq!(t_drops.load(Ordering::SeqCst), 6);
    assert_eq!(u_drops.load(Ordering::SeqCst), 3); // converted prefix 0,1,2
}

struct W(u8, Arc<AtomicUsize>, u64);

impl Drop for W {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn panic_in_the_allocating_path_drops_both_sides_once() {
    let t_drops = Arc::new(AtomicUsize::new(0));
    let w_drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(T(i, t_drops.clone()));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = b.map::<W, _>(|t| {
            let i = t.0;
            if i == 3 {
                panic!("stop");
            }
            W(i, w_drops.clone(), i as u64)
        });
    }));
    assert!(result.is_err());
    // Converted 0,1,2 + current 3 + source suffix 4,5 all reach the closure/drop path.
    assert_eq!(t_drops.load(Ordering::SeqCst), 6);
    assert_eq!(w_drops.load(Ordering::SeqCst), 3);
}

static ZT_DROPS: AtomicUsize = AtomicUsize::new(0);
static ZU_DROPS: AtomicUsize = AtomicUsize::new(0);

struct ZT;

impl Drop for ZT {
    fn drop(&mut self) {
        ZT_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

struct ZU;

impl Drop for ZU {
    fn drop(&mut self) {
        ZU_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn zst_maps_reuse_when_possible_and_allocate_otherwise() {
    ZT_DROPS.store(0, Ordering::SeqCst);
    ZU_DROPS.store(0, Ordering::SeqCst);
    let mut b = RingBuf::<ZT>::new();
    for _ in 0..3 {
        b.push_back(ZT);
    }
    let out = b.map(|_| ZU);
    assert_eq!(out.len(), 3);
    assert_eq!(ZT_DROPS.load(Ordering::SeqCst), 3); // closure owns each ZT
    drop(out);
    assert_eq!(ZU_DROPS.load(Ordering::SeqCst), 3);
    assert_eq!(ZT_DROPS.load(Ordering::SeqCst), 3);

    ZT_DROPS.store(0, Ordering::SeqCst);
    let mut b = RingBuf::<ZT>::new();
    for _ in 0..2 {
        b.push_back(ZT);
    }
    let out: RingBuf<u32> = b.map(|_| 7);
    assert_eq!(out.as_slice(), &[7, 7]);
    assert_eq!(ZT_DROPS.load(Ordering::SeqCst), 2);

    ZU_DROPS.store(0, Ordering::SeqCst);
    let mut b = RingBuf::<u32>::new();
    b.extend_from_slice(&[1, 2, 3]);
    let out = b.map(|_| ZU);
    assert_eq!(out.len(), 3);
    drop(out);
    assert_eq!(ZU_DROPS.load(Ordering::SeqCst), 3);
}

#[repr(align(65536))]
struct UBig([u8; 65536]);

#[test]
fn over_aligned_u_falls_back_or_panics() {
    let g = RingBuf::<[u8; 65536]>::capacity_granularity();
    let mut b = RingBuf::<[u8; 65536]>::with_capacity(1);
    b.push_back([0u8; 65536]);
    if align_of::<UBig>() > g {
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _ = b.map(UBig);
        }));
        assert!(result.is_err());
    } else {
        let out = b.map(UBig);
        assert_eq!(out.len(), 1);
    }

    let empty = RingBuf::<[u8; 65536]>::new();
    let out = empty.map(UBig);
    assert!(out.is_empty());
}
```

- [ ] **Step 2: Run to confirm failure**

```bash
cargo test --locked --test map
```

Expected: missing method.

- [ ] **Step 3: Implement `Mapping::cast` and `RingBuf::map`**

- `Mapping::cast_with_cap<U>(self, cap)`: for non-ZSTs assert `cap * size_of::<U>() == self.cap * size_of::<T>()`; if `cap == 0 || size_of::<U>() == 0`, use `NonNull::<U>::dangling()`, otherwise `NonNull::cast`; store the new `cap` and pid; move the source through `ManuallyDrop`.
- `map` computes the paths before moving `self`:
  ```rust
  let s_t = size_of::<T>();
  let s_u = size_of::<U>();
  let old_cap = self.capacity();
  let p = old_cap * s_t; // <= MAX_BYTES; zero for ZST/empty
  let same = s_t == s_u;
  let same_reuse = same
      && (old_cap == 0
          || s_t == 0
          || align_of::<U>() <= Self::capacity_granularity());
  let relocatable = !same_reuse
      && p > 0
      && s_u > 0
      && p % s_u == 0
      && p / s_u > 0
      && align_of::<U>() <= Self::capacity_granularity()
      && self.len() <= p / s_u;
  ```
- Same-size path: move the mapping out with `ManuallyDrop`; walk the live span front to back at the original `start`. The guard tracks `(u_prefix = i, hole = i, u_suffix_start = len)`; on panic it drops the `U` prefix, skips the hole, drops the `T` suffix, and unmaps. On success cast with the original capacity and preserve `start` and `len`.
- Relocation path (`shrink = s_u < s_t`, `new_cap = p / s_u`):
  - Normalize `start` to zero using the `VecDeque::make_contiguous` segmentation, so every copy stays in element indices `0..cap` of view 1 and never relies on the second-view alias:
    - unwrapped (`start + len <= cap`): `ptr::copy(base.add(start), base, len)` (one overlapping move);
    - wrapped: let `a = cap - start` (tail segment), `h = start + len - cap` (wrapped head segment), and `free = cap - len`. Then:
      - if `free >= a`, move the head to `[a, a + h)` and the tail to `[0, a)`;
      - else if `free >= h`, move the tail to `[h, h + a)`, the head to `[len, len + h)`, then the now-contiguous `[h, len + h)` down to zero;
      - else if `a > h`, move the head to `[free, free + h)`, rotate the live `[free, cap)` left by `h`, then move it down to zero;
      - else move the tail to `[h, h + a)` and rotate the live `[0, len)` right by `a`.
  - Set `start = 0`; stale source bytes are abandoned, not dropped. (A single `ptr::copy(base.add(start), base, len)` is not sufficient when the span wraps: the destination `[0, len)` aliases the source's second-view portion, and a forward memmove clobbers head elements before they are read.)
  - Move the mapping out with `ManuallyDrop`.
  - Shrink: loop `i = 0..len`; before `f` set `(u_prefix = i, hole = i, u_suffix_start = len)`; read `T` at `i * s_t`, call `f`, write `U` at `i * s_u`; after success set `u_prefix = i + 1, hole = None`.
  - Grow: loop `i = (0..len).rev()`; before `f` set `(u_prefix = 0, hole = i, u_suffix_start = i + 1)`; read `T` at `i * s_t`, call `f`, write `U` at `i * s_u`; after success set `u_suffix_start = i, hole = None`.
  - Guard drop: drop `U` regions `[0, u_prefix)` and `[u_suffix_start, len)`, skip `hole`, drop `T` regions `[u_prefix, hole)` and `(hole, u_suffix_start)`, then unmap. The in-flight `T` was moved into `f`.
  - On success, take the mapping out of the guard and disarm it (`finished = true` or `mem::forget`) before returning; otherwise the guard's `Drop` would drop the newly converted `U` values. Cast with `new_cap`, use `start = 0`, and the original `len`.
- Fallback path: `let mut out = RingBuf::<U>::with_capacity(self.len()); for value in self { out.push_back(f(value)); } out`.
- ZST paths count only.

- [ ] **Step 4: Run the task tests**

```bash
cargo test --locked --test map
cargo test --locked --doc
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src tests
git commit -m "feat: add map with in-place reuse and allocation fallback"
```

---

### Task 6: Collection traits and iterators

**Files:**
- Modify: `src/ring_buf.rs`, `src/into_iter.rs`, `src/lib.rs`
- Create: `tests/traits.rs`

**Interfaces:**
- Consumes: Tasks 1–5.
- Produces: `Default`, `Clone`, `Debug`, `PartialEq`, `Eq`, `Deref`, `DerefMut`, `Extend<T>`, `Extend<&T>` for `T: Copy`, `FromIterator<T>`, `IntoIterator` for owned/`&`/`&mut`, conditional `Send`/`Sync` for `RingBuf<T>`, `IntoIter<T>` (inherited), and `Drain<'a, T>`.

- [ ] **Step 1: Write failing trait tests**

Create `tests/traits.rs`:

```rust
use libringbuf::RingBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Item(u32);

#[test]
fn clone_debug_eq_and_default() {
    let mut b = RingBuf::new();
    b.extend([Item(1), Item(2)]);
    let c = b.clone();
    assert_eq!(c, b);
    assert_eq!(format!("{:?}", b), "[Item(1), Item(2)]");
    assert!(RingBuf::<Item>::default().is_empty());
}

#[test]
fn deref_and_deref_mut_expose_slice_methods() {
    let mut b: RingBuf<u8> = RingBuf::new();
    b.extend_from_slice(&[3, 1, 2]);
    assert!(b.contains(&2));
    b.sort();
    assert_eq!(&b[..], &[1, 2, 3]);
    b.rotate_left(1);
    assert_eq!(&b[..], &[2, 3, 1]);
    b.reverse();
    assert_eq!(&b[..], &[1, 3, 2]);
}

#[test]
fn extend_from_iterator_and_into_iter() {
    let b: RingBuf<u8> = (0..4).collect();
    assert_eq!(b.as_slice(), &[0, 1, 2, 3]);
    let mut b = b;
    let v: Vec<u8> = (&b).into_iter().copied().collect();
    assert_eq!(v, [0, 1, 2, 3]);
    for x in &mut b {
        *x += 1;
    }
    let v: Vec<u8> = b.into_iter().collect();
    assert_eq!(v, [1, 2, 3, 4]);
}

#[test]
fn fallible_mapping_via_result_collect() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1u8, 2, 3]);
    let out: Result<RingBuf<u32>, &'static str> = b
        .into_iter()
        .map(|x| if x == 2 { Err("bad") } else { Ok(x as u32) })
        .collect();
    assert!(out.is_err());

    let mut b = RingBuf::new();
    b.extend_from_slice(&[1u8, 2, 3]);
    let out: Result<RingBuf<u32>, &'static str> =
        b.into_iter().map(|x| Ok(x as u32)).collect();
    assert_eq!(out.unwrap().as_slice(), &[1, 2, 3]);
}

#[test]
fn send_sync_bounds() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RingBuf<u8>>();
    assert_send_sync::<RingBuf<Item>>();
    assert_send_sync::<libringbuf::IntoIter<u8>>();
    assert_send_sync::<libringbuf::Drain<'static, u8>>();
}
```

Add an `IntoIter` trait test (DoubleEnded/ExactSize/Fused) and an `Extend<&T>` test.

- [ ] **Step 2: Run to confirm failure**

```bash
cargo test --locked --test traits
```

Expected: missing impls.

- [ ] **Step 3: Implement the traits**

- `Default = new`.
- `Clone`: `with_capacity(self.len())` then clone-push; document allocation panic.
- `Debug`: `f.debug_list().entries(self.iter()).finish()`.
- `PartialEq`: `self.as_slice() == other.as_slice()`; `Eq`.
- `Deref`/`DerefMut` to `[T]`.
- `Extend<T>`: reserve lower bound, push; `Extend<&T> where T: Copy`; `FromIterator<T>`.
- `IntoIterator` for `RingBuf<T>`, `&RingBuf<T>`, `&mut RingBuf<T>`.
- `unsafe impl<T: Send> Send`, `unsafe impl<T: Sync> Sync` for `RingBuf<T>`, with SAFETY comments citing mapping ownership and `&mut` mutation.
- `unsafe impl<T: Send> Send for Drain<'_, T>` and `unsafe impl<T: Sync> Sync for Drain<'_, T>`, with SAFETY comments: the raw pointer is into the ring `Drain` exclusively borrows, and the bounds match `RingBuf<T>`.
- `IntoIter<T>`: keep `Iterator`, `DoubleEndedIterator`, `ExactSizeIterator`, `FusedIterator`; it inherits `Send`/`Sync` from `RingBuf<T>`.

- [ ] **Step 4: Run the task tests**

```bash
cargo test --locked --test traits --test model --lib
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src tests
git commit -m "feat: add collection trait impls and generic iterators"
```

---

### Task 7: Optional `bytes` integration

**Files:**
- Modify: `Cargo.toml`, `src/lib.rs`, `src/buf.rs`
- Modify: `benches/ring_buf.rs`, `tests/model.rs` if they still import `bytes`

**Interfaces:**
- Consumes: Tasks 1–6.
- Produces: feature `bytes = ["dep:bytes"]`, `#[cfg(feature = "bytes")]` `Buf`/`BufMut` for `RingBuf<u8>`.

- [ ] **Step 1: Make the dependency and module gated**

`Cargo.toml`:

```toml
[features]
default = []
bytes = ["dep:bytes"]

[dependencies]
bytes = { version = "1.12", optional = true, default-features = false }

[[bench]]
name = "ring_buf"
harness = false
required-features = ["bytes"]
```

`src/lib.rs`: `#[cfg(feature = "bytes")] mod buf;`. `src/buf.rs`: gate the whole module's tests with `#[cfg(feature = "bytes")]` (the module itself is only compiled under the feature).

- [ ] **Step 2: Add a feature-off test**

Add a test (or a `cargo check` step) that proves the core builds without the feature. In `tests/traits.rs`, avoid importing `bytes`; keep all core tests feature-independent.

- [ ] **Step 3: Run the feature matrix**

```bash
cargo test --locked --no-default-features
cargo test --locked --features bytes
```

Expected: both pass; `cargo test --locked --no-default-features --all-targets` does not compile the bench (required-features) and does not reference `bytes` from tests.

- [ ] **Step 4: Commit**

```bash
git add Cargo.toml src tests benches
git commit -m "feat: make bytes integration optional"
```

---

### Task 8: Optional `serde` support

**Files:**
- Modify: `Cargo.toml`, `src/lib.rs`
- Create: `src/serde_impl.rs`, `tests/serde.rs`

**Interfaces:**
- Consumes: `RingBuf<T>` + `try_push_back`.
- Produces: feature `serde = ["dep:serde"]`; `Serialize` for `T: Serialize`; `Deserialize<'de>` for `T: Deserialize<'de>`.

- [ ] **Step 1: Write failing serde tests**

Create `tests/serde.rs` gated with `#![cfg(feature = "serde")]`:

```rust
use libringbuf::RingBuf;

#[test]
fn json_round_trips_u8_and_structs() {
    let mut b = RingBuf::<u8>::new();
    b.extend_from_slice(&[1, 2, 3]);
    let json = serde_json::to_string(&b).unwrap();
    assert_eq!(json, "[1,2,3]");
    let back: RingBuf<u8> = serde_json::from_str(&json).unwrap();
    assert_eq!(back.as_slice(), &[1, 2, 3]);

    let z: RingBuf<()> = serde_json::from_str("[]").unwrap();
    assert!(z.is_empty());
    assert_eq!(serde_json::to_string(&z).unwrap(), "[]");
}

#[test]
fn deserialization_maps_input_errors_to_the_error_type() {
    let err = serde_json::from_str::<RingBuf<u8>>("[1, \"x\"]").unwrap_err();
    assert!(!err.to_string().is_empty());
}
```

- [ ] **Step 2: Run to confirm failure**

```bash
cargo test --locked --features serde --test serde
```

Expected: feature/dep missing.

- [ ] **Step 3: Implement serialization**

`Cargo.toml`:

```toml
[features]
serde = ["dep:serde"]

[dependencies]
serde = { version = "1.0", optional = true, default-features = false }

[dev-dependencies]
serde_json = "1"
```

`src/serde_impl.rs`:

- `Serialize`: `serialize_seq(Some(self.len()))`, then `serialize_element` for each element.
- `Deserialize`: `Visitor` with `visit_seq`; clamp `seq.size_hint()` to 4096 elements and best-effort `try_reserve`; insert each element with `try_push_back` and map `TryReserveError` through `E::custom`.
- `lib.rs`: `#[cfg(feature = "serde")] mod serde_impl;`.

- [ ] **Step 4: Run the task tests**

```bash
cargo test --locked --features serde --test serde
cargo check --locked --no-default-features --features serde
```

Expected: PASS (no_std check must not pull `alloc`).

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml src tests
git commit -m "feat: add optional serde support"
```

---

### Task 9: Benchmarks and performance verification

**Files:**
- Modify: `benches/ring_buf.rs`
- Modify: `src/ring_buf.rs` (performance fix found by this task; see Step 1)
- Modify: `tests/drop.rs` / `tests/surface.rs` only if a focused regression test is needed

**Interfaces:**
- Consumes: Tasks 1–8.
- Produces: generic benchmarks, an optimized `extend_from_slice`, and a recorded comparison against `pre-generic`.

- [ ] **Step 1: Update the benchmark suite**

- Replace `ByteRingBuf` with `RingBuf<u8>`.
- Keep the existing byte groups (`fill_drain`, `wrapped_scan`, `push_pop`, `growth`) and the `VecDeque`/`BytesMut` comparisons.
- Add a `generic_struct` group using a `#[repr(C)] struct Item([u8; 24]);` (or similar) with `push_back`/`pop_front` and `as_slice` checksum, compared against `VecDeque<Item>`.
- Ensure the bench compiles only with `--features bytes` via `required-features`.
- If the u8 append (`wrapped_scan_comparison/ring_buf`) regresses by more than 5%, optimize `extend_from_slice` in `src/ring_buf.rs`: reserve once, write clones into the pre-reserved spare region through a raw pointer, and increment `len` only after each successful clone so a panicking clone leaves the written prefix live. Do not hold a `spare_capacity_mut` borrow while mutating `len`; keep ZST and non-Copy behavior sound. Re-benchmark before committing. Do not change the public `T: Clone` bound without a controller ruling.

- [ ] **Step 2: Run the comparison**

```bash
cargo bench --locked --features bytes --bench ring_buf -- --quick --baseline pre-generic
```

Expected: the u8 groups are within noise (use 5% as the investigation threshold); any larger regression is a bug to investigate before continuing. The generic struct group has no `pre-generic` baseline; record its numbers.

- [ ] **Step 3: Verify the branchless `as_slice`**

Emit assembly and inspect `RingBuf::<u8>::as_slice` (or an `#[inline(never)]` wrapper if it is inlined):

```bash
cargo rustc --locked --release --lib -- --emit asm
grep -n -A12 "as_slice" target/release/deps/*.s | head -60
```

Expected: no conditional jump in the slice construction; the pointer arithmetic is a single `lea`/`add` (plus the returned length). If the compiler keeps a branch, remove the source-level `if len == 0` from `as_slice` and re-check.

- [ ] **Step 4: Commit**

```bash
git add benches
git commit -m "perf: add generic benchmarks and verify u8 parity"
```

---

### Task 10: End-user README, docs, and CI

**Files:**
- Rewrite: `README.md`
- Modify: `docs/superpowers/specs/2026-10-23-mirrored-ring-buffer-design.md` (superseded banner)
- Modify: `.github/workflows/ci.yml`
- Modify: `Cargo.toml`, `src/ring_buf.rs` (docs.rs metadata and the pre-existing
  broken `set_len`/`Vec::set_len` intra-doc links, so `-D warnings` docs pass)

**Interfaces:**
- Consumes: all public API.
- Produces: user documentation whose doctests pass under default and all features; CI covering the feature matrix.

- [ ] **Step 1: Rewrite `README.md` for end users**

Use the structure in spec §19:

1. Title, one-sentence pitch, badges (crates.io/docs.rs/CI; omit any badge whose workflow is not real).
2. Short "Why": mirrored mapping gives one contiguous readable slice and one contiguous spare slice; no copy-to-front.
3. Install and feature flags (`bytes`, `serde`, default-off).
4. Generic quick-start example that compiles with default features.
5. Byte I/O example using `Buf`/`BufMut`, with hidden `#[cfg(feature = "bytes")]` doctest lines so it compiles both with and without the feature.
6. `map` example (same-size reuse; iterator/`Result` collect for fallible mapping).
7. Short API highlights and a pointer to docs.rs/rustdoc for the full surface.
8. User-facing constraints: capacity in elements/granularity rounding, alignment, ZST capacity, fork unsupported, no concurrent use.
9. Platform support, MSRV 1.85, license (MIT OR Apache-2.0), design-spec link.

Remove owner notes, internal proofs, and implementation minutiae from the README; they stay in the spec. Keep the README as the crate-level docs (`#![doc = include_str!("../README.md")]`), so examples must compile.

- [ ] **Step 2: Mark the old spec superseded**

At the top of `docs/superpowers/specs/2026-10-23-mirrored-ring-buffer-design.md`, add a status banner pointing at the 2026-10-24 design, and annotate the generic non-goal / byte-only API / zero-init-as-valid-`T` sections as superseded.

- [ ] **Step 3: Update CI**

In `.github/workflows/ci.yml`:

- Run `cargo fmt --all -- --check`.
- Run `cargo clippy --locked --all-targets --all-features -- -D warnings`.
- Run tests for `--no-default-features`, `--features bytes`, `--features serde`, and `--all-features` (separate steps so failures are attributable).
- Add `cargo check --locked --no-default-features --features serde` for the no-`alloc`/no-`std` serde proof (do not use `cargo test` for that proof; the `serde_json` dev-dependency unifies `std`).
- Keep `cargo test --doc` for default and `--all-features`.
- Keep the MSRV job, adding at least `cargo test --locked --lib --no-default-features` and a `--features bytes,serde` library check if `serde_json` supports 1.85.
- Keep the Docker/valgrind, cross-target, and docs jobs; update any bench command to include `--features bytes`.
- Add `[package.metadata.docs.rs] all-features = true` in `Cargo.toml`.

- [ ] **Step 4: Verify docs and doctests**

```bash
RUSTDOCFLAGS="-D warnings" cargo test --locked --doc
RUSTDOCFLAGS="-D warnings" cargo test --locked --doc --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --all-features
```

Expected: all pass. Fix the pre-existing broken `set_len`/`Vec::set_len` intra-doc
links in `src/ring_buf.rs` (use plain code text where no resolvable link exists).

- [ ] **Step 5: Commit**

```bash
git add README.md docs .github Cargo.toml
git commit -m "docs: rewrite README for end users and update CI"
```

---

### Task 11: Final verification

**Files:**
- Any files needed for fixes.

**Interfaces:**
- Consumes: the whole branch.
- Produces: a green, reviewed branch.

- [ ] **Step 1: Run formatting and clippy**

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
```

Expected: no diffs, no warnings.

- [ ] **Step 2: Run the full test matrix**

```bash
cargo test --locked --no-default-features
cargo test --locked --features bytes
cargo test --locked --features serde
cargo test --locked --all-features
cargo test --locked --doc
cargo test --locked --doc --all-features
```

Expected: all pass.

- [ ] **Step 3: Run the MSRV check**

```bash
cargo +1.85 test --locked --lib --no-default-features
cargo +1.85 test --locked --lib --features bytes
cargo +1.85 test --locked --lib --features serde
```

Expected: all pass. If a dev-dependency (not the library) fails on 1.85, fall back to `cargo +1.85 build --lib` with the feature and note the excluded dev-dependency in CI.

- [ ] **Step 4: Re-run the performance comparison and layout checks**

```bash
cargo bench --locked --features bytes --bench ring_buf -- --quick --baseline pre-generic
cargo test --locked --test size --release
```

Expected: u8 within 5% of `pre-generic`; four-word layout for every tested `T`.

- [ ] **Step 5: Check for stale API names**

```bash
grep -rn "ByteRingBuf\|\.writable()\|\.commit(\|\.consume(" src tests benches README.md
```

Expected: no hits outside the design doc's historical notes (the old spec may mention them in the superseded section). Fix any stale usage.

- [ ] **Step 6: Commit any final fixes**

```bash
git add -A
git commit -m "chore: final verification fixes"
```

If there are no changes, skip the commit.

---

## Self-Review

- **Spec coverage:** storage/geometry/ZST (Task 1), Vec/VecDeque surface (Task 2), drain (Task 3), retain (Task 4), map (Task 5), traits (Task 6), bytes/serde features (Tasks 7–8), perf (Task 9), README/spec/CI (Task 10), final checks (Task 11).
- **Step scan:** each step names a file, signature, or assertion; no "handle edge cases" placeholders. The intentionally open items are the implementation details listed in spec §20.
- **Type consistency:** `RingBuf<T>`, `Drain<'a, T>`, `IntoIter<T>`, `Mapping<T>`, `map<U, F>`, and `set_len` are used consistently across tasks.
- **Review Focus:** odd sizes/alignment (Tasks 1, 5), non-`Copy` drops (Tasks 1–5), wrapped rings (Tasks 2–5), ZSTs (Tasks 1, 3, 5), feature-off docs/builds (Tasks 7–8, 10).
