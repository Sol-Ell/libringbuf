# `libringbuf` — mirrored (magic) ring buffer for zero-copy byte I/O

> **Superseded, 2026-10-24.** This document describes the original byte-only
> `ByteRingBuf` design. It is superseded by
> [`2026-10-24-generic-ring-buffer-design.md`](2026-10-24-generic-ring-buffer-design.md),
> which replaces `ByteRingBuf` with the generic `RingBuf<T>`, adds the full
> `Vec`/`VecDeque` manipulation surface, `Drain`, `retain`, `map`, and optional
> `bytes`/`serde` support. This document is kept for historical context; where
> the two disagree, the 2026-10-24 design is authoritative.

**Status:** superseded (see banner)
**Date:** 2026-10-23
**Crate:** `libringbuf` (`ByteRingBuf`)

## 1. Intent

A high-performance HTTP implementation reads a message from a file descriptor in
pieces. Between reads, the parser needs the still-unconsumed bytes as one
contiguous slice. A normal ring buffer splits that slice at the wrap point, so an
implementation either copies the pending bytes to the front or teaches every
parser and vectored-read site about two spans. Both costs land on the hot path.

This library provides the storage that removes that choice. The backing memory is
mapped **twice, back to back**, so virtual byte `i` and virtual byte `i + capacity`
are the same physical byte. The pending region is therefore always one
`&[u8]`, and the free region after the write cursor is always one `&mut [u8]`,
even when the logical message wraps. Consuming bytes moves a start index; it
never moves a message.

It is a single-owner byte collection with the familiar `VecDeque<u8>` operations,
not a generic `ByteRingBuf<T>`, not a lock-free queue, and not an IPC object. The
double mapping is the optimization; the public API is an ordinary buffer with a
few byte-specific extras for the read path.

The target server is single-process and does not `fork()`. Fork is therefore not
a supported buffer lifetime: the `MAP_SHARED` pages are inherited by a child, so
a buffer must be created and used only in the process that owns it. If a program
does fork, create the buffer after the fork in the process that will use it.
Debug builds record the creating process id and assert it on data access, so
accidental cross-process use panics loudly in tests; release builds pay nothing.
This is a documented constraint, not a feature.

Target users: the author's HTTP server, and anyone else who wants one-slice
reads/writes without a copy-to-front policy. It is explicitly not intended for
bare metal, wasm, or targets without virtual memory.

## 2. Goals, non-goals, anti-goals

### Goals

- `as_slice()` returns **all** readable bytes as one contiguous slice, at any
  `start`/`len`, with no wrap point.
- `writable()` returns **all** spare bytes as one contiguous mutable slice, at
  any `start`/`len`.
- `consume`/`advance` are O(1) and never move data. Steady-state reads allocate
  nothing.
- A familiar `VecDeque<u8>`-shaped API: `push_back`, `push_front`, `pop_front`,
  `pop_back`, `front`, `back`, `get`, `truncate`, `clear`, `reserve`,
  `shrink_to`, iterators, `Extend`, `FromIterator`, comparison, `Debug`,
  `Clone`, `Deref<[u8]>`.
- Fallible variants follow the convention: names beginning with `try_` return a
  `Result`; names containing `_within_capacity` additionally guarantee **no
  allocation and no capacity change**.
- `bytes::Buf` and `bytes::BufMut` implementations that behave like a
  **fixed-capacity** buffer. `BufMut` never grows the ring; the caller reserves
  explicitly.
- Implemented backends for Linux (and Android), macOS, and Windows 10 1803 /
  Server 2016 or newer. In this pass Linux is runtime-tested; macOS and Windows
  are compile-checked and have native CI workflows authored, but their runtime
  verification is pending until those workflows run. They are not claimed
  first-class until then. Other Unix-like systems are best-effort.
- A documented no-fork constraint with a debug-only process-id assertion; the
  release hot path has no per-operation process check.
- `no_std`-compatible core (`core` + `libc` / `windows-sys`; `bytes` with
  `default-features = false`). Tests and benches use `std`.
- Sound unsafe code with a documented aliasing argument, leak-free failure
  paths, and no public raw-pointer API.

### Non-goals

- Generic element types (`ByteRingBuf<T>`); this is bytes only. **Superseded by
  the 2026-10-24 design: the crate is now generic over `T` (`RingBuf<T>`), with
  support for `Drop` types and zero-sized types.**
- Bare metal, wasm, or targets without a usable virtual-memory primitive.
- Multi-producer / multi-consumer queues, or a split producer/consumer handle
  pair (e.g. `rtrb`-style). One owner.
- Cross-process sharing or a named shared-memory object exposed to users. The
  backing object is private and unlinked/closed as soon as it is mapped.
- Fork support. `MAP_SHARED` pages are inherited by a child, so a buffer must
  not be used in both parent and child; create it after fork. Debug builds detect
  misuse; release builds document it as unsupported (see §5.8.1).
- Growing without ever moving bytes. Growth copies pending bytes once; see
  §5.4. (The only portable way to avoid that is to reserve a maximum up front,
  which changes capacity semantics and still cannot be done in place on
  Windows sections.)
- async-runtime-specific traits. `BufMut` is the integration point; tokio,
  smol, io_uring wrappers, and raw `read(2)` all work through it.
- Overwrite-oldest / lossy modes. The ring is full or it is not.
- Element-shuffling `VecDeque` surface: `insert`, `remove`, `swap_remove`,
  `drain`, `splice`, `extract_if`, `binary_search`, `rotate_*`. They are not on
  the read path; adding them later is not a breaking change.
- `make_contiguous` and `as_slices`: there is only one slice, so these are
  redundant. `as_slice`/`as_mut_slice` are the API.

### Anti-goals (a result that technically works but is a failure)

- A two-span API (`(&[u8], &[u8])`) or a `chunk()` that stops at the wrap point.
  That is the problem this crate exists to remove.
- A `BufMut` that silently reallocates behind the caller's back.
- Silent length/capacity changes on read, or any read path that memmoves data.
- Unsound `Send`/`Sync`, aliasing `&mut` and `&` to the same physical byte,
  use-after-unmap, stale file descriptors, or leaked mappings on error paths.
- Platform abstractions that leak into the public API (no `libc` types, no
  `HANDLE`, no `MAP_*` in signatures).
- Hardcoded page sizes, allocation granularities, or shm-name limits.
- Using a buffer in a forked child without creating a new one (debug builds
  catch it; release builds document it as unsupported and must not silently
  pretend otherwise).

## 3. Constraints

- Rust edition 2024, stable only, MSRV 1.85. No nightly features in the library.
- `#![no_std]` core; `#[cfg(test)] extern crate std;`. Error types implement
  `core::error::Error`.
- Dependencies: `bytes` (no default features), `libc` on Unix, `windows-sys`
  0.61 on Windows. `num` is removed. `criterion` is a dev-dependency only.
- Capacity is reported and rounded in **allocation granularity units**: the
  page size on Unix (queried with `sysconf(_SC_PAGESIZE)`; 16 KiB on Apple
  Silicon, 4 KiB typical elsewhere) and `dwAllocationGranularity` on Windows
  (64 KiB typical, queried with `GetSystemInfo`). Nothing hardcodes 4096/64 KiB.
- All mapped bytes are initialized to zero by the kernel before first use. This
  is a guarantee we rely on, not an implementation detail we hide:
  - POSIX shm: "newly allocated bytes ... are automatically initialized to 0"
    (`shm_open(3)`).
  - `memfd_create(2)`: anonymous memory, zero-filled.
  - Windows pagefile-backed section: "The initial contents of the pages in a
    file mapping object backed by the operating system paging file are 0
    (zero)" (`CreateFileMappingW`).
- No background threads, signals, `userfaultfd`, huge pages, or `madvise` tuning
  in v1.
- Windows placeholder APIs (`VirtualAlloc2`, `MapViewOfFile3`) are resolved at
  runtime, so the binary still loads on hosts without them and returns
  `TryReserveError::Unsupported` instead of failing the loader.
- Error paths must close every fd/handle and unmap every reservation. Drop must
  not panic.
- Fork is out of scope and unsupported. `MAP_SHARED` pages are inherited by a
  child; buffers must be created in the process that uses them. Debug builds
  store the creating pid in the mapping and `debug_assert!` it on data access;
  release builds omit the field and the check. The target server does not fork.
- Verification status in this workspace: Linux is runtime-tested. macOS and
  Windows are compile-checked and CI-authored only; the Docker socket is not
  accessible here, so neither the Docker matrix nor the native CI can be run in
  this pass. See §5.10.1 and §5.11.

## 4. Approaches considered

Three ways to obtain the mirror were considered (growth by copying is common to
all of them; see §5.4 for why a no-copy arena was dropped).

### A. Uniform file/section-backed mirror — **chosen**

- Linux/Android: `memfd_create` (raw syscall) + `ftruncate` + two
  `MAP_SHARED | MAP_FIXED` maps.
- macOS/BSD: `shm_open` with a short unique name, unlink immediately,
  `ftruncate`, two `MAP_SHARED | MAP_FIXED` maps.
- Windows: pagefile-backed section + `VirtualAlloc2` placeholder +
  two `MapViewOfFile3(..., MEM_REPLACE_PLACEHOLDER)` views.

One concept — "backing object mapped twice" — three thin backends. Small unsafe
surface, no address-selection race, kernel-zeroed pages, no named object
survives. Cost: Windows 10 1803+ for placeholders, and POSIX shm name limits
(handled by a 13-byte name).

### B. One POSIX path + legacy Windows

`shm_open` on Linux too, and `MapViewOfFileEx` twice on Windows after a
reserve/free cycle. Fewer cfg branches and support back to Windows 7. Rejected:
inherits `/dev/shm` quota and name collisions on Linux (memfd avoids both), and
the Windows path has to pick an address, release it, and hope no other thread
takes it before `MapViewOfFileEx` runs — retries and flakiness for no benefit.

### C. Native alias primitives

memfd on Linux, `mach_vm_remap` on macOS, placeholders on Windows. No shm name
on macOS and the cleanest runtime behavior. Rejected for v1: the Mach VM path is
the most delicate unsafe code in the set, cannot be exercised from the Linux
development environment, and adds a second failure mode without changing the
public API. The macOS backend can be swapped for `mach_vm_remap` later behind
the same private `Mapping` type.

**Why not a no-copy, grow-in-place arena?** It would require reserving a maximum
address range and growing the backing object while moving the second view. A
Windows section cannot be resized, so it would need a new section and a remap of
one side — i.e. the same copy, or an arbitrary max capacity that contradicts
`VecDeque`-style growth and the `try_`/`_within_capacity` distinction. Copying
only at explicit growth is simpler, portable, and invisible to the read path.

## 5. Design

### 5.1 The mirror

```
virtual:   base                                  base + cap
           |<--------- view 1: cap --------->|<--------- view 2: cap --------->|
physical:  |<--------- backing object: cap bytes (same pages) ---------------->|
```

Both views are `PROT_READ | PROT_WRITE` mappings of the same backing range, so a
write through one view is visible through the other. `base + cap + i` and
`base + i` are the same physical byte.

The public consequence:

```
readable  = bytes [start, start + len)        (mod cap; one virtual span)
free      = bytes [start + len, start + cap)  (mod cap; one virtual span)
```

`readable` and `free` partition the `cap` physical byte positions. Each is at
most `cap` bytes long, so neither slice aliases itself, and the two slices never
alias each other even though both lie inside the same 2×cap virtual reservation.

### 5.2 State and invariants

```rust
pub struct ByteRingBuf {
    mapping: Mapping, // `Mapping::empty()` owns no address space and has len 0
    start:   usize,   // 0 <= start < cap, or 0 when cap == 0
    len:     usize,   // 0 <= len <= cap
}
```

`cap` is not stored separately: `cap == mapping.len()`. This keeps the
release layout to four words (`Mapping` is a base pointer plus its capacity,
followed by `start` and `len`). Debug builds add the debug-only pid to
`Mapping`, making the struct five words there.

Invariants:

1. `cap == mapping.len()`; `cap == 0` is represented by the empty sentinel,
   which owns no mapped address space.
2. If `cap > 0`, `cap` is a multiple of the platform granularity, and the
   mapping owns `2 * cap` bytes of address space.
3. `start < cap` (and `start == 0` when `cap == 0`).
4. `len <= cap`.
5. When `len == 0`, `start == 0` (normalized on every operation that empties
   the buffer). This is not required for correctness, but keeps the empty state
   canonical.
6. `cap <= MAX_CAPACITY`, where `MAX_CAPACITY = (isize::MAX as usize) / 2`
   rounded down to the granularity. The factor 2 is the mirror; pointer offsets
   must stay within `isize::MAX`.
7. Every byte of the mapping is initialized (zeroed by the kernel at mapping
   time) and remains initialized. No `MaybeUninit` tracking is needed.
   **Superseded by the 2026-10-24 design:** kernel-zeroed bytes are not
   initialized `T` values for arbitrary `T`. The generic design exposes spare
   slots as `MaybeUninit<T>` and tracks initialization per element; see the
   §5.8 note.
8. In debug builds, `Mapping` records the process id that created it, and every
   data-touching method asserts the current pid matches. Release builds omit the
   field and the check. The zero-capacity sentinel has no address space and is
   not checked.

Debug builds assert these invariants after every public mutating method.

Index arithmetic (all offsets are `usize`, all pointer adds are within the
2×cap reservation):

```
write_i  = start + len;  if write_i >= cap { write_i -= cap }  // start+len < 2*cap
read_ptr = base + start                    // length len;  start + len <= 2*cap
wr_ptr   = base + write_i                  // length cap - len; write_i + (cap-len) <= 2*cap
```

For `get(i)` with `i < len`:

```
off = start + i; if off >= cap { off -= cap }
```

For `pop_back()` (with `len > 0`): read `base + start + len - 1`.

For `push_front(value)` (with `len < cap`):

```
start = if start == 0 { cap - 1 } else { start - 1 };
*base.add(start) = value;
len += 1;
```

`consume(n)` (and `Buf::advance`):

```
assert n <= len;
start += n; if start >= cap { start -= cap }   // n <= len <= cap, so at most one subtraction
len -= n;
if len == 0 { start = 0; }
```

`writable()` returns the `cap - len` bytes starting at `write_i`; `commit(n)`
asserts `n <= cap - len` and does `len += n`.

### 5.3 Public API

> **Superseded API.** The byte-only `ByteRingBuf` surface below was replaced by
> the generic `RingBuf<T>` API in the 2026-10-24 design. Names, signatures, and
> the available operations differ: the generic design adds `Drain`, `retain`,
> `retain_mut`, `map`, `resize`, `split_off`, `append`, `insert`, `remove`,
> and the rest of the `VecDeque` surface. Consult the 2026-10-24 design or the
> rustdoc for the current API.

The collection face is `VecDeque<u8>`, minus element shuffling and two-span
methods, plus the byte/read-path extras. The exact signatures:

```rust
impl ByteRingBuf {
    // construction
    pub fn new() -> Self;                                  // capacity 0, no allocation
    pub fn with_capacity(capacity: usize) -> Self;         // panics on allocation failure
    pub fn try_with_capacity(capacity: usize) -> Result<Self, TryReserveError>;

    // size / capacity
    pub fn len(&self) -> usize;
    pub fn capacity(&self) -> usize;
    pub fn is_empty(&self) -> bool;
    pub fn is_full(&self) -> bool;
    pub fn capacity_granularity() -> usize;                // OS query; see §5.4

    // access
    pub fn front(&self) -> Option<&u8>;
    pub fn back(&self) -> Option<&u8>;
    pub fn front_mut(&mut self) -> Option<&mut u8>;
    pub fn back_mut(&mut self) -> Option<&mut u8>;
    pub fn get(&self, index: usize) -> Option<&u8>;
    pub fn get_mut(&mut self, index: usize) -> Option<&mut u8>;
    pub fn as_slice(&self) -> &[u8];                       // all readable bytes, one span
    pub fn as_mut_slice(&mut self) -> &mut [u8];

    // queue operations (VecDeque semantics: grow when full)
    pub fn push_back(&mut self, value: u8);
    pub fn push_front(&mut self, value: u8);
    pub fn push_back_mut(&mut self, value: u8) -> &mut u8;
    pub fn push_front_mut(&mut self, value: u8) -> &mut u8;
    pub fn pop_front(&mut self) -> Option<u8>;
    pub fn pop_back(&mut self) -> Option<u8>;

    // fallible queue operations; `_within_capacity` never allocates
    pub fn try_push_back(&mut self, value: u8) -> Result<&mut u8, u8>;
    pub fn try_push_front(&mut self, value: u8) -> Result<&mut u8, u8>;
    pub fn try_push_back_within_capacity(&mut self, value: u8) -> Result<&mut u8, u8>;
    pub fn try_push_front_within_capacity(&mut self, value: u8) -> Result<&mut u8, u8>;

    // bulk / trimming
    pub fn extend_from_slice(&mut self, src: &[u8]);
    pub fn truncate(&mut self, len: usize);
    pub fn clear(&mut self);

    // capacity management
    pub fn reserve(&mut self, additional: usize);
    pub fn try_reserve(&mut self, additional: usize) -> Result<(), TryReserveError>;
    pub fn reserve_exact(&mut self, additional: usize);
    pub fn try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError>;
    pub fn shrink_to_fit(&mut self);
    pub fn shrink_to(&mut self, min_capacity: usize);

    // read-path extras
    pub fn writable(&mut self) -> &mut [u8];               // all spare bytes, one span
    pub fn commit(&mut self, n: usize);                    // make n written bytes readable
    pub fn consume(&mut self, n: usize);                   // discard n readable bytes

    // iteration
    pub fn iter(&self) -> core::slice::Iter<'_, u8>;
    pub fn iter_mut(&mut self) -> core::slice::IterMut<'_, u8>;
}

impl Default for ByteRingBuf;                                  // new()
impl Clone for ByteRingBuf;                                    // copies contents; capacity rounds len
impl core::fmt::Debug for ByteRingBuf;                         // list of bytes
impl PartialEq for ByteRingBuf; impl Eq for ByteRingBuf;           // contents only
impl core::ops::Deref for ByteRingBuf { type Target = [u8]; }  // as_slice()
impl core::ops::DerefMut for ByteRingBuf;                      // as_mut_slice()
impl Extend<u8> for ByteRingBuf; impl<'a> Extend<&'a u8> for ByteRingBuf;
impl FromIterator<u8> for ByteRingBuf;
impl IntoIterator for ByteRingBuf;                             // IntoIter { buf }
impl<'a> IntoIterator for &'a ByteRingBuf;                     // slice::Iter
impl<'a> IntoIterator for &'a mut ByteRingBuf;                 // slice::IterMut
impl bytes::Buf for ByteRingBuf;
unsafe impl bytes::BufMut for ByteRingBuf;
unsafe impl Send for ByteRingBuf;
unsafe impl Sync for ByteRingBuf;
```

`IntoIter` pops from the front (and back for `DoubleEndedIterator`), implements
`ExactSizeIterator` + `FusedIterator`, and owns the `ByteRingBuf` so the mapping is
unmapped when it drops.

Semantics, stated against `VecDeque`:

- `push_back`/`push_front` grow amortized when full and panic on allocation
  failure or capacity overflow, exactly like `VecDeque`'s infallible methods.
- `pop_front`/`pop_back` return `Option<u8>`; no growth/shrink.
- `truncate(n)` keeps the first `n` bytes; `clear()` drops all readable bytes
  and keeps capacity.
- `reserve(additional)` ensures `capacity >= len + additional`, may reserve more,
  panics on overflow/allocation failure. `reserve_exact` asks for the minimum,
  which granularity rounding may still enlarge.
- `try_reserve`/`try_reserve_exact` are the same but return
  `Err(TryReserveError)` and preserve contents/capacity on failure.
- `shrink_to_fit`/`shrink_to` lower capacity to `max(len, min_capacity)`,
  rounded up to the granularity (0 when that bound is 0). They are **best
  effort**: if the OS refuses the new mapping, the old capacity is kept. They
  have no `Result` in `VecDeque`, so they do not gain one here.
- `try_push_*` grow if needed and return `Err(value)` if growth fails or
  overflows. `try_push_*_within_capacity` return `Err(value)` immediately when
  full and never allocate or change capacity. Returning the value keeps the
  operation lossless and mirrors `Vec::push_within_capacity`'s
  `Result<&mut T, T>` shape.
- `Deref`/`DerefMut` expose exactly the readable bytes. Indexing, slicing, and
  slice methods work for free.
- `capacity_granularity()` returns the OS query result. It panics only if the OS
  reports an invalid (non-positive or non-power-of-two) granularity, which POSIX
  and Windows do not do. Constructors return `TryReserveError::Unsupported` in
  that impossible case instead of panicking.

Fork is not supported. The mapping is `MAP_SHARED`, so a `fork()` without
`exec()` leaves parent and child referring to the same physical pages. A
`ByteRingBuf` must be created and used in one process; if a program forks, create the
buffer after the fork in the process that will use it. Debug builds record the
creating pid in the mapping and panic on data access from another process;
release builds omit the check and document the constraint. There is no
`clone_after_fork`, no atfork registration, and no poisoned state (see §5.8.1).

### 5.4 Capacity model, growth, and shrink

`cap` is always either 0 or a multiple of the granularity. Therefore:

- `with_capacity(n)` / `try_with_capacity(n)` allocate
  `round_up(n, granularity)`; `n == 0` means no allocation and `capacity() == 0`.
- `capacity() >= requested` always (allocators may round up; ours rounds to the
  mapping unit). `VecDeque` makes the same "at least" promise.
- `round_up(n, g) = ((n + g - 1) / g) * g`, computed with checked arithmetic.
  `MAX_CAPACITY` is enforced before mapping; exceeding it is
  `CapacityOverflow`/panic, never wraparound.

Growth (only from `push_*`, `try_push_*`, `extend_from_slice`, `reserve*`,
`Extend`, `FromIterator`):

```
needed  = len + additional                     // checked
new_cap = max(cap * 2, needed)                 // checked; reserve_exact uses needed
new_cap = round_up(new_cap, granularity)       // checked; <= MAX_CAPACITY
```

A growth step:

1. Allocate a fresh `Mapping` of `new_cap` and get its base pointer.
2. `copy_nonoverlapping(as_slice().as_ptr(), new_base, len)` — one memcpy, in
   logical order. The source can span the old mirror boundary; it is still one
   contiguous virtual span, so this is one contiguous copy.
3. Swap in the new mapping with `start = 0`, `len` unchanged, `cap = new_cap`.
   The new mapping records the current pid in debug builds.
4. Drop the old mapping (unmap).

Failure leaves the old mapping, `start`, `len`, and `cap` untouched; `try_*`
returns `Err`, infallible methods panic. Growth never happens on the read path:
`BufMut`, `writable`, `commit`, `consume`, `as_slice`, `pop_*` cannot allocate or
change capacity. A `read` loop that wants to avoid growth checks
`writable().is_empty()` (or `is_full()`) and reserves explicitly.

Shrink is the same allocate-copy-swap with `target = max(len, min_capacity)`,
rounded up. `target == 0` drops the mapping entirely and sets `cap = 0`,
`start = 0`. `target >= cap` is a no-op. Failure keeps the old capacity.

### 5.5 Errors

`std::collections::TryReserveError` cannot be constructed outside std, so the
crate defines an equivalent public type:

```rust
pub struct TryReserveError { kind: TryReserveErrorKind } // private field

enum TryReserveErrorKind {
    CapacityOverflow,
    Allocation(AllocError), // os_code: i32 (errno or GetLastError)
    Unsupported,            // e.g. Windows placeholders unavailable
}
```

- `Debug`, `Display` ("capacity overflow", "memory allocation failed (os error
  N)", "mirrored memory is not supported on this platform"), and
  `core::error::Error` are implemented. No public constructors; the type is
  returned, not built by users.
- `with_capacity`/`reserve`/`reserve_exact` panic on failure with the same
  `Display` text; `try_*` returns the error.
- `try_push_*` discard the cause and return the byte, per §5.3. Callers that need
  the cause can call `try_reserve(1)` first; the subsequent push-within-capacity
  is infallible.
- No `std::io::Error` in the public API. The crate works without std; OS codes
  are carried for diagnostics, not surfaced as `io::Error`.
- Unsupported targets fail at compile time with a clear `compile_error!`; the
  Windows runtime case (pre-1803) is `Unsupported`.

### 5.6 `bytes::Buf` and `bytes::BufMut`

`Buf`:

- `remaining() == len`;
- `chunk() == as_slice()` — always the whole readable region, never two spans;
- `advance(cnt)` panics if `cnt > len` ("cannot advance past remaining: ..."),
  otherwise calls `consume(cnt)`.

`BufMut` is a **fixed-capacity** implementation (this is the user-visible
contract):

- `remaining_mut() == cap - len` — never `usize::MAX`, never grows;
- `chunk_mut()` is the whole free region as one `UninitSlice`; it is empty **iff**
  `remaining_mut() == 0`, satisfying the `bytes` implementer contract;
- `advance_mut(cnt)` panics if `cnt > remaining_mut()` (the `bytes` docs
  recommend this), otherwise does `commit(cnt)`;
- the returned memory is actually initialized (zeroed), which is stronger than
  `UninitSlice` requires, so a caller that forgets to write is not UB in this
  implementation;
- `put_slice`/`put` panic when the fixed capacity is exhausted, like writing to a
  full fixed buffer. The caller must `reserve` first if it wants more space.

`bytes` is `no_std`-compatible with `default-features = false`, already how the
crate depends on it.

### 5.7 Platform backends

#### 5.7.1 Unix common mapping

1. Query the page size with `sysconf(_SC_PAGESIZE)` (cached in an
   `AtomicUsize`). Reject non-positive/non-power-of-two results as
   `Unsupported`. Never hardcode 4096.
2. Reserve `2 * cap` bytes: `mmap(NULL, 2 * cap, PROT_NONE,
   MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)`. This only reserves address space.
3. Create the backing object and `ftruncate` it to `cap`.
4. Map it twice at fixed addresses:
   `mmap(base, cap, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, fd, 0)` and
   the same at `base + cap`. The reservation is ours, so `MAP_FIXED` cannot
   clobber someone else's mapping.
5. Close the fd. On Linux `memfd` needs no unlink; POSIX shm is unlinked
   immediately after creation.
6. In debug builds, record the creating process id in the `Mapping` (see
   §5.8.1).
7. On any failure: `munmap(base, 2 * cap)`, close the fd, unlink the shm name,
   return `Allocation(os_code)`.
8. `Drop`: `munmap(base, 2 * cap)`.

`cap == 0` never calls any of this.

#### 5.7.2 Linux and Android: `memfd_create`

- Use the `memfd_create(2)` syscall directly (`libc::syscall` with
  `SYS_memfd_create`) rather than a libc wrapper, so old glibc/bionic does not
  matter. Flags: `MFD_CLOEXEC`. Name: `"libringbuf"` (debug-only, no namespace
  collision).
- Kernel requirement: 3.17+. If the syscall is unavailable (`ENOSYS`) or denied,
  return `Allocation(errno)`; there is no `/dev/shm` fallback (avoids quota,
  names, and a second code path). Document this.
- `memfd` pages are anonymous, RAM-backed, and zero-filled; no disk I/O.

#### 5.7.3 macOS and BSD: POSIX `shm_open`

- Generate a 13-byte name: `/rb` + 10 lowercase hex digits derived from
  `(pid, atomic counter)`; on `EEXIST`, advance the counter and retry. 13 bytes
  is within the portable 14-character POSIX limit and comfortably below macOS's
  `PSHMNAMLEN` (31, including the leading slash); no hardcoded 31/255.
- `shm_open(name, O_RDWR | O_CREAT | O_EXCL, 0600)`; `shm_unlink(name)`
  immediately; `ftruncate(fd, cap)`; map twice; `close(fd)`.
- POSIX guarantees a new object is zero length and newly allocated bytes are
  zeroed. If unlink fails, close and return an error rather than leak a name.
- macOS page size is queried (16 KiB on Apple Silicon).
- Tier 2 BSDs (FreeBSD/NetBSD/OpenBSD/DragonFly) use the same path and are
  compile-checked; CI is native macOS + Linux only.

#### 5.7.4 Windows: pagefile-backed section + placeholders

Query `GetSystemInfo` once for `dwPageSize` and `dwAllocationGranularity`.
`cap` is a multiple of the allocation granularity because the second view must
start at a granularity-aligned address; in practice this means a 64 KiB floor
for buffers on current Windows. `ViewSize` is a multiple of the page size, which
follows from the granularity multiple.

Setup (following Microsoft's own ring-buffer example for `VirtualAlloc2`):

1. `CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE,
   cap >> 32, cap as u32, NULL)` — pagefile-backed, no name, no disk file.
2. `VirtualAlloc2(NULL, NULL, 2 * cap, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
   PAGE_NOACCESS, NULL, 0)`.
3. Split at the midpoint:
   `VirtualFree(base, cap, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER)`.
4. `MapViewOfFile3(section, NULL, base, 0, cap, MEM_REPLACE_PLACEHOLDER,
   PAGE_READWRITE, NULL, 0)`, then the same at `base + cap`. With
   `MEM_REPLACE_PLACEHOLDER`, `BaseAddress` and `ViewSize` must exactly match
   the placeholder.
5. `CloseHandle(section)`; the views keep the section alive.
6. On failure: unmap any view with
   `UnmapViewOfFileEx(view, MEM_PRESERVE_PLACEHOLDER)`, release the two
   placeholders with `VirtualFree(base, 0, MEM_RELEASE)` and
   `VirtualFree(base + cap, 0, MEM_RELEASE)`, and `CloseHandle(section)`.
7. `Drop`: the same unmap-with-preserve on both views, then release both
   placeholders. (If a test shows the halves need coalescing first, use
   `VirtualFree(base, 2 * cap, MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS)`; the
   design intent is "restore placeholders, then release the reservation".)

`VirtualAlloc2` and `MapViewOfFile3` are loaded with
`GetModuleHandleW(L"kernelbase.dll")` + `GetProcAddress`, so the binary loads on
older Windows and `try_with_capacity` returns `Unsupported` when they are
missing. `UnmapViewOfFileEx` (Windows 8+) is statically available; it is only
used on systems where mapping already succeeded. No `MapViewOfFileEx` racy
fallback in v1.

Pagefile-backed section pages are zero-initialized, per `CreateFileMappingW`.
The default `SEC_COMMIT` behavior commits the whole mapping range, so the
Windows tradeoff is a 64 KiB minimum commit per buffer, not just 64 KiB of
virtual address space. This is documented; mitigating it would require
`SEC_RESERVE`/manual commit and is a v2 optimization.

Windows has no `fork()`; the debug process-id assertion is compiled but always
matches, and there is no inherited-mapping hazard.

#### 5.7.5 Support matrix

| Target | Backend | Tier | Verified in this pass |
| --- | --- | --- | --- |
| Linux x86_64 / aarch64 | `memfd_create` + `mmap` ×2 | 1 | Runtime-tested locally |
| macOS x86_64 / aarch64 | `shm_open` + `mmap` ×2 | 1 | Compile-checked; native CI authored, not run |
| Windows 10 1803+ / Server 2016+ x86_64 | pagefile section + placeholders | 1 | Compile-checked; native CI authored, not run |
| Android | `memfd_create` syscall | 2 | Compile-checked (if target installed) |
| FreeBSD / NetBSD / OpenBSD / DragonFly | `shm_open` | 2 | Compile-checked (if target installed) |
| 32-bit targets | same backends, `MAX_CAPACITY` ≈ 1 GiB | 2 | Compile-checked (if target installed) |
| iOS/tvOS/watchOS, wasm, bare metal, others | `compile_error!` | unsupported | — |

Tier 1 status is contingent on the native CI matrix going green; until then the
macOS and Windows backends ship as implemented but unverified at runtime.

Unsupported targets get a message naming the supported families, not a link
error.

### 5.8 Safety and soundness

The unsafe surface is deliberately tiny: the OS mapping module and the creation
of slices from the mapping pointer. Everything else is safe Rust.

**Initialization.** Every byte in `[base, base + 2*cap)` is zero-filled by the
kernel before use (POSIX shm/memfd/pagefile section, see §3). It stays
initialized: writes only, no deallocation. Therefore `&[u8]` over any subrange is
valid, and `writable()` may be a safe `&mut [u8]` rather than
`&mut [MaybeUninit<u8>]`. This also means a `BufMut` caller that fails to write
before `advance_mut` cannot read uninitialized memory.

> **Superseded by the 2026-10-24 design.** The argument above holds only for
> byte elements, where every bit pattern is a valid `u8`. For an arbitrary `T`,
> zero-filled bytes are not necessarily a valid or initialized `T`. The generic
> design treats spare slots as `MaybeUninit<T>` and only live elements as
> initialized; the kernel zero-fill is an OS implementation detail, not an
> initialization guarantee for `T`. The `BufMut` guarantee survives: for
> `RingBuf<u8>`, spare memory is exposed as `UninitSlice` and is never readable
> as initialized bytes until the caller advances.

**Aliasing.** Let `R = [start, start+len) mod cap` (readable) and
`F = [start+len, start+cap) mod cap` (free). They partition the `cap` byte
positions, so `R ∩ F = ∅` physically. Both slices have length ≤ cap, so neither
contains the same physical byte twice. `as_slice`/`as_mut_slice`/`writable` are
only callable through `&self`/`&mut self` borrows, so the borrow checker prevents
a `&[u8]` and a `&mut [u8]` from being live at once. Writes through the second
view and reads through the first are the same bytes by design; no two live
Rust references cover them simultaneously.

**Growth/shrink.** The new mapping is a distinct object; `copy_nonoverlapping`
never has overlapping source and destination. The old mapping is unmapped only
after the copy and after no references to it can exist (the method holds
`&mut self`). A failed allocation leaves the old object untouched.

#### 5.8.1 Fork is unsupported

The mirror requires `MAP_SHARED` (or a section view on Windows), so after
`fork()` without `exec()` the child inherits views of the same physical pages as
the parent. That is page sharing, not Rust aliasing; if both processes use the
buffer, writes in one are visible in the other and the result is corruption.
The target server does not fork, so fork is documented as an unsupported buffer
lifetime rather than implemented:

- Create the buffer in the process that will use it. In a forking program, do it
  after the fork, in the child/worker.
- Debug builds store the creating pid in `Mapping`, and every data-touching
  method `debug_assert!`s the current pid; misuse panics loudly in tests.
  Release builds omit the field and the check, so there is no per-operation cost.
- A zero-capacity buffer has no mapping and no check; if it is grown in the
  child, the new mapping records the child's pid.
- `MADV_DONTFORK`/`MADV_WIPEONFORK` are not used: they are Linux-specific and
  produce worse failure modes (segfault or silently zeroed pages).
- A full fork story (atfork registration, an epoch check on every access, and an
  explicit clone of the shared pages) was considered and dropped: the server does
  not fork, and the extra hot-path check and API would exist only for a
  deployment that does not occur. If fork support is ever needed, it can be added
  behind a feature without changing the rest of the API (a `clone_after_fork`
  that allocates a new mapping and copies the readable bytes).

This is a documented constraint, not a claim that inherited buffers are safe.

**Send/Sync.** `ByteRingBuf` owns its mapping; all mutation requires `&mut self`;
`&self` methods only read initialized bytes and metadata. Moving a buffer to
another thread and sharing `&ByteRingBuf` are therefore sound. The unsafe impls get
safety comments citing this.

**Unmap and Drop.** `Drop` unmaps the 2×cap reservation (or frees the Windows
views/placeholders) and never panics. `Drop` for `u8` elements is trivial, so no
element destructor can observe a half-torn-down mapping. `IntoIter` owns the
buffer, so iteration cannot outlive the mapping.

**Integer safety.** User-supplied `additional`/`capacity`/`min_capacity` go
through checked `len + additional`, checked doubling, checked round-up, and
`MAX_CAPACITY = isize::MAX / 2`. All pointer offsets are ≤ 2×cap ≤ isize::MAX,
satisfying `ptr::add`'s requirement. `start`, `len`, and `write_i` maintain their
ranges by construction.

**Error paths.** Unix uses scoped guards for the reservation, fd, and shm name;
Windows uses a guard that unmaps views, frees placeholders, and closes the
section handle. Every early return goes through the guard. A Linux test creates
and drops many buffers and checks `/proc/self/maps` does not grow; CI runs the
suite under valgrind.

**Unsafe policy.** `#![deny(unsafe_op_in_unsafe_fn)]`; every `unsafe` block has a
`// SAFETY:` comment naming the invariant it relies on. No public unsafe API
other than the required `bytes::BufMut::advance_mut`.

### 5.9 Performance

- Steady-state read path: `writable()`/`commit()`/`as_slice()`/`consume()` are
  O(1), allocation-free, and each is a single contiguous span, so one
  `read(2)`/`write(2)` or `read_buf` covers the whole available region.
- No memmove on consume; the only copies are explicit growth/shrink and
  `extend_from_slice`.
- Wrap handling is a conditional subtract, not a division; `#[inline]` on the
  hot accessors, `#[cold]`/`#[inline(never)]` on growth.
- The process-id check is compiled only under `debug_assertions`; release builds
  have no per-operation check. Debug builds pay a `getpid`/`GetCurrentProcessId`
  call per data-touching operation, which is fine for tests and development.
- No zeroing: pages are kernel-zeroed lazily; we never `memset` the capacity.
- Benchmarks (criterion) compare against `VecDeque<u8>`, `BytesMut`, and a
  "copy-to-front" `Vec<u8>` policy:
  - fill/drain in large chunks;
  - fill until wrap, consume a prefix, refill, scan — the HTTP case;
  - push/pop per byte;
  - growth to 1 MiB.
  Expected result, not a hard gate: reads/scans are at least as fast as
  `BytesMut`, and wrapped parsing avoids the copy-to-front penalty. No
  micro-optimization that weakens the safety argument.

### 5.10 Testing

- **Mapping unit tests** (`cfg` per OS): the two views alias (write at
  `base + cap - 1`, read at `base + 2*cap - 1` and vice versa); all bytes start
  zero; `capacity()` is granularity-rounded; drop unmaps.
- **Basic API**: empty/zero-capacity buffer; push/pop both ends; front/back/get;
  `truncate`/`clear`; `extend_from_slice`; `Clone`; `Extend`/`FromIterator`;
  `Debug`; `PartialEq`.
- **Wrap**: fill, consume a prefix, fill again so the readable region crosses
  `cap`, assert `as_slice()` is contiguous and correct and `writable()` is
  disjoint and correct. Use capacities determined by
  `capacity_granularity()`, never a hardcoded 4096.
- **Growth/shrink**: contents preserved; `start == 0` after growth; capacity
  grows by at least `len + additional`; shrink respects `max(len, min)`;
  best-effort failure path is not testable portably, but content preservation is.
- **Try semantics**: `try_reserve(usize::MAX)` → `CapacityOverflow`;
  `try_push_*_within_capacity` fails exactly at capacity and returns the byte;
  it never changes `capacity()`.
- **Buf/BufMut**: `remaining`/`chunk`/`advance`; `remaining_mut` fixed;
  `chunk_mut` empty iff full; `advance_mut` overrun panics; `put_slice` beyond
  capacity panics; memory is zero before writes.
- **Differential model test**: deterministic xorshift PRNG drives thousands of
  random operations against a `VecDeque<u8>` model (push/pop both ends,
  truncate, clear, reserve, shrink, extend; occasional huge reserves), checking
  `len`, contents, `as_slice()` equality, and capacity lower bounds after each
  step. This is the main correctness net.
- **Fork misuse (debug)**: via a `cfg(test)` hook, replace the mapping's recorded
  pid with an impossible value and assert that a data access panics; verify a
  zero-capacity buffer has no check. A real `fork()` test is avoided because the
  Rust test harness is multi-threaded and forking from a test thread is not
  reliable; the pid assertion is the mechanism under test.
- **Send/Sync** compile assertions.
- **Doc tests** for every example.
- **Leak test** (Linux): `/proc/self/maps` line count stable across
  create/drop cycles; valgrind on the suite in Docker.
- **Miri**: OS mapping is not executable under Miri; this is documented. The
  pointer/index logic is covered by the differential test in normal builds.
  ASan/valgrind stand in for UB detection.
- **Platform CI**: native Ubuntu, macOS (arm64), Windows (x64); Docker Linux
  glibc + musl; optional aarch64 Linux via buildx/QEMU; 32-bit compile check.
- **Cross-check**: `cargo check --target x86_64-pc-windows-msvc` and
  `--target x86_64-apple-darwin` (and aarch64 equivalents) where the target
  std is installed. `cargo check` does not link, so it catches type/FFI mistakes
  but proves nothing about runtime behavior.

#### 5.10.1 Verification status in this pass

- **Linux:** runtime-tested locally with `cargo test --all-targets`,
  `cargo test --doc`, clippy, and fmt; the debug fork-misuse assertion is tested
  here. Valgrind runs if the Docker daemon is available.
- **macOS / Windows:** backends are implemented and compile-checked; native CI
  workflows are authored but cannot be run from this Linux workspace (no git
  remote, no runners). They must be green before those platforms are called
  first-class.
- **Docker:** this workspace's Docker daemon is not accessible; the Docker files
  are authored for CI, not executed here.
- **Known risk:** the macOS `shm_open` double-map and the Windows
  placeholder/dynamic-lookup cleanup are the least-exercised unsafe code. The
  first green run on those native runners is the gate.

### 5.11 Docker and CI

Docker is for the Linux matrix (multiple libc/arch). It cannot run macOS (no
containers) or exercise Win32 placeholder APIs under Wine reliably, so those run
on native CI runners. This is a deliberate split, not an omission.

This workspace's Docker daemon is not accessible (the CLI exists, the socket
does not), so the files below are authored for CI and cannot be executed here.
The CI `docker` job is the verification path.

Files:

- `docker/Dockerfile.debian` — `ARG RUST_VERSION=1.99`;
  `FROM rust:${RUST_VERSION}-bookworm`; add `rustfmt`/`clippy`; copy the repo;
  `cargo test --all-targets`, `cargo test --release`, `cargo test --doc`,
  `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`.
- `docker/Dockerfile.alpine` — `rust:${RUST_VERSION}-alpine` (musl); same test
  commands (no glibc-only tools).
- `docker/Dockerfile.valgrind` (or an extra stage) — Debian + valgrind; build
  tests with debuginfo and run the test binary under
  `valgrind --leak-check=full --error-exitcode=1`.
- `compose.yaml` — services `debian`, `alpine`, `valgrind`; `docker compose run
  --rm <service>`. `ARG`/env for the Rust version, no hardcoded paths.
- `docker/windows/Dockerfile` — `mcr.microsoft.com/windows/servercore:ltsc2022`,
  installs Rust via `rustup-init.exe`, copies the repo, runs `cargo test`. Must
  be built on a Windows host (`--platform windows/amd64`); included because the
  user asked for a container path for Windows, but CI uses a native Windows
  runner in practice.
- `docker/README.md` — commands, platform limitations, buildx/QEMU notes, and
  the note that the local Docker daemon may be inaccessible in some
  environments.
- `.dockerignore` — `target/`, `.git/`, `docs/`, `benches/` as appropriate (keep
  benches out of the image unless criterion is needed).

CI (`.github/workflows/ci.yml`):

- `test` matrix: `ubuntu-latest`, `macos-latest`, `windows-latest`, stable
  toolchain; fmt, clippy `-D warnings`, `cargo test --all-targets`,
  `cargo test --doc`, `cargo doc --no-deps`.
- `msrv`: Ubuntu + Rust 1.85, `cargo build --lib` and `cargo test --lib`.
- `docker`: Ubuntu; `docker compose build` and `docker compose run --rm debian`
  (glibc) and `alpine` (musl).
- `valgrind`: Ubuntu/Docker; leak/UB check.
- Optional `docker-arm64`: buildx with QEMU; `--platform linux/arm64`.
- Caches for cargo registry/target. No publishing automation in v1.

"Don't hardcode" applies here too: Rust version via `ARG`, target triplets via
the matrix, capacities/granularity via `ByteRingBuf::capacity_granularity()` in
tests, no absolute host paths.

### 5.12 Documentation, metadata, and naming

- `README.md`: what/why, the mirror diagram, the HTTP read-loop example, the
  guarantees, platform matrix, capacity granularity and Windows 64 KiB
  tradeoff, `BufMut` fixed-capacity caveat, `no_std` note, and the no-fork
  constraint (`MAP_SHARED` is inherited; create buffers after fork; debug builds
  assert the creating pid; release builds omit the check).
- Crate docs mirror the README; every public item has a `# Panics`/`# Errors`
  section where relevant, including the no-fork constraint and the debug-only
  process-id assertion.
- `Cargo.toml`: name `libringbuf`, version `0.1.0`, edition 2024,
  `rust-version = "1.85"`, `license = "MIT OR Apache-2.0"`, description,
  keywords/categories, `include` for publish; remove `num`; add target-specific
  `windows-sys` 0.61 with `Win32_Foundation`, `Win32_System_Memory`,
  `Win32_System_SystemInformation`, `Win32_System_LibraryLoader`; keep
  `bytes = { version = "1.12", default-features = false }`,
  `libc = { version = "0.2", default-features = false }`; criterion 0.8 as a dev
  dependency for benches.
- `LICENSE-MIT` and `LICENSE-APACHE`; `#![warn(missing_docs)]`.
- Keep the type name `ByteRingBuf` and the crate name `libringbuf` to avoid churn.
- **Repository transition:** the existing prototype (`src/ring_buf.rs`,
  `src/os_alloc/**`, `non_null_ext.rs`, `sealed.rs`,
  `sized_type_properties.rs`) is deleted wholesale; there are no external users.
  `num` and the `std` feature are removed, the unstable std-copied doctests are
  replaced with stable examples, and `Cargo.lock` is refreshed. No compatibility
  shim or version bump beyond `0.1.0` is needed.

### 5.13 Read-loop example (the reason this exists)

```rust
let mut buf = ByteRingBuf::with_capacity(8 * 1024);

loop {
    // Produce: one contiguous spare span, so one read fills as much as possible.
    if buf.writable().is_empty() {
        buf.reserve(8 * 1024); // explicit, fallible variant available
    }
    let n = read(fd, buf.writable())?;
    buf.commit(n);

    // Parse: one contiguous pending-message span, no wrap handling.
    match parser.parse(buf.as_slice())? {
        Parse::NeedMore => continue,
        Parse::Complete { consumed } => buf.consume(consumed),
    }
}
```

No copy-to-front, no two-span parser, no wrap branch in the parser.

## 6. Left to the builder

These are implementation choices that do not change the contract above:

- Exact `windows-sys` import paths/feature names for `GetSystemInfo`,
  `VirtualAlloc2`, `MapViewOfFile3`, `UnmapViewOfFileEx`; the dynamic-lookup
  helper structure.
- Exact internal module layout (`os/`, `error.rs`, `ring_buf.rs`, `into_iter.rs`)
  and guard types.
- Whether the reverse-direction `PartialEq` impls and `AsRef`/`AsMut` are worth
  adding (not required; `Deref` covers ergonomics).
- Shm-name hash input details (as long as it is 13 bytes, unique enough with
  `O_EXCL` retry, and spec-compliant).
- The debug-only pid assertion seam (`Mapping`'s pid field, the
  `cfg(debug_assertions)` check, and the `cfg(test)` hook used to simulate
  misuse).
- The exact set of compile-check targets added locally (Windows MSVC/GNU,
  macOS x86_64/aarch64), depending on which rustup targets are installable.
- Criterion benchmark thresholds and sample sizes.
- Exact license file texts and repository URL metadata.
- CI provider details if the project is not hosted on GitHub; the Docker files
  stand on their own.
- Whether to add `push_*_mut` wrappers (listed above as desired for parity with
  `VecDeque` 1.95).

## 7. References

- `VecDeque` API and growth/capacity semantics:
  <https://doc.rust-lang.org/std/collections/struct.VecDeque.html>;
  `with_capacity`/`reserve`/`shrink_to`/`push_back_mut` documented there.
- `bytes::Buf` / `BufMut` contracts:
  <https://docs.rs/bytes/latest/bytes/trait.Buf.html>,
  <https://docs.rs/bytes/latest/bytes/trait.BufMut.html>.
- Linux `memfd_create(2)`: <https://man7.org/linux/man-pages/man2/memfd_create.2.html>.
- POSIX `shm_open(3)` (zero-initialized new bytes, name limits):
  <https://man7.org/linux/man-pages/man3/shm_open.3.html>.
- `fork(2)` and inherited `MAP_SHARED` mappings (the documented no-fork
  constraint):
  <https://man7.org/linux/man-pages/man2/fork.2.html>,
  <https://man7.org/linux/man-pages/man2/mmap.2.html>.
- macOS `PSHMNAMLEN` 31:
  <https://gcc.gnu.org/pipermail/gcc-cvs/2020-December/339857.html>,
  <https://github.com/sgl-project/sglang/pull/35046>.
- Microsoft `VirtualAlloc2` (includes the ring-buffer placeholder example):
  <https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-virtualalloc2>.
- Microsoft `MapViewOfFile3`:
  <https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-mapviewoffile3>.
- Microsoft `CreateFileMappingW` (pagefile-backed pages are zero):
  <https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-createfilemappingw>.
- Microsoft `VirtualFree` / `UnmapViewOfFileEx`:
  <https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-virtualfree>,
  <https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-unmapviewoffileex>.
- Docker Desktop / Engine platform limitations: Linux containers run anywhere;
  Windows containers require a Windows host; macOS cannot be containerized.
