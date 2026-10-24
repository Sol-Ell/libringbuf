# Mirrored Ring Buffer (`libringbuf`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a byte-only, `VecDeque<u8>`-shaped ring buffer whose backing memory is mapped twice, so `as_slice()` and `writable()` are always one contiguous span and consuming bytes never memmoves a message.

**Architecture:** A private `Mapping` owns a 2×capacity virtual reservation and maps one pagefile/shm/memfd-backed object into both halves. `ByteRingBuf` keeps `start`, `len`, and `capacity` and computes every span from the mirrored pointer. Capacity grows/shrinks by allocating a fresh mapping and copying readable bytes once. Linux, macOS/BSD, and Windows get thin `Mapping` backends; the public API is identical.

**Tech Stack:** Rust 2024 (MSRV 1.85, stable), `no_std` core, `bytes` 1.12 (`default-features = false`), `libc` 0.2, `windows-sys` 0.61, `criterion` 0.8 (dev), Docker Compose, GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-10-23-mirrored-ring-buffer-design.md`

## Global Constraints

- Edition 2024, stable Rust only, MSRV 1.85. No nightly features in the library.
- `#![no_std]` core; `#[cfg(test)] extern crate std;`. Error types implement `core::error::Error`.
- Dependencies: `bytes = { version = "1.12", default-features = false }`, `libc = { version = "0.2", default-features = false }`; Windows-only `windows-sys = "0.61"` with `Win32_Foundation`, `Win32_System_Memory`, `Win32_System_SystemInformation`, `Win32_System_LibraryLoader`, `Win32_System_Threading`. Remove `num` and the old `std` feature.
- Platform matrix: Linux/Android (`memfd_create` + `mmap` ×2), macOS/BSD (`shm_open` + `mmap` ×2), Windows 10 1803+/Server 2016+ (pagefile section + `VirtualAlloc2`/`MapViewOfFile3` placeholders). Unsupported targets get a clear `compile_error!`.
- Capacity is always `0` or a multiple of the OS granularity: `sysconf(_SC_PAGESIZE)` on Unix, `GetSystemInfo().dwAllocationGranularity` on Windows. Never hardcode 4096 or 64 KiB; tests call `ByteRingBuf::capacity_granularity()`.
- All mapped bytes are kernel-zeroed and stay initialized. No `MaybeUninit` tracking.
- `Buf`/`BufMut` are fixed-capacity: `remaining_mut() == capacity - len`; `chunk_mut()` is empty iff full; `advance_mut` panics past `remaining_mut`; no implicit growth.
- `try_*` methods may allocate/grow; any name containing `_within_capacity` never allocates and never changes capacity. `try_push_*` returns `Err(value)`.
- Fork is unsupported: buffers must be created in the process that uses them. Debug builds store the creating pid and `debug_assert!` it on data access; release builds have no per-op check. Do not add atfork/epoch/clone machinery.
- Windows proof is compile-check + native CI only; Linux is runtime-tested here. Docker covers Linux glibc/musl/valgrind; macOS and Win32 run on native CI. The Docker socket is unavailable in this workspace.
- Commit after every task. Never commit `target/`.
- Keep the names `libringbuf` and `ByteRingBuf`.
- Every public item gets a doc comment when it is added (`#![warn(missing_docs)]` is active, and Task 13 runs clippy with `-D warnings`). Public unsafe impls follow the trait's safety contract.

## Review Focus

These are the failure modes most likely to bite a user even though the spec mentions them only in passing. Each is pinned by a test in the task noted.

1. **Exact wrap boundaries.** `len == 0`, `len == cap`, `start + len == cap`, and `start + len > cap` must all produce correct, non-overlapping, contiguous slices. Tests: Task 4 `wrap_boundary_states`, Task 5 `queue_wraps`, Task 8 model.
2. **Capacity arithmetic at the limits.** `reserve(usize::MAX)`/round-up/doubling must panic or return `CapacityOverflow`, never wrap or under-allocate. Tests: Task 4 `try_reserve_overflow_is_an_error`, `reserve_overflow_panics`.
3. **Zero-capacity buffers.** `new()`/`with_capacity(0)` have no mapping; `writable()`, `BufMut`, `commit(0)`, `consume(0)`, and the first push must all work. Tests: Task 4 `zero_capacity_*`, Task 7 `buf_mut_zero_capacity`.
4. **`BufMut` exhaustion.** `chunk_mut` empty iff full, `remaining_mut` fixed, `advance_mut`/`put_slice` overrun panic, no silent growth. Tests: Task 7 `buf_mut_*`.
5. **Debug fork misuse.** A buffer created in one process and used in another must panic in debug builds with a helpful message, and must not false-positive in the same process or for zero-capacity buffers. Test: Task 4 `debug_pid_misuse_panics`.

---

## File Structure

```
src/lib.rs              crate attrs, module wiring, re-exports
src/error.rs            AllocError (internal), TryReserveError (public), Display/Error
src/os/mod.rs           platform dispatch, Mapping/granularity/current_pid re-exports
src/os/unix/mod.rs      reservation + double mmap + debug pid; Unix tests
src/os/unix/memfd.rs    Linux/Android backing object
src/os/unix/shm.rs      macOS/BSD backing object
src/os/windows.rs       pagefile section + placeholder views
src/ring_buf.rs         ByteRingBuf state, spans, capacity, queue ops, collection impls
src/into_iter.rs        owned IntoIter
src/buf.rs              bytes::{Buf, BufMut} impls
tests/model.rs          randomized differential test vs VecDeque<u8>
tests/leak.rs           Linux mapping-leak loop
benches/ring_buf.rs     criterion benchmarks
docker/                 Linux/valgrind/Windows container files
compose.yaml            Debian + Alpine + valgrind services
.github/workflows/ci.yml
README.md
LICENSE-MIT, LICENSE-APACHE
```

### Task 1: Replace the prototype, add errors, make the crate build

**Files:**
- Delete: `src/non_null_ext.rs`, `src/sealed.rs`, `src/sized_type_properties.rs`, `src/ring_buf.rs`, `src/os_alloc/` (whole directory)
- Create: `src/error.rs`
- Modify: `src/lib.rs`, `Cargo.toml`, `Cargo.lock`
- Test: `src/error.rs` (`#[cfg(test)] mod tests`)

**Interfaces:**
- Consumes: nothing.
- Produces:
  - `pub struct TryReserveError` with private `kind`; constructors `pub(crate) fn capacity_overflow() -> Self`, `pub(crate) fn allocation(code: i32) -> Self`, `pub(crate) fn unsupported() -> Self`.
  - `pub(crate) enum AllocError { Os(i32), Unsupported }` with `Copy`, `Debug`, `pub(crate) const fn os(code: i32) -> Self`, `pub(crate) const fn unsupported() -> Self`.
  - `impl From<AllocError> for TryReserveError` (`Os(code)` → `Allocation`, `Unsupported` → `Unsupported`).

- [ ] **Step 0: Commit the approved design**

```bash
git add docs/superpowers/specs/2026-10-23-mirrored-ring-buffer-design.md
git add docs/superpowers/plans/2026-10-23-libringbuf.md
git commit -m "docs: add mirrored ring buffer design and implementation plan"
```

- [ ] **Step 1: Delete the prototype and rewrite the manifest**

Delete the files listed above. Replace `Cargo.toml` with:

```toml
[package]
name = "libringbuf"
version = "0.1.0"
edition = "2024"
rust-version = "1.85"
license = "MIT OR Apache-2.0"
description = "Mirrored (magic) ring buffer for zero-copy byte I/O"

[dependencies]
bytes = { version = "1.12", default-features = false }
libc = { version = "0.2", default-features = false }
```

Replace `src/lib.rs` with:

```rust
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

//! Mirrored (magic) ring buffer for zero-copy byte I/O.

#[cfg(test)]
extern crate std;

mod error;

pub use error::TryReserveError;
```

- [ ] **Step 2: Write the failing error tests**

Create `src/error.rs` with only the test module:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_capacity_overflow() {
        let e = TryReserveError::capacity_overflow();
        assert_eq!(std::format!("{e}"), "capacity overflow");
    }

    #[test]
    fn display_allocation_includes_os_code() {
        let e = TryReserveError::allocation(12);
        assert_eq!(std::format!("{e}"), "memory allocation failed (os error 12)");
    }

    #[test]
    fn display_unsupported() {
        let e = TryReserveError::unsupported();
        assert_eq!(std::format!("{e}"), "mirrored memory is not supported on this platform");
    }

    #[test]
    fn alloc_error_unsupported_maps_to_unsupported() {
        let e: TryReserveError = AllocError::Unsupported.into();
        assert_eq!(std::format!("{e}"), "mirrored memory is not supported on this platform");
    }

    #[test]
    fn implements_core_error() {
        fn assert_error<E: core::error::Error>() {}
        assert_error::<TryReserveError>();
        assert!(std::format!("{:?}", TryReserveError::capacity_overflow()).contains("CapacityOverflow"));
    }
}
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test --lib`
Expected: FAIL to compile — `TryReserveError` and its constructors do not exist.

- [ ] **Step 4: Implement `src/error.rs`**

`src/error.rs` implements the public type with a private kind enum:

```rust
use core::fmt;

/// Error returned by fallible capacity operations.
pub struct TryReserveError {
    pub(crate) kind: TryReserveErrorKind,
}

#[derive(Debug)]
pub(crate) enum TryReserveErrorKind {
    CapacityOverflow,
    Allocation(AllocError),
    Unsupported,
}

#[allow(dead_code)] // `Unsupported` is constructed only on Windows; Linux still matches it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum AllocError {
    Os(i32),
    Unsupported,
}

impl AllocError {
    pub(crate) const fn os(code: i32) -> Self { Self::Os(code) }
    pub(crate) const fn unsupported() -> Self { Self::Unsupported }
}

impl TryReserveError {
    pub(crate) const fn capacity_overflow() -> Self {
        Self { kind: TryReserveErrorKind::CapacityOverflow }
    }
    pub(crate) const fn allocation(code: i32) -> Self {
        Self { kind: TryReserveErrorKind::Allocation(AllocError::Os(code)) }
    }
    pub(crate) const fn unsupported() -> Self {
        Self { kind: TryReserveErrorKind::Unsupported }
    }
}

impl From<AllocError> for TryReserveError {
    fn from(e: AllocError) -> Self {
        match e {
            AllocError::Os(code) => Self::allocation(code),
            AllocError::Unsupported => Self::unsupported(),
        }
    }
}

impl fmt::Display for TryReserveError { /* exact strings from the tests */ }
impl fmt::Debug for TryReserveError { /* delegate to kind */ }
impl core::error::Error for TryReserveError {}
```

Make `Debug` print the kind (`CapacityOverflow`, `Allocation(AllocError { code: 12 })`, `Unsupported`) so the test's `contains("CapacityOverflow")` holds.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test --lib`
Expected: PASS (4 tests).

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock src/lib.rs src/error.rs
git add -u src
git commit -m "refactor: replace prototype with crate skeleton and error types"
```

---

### Task 2: Unix mapping backend (memfd on Linux/Android, shm on macOS/BSD)

**Files:**
- Create: `src/os/mod.rs`, `src/os/unix/mod.rs`, `src/os/unix/memfd.rs`, `src/os/unix/shm.rs`
- Modify: `src/lib.rs` (add `mod os;`)
- Test: `src/os/unix/mod.rs` (`#[cfg(test)] mod tests`)

**Interfaces:**
- Consumes: `AllocError`.
- Produces:
  - `pub(crate) struct Mapping` with `pub(crate) fn new(cap: usize) -> Result<Self, AllocError>`, `pub(crate) fn as_ptr(&self) -> *mut u8`, `pub(crate) fn len(&self) -> usize`, `#[cfg(debug_assertions)] pub(crate) fn assert_process(&self)`, and `#[cfg(all(test, debug_assertions))] pub(crate) fn poison_pid_for_test(&mut self)`.
  - `pub(crate) fn granularity() -> Result<usize, AllocError>`.
  - `pub(crate) fn current_pid() -> u32`.
  - `impl Drop for Mapping`.

- [ ] **Step 1: Write the failing Unix mapping tests**

Create `src/os/mod.rs` with `mod unix;` and the re-exports, then `src/os/unix/mod.rs` with tests:

```rust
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
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --lib os::unix::tests`
Expected: FAIL to compile — `Mapping`, `granularity`, and the test hook are missing.

- [ ] **Step 3: Implement the Unix mapping**

`src/os/mod.rs`:

```rust
#[cfg(not(any(unix, windows)))]
compile_error!("libringbuf supports Linux, Android, macOS, BSD Unix, and Windows");

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{current_pid, granularity, Mapping};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{current_pid, granularity, Mapping};
```

`src/os/unix/mod.rs`:

- Reject unsupported Unix targets with `compile_error!` unless the OS is Linux, Android, macOS, FreeBSD, NetBSD, OpenBSD, or DragonFly.
- Cache `sysconf(_SC_PAGESIZE)` in a `static AtomicUsize` (0 = unset); reject non-positive or non-power-of-two results with `AllocError::os(libc::EINVAL)`.
- `Mapping { base: NonNull<u8>, cap: usize, #[cfg(debug_assertions)] pid: u32 }`.
- `Mapping::new(cap)`:
  1. If `cap == 0` or `cap % granularity != 0`, return `Err(AllocError::os(libc::EINVAL))`.
  2. Reserve `2*cap` with `mmap(NULL, 2*cap, PROT_NONE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0)`.
  3. Create the backing fd via `memfd::create(cap)` on Linux/Android or `shm::create(cap)` elsewhere.
  4. `ftruncate(fd, cap)`.
  5. Map twice: `mmap(base, cap, PROT_READ|PROT_WRITE, MAP_SHARED|MAP_FIXED, fd, 0)` and the same at `base + cap`.
  6. Close the fd. On any failure, `munmap(base, 2*cap)`, close the fd, and return `AllocError::os(errno)`. Read errno immediately after the failing call (`*libc::__errno_location()` on Linux/Android, `*libc::__error()` on Apple/BSD).
- Store `pid = current_pid()` in debug builds.
- `current_pid()` is used only in debug builds; mark it `#[allow(dead_code)]` (or gate it) so release builds stay warning-free.
- `Drop` does `munmap(base, 2*cap)`; ignore the result.
- `assert_process` (`debug_assertions` only) compares `pid` to `current_pid()` and panics with: `"ByteRingBuf memory is being used in a different process; buffers are not fork-safe. Create the buffer after fork."`.
- `poison_pid_for_test` sets `pid = current_pid().wrapping_add(1)`.

`src/os/unix/memfd.rs`:

```rust
pub(super) fn create(cap: usize) -> Result<libc::c_int, AllocError>
```

Use `libc::syscall(libc::SYS_memfd_create, name.as_ptr(), libc::MFD_CLOEXEC)` with a `static` NUL-terminated `"libringbuf"`. Return `Err(AllocError::os(errno))` on `-1`; do not add a `/dev/shm` fallback. `cap` is only used by `ftruncate` in the parent module.

`src/os/unix/shm.rs`:

```rust
pub(super) fn create(cap: usize) -> Result<libc::c_int, AllocError>
```

Generate a 13-byte name `/rb` + 10 lowercase hex digits from an atomic counter mixed with `getpid`; call `shm_open(name, O_RDWR|O_CREAT|O_EXCL, 0o600)`; on `EEXIST` retry with the next counter (bounded, e.g. 64 attempts); on success call `shm_unlink(name)` immediately, then return the fd. On unlink failure, close the fd and return an error. Build the name in a stack `[u8; 14]` with manual hex encoding — the crate is `no_std` and must not use `format!`/`alloc`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --lib os::unix::tests`
Expected: PASS (5 tests in debug; 4 in release because the pid test is `cfg(debug_assertions)`).

- [ ] **Step 5: Commit**

```bash
git add src/lib.rs src/os
git commit -m "feat: add Unix mirrored mapping backend"
```

---

### Task 3: Windows mapping backend and compile check

**Files:**
- Create: `src/os/windows.rs`
- Modify: `Cargo.toml` (target-specific `windows-sys`)
- Test: `src/os/windows.rs` (`#[cfg(windows)] mod tests`)

**Interfaces:**
- Consumes: `AllocError`.
- Produces: the same `Mapping`/`granularity`/`current_pid` surface as Task 2, for `cfg(windows)`.

- [ ] **Step 1: Add the Windows dependency**

```toml
[target.'cfg(windows)'.dependencies]
windows-sys = { version = "0.61", features = [
    "Win32_Foundation",
    "Win32_System_Memory",
    "Win32_System_SystemInformation",
    "Win32_System_LibraryLoader",
    "Win32_System_Threading",
] }
```

- [ ] **Step 2: Write the Windows-only tests**

```rust
#[cfg(windows)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn granularity_is_64k_or_other_valid_value() {
        let g = granularity().unwrap();
        assert!(g.is_power_of_two());
        assert!(g >= 4096);
    }

    #[test]
    fn two_views_alias() {
        let cap = granularity().unwrap();
        let m = Mapping::new(cap).unwrap();
        unsafe {
            *m.as_ptr() = 0x11;
            assert_eq!(*m.as_ptr().add(cap), 0x11);
            *m.as_ptr().add(cap + 7) = 0x22;
            assert_eq!(*m.as_ptr().add(7), 0x22);
        }
    }

    #[test]
    fn mapping_is_zeroed() {
        let cap = granularity().unwrap();
        let m = Mapping::new(cap).unwrap();
        let bytes = unsafe { core::slice::from_raw_parts(m.as_ptr(), cap) };
        assert!(bytes.iter().all(|&b| b == 0));
    }
}
```

- [ ] **Step 3: Implement `src/os/windows.rs`**

- `granularity()`: `GetSystemInfo` once (cache in `AtomicUsize`), return `dwAllocationGranularity as usize`; reject non-power-of-two.
- `current_pid()`: `GetCurrentProcessId() as u32`; used only in debug builds, so mark it `#[allow(dead_code)]` (or gate it).
- `Mapping { base: NonNull<u8>, cap: usize, #[cfg(debug_assertions)] pid: u32 }`; view 2 is `base.add(cap)`. Provide the same `len`, `assert_process`, and `#[cfg(all(test, debug_assertions))] poison_pid_for_test` surface as Task 2 so the shared `ByteRingBuf` debug test compiles on Windows.
- Resolve `VirtualAlloc2` and `MapViewOfFile3` at runtime with `GetModuleHandleW` + `GetProcAddress` on `kernelbase.dll`. If either is missing, return `AllocError::unsupported()` from `Mapping::new` (which becomes `TryReserveError::Unsupported`). No static import of those two functions. If `windows-sys` does not expose the declaration, define the `extern "system"` function-pointer type locally; keep `CreateFileMappingW`/`VirtualFree`/`UnmapViewOfFileEx` from `windows-sys`.
- Setup, exactly as the spec:
  1. `CreateFileMappingW(INVALID_HANDLE_VALUE, null, PAGE_READWRITE, (cap >> 32) as u32, cap as u32, null)`.
  2. `VirtualAlloc2(null, null, 2*cap, MEM_RESERVE|MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, null, 0)`.
  3. `VirtualFree(base, cap, MEM_RELEASE|MEM_PRESERVE_PLACEHOLDER)` to split.
  4. `MapViewOfFile3(section, null, base, 0, cap, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, null, 0)`, then the same at `base+cap`.
  5. `CloseHandle(section)`.
  6. On failure: unmap any view with `UnmapViewOfFileEx(view, MEM_PRESERVE_PLACEHOLDER)`, release both placeholders with `VirtualFree(base, 0, MEM_RELEASE)` / `VirtualFree(base+cap, 0, MEM_RELEASE)`, close the section.
- `Drop`: `UnmapViewOfFileEx` both views with `MEM_PRESERVE_PLACEHOLDER`, then `VirtualFree` both placeholder bases with `MEM_RELEASE` and size 0. Ignore return values.
- Error codes: `GetLastError() as i32`.
- Debug pid assertion identical to Unix.

- [ ] **Step 4: Compile-check the Windows target**

```bash
rustup target add x86_64-pc-windows-msvc
cargo check --target x86_64-pc-windows-msvc
```

Expected: PASS with no errors. If the target cannot be installed in this environment, record the exact failure and do not claim the backend compile-checked; continue with the rest of the plan.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock src/os/windows.rs
git commit -m "feat: add Windows placeholder mapping backend"
```

---

### Task 4: `ByteRingBuf` storage, spans, and capacity management

**Files:**
- Create: `src/ring_buf.rs`
- Modify: `src/lib.rs` (add `mod ring_buf; pub use ring_buf::ByteRingBuf;`)
- Test: `src/ring_buf.rs` (`#[cfg(test)] mod tests`)

**Interfaces:**
- Consumes: `Mapping`, `granularity`, `TryReserveError`, `AllocError`.
- Produces the `ByteRingBuf` type and these methods (exact signatures):
  - `pub fn new() -> Self`
  - `pub fn with_capacity(capacity: usize) -> Self`
  - `pub fn try_with_capacity(capacity: usize) -> Result<Self, TryReserveError>`
  - `pub fn len(&self) -> usize`, `pub fn capacity(&self) -> usize`
  - `pub fn is_empty(&self) -> bool`, `pub fn is_full(&self) -> bool`
  - `pub fn capacity_granularity() -> usize`
  - `pub fn as_slice(&self) -> &[u8]`, `as_mut_slice(&mut self) -> &mut [u8]`
  - `pub fn writable(&mut self) -> &mut [u8]`, `pub fn commit(&mut self, n: usize)`, `pub fn consume(&mut self, n: usize)`
  - `pub fn reserve(&mut self, additional: usize)`, `try_reserve`, `reserve_exact`, `try_reserve_exact`, `shrink_to(&mut self, min_capacity: usize)`, `shrink_to_fit`
  - `unsafe impl Send for ByteRingBuf {}` and `unsafe impl Sync for ByteRingBuf {}` (unique ownership; `&self` only reads).
  - Private: `assert_process`, `write_index`, `grow_to`, `copy_readable_to`, `round_up`, `MAX_CAPACITY`.
- Queue/accessor methods (`push_*`, `pop_*`, `front`/`back`/`get`, `truncate`, `clear`, `extend_from_slice`, iterators, traits) come in Tasks 5–7; this task's tests only use spans and capacity.

- [ ] **Step 1: Write the failing core tests**

Add tests covering:

```rust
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
    for (i, slot) in b.writable().iter_mut().enumerate() { *slot = pat(i); }
    b.commit(g);
    assert_eq!(b.len(), g);
    assert!(b.as_slice().iter().copied().eq((0..g).map(pat)));
    b.consume(g / 2);
    assert_eq!(b.len(), g - g / 2);
    assert_eq!(b.as_slice()[0], pat(g / 2));
}

#[test]
fn wrap_boundary_states() {
    let g = ByteRingBuf::capacity_granularity();
    let mut b = ByteRingBuf::with_capacity(g);
    let pat = |i: usize| (i % 251) as u8;
    for (i, slot) in b.writable().iter_mut().enumerate() { *slot = pat(i); }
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
    for (i, slot) in b.writable().iter_mut().enumerate() { *slot = (i % 251) as u8; }
    b.commit(g);
    b.consume(g / 3);
    let before: std::vec::Vec<u8> = b.as_slice().to_vec();
    b.reserve(g);
    assert!(b.capacity() >= g + b.len());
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
    for (i, slot) in b.writable().iter_mut().take(g).enumerate() { *slot = (i % 251) as u8; }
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
    let mut b = ByteRingBuf::new();
    assert!(b.writable().is_empty());
    b.commit(0);
    b.consume(0);
    b.reserve(0);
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
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --lib ring_buf::tests`
Expected: FAIL to compile — `ByteRingBuf` is not defined.

- [ ] **Step 3: Implement the core**

- `struct ByteRingBuf { mapping: Option<Mapping>, start: usize, len: usize, cap: usize }`.
- `len()`/`capacity()` return the fields; `is_empty() == (len == 0)`; `is_full() == (len == cap)` (so an empty zero-capacity buffer is full, matching `VecDeque`'s `len == capacity` definition).
- `assert_process` is `#[inline]`; in debug builds it calls `mapping.assert_process()` when `mapping.is_some()`; in release it is empty. Call it at the start of every data-touching or state-changing method.
- `capacity_granularity()` calls `crate::os::granularity()` and panics with `TryReserveError` Display if the OS reports an invalid value.
- `try_with_capacity(n)`: `n == 0` → empty; else `round_up(n, g)` → `Mapping::new` → map `AllocError` into `TryReserveError`.
- `with_capacity` unwraps with `panic!("{err}")`.
- `round_up(n, g)` uses checked arithmetic and returns `Result<usize, TryReserveError>`; `MAX_CAPACITY = (isize::MAX as usize / 2) / g * g`.
- `as_slice`/`writable` use `core::slice::from_raw_parts[_mut]` at `base + start` / `base + write_index`; for `cap == 0` or empty results, return `&[]`/`&mut []` (use a dangling `NonNull::<u8>::dangling().as_ptr()` for the mutable empty case).
- `write_index = start + len; if write_index >= cap { write_index -= cap }`.
- `commit(n)` asserts `n <= cap - len`, then `len += n`.
- `consume(n)` asserts `n <= len`, then `start = start + n; if start >= cap { start -= cap }; len -= n; if len == 0 { start = 0; }`.
- `grow_to(requested)` allocates a new `Mapping`, copies `len` readable bytes to offset 0 with `copy_nonoverlapping`, swaps it in, sets `start = 0`, `cap = new_cap`. On failure the old mapping is untouched.
- `reserve(additional)`: `needed = len.checked_add(additional).ok_or(capacity overflow)?`; no-op if `needed <= cap`; target = `max(cap.checked_mul(2).unwrap_or(usize::MAX), needed)`; `grow_to(target)`.
- `try_reserve` returns the error; `reserve` panics with `"{err}"`.
- `reserve_exact`/`try_reserve_exact` use `target = needed`.
- `shrink_to(min_capacity)`: target = `max(len, min_capacity)`; no-op if `target >= cap`; round up to the granularity and no-op again if the rounded target is `>= cap`; `target == 0` drops the mapping and sets `start = 0`; otherwise allocate/copy/swap. On allocation failure, keep the old mapping (best effort).
- `shrink_to_fit()` = `shrink_to(0)`.
- Add `unsafe impl Send for ByteRingBuf {}` and `unsafe impl Sync for ByteRingBuf {}` with `// SAFETY:` comments: the buffer uniquely owns its mapping, every mutation needs `&mut self`, and all `&self` methods only read initialized bytes and metadata.

- [ ] **Step 4: Run to verify pass**

Run: `cargo test --lib ring_buf::tests`
Expected: PASS (all tests above).

- [ ] **Step 5: Commit**

```bash
git add src/lib.rs src/ring_buf.rs
git commit -m "feat: add ByteRingBuf storage, spans, and capacity management"
```

---

### Task 5: Queue operations and fallible push variants

**Files:**
- Modify: `src/ring_buf.rs`
- Test: `src/ring_buf.rs` (extend the existing test module)

**Interfaces:**
- Consumes: Task 4's `ByteRingBuf` internals.
- Produces:
  - `push_back`, `push_front`, `push_back_mut`, `push_front_mut`
  - `pop_front`, `pop_back`
  - `front`, `back`, `front_mut`, `back_mut`, `get`, `get_mut`
  - `try_push_back`, `try_push_front`, `try_push_back_within_capacity`, `try_push_front_within_capacity` (all `Result<&mut u8, u8>`)
  - `extend_from_slice(&mut self, src: &[u8])`
  - `truncate(&mut self, len: usize)`, `clear(&mut self)`

- [ ] **Step 1: Write the failing queue tests**

```rust
#[test]
fn push_back_pop_front_roundtrip() {
    let mut b = ByteRingBuf::new();
    for x in 0..=255u8 { b.push_back(x); }
    for x in 0..=255u8 { assert_eq!(b.pop_front(), Some(x)); }
    assert!(b.is_empty());
}

#[test]
fn push_front_pop_back_roundtrip() {
    let mut b = ByteRingBuf::new();
    for x in 0..=255u8 { b.push_front(x); }
    for x in 0..=255u8 { assert_eq!(b.pop_back(), Some(x)); }
    assert!(b.is_empty());
}

#[test]
fn queue_wraps() {
    let g = ByteRingBuf::capacity_granularity();
    let mut b = ByteRingBuf::with_capacity(g);
    for i in 0..g { b.push_back((i % 251) as u8); }
    for _ in 0..g / 2 { b.pop_front(); }
    for i in 0..g / 2 { b.push_back((i % 251) as u8); }
    assert_eq!(b.len(), g);
    let expected = ((g / 2) % 251) as u8;
    assert_eq!(b.front(), Some(&expected));
}

#[test]
fn push_grows_and_preserves_order() {
    let g = ByteRingBuf::capacity_granularity();
    let mut b = ByteRingBuf::with_capacity(g);
    for i in 0..=g { b.push_back((i % 251) as u8); }
    assert!(b.capacity() > g);
    let expected: std::vec::Vec<u8> = (0..=g).map(|i| (i % 251) as u8).collect();
    assert_eq!(b.as_slice(), &expected[..]);
}

#[test]
fn within_capacity_never_grows() {
    let g = ByteRingBuf::capacity_granularity();
    let mut b = ByteRingBuf::with_capacity(g);
    for i in 0..g { b.push_back((i % 251) as u8); }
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
    for i in 0..g { b.push_back((i % 251) as u8); }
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
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --lib ring_buf::tests`
Expected: FAIL to compile — queue methods are missing.

- [ ] **Step 3: Implement queue operations**

- `push_back(value)`: if full, `reserve(1)`; write at `write_index`; `len += 1`.
- `push_front(value)`: if full, `reserve(1)`; `start = if start == 0 { cap - 1 } else { start - 1 }`; write at `base + start`; `len += 1`.
- `push_back_mut`/`push_front_mut`: same, return `&mut *base.add(index)` after incrementing `len`.
- `pop_front`: `len == 0` → `None`; read `base + start`; advance `start` with wrap; `len -= 1`; normalize `start = 0` when empty.
- `pop_back`: read `base + start + len - 1` after `len -= 1`; normalize.
- `front`/`back`/`get` use the same index math; `front_mut`/`back_mut`/`get_mut` return mutable references.
- `try_push_back(value)`: if full and `try_reserve(1)` fails, return `Err(value)`; otherwise write and return `Ok(&mut ...)`. `try_push_front` is the front mirror.
- `try_push_back_within_capacity(value)`: if full return `Err(value)`; otherwise write and return `Ok(&mut ...)`. The front variant mirrors it.
- `extend_from_slice(src)`: `reserve(src.len())`; copy `src` into `writable()`; `commit(src.len())`.
- `truncate(n)`: if `n < len`, set `len = n`; if that makes `len == 0`, set `start = 0`.
- `clear()`: set `len = 0` and `start = 0`; keep the mapping and capacity.
- Call `assert_process()` at the start of every method.

- [ ] **Step 4: Run to verify pass**

Run: `cargo test --lib ring_buf::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/ring_buf.rs
git commit -m "feat: add ByteRingBuf queue operations and fallible pushes"
```

---

### Task 6: Collection traits, iterators, and `IntoIter`

**Files:**
- Create: `src/into_iter.rs`
- Modify: `src/lib.rs` (`mod into_iter; pub use into_iter::IntoIter;`), `src/ring_buf.rs` (impls)
- Test: `src/ring_buf.rs` and `src/into_iter.rs`

**Interfaces:**
- Consumes: `ByteRingBuf` core/queue methods.
- Produces: `Default`, `Debug`, `Clone`, `PartialEq`, `Eq`, `Deref<[u8]>`, `DerefMut`, `iter`, `iter_mut`, `IntoIterator` for owned/`&`/`&mut`, `IntoIter`, `Extend<u8>`, `Extend<&u8>`, `FromIterator<u8>`.

- [ ] **Step 1: Write the failing trait tests**

```rust
#[test]
fn iter_and_iter_mut() {
    let mut b = ByteRingBuf::new();
    b.extend_from_slice(&[1, 2, 3]);
    assert!(b.iter().copied().eq([1, 2, 3]));
    for x in b.iter_mut() { *x += 10; }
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
    assert_eq!((&b).into_iter().copied().collect::<std::vec::Vec<_>>(), [1, 2, 3]);
    for x in &mut b { *x += 1; }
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
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --lib ring_buf::tests into_iter`
Expected: FAIL to compile — traits and `IntoIter` are missing.

- [ ] **Step 3: Implement**

- `impl Default`: `Self::new()`.
- `impl Debug`: `f.debug_list().entries(self.iter()).finish()`.
- `impl Clone`: `let mut out = Self::with_capacity(self.len()); out.extend_from_slice(self.as_slice()); out`.
- `impl PartialEq`/`Eq`: compare `as_slice()`.
- `impl Deref`/`DerefMut`: return `as_slice()`/`as_mut_slice()`.
- `iter`/`iter_mut`: `as_slice().iter()` / `as_mut_slice().iter_mut()`.
- `IntoIterator for ByteRingBuf` → `IntoIter { buf: self }`; `for &ByteRingBuf` → slice iter; `for &mut ByteRingBuf` → slice iter mut.
- `IntoIter` in `src/into_iter.rs`: `pub struct IntoIter { buf: ByteRingBuf }`; `next` = `buf.pop_front()`, `next_back` = `buf.pop_back()`, `size_hint`/`len` from `buf.len()`, `ExactSizeIterator`, `FusedIterator`. The owned `ByteRingBuf` drops the mapping when the iterator drops.
- `Extend<u8>`: get `size_hint().0`, `reserve(lower)`, then `push_back` each item. `Extend<&u8>` delegates by copying. `FromIterator<u8>`: `let mut out = Self::new(); out.extend(iter); out`.

- [ ] **Step 4: Run to verify pass**

Run: `cargo test --lib ring_buf::tests into_iter`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/lib.rs src/ring_buf.rs src/into_iter.rs
git commit -m "feat: add collection traits and iterators"
```

---

### Task 7: Fixed-capacity `bytes::Buf` and `BufMut`

**Files:**
- Create: `src/buf.rs`
- Modify: `src/lib.rs` (`mod buf;`)
- Test: `src/buf.rs`

**Interfaces:**
- Consumes: `ByteRingBuf` spans and queue methods.
- Produces: `impl bytes::Buf for ByteRingBuf` and `unsafe impl bytes::BufMut for ByteRingBuf`.

- [ ] **Step 1: Write the failing Buf/BufMut tests**

```rust
use bytes::{Buf, BufMut};

#[test]
fn buf_reads_and_advances() {
    let mut b = ByteRingBuf::new();
    b.extend_from_slice(b"hello");
    assert_eq!(b.remaining(), 5);
    assert_eq!(b.chunk(), b"hello");
    b.advance(2);
    assert_eq!(b.chunk(), b"llo");
    assert_eq!(b.remaining(), 3);
}

#[test]
fn buf_advance_past_remaining_panics() {
    let mut b = ByteRingBuf::new();
    b.extend_from_slice(b"x");
    let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.advance(2)));
    assert!(got.is_err());
}

#[test]
fn buf_chunk_is_whole_readable_span_when_wrapped() {
    let g = ByteRingBuf::capacity_granularity();
    let mut b = ByteRingBuf::with_capacity(g);
    b.commit(g);
    b.consume(g / 2);
    b.commit(g / 4); // start + len > cap
    assert_eq!(b.chunk(), b.as_slice());
    assert_eq!(b.chunk().len(), 3 * g / 4);
}

#[test]
fn buf_mut_remaining_is_fixed() {
    let g = ByteRingBuf::capacity_granularity();
    let mut b = ByteRingBuf::with_capacity(g);
    assert_eq!(b.remaining_mut(), g);
    b.put_slice(b"abc");
    assert_eq!(b.remaining_mut(), g - 3);
    assert_eq!(b.as_slice(), b"abc");
}

#[test]
fn buf_mut_chunk_empty_iff_full() {
    let g = ByteRingBuf::capacity_granularity();
    let mut b = ByteRingBuf::with_capacity(g);
    assert!(b.chunk_mut().len() != 0);
    b.put_slice(&std::vec![0u8; g]);
    assert!(b.chunk_mut().len() == 0);
    assert_eq!(b.remaining_mut(), 0);
}

#[test]
fn buf_mut_advance_past_remaining_panics() {
    let g = ByteRingBuf::capacity_granularity();
    let mut b = ByteRingBuf::with_capacity(g);
    let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        b.advance_mut(g + 1)
    }));
    assert!(got.is_err());
}

#[test]
fn buf_mut_put_slice_over_capacity_panics() {
    let g = ByteRingBuf::capacity_granularity();
    let mut b = ByteRingBuf::with_capacity(g);
    let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        b.put_slice(&std::vec![0u8; g + 1]);
    }));
    assert!(got.is_err());
    // bytes 1.12's default put_slice checks remaining_mut before writing,
    // so the fixed-capacity buffer is unchanged and never grew.
    assert_eq!(b.len(), 0);
    assert_eq!(b.capacity(), g);
}

#[test]
fn buf_mut_zero_capacity() {
    let mut b = ByteRingBuf::new();
    assert_eq!(b.remaining_mut(), 0);
    assert!(b.chunk_mut().len() == 0);
    unsafe { b.advance_mut(0) };
    assert_eq!(b.len(), 0);
}
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --lib buf::tests`
Expected: FAIL to compile — no `Buf`/`BufMut` impls.

- [ ] **Step 3: Implement `src/buf.rs`**

```rust
impl bytes::Buf for ByteRingBuf {
    fn remaining(&self) -> usize { self.len() }
    fn chunk(&self) -> &[u8] { self.as_slice() }
    fn advance(&mut self, cnt: usize) { self.consume(cnt); }
}

unsafe impl bytes::BufMut for ByteRingBuf {
    fn remaining_mut(&self) -> usize { self.capacity() - self.len() }
    unsafe fn advance_mut(&mut self, cnt: usize) { self.commit(cnt); }
    fn chunk_mut(&mut self) -> &mut bytes::buf::UninitSlice {
        let spare = self.writable();
        let ptr = spare.as_mut_ptr();
        let len = spare.len();
        unsafe { bytes::buf::UninitSlice::from_raw_parts_mut(ptr, len) }
    }
}
```

`commit`/`consume` supply the panic messages. `chunk_mut` returns the whole spare span, so it is empty iff `remaining_mut() == 0`. Do not grow.

- [ ] **Step 4: Run to verify pass**

Run: `cargo test --lib buf::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/lib.rs src/buf.rs
git commit -m "feat: implement fixed-capacity Buf and BufMut"
```

---

### Task 8: Differential model test

**Files:**
- Create: `tests/model.rs`
- Test: itself

**Interfaces:**
- Consumes: the public `ByteRingBuf` API.
- Produces: a randomized correctness net.

- [ ] **Step 1: Write the model test**

Use a deterministic xorshift64 PRNG and `std::collections::VecDeque<u8>`:

```rust
use std::collections::VecDeque;
use libringbuf::ByteRingBuf;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13; x ^= x >> 7; x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize { (self.next() as usize) % n }
}

#[test]
fn randomized_against_vecdeque() {
    let g = ByteRingBuf::capacity_granularity();
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut buf = ByteRingBuf::with_capacity(2 * g);
    let mut model = VecDeque::new();

    for _ in 0..20_000 {
        match rng.below(10) {
            0 => { let v = rng.next() as u8; buf.push_back(v); model.push_back(v); }
            1 => { let v = rng.next() as u8; buf.push_front(v); model.push_front(v); }
            2 => assert_eq!(buf.pop_front(), model.pop_front()),
            3 => assert_eq!(buf.pop_back(), model.pop_back()),
            4 => { let n = rng.below(model.len() + 1); buf.truncate(n); model.truncate(n); }
            5 => { buf.clear(); model.clear(); }
            6 => {
                let n = rng.below(2 * g) + 1;
                let v: Vec<u8> = (0..n).map(|i| (i as u8).wrapping_add(rng.next() as u8)).collect();
                buf.extend_from_slice(&v);
                model.extend(v);
            }
            7 => {
                let n = rng.below(2 * g);
                match buf.try_reserve(n) {
                    Ok(()) => assert!(buf.capacity() >= buf.len() + n),
                    Err(_) => {}
                }
            }
            8 => buf.reserve(rng.below(g) + 1),
            9 => buf.shrink_to(rng.below(g)),
        }

        assert_eq!(buf.len(), model.len());
        assert!(buf.as_slice().iter().copied().eq(model.iter().copied()));
        assert!(buf.capacity() == 0 || buf.capacity() % g == 0);
        assert!(buf.capacity() >= buf.len());
        assert_eq!(buf.is_empty(), model.is_empty());
    }
}
```

Add a deterministic boundary sweep:

```rust
#[test]
fn every_reachable_start_len_boundary() {
    let g = ByteRingBuf::capacity_granularity();
    let cap = 4 * g;
    let pat = |i: usize| (i % 251) as u8;
    for &start in &[0usize, 1, g / 2, g, g - 1] {
        for &len in &[0usize, 1, g / 2, g - 1, g, cap - g, cap - 1, cap] {
            let mut b = ByteRingBuf::with_capacity(cap);
            for (i, slot) in b.writable().iter_mut().enumerate() { *slot = pat(i); }
            b.commit(cap);
            b.consume(start);
            let current = b.len();
            if len > current { b.commit(len - current); }
            else { b.consume(current - len); }

            assert_eq!(b.len(), len, "start={start} len={len}");
            let before: std::vec::Vec<u8> = b.as_slice().to_vec();
            let spare = b.writable().len();
            assert_eq!(spare, cap - len);
            for x in b.writable() { *x = 0xEE; }
            assert_eq!(b.as_slice(), &before[..], "readable/writable overlap at start={start} len={len}");
        }
    }
}
```

- [ ] **Step 2: Run**

Run: `cargo test --test model`
Expected: PASS. If it fails, fix the invariant it exposes (likely the wrap index math); do not weaken the test.

- [ ] **Step 3: Commit**

```bash
git add tests/model.rs
git commit -m "test: add randomized VecDeque differential model"
```

---

### Task 9: README, crate docs, licenses, and metadata

**Files:**
- Create: `README.md`, `LICENSE-MIT`, `LICENSE-APACHE`
- Modify: `src/lib.rs` (`#![doc = include_str!("../README.md")]`), `Cargo.toml`
- Test: doc tests

**Interfaces:**
- Consumes: the finished public API.
- Produces: publishable documentation and metadata.

- [ ] **Step 1: Write the README**

Include: what/why, the ASCII two-view diagram, guarantees (`as_slice`/`writable` are one span, no memmove on consume), the HTTP read-loop example, platform matrix, capacity granularity (page on Unix, 64 KiB Windows), the Windows 64 KiB commit tradeoff, `BufMut` fixed-capacity caveat, `no_std` note, and the no-fork constraint (create buffers after fork; debug-only pid assertion; release has no check).

Make the first example a compiling `rust` block:

```rust
use libringbuf::ByteRingBuf;
use std::io::Read;

let mut buf = ByteRingBuf::with_capacity(8192);
let mut src = std::io::Cursor::new(b"GET / HTTP/1.1\r\n\r\n");
while !buf.is_full() {
    let n = src.read(buf.writable()).unwrap();
    if n == 0 { break; }
    buf.commit(n);
}
assert!(buf.as_slice().starts_with(b"GET "));
buf.consume(4);
assert!(buf.as_slice().starts_with(b"/ HTTP"));
```

The HTTP loop itself may be a `text` block using `parser.parse`; it need not compile.

- [ ] **Step 2: Add crate docs and metadata**

- Replace the simple `//!` line in `src/lib.rs` with `#![doc = include_str!("../README.md")]` (this attribute goes before the modules).
- Cargo.toml:

```toml
readme = "README.md"
keywords = ["ring-buffer", "mmap", "zero-copy", "buffer"]
categories = ["memory-management", "network-programming"]
include = ["src/**/*", "Cargo.toml", "README.md", "LICENSE-*", "benches/**/*", "examples/**/*"]
```

- Add standard MIT and Apache-2.0 license texts.

- [ ] **Step 3: Run the doc tests**

Run: `cargo test --doc`
Expected: PASS (the README example compiles and runs).

Run: `cargo doc --no-deps`
Expected: PASS, no broken intra-doc links.

- [ ] **Step 4: Commit**

```bash
git add README.md LICENSE-MIT LICENSE-APACHE Cargo.toml src/lib.rs
git commit -m "docs: add README, crate docs, and license metadata"
```

---

### Task 10: Criterion benchmarks

**Files:**
- Create: `benches/ring_buf.rs`
- Modify: `Cargo.toml` (dev-dependency + `[[bench]]`)

**Interfaces:**
- Consumes: public API.
- Produces: `cargo bench` harness and evidence for the performance claims.

- [ ] **Step 1: Add criterion**

```toml
[dev-dependencies]
criterion = "0.8"

[[bench]]
name = "ring_buf"
harness = false
```

- [ ] **Step 2: Write the benchmarks**

Groups:
- `fill_drain`: write/read a 64 KiB buffer in chunks.
- `wrapped_scan`: fill, consume a prefix, refill, scan `as_slice()` — the HTTP case.
- `push_pop`: per-byte `push_back`/`pop_front`.
- `growth`: grow from one page to 1 MiB with `reserve`.

Use `std::hint::black_box` to keep the work. Do not benchmark the fork/pid path (debug-only).

- [ ] **Step 3: Compile and run a quick pass**

Run: `cargo bench --no-run`
Expected: PASS.

Run: `cargo bench -- --quick`
Expected: completes; record the numbers in the commit message or a comment. Do not gate on a threshold.

- [ ] **Step 4: Commit**

```bash
git add Cargo.toml Cargo.lock benches/ring_buf.rs
git commit -m "perf: add criterion benchmarks"
```

---

### Task 11: Docker test matrix

**Files:**
- Create: `docker/Dockerfile.debian`, `docker/Dockerfile.alpine`, `docker/Dockerfile.valgrind` (or a valgrind stage), `docker/windows/Dockerfile`, `docker/README.md`, `.dockerignore`
- Create: `compose.yaml`
- Test: `docker compose config --quiet`

**Interfaces:**
- Consumes: the crate and its tests.
- Produces: reproducible Linux glibc/musl/valgrind checks and a Windows-container path.

- [ ] **Step 1: Write the Dockerfiles**

- Debian: `ARG RUST_VERSION=1.99`, `FROM rust:${RUST_VERSION}-bookworm`, `RUN rustup component add rustfmt clippy`, copy the repo, default command runs fmt, clippy `-D warnings`, `cargo test --lib --bins --tests --examples`, `cargo test --release --lib --bins --tests --examples`, `cargo test --doc`.
- Alpine: `FROM rust:${RUST_VERSION}-alpine` (musl), same tests via `sh -lc`.
- Valgrind: Debian base, `apt-get install -y valgrind`, build the test binary with `cargo test --no-run`, locate the executable under `target/debug/deps/libringbuf-*`, run `valgrind --leak-check=full --error-exitcode=1`.
- Windows: `# escape=``, `FROM mcr.microsoft.com/windows/servercore:ltsc2022`, install Rust via `rustup-init.exe`, copy, `cargo test`. This must be built on a Windows host; CI uses a native runner instead.
- `docker/README.md`: commands, buildx/QEMU notes, the macOS/Windows limitations, and the note that the local Docker socket may be unavailable.
- `.dockerignore`: `target/`, `.git/`, `docs/`, `.github/`. Keep `benches/`, `tests/`, and `Cargo.lock`; clippy `--all-targets` and `cargo bench` need the declared bench target to exist.

- [ ] **Step 2: Write `compose.yaml`**

Services `debian`, `alpine`, `valgrind`; build contexts `.; dockerfile: docker/...`; no host network; `working_dir: /src`.

- [ ] **Step 3: Validate the compose file**

Run: `docker compose config --quiet`
Expected: exit 0. (This parses without the daemon.)

If the daemon is available, additionally run `docker compose build` and `docker compose run --rm debian`. If not, record that the files are CI-only.

- [ ] **Step 4: Commit**

```bash
git add compose.yaml .dockerignore docker/
git commit -m "test: add Docker Linux/valgrind matrix"
```

---

### Task 12: CI workflow and cross-target checks

**Files:**
- Create: `.github/workflows/ci.yml`
- Test: workflow YAML review + `cargo check --target`

**Interfaces:**
- Consumes: all previous tasks.
- Produces: native Linux/macOS/Windows CI, MSRV, Docker, and cross-check jobs.

- [ ] **Step 1: Write the workflow**

Jobs:
- `test`: matrix `ubuntu-latest`, `macos-latest`, `windows-latest`; stable toolchain with rustfmt/clippy; fmt check, clippy `-D warnings`, `cargo test --lib --bins --tests --examples`, `cargo test --doc`, `cargo doc --no-deps`.
- `msrv`: Ubuntu + Rust 1.85, `cargo build --lib` (dev-deps may require newer; do not compile tests here).
- `docker`: Ubuntu; `docker compose build`, run `debian` and `alpine`; valgrind service.
- `cross-check`: Ubuntu; `rustup target add x86_64-pc-windows-msvc aarch64-apple-darwin`; `cargo check --target ...`.
- Cache cargo registry/target with `Swatinem/rust-cache@v2`; use `dtolnay/rust-toolchain@stable`.

- [ ] **Step 2: Run the cross-checks locally**

```bash
rustup target add x86_64-pc-windows-msvc aarch64-apple-darwin
cargo check --target x86_64-pc-windows-msvc
cargo check --target aarch64-apple-darwin
```

Expected: both PASS. If a target cannot be installed here, record the exact failure; the CI job remains the verification path.

- [ ] **Step 3: Validate the YAML**

If `python3` is available: `python3 -c "import yaml,sys; yaml.safe_load(open('.github/workflows/ci.yml'))"`. Otherwise inspect it; no YAML linter is assumed.

- [ ] **Step 4: Commit**

```bash
git add .github/workflows/ci.yml
git commit -m "ci: add platform, Docker, MSRV, and cross-check jobs"
```

---

### Task 13: Final verification and leak check

**Files:**
- Create: `tests/leak.rs`
- Modify: any files needed by fixes
- Test: full suite

**Interfaces:**
- Consumes: everything.
- Produces: the release gate.

- [ ] **Step 1: Add the Linux leak test**

```rust
#[cfg(target_os = "linux")]
#[test]
fn repeated_create_drop_does_not_grow_maps() {
    use libringbuf::ByteRingBuf;
    let gran = ByteRingBuf::capacity_granularity();
    let maps = || std::fs::read_to_string("/proc/self/maps").unwrap().lines().count();
    let before = maps();
    for _ in 0..100 { drop(ByteRingBuf::with_capacity(gran)); }
    let after = maps();
    assert!(after <= before + 4, "mapping leak: {before} -> {after}");
}
```

- [ ] **Step 2: Run the full gate**

```bash
cargo build --lib
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --lib --bins --tests --examples
cargo test --release --lib --bins --tests --examples
cargo test --doc
cargo doc --no-deps
cargo bench --no-run
docker compose config --quiet
```

Expected: all exit 0. `docker compose build/run` is expected to fail here if the daemon is unavailable; record that and rely on CI.

- [ ] **Step 3: Cross-target gate (if targets are installed)**

```bash
cargo check --target x86_64-pc-windows-msvc
cargo check --target aarch64-apple-darwin
```

Expected: PASS, or a recorded environment limitation.

- [ ] **Step 4: Fix anything the gate finds, re-run, and commit**

```bash
git add -A
git commit -m "chore: final verification fixes"
```

If there is nothing to fix, use an empty commit only if a marker is desired; otherwise skip the commit.

---

## Self-Review Notes

- **Spec coverage:** prototype removal/errors (Task 1), Unix backends (Task 2), Windows backend (Task 3), storage/spans/capacity (Task 4), queue/try variants (Task 5), collection traits (Task 6), Buf/BufMut (Task 7), differential tests (Task 8), docs/metadata (Task 9), benchmarks (Task 10), Docker (Task 11), CI/cross-check (Task 12), final gate (Task 13). Fork is the documented no-fork constraint with the debug pid test in Task 4.
- **Boundary tests:** Task 4 `wrap_boundary_states`; Task 5 `queue_wraps`; Task 8 model.
- **Overflow:** Task 4 `try_reserve_overflow_is_an_error`, `reserve_overflow_panics`.
- **Zero capacity:** Task 4 `zero_capacity_is_valid`, Task 7 `buf_mut_zero_capacity`.
- **BufMut:** Task 7 `buf_mut_*`.
- **Fork misuse:** Task 4 `debug_pid_misuse_panics`.
- **Platform gap:** Task 3/12 compile-checks; Task 12 native CI. No false claim of runtime verification on macOS/Windows.
