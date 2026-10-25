# RingBuf API Cleanup Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Finish `libringbuf`'s public surface: add the missing front-side partner methods, add optional zeroize support, remove the debug fork syscall from accessors, reduce avoidable unsafe code, hide internal capacity details, and rewrite the user-facing docs without exposing implementation details.

**Architecture:** Keep the mirrored mapping and four-word `RingBuf<T>` layout. Add front-side methods next to their back-side counterparts, reuse existing safe internals (`drain`, `resize*`, `push_front`, `pop_back`) where they preserve behavior, and reserve raw pointer work for generic element moves that safe code cannot express efficiently. The `zeroize` feature is a separate module behind an optional dependency. The `map` fallback optimization is kept only if it measures faster.

**Tech Stack:** Rust 2024, `#![no_std]` core, `libc`/`windows-sys` platform backends, optional `bytes`/`serde`/`zeroize`, `cargo test`, `cargo clippy`, `cargo doc`, Criterion benchmarks.

**Spec:** [docs/superpowers/specs/2026-10-25-ringbuf-api-cleanup-design.md](../specs/2026-10-25-ringbuf-api-cleanup-design.md)

## Global Constraints

- Rust edition 2024, stable, MSRV 1.85 (`rust-version = "1.85"`).
- `#![no_std]` core; `zeroize` must build with `default-features = false`.
- `bytes`, `serde`, and `zeroize` are optional and default-off.
- `RingBuf<T>` must be four machine words in every build after the pid field is removed.
- `capacity_granularity` stays callable for tests and benches but becomes `#[doc(hidden)]` and is not mentioned in the README.
- Every remaining `unsafe` block keeps a `// SAFETY:` justification.
- Public docs state behavior, panics, safety, complexity, and observable capacity guarantees; not `start`/`len`, mapping reuse, rounding, debug/release differences, or pid checks.
- The README does not describe backends, architecture-specific behavior, or the `aarch64`/32-bit testing status.
- `map`'s fallback optimization stays only if the benchmark improves; otherwise restore the simpler loop.

## Review Focus

These are the input classes and failure modes most likely to bite a user that the spec implies but does not spell out as tests. Each is pinned by a test in the task named below.

1. **Using a buffer after `fork`:** no runtime check remains, so the docs must say the buffer is created and used in one process and no test may imply cross-process safety. Pinned in Tasks 11 and 12.
2. **Zeroizing stale bytes beyond `len`:** live elements alone are not enough; the whole backing store, including spare capacity and old popped/truncated bytes, must be wiped. Pinned in Task 8.
3. **Front operations on a wrapped buffer:** `truncate_front`, `prepend`, `split_off_front`, and `resize_front*` must preserve logical order across the mirror seam. Pinned in Tasks 3–6.
4. **Zero-sized elements:** the new operations must update counts without touching memory, and must not panic for inhabited zero-sized types. Pinned in Tasks 3–6 and 8.
5. **Panics from `Clone` or generators during front growth:** the buffer must remain valid and no element may be dropped twice. Pinned in Tasks 4 and 6.

---

### Task 1: Remove the debug fork guard and pid layout

**Files:**
- Modify: `src/mapping.rs`
- Modify: `src/ring_buf.rs`
- Modify: `src/drain.rs`
- Modify: `src/os/mod.rs`
- Modify: `src/os/unix/mod.rs`
- Modify: `src/os/windows.rs`
- Modify: `Cargo.toml`
- Test: `tests/size.rs`

**Interfaces:**
- Consumes: none.
- Produces: `RingBuf<T>` is four words in all builds; no `Mapping::assert_process` or pid field exists.

- [ ] **Step 1: Replace the layout test with a four-word assertion**

Replace the contents of `tests/size.rs` with:

```rust
//! Layout checks for the public container.

use core::mem::size_of;
use libringbuf::RingBuf;

#[test]
fn layout_is_four_words_for_every_t() {
    const W: usize = size_of::<usize>();
    assert_eq!(size_of::<RingBuf<u8>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<u64>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<[u8; 24]>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<()>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<[u8; 65536]>>(), 4 * W);
}
```

- [ ] **Step 2: Run the layout test to verify it fails in debug**

Run: `cargo test --locked --test size`

Expected: FAIL. The debug build currently adds the pid word, so the left side is five words and the assertion reports a difference such as `left: 40, right: 32`.

- [ ] **Step 3: Remove the pid field, the checks, and the pid tests**

In `src/mapping.rs`:

- Remove the `#[cfg(debug_assertions)] pid: u32` field from `Mapping<T>`.
- Remove the `pid` initialization in `empty`, `new`, and `cast_with_cap`.
- Remove `assert_process`, `poison_pid_for_test`, `restore_pid_for_test`, and the two pid unit tests.
- Remove the now-unused `crate::os::current_pid` import.

In `src/ring_buf.rs`:

- Remove every `self.assert_process()` and `other.assert_process()` call.
- Remove the private `assert_process` method.
- Remove the `self.assert_process()` call in `Drop for RingBuf<T>`.
- Delete the unit tests `debug_pid_misuse_panics`, `dropping_a_poisoned_nonempty_buffer_panics`, and `dropping_a_poisoned_drain_panics`.

In `src/drain.rs`:

- Remove the `self._buf.assert_process()` call in `Drop for Drain`.
- Keep `_buf`; it preserves the exclusive borrow.

In `src/os/mod.rs`:

- Re-export only `granularity`, `map`, and `unmap` for both platforms.
- Remove the `current_pid` re-export and the `#[allow(unused_imports)]` comments.

In `src/os/windows.rs`:

- Remove `current_pid`, its `GetCurrentProcessId` import, and its doc comment.

In `src/os/unix/mod.rs`:

- Keep `current_pid`; the macOS/BSD `shm` backend uses it for names.
- Update its comment to say it is only for shared-memory naming and may be dead on Linux release builds.

In `Cargo.toml`:

- Remove `"Win32_System_Threading"` from the `windows-sys` feature list if `GetCurrentProcessId` was its only user.

- [ ] **Step 4: Run the layout and full test suite**

Run: `cargo test --locked --test size`

Expected: PASS, four words in debug and release.

Run: `cargo test --locked --all-features`

Expected: PASS, with the three pid tests gone.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml src/mapping.rs src/ring_buf.rs src/drain.rs src/os/mod.rs src/os/unix/mod.rs src/os/windows.rs tests/size.rs
git commit -m "refactor: remove the debug fork pid guard"
```

---

### Task 2: Hide `capacity_granularity` and reword the alignment error

**Files:**
- Modify: `src/ring_buf.rs` (the `capacity_granularity` method around lines 130–146)
- Modify: `src/error.rs` (the `UnsupportedElement` display arm and its test)
- Test: the unit test in `src/error.rs`

**Interfaces:**
- Consumes: none.
- Produces: `pub fn capacity_granularity() -> usize` remains callable, now annotated `#[doc(hidden)]`; `TryReserveError`'s unsupported-element text no longer says "granularity".

- [ ] **Step 1: Change the error-message test to the new wording**

In `src/error.rs`, update `display_unsupported_element` to expect:

```rust
assert_eq!(
    std::format!("{e}"),
    "element type alignment is not supported for a ring buffer"
);
```

- [ ] **Step 2: Run the error test to verify it fails**

Run: `cargo test --locked --lib display_unsupported_element`

Expected: FAIL; the current message still contains "platform's mapping granularity".

- [ ] **Step 3: Hide the method and update the message**

In `src/ring_buf.rs`:

- Add `#[doc(hidden)]` above `pub fn capacity_granularity()`.
- Replace its long public doc comment with a short internal note that it exists for the test/benchmark suites and is not part of the documented API.

In `src/error.rs`:

- Change the `TryReserveErrorKind::UnsupportedElement` display arm to `"element type alignment is not supported for a ring buffer"`.

- [ ] **Step 4: Run the test and check the rendered docs**

Run: `cargo test --locked --lib display_unsupported_element`

Expected: PASS.

Run: `RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps`

Expected: PASS.

Run: `! grep -q 'capacity_granularity' target/doc/libringbuf/struct.RingBuf.html`

Expected: exit code 0 (the hidden method is absent from the rendered struct page).

- [ ] **Step 5: Commit**

```bash
git add src/ring_buf.rs src/error.rs
git commit -m "docs: hide capacity granularity and clarify alignment errors"
```

---

### Task 3: Add `truncate_front`

**Files:**
- Modify: `src/ring_buf.rs` (immediately after `truncate`, around line 585)
- Test: `tests/surface.rs`
- Test: `tests/drop.rs`
- Test: `tests/zst.rs`

**Interfaces:**
- Consumes: `RingBuf::drain`, `RingBuf::len`, `RingBuf::capacity_granularity` (hidden, test use only).
- Produces: `pub fn truncate_front(&mut self, len: usize)`.

- [ ] **Step 1: Write the failing tests**

Add to `tests/surface.rs`:

```rust
#[test]
fn truncate_front_keeps_the_last_elements_in_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1u8, 2, 3, 4, 5]);
    b.truncate_front(2);
    assert_eq!(b.as_slice(), &[4, 5]);
    b.truncate_front(10);
    assert_eq!(b.as_slice(), &[4, 5]);
    b.truncate_front(0);
    assert!(b.is_empty());
}

#[test]
fn truncate_front_handles_a_wrapped_buffer() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::<u8>::with_capacity(2 * g);
    let cap = b.capacity();
    b.extend_from_slice(&vec![7u8; cap]);
    b.drain(..cap / 2).for_each(drop);
    b.push_back(9);
    b.truncate_front(3);
    assert_eq!(b.as_slice(), &[7, 7, 9]);
}
```

Add to `tests/drop.rs`:

```rust
#[test]
fn truncate_front_drops_the_prefix_exactly_once() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..4 {
        b.push_back(D(i, n.clone()));
    }
    b.truncate_front(1);
    assert_eq!(n.load(Ordering::SeqCst), 3);
    assert_eq!(b.len(), 1);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 4);
}
```

Add to `tests/zst.rs`:

```rust
#[test]
fn zst_truncate_front_updates_the_count() {
    let mut b = RingBuf::<Zst>::new();
    // SAFETY: `5` is at most `usize::MAX`, and `Zst` is inhabited.
    unsafe { b.set_len(5) };
    b.truncate_front(2);
    assert_eq!(b.len(), 2);
    drop(b);
    assert_eq!(drops(), 5);
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --locked --test surface --test drop --test zst`

Expected: FAIL to compile with "no method named `truncate_front`".

- [ ] **Step 3: Implement `truncate_front`**

Add immediately after `truncate`:

```rust
/// Keeps the last `len` readable elements, dropping the rest.
///
/// Does nothing if `len` is greater than or equal to the current
/// [`len`](Self::len). This is the front-side counterpart of
/// [`truncate`](Self::truncate).
pub fn truncate_front(&mut self, len: usize) {
    if len >= self.len {
        return;
    }
    let remove = self.len - len;
    drop(self.drain(..remove));
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --locked --test surface --test drop --test zst`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/ring_buf.rs tests/surface.rs tests/drop.rs tests/zst.rs
git commit -m "feat: add truncate_front"
```

---

### Task 4: Add `prepend` and `prepend_from_slice`

**Files:**
- Modify: `src/ring_buf.rs` (after `extend_from_slice`, around line 925, and after `append`, around line 1096)
- Test: `tests/surface.rs`
- Test: `tests/drop.rs`
- Test: `tests/zst.rs`
- Test: `tests/traits.rs`

**Interfaces:**
- Consumes: `push_front`, `pop_back`, `reserve`, `len`.
- Produces:
  - `pub fn prepend(&mut self, other: &mut Self)`
  - `pub fn prepend_from_slice(&mut self, src: &[T]) where T: Clone`

- [ ] **Step 1: Write the failing tests**

Add to `tests/surface.rs`:

```rust
#[test]
fn prepend_moves_other_to_the_front_and_empties_it() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[3u8, 4]);
    let mut other = RingBuf::new();
    other.extend_from_slice(&[1u8, 2]);
    let other_capacity = other.capacity();

    b.prepend(&mut other);

    assert_eq!(b.as_slice(), &[1, 2, 3, 4]);
    assert!(other.is_empty());
    assert_eq!(other.capacity(), other_capacity);
}

#[test]
fn prepend_from_slice_keeps_source_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[3u8, 4]);
    b.prepend_from_slice(&[1, 2]);
    assert_eq!(b.as_slice(), &[1, 2, 3, 4]);
    b.prepend_from_slice(&[]);
    assert_eq!(b.as_slice(), &[1, 2, 3, 4]);
}

#[test]
fn prepend_handles_a_wrapped_receiver_and_source() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::<u8>::with_capacity(2 * g);
    let cap = b.capacity();
    b.extend_from_slice(&vec![3u8; cap]);
    b.drain(..cap / 2).for_each(drop);
    b.push_back(4);

    let mut other = RingBuf::<u8>::with_capacity(2 * g);
    other.extend_from_slice(&vec![1u8; cap / 2]);
    other.drain(..cap / 4).for_each(drop);
    other.push_back(2);

    let mut expected = other.as_slice().to_vec();
    expected.extend_from_slice(b.as_slice());

    b.prepend(&mut other);
    assert_eq!(b.as_slice(), &expected[..]);
}
```

Add to `tests/drop.rs`:

```rust
#[test]
fn prepend_moves_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    b.push_back(D(3, n.clone()));
    let mut other = RingBuf::new();
    other.push_back(D(1, n.clone()));
    other.push_back(D(2, n.clone()));
    b.prepend(&mut other);
    assert_eq!(n.load(Ordering::SeqCst), 0);
    assert!(other.is_empty());
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 3);
}
```

Add to `tests/zst.rs`:

```rust
#[test]
fn zst_prepend_updates_counts() {
    let mut b = RingBuf::<Zst>::new();
    let mut other = RingBuf::<Zst>::new();
    other.push_back(Zst);
    other.push_back(Zst);
    b.push_back(Zst);
    b.prepend(&mut other);
    assert_eq!((b.len(), other.len()), (3, 0));
    b.prepend_from_slice(&[Zst, Zst]);
    assert_eq!(b.len(), 5);
    drop(b);
    assert_eq!(drops(), 5);
}
```

Add to `tests/traits.rs` (the file already defines `PanicOnClone`):

```rust
#[test]
fn prepend_from_slice_clone_panic_keeps_a_valid_buffer() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let drops = Arc::new(AtomicUsize::new(0));
    let clones = Arc::new(AtomicUsize::new(0));
    let make = |value: u32| PanicOnClone {
        value,
        drops: Arc::clone(&drops),
        clones: Arc::clone(&clones),
    };

    let mut b = RingBuf::new();
    b.push_back(make(9));
    let src = [make(1), make(2), make(3)];
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        b.prepend_from_slice(&src);
    }));
    assert!(result.is_err());
    // The buffer stays valid; the exact number of prepended elements is not
    // part of the contract.
    assert!(b.len() >= 1);
    assert_eq!(b.back().map(|item| item.value), Some(9));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --locked --test surface --test drop --test zst --test traits`

Expected: FAIL to compile with "no method named `prepend`" and "no method named `prepend_from_slice`".

- [ ] **Step 3: Implement `prepend`**

Reserve room for `other.len()` first. For a zero-sized `T`, check `len + count` once and then move the count into `self` without touching memory. Otherwise loop `other.pop_back()` into `self.push_front(value)`.

- [ ] **Step 4: Implement `prepend_from_slice`**

Return early on an empty `src`, precheck `len + src.len()` for a zero-sized `T`, reserve room, then iterate `src.iter().rev()` and `push_front(item.clone())`.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test --locked --test surface --test drop --test zst --test traits`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/ring_buf.rs tests/surface.rs tests/drop.rs tests/zst.rs tests/traits.rs
git commit -m "feat: add prepend and prepend_from_slice"
```

---

### Task 5: Add `split_off_front`

**Files:**
- Modify: `src/ring_buf.rs` (immediately after `split_off`, around line 1039)
- Test: `tests/surface.rs`
- Test: `tests/drop.rs`
- Test: `tests/zst.rs`

**Interfaces:**
- Consumes: `Self::with_capacity`, `mapping.as_ptr()`, `capacity`, `start`, `len`.
- Produces: `pub fn split_off_front(&mut self, at: usize) -> Self`.

- [ ] **Step 1: Write the failing tests**

Add to `tests/surface.rs`:

```rust
#[test]
fn split_off_front_returns_the_prefix_and_keeps_the_tail() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[0u8, 1, 2, 3, 4]);
    let head = b.split_off_front(2);
    assert_eq!(head.as_slice(), &[0, 1]);
    assert_eq!(b.as_slice(), &[2, 3, 4]);
    assert!(head.capacity() >= head.len());
}

#[test]
fn split_off_front_handles_empty_and_full_splits() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1u8, 2, 3]);
    let empty = b.split_off_front(0);
    assert!(empty.is_empty());
    assert_eq!(b.as_slice(), &[1, 2, 3]);

    let all = b.split_off_front(3);
    assert_eq!(all.as_slice(), &[1, 2, 3]);
    assert!(b.is_empty());
}

#[test]
fn split_off_front_handles_a_wrapped_buffer() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::<u8>::with_capacity(2 * g);
    let cap = b.capacity();
    b.extend_from_slice(&vec![5u8; cap]);
    b.drain(..cap / 2).for_each(drop);
    b.push_back(6);
    let expected: Vec<u8> = b.as_slice().to_vec();
    let head = b.split_off_front(3);
    assert_eq!(head.as_slice(), &expected[..3]);
    assert_eq!(b.as_slice(), &expected[3..]);
}

#[test]
fn split_off_front_past_len_panics_without_mutating() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1u8, 2, 3]);
    let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.split_off_front(4)));
    assert!(got.is_err());
    assert_eq!(b.as_slice(), &[1, 2, 3]);
}
```

Add to `tests/drop.rs`:

```rust
#[test]
fn split_off_front_moves_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(D(i, n.clone()));
    }
    let head = b.split_off_front(2);
    assert_eq!((head.len(), b.len()), (2, 4));
    assert_eq!(n.load(Ordering::SeqCst), 0);
    drop(head);
    assert_eq!(n.load(Ordering::SeqCst), 2);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 6);
}
```

Add to `tests/zst.rs`:

```rust
#[test]
fn zst_split_off_front_updates_counts() {
    let mut b = RingBuf::<Zst>::new();
    // SAFETY: `5` is at most `usize::MAX`, and `Zst` is inhabited.
    unsafe { b.set_len(5) };
    let head = b.split_off_front(2);
    assert_eq!((head.len(), b.len()), (2, 3));
    drop(head);
    drop(b);
    assert_eq!(drops(), 5);
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --locked --test surface --test drop --test zst`

Expected: FAIL to compile with "no method named `split_off_front`".

- [ ] **Step 3: Implement `split_off_front`**

Allocate `Self::with_capacity(at)` before mutating. For a non-zero-sized `T`, copy the first `at` elements from the current `start` into the new buffer's base with `ptr::copy_nonoverlapping`; the source span may cross the mirror seam. Then advance `self.start` by `at` (subtracting `capacity` when it wraps), subtract `at` from `self.len`, reset `start` to zero if the buffer becomes empty, set `head.len = at`, and run the debug invariant checks on both. For a zero-sized `T`, only update the counts. Panic on `at > len` before allocating.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --locked --test surface --test drop --test zst`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/ring_buf.rs tests/surface.rs tests/drop.rs tests/zst.rs
git commit -m "feat: add split_off_front"
```

---

### Task 6: Add `resize_front` and `resize_front_with`

**Files:**
- Modify: `src/ring_buf.rs` (immediately after `resize_with`, around line 988)
- Test: `tests/surface.rs`
- Test: `tests/traits.rs`
- Test: `tests/zst.rs`

**Interfaces:**
- Consumes: `resize`, `resize_with`, `truncate_front`, `start`, `len`, `capacity`.
- Produces:
  - `pub fn resize_front(&mut self, new_len: usize, value: T) where T: Clone`
  - `pub fn resize_front_with<F>(&mut self, new_len: usize, f: F) where F: FnMut() -> T`

- [ ] **Step 1: Write the failing tests**

Add to `tests/surface.rs`:

```rust
#[test]
fn resize_front_grows_and_shrinks_at_the_front() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[3u8, 4]);
    b.resize_front(4, 9);
    assert_eq!(b.as_slice(), &[9, 9, 3, 4]);
    b.resize_front(6, 8);
    assert_eq!(b.as_slice(), &[8, 8, 9, 9, 3, 4]);
    b.resize_front(2, 0);
    assert_eq!(b.as_slice(), &[3, 4]);
}

#[test]
fn resize_front_with_calls_the_generator_in_front_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[3u8, 4]);
    let mut next = 0u8;
    b.resize_front_with(4, || {
        next += 1;
        next
    });
    assert_eq!(b.as_slice(), &[1, 2, 3, 4]);
}
```

Add to `tests/zst.rs`:

```rust
#[test]
fn resize_front_handles_a_wrapped_buffer() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::<u8>::with_capacity(2 * g);
    let cap = b.capacity();
    b.extend_from_slice(&vec![3u8; cap]);
    b.drain(..cap / 2).for_each(drop);
    b.push_back(4);

    b.resize_front(cap / 2 + 3, 9);
    assert_eq!(&b.as_slice()[..3], &[9, 9, 3]);
    assert_eq!(b.back(), Some(&4));
}

#[test]
fn zst_resize_front_updates_the_count() {
    let mut b = RingBuf::<Zst>::new();
    b.push_back(Zst);
    b.resize_front(4, Zst);
    assert_eq!(b.len(), 4);
    b.resize_front_with(2, || Zst);
    assert_eq!(b.len(), 2);
    drop(b);
    assert_eq!(drops(), 4);
}
```

Add to `tests/traits.rs` (uses the existing `PanicOnClone`):

```rust
#[test]
fn resize_front_clone_panic_keeps_a_valid_buffer() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let drops = Arc::new(AtomicUsize::new(0));
    let clones = Arc::new(AtomicUsize::new(0));
    let make = |value: u32| PanicOnClone {
        value,
        drops: Arc::clone(&drops),
        clones: Arc::clone(&clones),
    };

    let mut b = RingBuf::new();
    b.push_back(make(7));
    let value = make(1);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        b.resize_front(4, value);
    }));
    assert!(result.is_err());
    // The buffer remains valid; partial placement is not promised.
    assert!(b.len() >= 1);
    assert_eq!(b.front().map(|item| item.value), Some(7));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --locked --test surface --test traits --test zst`

Expected: FAIL to compile with "no method named `resize_front`".

- [ ] **Step 3: Implement `resize_front_with` with direct front writes**

Do **not** implement this as "resize\* then move the appended block with one
`ptr::copy`". The appended block can alias the destination through the mirror
when it crosses the seam and the remaining spare capacity is smaller than
`k`; that move duplicates and loses elements. Reserve room first, then write
each new value directly into the free slots immediately before the old front,
which are guaranteed free because `len + k <= capacity`.

- If `new_len <= self.len`, call `self.truncate_front(new_len)` and return.
- For a zero-sized `T`, precheck `self.len + additional` and call
  `self.push_front(f())` once per new element.
- Otherwise `self.reserve(additional)`, compute
  `new_start = (start + cap - additional) % cap`, and write `f()` into
  `base.add(new_start + index)` for `index in 0..additional`.
- Use a drop guard that removes the written prefix if `f` panics; disarm it on
  success, then set `self.start = new_start` and `self.len = new_len`.

- [ ] **Step 4: Implement `resize_front` via `resize_front_with`**

Call `self.resize_front_with(new_len, ...)` with a closure that clones `value`
for the first `additional - 1` calls and moves it on the last call. This keeps
the "owned value fills the slot next to the old front" convention and the
`additional - 1` clone count.

- [ ] **Step 5: Add the seam-crossing and near-full regressions**

Add `tests/resize_front.rs` covering: a near-full wrapped case where the
appended block starts at the mirror seam and its alias would overlap the
destination; a destination-seam-crossing case with `0 < start < additional`; a
reallocation case; distinct tracked clones for `resize_front`; and
generator/clone-panic drop accounting that asserts the whole original sequence
and exact drop counts. These must fail against the old resize-then-copy
implementation for the aliasing cases and pass against the direct-front-write
one.

- [ ] **Step 6: Run the tests to verify they pass**

Run: `cargo test --locked --test surface --test traits --test zst --test resize_front`

Expected: PASS.

- [ ] **Step 7: Commit**

```bash
git add src/ring_buf.rs tests/surface.rs tests/traits.rs tests/zst.rs
git commit -m "feat: add resize_front and resize_front_with"
```

---

### Task 7: Remove unsafe code from accessors and push helpers

**Files:**
- Modify: `src/ring_buf.rs` (`get`, `get_mut`, `swap_remove_front`, `swap_remove_back`, `push_back_mut`, `push_front_mut`, `try_push_back`, `try_push_front`, `try_push_back_within_capacity`, `try_push_front_within_capacity`)
- Test: existing `tests/surface.rs`, `tests/model.rs`, `tests/zst.rs`

**Interfaces:**
- Consumes: `as_slice`, `as_mut_slice`, `first_mut`, `last_mut`, `swap`, `pop_*`, `push_*`.
- Produces: no public signature changes; private `get_index` is deleted.

- [ ] **Step 1: Rewrite `get`, `get_mut`, and the swap-remove methods**

- `get` becomes `self.as_slice().get(index)`.
- `get_mut` becomes `self.as_mut_slice().get_mut(index)`.
- `swap_remove_front` asserts `index < len`, calls `self.as_mut_slice().swap(index, 0)`, then `self.pop_front().expect("len is non-zero after the bounds check")`.
- `swap_remove_back` asserts `index < len`, calls `self.as_mut_slice().swap(index, self.len - 1)`, then `self.pop_back().expect("len is non-zero after the bounds check")`.
- Delete the private `get_index` helper.
- Keep the ZST behavior correct through the slice methods; no `SIZE == 0` branch is needed.

- [ ] **Step 2: Rewrite the reference-returning push helpers**

- `push_back_mut` calls `self.push_back(value)` and returns `self.as_mut_slice().last_mut().expect("push_back stores one element")`.
- `push_front_mut` calls `self.push_front(value)` and returns `self.as_mut_slice().first_mut().expect("push_front stores one element")`.
- `try_push_back` keeps its full check and fallible reservation, then calls `self.push_back(value)` and returns `last_mut`; `try_push_front` mirrors it with `first_mut`.
- `try_push_back_within_capacity` returns `Err(value)` when full, otherwise calls `self.push_back(value)` and returns `last_mut`; `try_push_front_within_capacity` mirrors it with `first_mut`.
- Remove the now-unused pointer/pop special cases in these methods.

- [ ] **Step 3: Run the affected tests**

Run: `cargo test --locked --test surface --test zst --test model --test model_generic`

Expected: PASS.

- [ ] **Step 4: Run clippy to catch unused imports or helpers**

Run: `cargo clippy --locked --all-targets --all-features -- -D warnings`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/ring_buf.rs
git commit -m "refactor: use safe slice access in accessors and push helpers"
```

---

### Task 8: Add the optional `zeroize` feature

**Files:**
- Modify: `Cargo.toml`
- Modify: `src/lib.rs`
- Modify: `src/ring_buf.rs` (add the private backing-wipe helper)
- Create: `src/zeroize_impl.rs`
- Test: `tests/zeroize.rs`

**Interfaces:**
- Consumes: `as_mut_slice`, `clear`, `mapping.as_ptr`, `mapping.len`, `size_of::<T>()`, `zeroize`.
- Produces: feature `zeroize = ["dep:zeroize"]` and `impl<T: zeroize::Zeroize> zeroize::Zeroize for RingBuf<T>`.

- [ ] **Step 1: Add the feature, dependency, module, and failing test**

In `Cargo.toml`:

```toml
[features]
zeroize = ["dep:zeroize"]

[dependencies]
zeroize = { version = "1", optional = true, default-features = false }
```

In `src/lib.rs`, add:

```rust
#[cfg(feature = "zeroize")]
mod zeroize_impl;
```

Create `src/zeroize_impl.rs` with no implementation yet:

```rust
//! Optional `zeroize` support for [`RingBuf`](crate::RingBuf).
```

Create `tests/zeroize.rs`:

```rust
#![cfg(feature = "zeroize")]

use libringbuf::RingBuf;
use zeroize::Zeroize;

#[test]
fn zeroize_clears_readable_and_stale_bytes() {
    let mut b = RingBuf::<u8>::with_capacity(64);
    let cap = b.capacity();
    b.extend_from_slice(&vec![0xAA; cap]);
    for _ in 0..cap / 2 {
        b.pop_front();
    }
    b.zeroize();
    assert!(b.is_empty());
    assert_eq!(b.capacity(), cap);
    // SAFETY: `zeroize` made every byte of the backing store zero, so
    // publishing the whole capacity reads initialized zero bytes.
    unsafe { b.set_len(cap) };
    assert!(b.as_slice().iter().all(|&byte| byte == 0));
}

#[test]
fn zeroize_calls_element_zeroize_then_drops_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Secret {
        zeroizes: Arc<AtomicUsize>,
        drops: Arc<AtomicUsize>,
    }

    impl Zeroize for Secret {
        fn zeroize(&mut self) {
            self.zeroizes.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Drop for Secret {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    let zeroizes = Arc::new(AtomicUsize::new(0));
    let drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for _ in 0..3 {
        b.push_back(Secret {
            zeroizes: Arc::clone(&zeroizes),
            drops: Arc::clone(&drops),
        });
    }
    b.zeroize();
    assert!(b.is_empty());
    assert_eq!(zeroizes.load(Ordering::SeqCst), 3);
    assert_eq!(drops.load(Ordering::SeqCst), 3);
    drop(b);
    assert_eq!(drops.load(Ordering::SeqCst), 3);
}

#[test]
fn zeroize_handles_empty_and_zero_sized_buffers() {
    RingBuf::<u8>::new().zeroize();

    #[derive(Clone)]
    struct Zst;
    impl Zeroize for Zst {
        fn zeroize(&mut self) {}
    }

    let mut z = RingBuf::<Zst>::new();
    z.push_back(Zst);
    z.push_back(Zst);
    z.zeroize();
    assert!(z.is_empty());
}

#[test]
fn zeroizing_wrapper_is_usable() {
    let wrapped = zeroize::Zeroizing::new(RingBuf::<u8>::new());
    drop(wrapped);
}
```

- [ ] **Step 2: Run the zeroize test to verify it fails**

Run: `cargo test --locked --features zeroize --test zeroize`

Expected: FAIL to compile with "no method named `zeroize`" (the `Zeroize` trait is not implemented).

- [ ] **Step 3: Add the backing-wipe helper**

In `src/ring_buf.rs`, add a feature-gated private helper:

```rust
#[cfg(feature = "zeroize")]
pub(crate) fn zeroize_backing(&mut self) {
    use zeroize::Zeroize;

    let size = size_of::<T>();
    if size == 0 {
        return;
    }
    let Some(bytes) = self.mapping.len().checked_mul(size) else {
        return;
    };
    if bytes == 0 {
        return;
    }
    // SAFETY: `mapping` owns `2 * bytes` bytes and `bytes` is one full view.
    // The two views alias, so zeroizing the first view wipes both. No element
    // references remain because the caller has already cleared the buffer.
    let storage = unsafe {
        slice::from_raw_parts_mut(self.mapping.as_ptr().cast::<u8>(), bytes)
    };
    storage.zeroize();
}
```

- [ ] **Step 4: Implement `Zeroize` in `src/zeroize_impl.rs`**

```rust
//! Optional `zeroize` support for [`RingBuf`](crate::RingBuf).

use zeroize::Zeroize;

use crate::RingBuf;

impl<T: Zeroize> Zeroize for RingBuf<T> {
    fn zeroize(&mut self) {
        for item in self.as_mut_slice() {
            item.zeroize();
        }
        self.clear();
        self.zeroize_backing();
    }
}
```

- [ ] **Step 5: Run the zeroize tests and a no-default-features check**

Run: `cargo test --locked --features zeroize --test zeroize`

Expected: PASS.

Run: `cargo check --locked --no-default-features --features zeroize`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml src/lib.rs src/ring_buf.rs src/zeroize_impl.rs tests/zeroize.rs
git commit -m "feat: add optional zeroize support"
```

---

### Task 9: Optimize the `map` allocation fallback

**Files:**
- Modify: `src/ring_buf.rs` (`map_allocating`, around line 1706)
- Modify: `benches/ring_buf.rs`
- Test: `tests/map.rs`

**Interfaces:**
- Consumes: `RingBuf::with_capacity`, `capacity`, `spare` storage, `len`.
- Produces: no public signature changes; `map_allocating` writes directly into spare capacity.

- [ ] **Step 1: Add a fallback benchmark and capture a baseline**

Add a Criterion benchmark that forces the allocation fallback, for example `RingBuf<u64>` with 1024 elements mapped to `[u8; 3]` (the old 8-byte period is not divisible by 3). Register it in `criterion_group!`.

Run: `cargo bench --locked --features bytes --bench ring_buf -- map_fallback --quick`

Expected: the benchmark runs and reports a baseline. Record the reported time.

- [ ] **Step 2: Rewrite `map_allocating` to write into spare capacity**

Keep `with_capacity(self.len())` and the same panic behavior, but write mapped values directly into the destination's spare `MaybeUninit<U>` span instead of calling `push_back` once per element. Use a drop guard that publishes the written prefix (`*len += written`) if `f` panics, so the destination drops already-converted values and the source iterator drops the remainder.

- [ ] **Step 3: Run the map tests**

Run: `cargo test --locked --all-features --test map`

Expected: PASS, including the existing panicking-closure drop-accounting tests.

- [ ] **Step 4: Re-run the benchmark and decide**

Run: `cargo bench --locked --features bytes --bench ring_buf -- map_fallback --quick`

Expected: compare with the baseline. Keep the new implementation only if the fallback case improves by at least 5% or is clearly outside run-to-run noise. If it does not, restore the original `map_allocating` body and keep only the benchmark (or remove the benchmark if it adds no value).

- [ ] **Step 5: Commit**

```bash
git add src/ring_buf.rs benches/ring_buf.rs
git commit -m "perf: write map fallback directly into spare capacity"
```

If the optimization was reverted, use `git commit -m "bench: add map fallback benchmark"` instead.

---

### Task 10: Extend the randomized models with the easy front operations

**Files:**
- Modify: `tests/model.rs`
- Modify: `tests/model_generic.rs`

**Interfaces:**
- Consumes: `truncate_front`, `prepend`.
- Produces: randomized coverage for the two operations that map cleanly onto `VecDeque`; the remaining new methods stay covered by the targeted tests.

- [ ] **Step 1: Add the `truncate_front` arm to both models**

In each model, increase the random operation bound from 22 to 24 and add an arm that keeps the last `n` elements:

```rust
let n = rng.below(model.len() + 1);
op = format!("truncate_front({n})");
let capacity_before = buf.capacity();
guarded(step, &op, &mut history, &mut buf, &mut model, |buf, model| {
    buf.truncate_front(n);
    if n < model.len() {
        model.drain(..model.len() - n);
    }
});
assert_eq!(buf.capacity(), capacity_before, "truncate_front changed capacity");
```

- [ ] **Step 2: Add the `prepend` arm to both models**

Build a second buffer and model with a few random elements, then prepend it:

```rust
let value = rng.next() as u8;
// (use the model's element type instead of u8 in model_generic.rs)
let mut other = RingBuf::with_capacity(1);
let mut other_model = VecDeque::new();
for _ in 0..rng.below(8) {
    other.push_back(value);
    other_model.push_back(value);
}
op = "prepend".to_owned();
guarded(step, &op, &mut history, &mut buf, &mut model, |buf, model| {
    buf.prepend(&mut other);
    let mut combined = other_model;
    combined.append(model);
    *model = combined;
});
assert!(other.is_empty(), "prepend left elements in the source");
```

Use a distinct value per element if the model's random source allows it; the exact value does not matter for the differential check.

- [ ] **Step 3: Run both models**

Run: `cargo test --locked --test model --test model_generic`

Expected: PASS. If a model arm reveals a bug, fix the implementation in the task that owns the method and rerun.

- [ ] **Step 4: Commit**

```bash
git add tests/model.rs tests/model_generic.rs
git commit -m "test: cover truncate_front and prepend in randomized models"
```

---

### Task 11: Rewrite the public rustdoc

**Files:**
- Modify: `src/ring_buf.rs`
- Modify: `src/drain.rs`
- Modify: `src/into_iter.rs`
- Modify: `src/error.rs`
- Modify: `src/buf.rs`
- Modify: `src/serde_impl.rs`

**Interfaces:**
- Consumes: all public API from Tasks 1–8.
- Produces: contract-only rustdoc, no implementation details in the public surface.

- [ ] **Step 1: Rewrite the `RingBuf` method docs**

Use the policy in §11 of the spec. In `src/ring_buf.rs`, keep behavior, order, panics, safety, complexity, and observable capacity guarantees. Remove `start`/`len` updates, mapping reuse, allocation strategies, doubling, exact rounding, granularity, pid/debug behavior, branch claims, bitwise moves, rotations, and detach/compact details. In particular:

- `with_capacity` / `try_with_capacity`: capacity is at least the request; it may be larger; failures are allocation/capacity/unsupported-alignment errors. Do not describe rounding.
- `as_slice` / `as_mut_slice` / `spare_capacity_mut`: one contiguous span; `spare_capacity_mut` is `capacity - len` slots and is the `set_len` write path. Keep the safety contract.
- `truncate` / `truncate_front` / `clear`: keep/drop behavior and no-op conditions; no `start` reset details.
- `prepend` / `prepend_from_slice` / `append` / `extend_from_slice`: element order, whether the source is emptied, allocation/panic behavior.
- `split_off` / `split_off_front`: returned range, capacity at least its length, panic behavior.
- `resize` / `resize_with` / `resize_front` / `resize_front_with`: growth/shrink side, clone/generator order, O(k) complexity when no reallocation is needed, panic validity without promising placement.
- `map`: same elements in order, capacity at least the number of elements, allocation may happen, panic behavior. Do not describe the three strategies or mapping reuse.
- `get` / `get_mut` / `front*` / `back*`: standard slice/`VecDeque` behavior.
- `push_*` / `pop_*` / `try_*` / `_within_capacity`: standard behavior and failure conditions.
- `reserve*` / `shrink*`: at-least capacity, best effort for shrink, ZST no-op.
- `set_len`: the `Vec` safety contract, including shrinking without dropping.
- `capacity_granularity`: keep the short hidden doc from Task 2.

- [ ] **Step 2: Rewrite the iterator and error docs**

- `src/drain.rs`: say what `Drain` yields, that `len` shrinks when the iterator is created, that dropping drops unyielded elements, and that forgetting leaks them. Keep complexity where useful. Remove detach/rotate/ptr details.
- `src/into_iter.rs`: say it owns the buffer, yields front-to-back, supports `next_back`, and frees the buffer when dropped. Remove mapping internals.
- `src/error.rs`: keep the `TryReserveError` summary and display messages; no internal kind names or granularity.
- `src/buf.rs`: keep the `Buf`/`BufMut` contract docs; remove "one call to spare_capacity_mut yields..." and similar implementation notes.
- `src/serde_impl.rs`: keep the sequence contract; remove the hint clamp and allocation strategy details.

- [ ] **Step 3: Build docs and doctests**

Run: `RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps --all-features`

Expected: PASS.

Run: `cargo test --locked --doc --all-features`

Expected: PASS.

- [ ] **Step 4: Audit the public doc comments**

Run: `grep -n '^\s*///' src/ring_buf.rs src/drain.rs src/into_iter.rs src/error.rs | grep -Ei 'granularity|pid|release build|debug build|mapping|bitwise|rotate|start ==|start index|len ==|doubling|stride|lcm'`

Expected: no matches that describe implementation details. Review any match in context and rewrite it if it exposes internals.

- [ ] **Step 5: Commit**

```bash
git add src/ring_buf.rs src/drain.rs src/into_iter.rs src/error.rs src/buf.rs src/serde_impl.rs
git commit -m "docs: rewrite public rustdoc as user contracts"
```

---

### Task 12: Rewrite the README

**Files:**
- Modify: `README.md`

**Interfaces:**
- Consumes: the final public API and feature set.
- Produces: a short user-facing README that is also the crate-level rustdoc.

- [ ] **Step 1: Rewrite the README**

Keep the title and one-sentence pitch. In the introduction, explain the single contiguous readable/spare span and the main benefits and costs without a method-by-method `VecDeque` comparison or `start`/`len` internals. Keep:

- install line and feature table for `bytes`, `serde`, and `zeroize`, all default-off;
- the generic quick-start example;
- a short capacity/alignment/ZST section: capacity is in elements, a request may reserve more, very over-aligned element types may be rejected, ZSTs never allocate and report `usize::MAX` capacity;
- the fork restriction: create and use a buffer in one process; do not use one buffer in both parent and child;
- platform support as operating-system rows without a backend column or architecture-specific rows: Linux, Android, macOS, FreeBSD, NetBSD, OpenBSD, DragonFly BSD, and Windows 10 1803+ / Server 2016+; Linux runtime-tested, other supported backends compile-checked; unsupported targets rejected at compile time. Do not claim anything about architecture-specific code.
- MSRV 1.85;
- license;
- the developer-documentation note about `docs/superpowers/`.

Remove the `aarch64`/32-bit untested rows, the backend column, the detailed `VecDeque` surface comparison, and every `capacity_granularity` mention.

- [ ] **Step 2: Run the README doctests and docs**

Run: `cargo test --locked --doc`

Expected: PASS.

Run: `cargo test --locked --doc --all-features`

Expected: PASS.

Run: `RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps --all-features`

Expected: PASS.

- [ ] **Step 3: Audit the removed content**

Run: `grep -nE 'aarch64|32-bit|memfd|shm_open|VirtualAlloc|MapViewOfFile|capacity_granularity|debug build|release build' README.md`

Expected: no matches.

Review any remaining `VecDeque` mention by hand; a brief "familiar queue shape" comparison is fine, a method-by-method comparison is not.

- [ ] **Step 4: Commit**

```bash
git add README.md
git commit -m "docs: rewrite README for users"
```

---

### Task 13: Update CI and run the full verification

**Files:**
- Modify: `.github/workflows/ci.yml`
- Test: the full local matrix

**Interfaces:**
- Consumes: the `zeroize` feature and the final test suite.
- Produces: CI coverage for `zeroize` and a verified branch.

- [ ] **Step 1: Add the zeroize feature to CI**

In `.github/workflows/ci.yml`:

- Add a `Test (zeroize)` step running `cargo test --locked --features zeroize`.
- Add `zeroize` to the MSRV feature check: `cargo check --locked --lib --no-default-features --features bytes,serde,zeroize`.
- Change the cross-target check to `cargo check --locked --lib --tests --all-features --target ${{ matrix.target }}`.

- [ ] **Step 2: Run the full local matrix**

Run each command and confirm it passes:

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --no-default-features
cargo test --locked --features bytes
cargo test --locked --features serde
cargo test --locked --features zeroize
cargo test --locked --all-features
cargo test --locked --doc
cargo test --locked --doc --all-features
RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps --all-features
cargo bench --locked --no-run --features bytes
```

Expected: every command exits 0.

- [ ] **Step 3: Check the workspace diff**

Run: `git status --short` and `git diff --stat`

Expected: only the intended source, test, README, Cargo, and CI files are modified; no `target/` or editor files are staged.

- [ ] **Step 4: Commit**

```bash
git add .github/workflows/ci.yml
git commit -m "ci: cover the zeroize feature"
```

- [ ] **Step 5: Final review**

Run: `git log --oneline -15`

Expected: the task commits are present and each has a focused message. Read the final diff and confirm the design doc's §11 documentation policy and §10 unsafe list are satisfied.
