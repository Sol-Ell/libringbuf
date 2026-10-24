# libringbuf

A mirrored ("magic") ring buffer for zero-copy byte I/O.

`ByteRingBuf` maps one region of physical memory twice, back to back. Virtual byte
`i` and virtual byte `i + capacity` are the same physical byte, so all pending
bytes are always one contiguous `&[u8]`, and all spare bytes are always one
contiguous `&mut [u8]` — even when the logical message wraps. Consuming bytes
moves a start index; it never moves a message.

This is a single-owner byte collection with the familiar `VecDeque<u8>`
operations. It is not a generic `ByteRingBuf<T>`, a lock-free queue, or an IPC
object.

## Why

An HTTP server reads a request in pieces. Between reads, the parser needs the
still-unconsumed bytes as one slice. A normal ring buffer splits that slice at
the wrap point, so an implementation either copies the pending bytes to the
front or teaches every parser and vectored-I/O call site about two spans. Both
costs land on the hot path. The second mapping removes the choice.

```text
virtual:   base                                    base + cap
           |<---------- view 1: cap ---------->|<---------- view 2: cap ---------->|
physical:  |<---------- backing object: cap bytes (same pages) ------------------>|
```

Readable and free bytes are each one virtual span:

```text
readable  = bytes [start, start + len)        (mod cap; one virtual span)
free      = bytes [start + len, start + cap)  (mod cap; one virtual span)
```

They partition the `cap` physical byte positions, so the two slices never alias
each other even though both lie inside the same `2 * cap` virtual reservation.

## Fill and consume

```rust
use libringbuf::RingBuf;

let mut buf = RingBuf::<u8>::with_capacity(8192);
let message = b"GET / HTTP/1.1\r\n\r\n";
for (slot, &byte) in buf.spare_capacity_mut().iter_mut().zip(message) {
    slot.write(byte);
}
// SAFETY: the loop above initialized `message.len()` spare slots.
unsafe { buf.set_len(message.len()) };
assert!(buf.as_slice().starts_with(b"GET "));
for _ in 0..4 {
    assert!(buf.pop_front().is_some());
}
assert!(buf.as_slice().starts_with(b"/ HTTP"));
```

`spare_capacity_mut()` exposes every spare slot in one span, and `set_len`
publishes the initialized prefix. `as_slice()` still returns one span after the
data wraps, and `pop_front` discards a prefix without moving the rest.

## The read loop this exists for

```text
loop {
    // Produce: one contiguous spare span, so one read fills as much as possible.
    if buf.writable().is_empty() {
        buf.reserve(8 * 1024); // explicit; fallible variant available
    }
    let n = read(fd, buf.writable())?;
    buf.commit(n);

    // Parse: one contiguous pending span, no wrap handling.
    match parser.parse(buf.as_slice())? {
        Parse::NeedMore => continue,
        Parse::Complete { consumed } => buf.consume(consumed),
    }
}
```

No copy-to-front, no two-span parser, and no wrap branch in the parser.

## Guarantees

- `as_slice()` and `as_mut_slice()` return all readable bytes as one contiguous
  slice at any `start`/`len`, with no wrap point.
- `writable()` returns all spare capacity as one contiguous mutable slice at any
  `start`/`len`.
- `commit(n)` and `consume(n)` are O(1) and never move data. Data is copied
  only by explicit growth/shrink (one copy of the pending bytes into a fresh
  mapping), `extend_from_slice`, `Clone`, `Extend`, and `FromIterator`;
  steady-state reads allocate nothing.
- Capacity is either zero or a multiple of the platform granularity (see
  below), so `capacity()` is always a true bound.
- The backing pages are zero-filled by the kernel before first use, so a
  `BufMut` caller cannot read uninitialized memory even if it advances without
  writing.
- The release layout is four words: the mapping pointer and capacity, plus
  `start` and `len`. Debug builds add one word for the fork-guard pid.

## API

The collection face mirrors `VecDeque<u8>`:

- construction: `new`, `with_capacity`, `try_with_capacity`;
- size and status: `len`, `capacity`, `is_empty`, `is_full`;
- queue operations: `push_back`, `push_front`, `push_back_mut`,
  `push_front_mut`, `pop_front`, `pop_back`, `front`, `back`, `front_mut`,
  `back_mut`, `get`, `get_mut`, plus the fallible forms `try_push_back`,
  `try_push_front`, `try_push_back_within_capacity`, and
  `try_push_front_within_capacity`;
- bulk and trimming: `extend_from_slice`, `truncate`, `clear`;
- capacity: `reserve`, `try_reserve`, `reserve_exact`, `try_reserve_exact`,
  `shrink_to_fit`, `shrink_to`, `capacity_granularity`;
- read path: `as_slice`, `as_mut_slice`, `writable`, `commit`, `consume`,
  `iter`, `iter_mut`.

It implements `Deref`/`DerefMut` to `[u8]` (so indexing and slice methods work
directly), `Clone`, `Debug`, `PartialEq`, `Eq`, `Extend`, `FromIterator`,
`IntoIterator`, and `bytes::Buf`/`bytes::BufMut`. Moving a buffer to another
thread and sharing `&ByteRingBuf` are sound; mutation requires `&mut ByteRingBuf`.

## `bytes` integration

`bytes::Buf::chunk()` is always `as_slice()`: the whole readable region, never
two spans.

`BufMut` is deliberately **fixed-capacity**. `remaining_mut()` is
`capacity() - len()` and never `usize::MAX`; `put_*` panic when the buffer is
full instead of growing behind the caller's back. Reserve explicitly with
`reserve`/`try_reserve` before writing more. `chunk_mut()` is the whole spare
region in one span, so a single write can use all available capacity.

## Capacity and platform granularity

Capacity is always zero or a multiple of the platform granularity, queried from
the operating system and cached after the first call:

- **Unix:** the page size from `sysconf(_SC_PAGESIZE)` — 16 KiB on Apple
  Silicon, typically 4 KiB on x86_64 Linux. No page size is hardcoded.
- **Windows:** the allocation granularity from
  `GetSystemInfo`/`dwAllocationGranularity`, 64 KiB on current systems. The
  second view must start at a granularity-aligned address, so 64 KiB is the
  effective capacity floor on Windows.

Requests are rounded up, so `with_capacity(1)` allocates one granularity unit,
not one byte. `ByteRingBuf::capacity_granularity()` returns the value.

The Windows backing object is a pagefile-backed section created with the default
`SEC_COMMIT` behavior, which commits the whole backing range rather than only
reserving it. A minimal 64 KiB buffer therefore commits 64 KiB of physical or
pagefile memory. The mirror doubles virtual address space (`2 * capacity`), not
committed bytes; larger buffers commit `capacity()`. Reducing the minimum would
require `SEC_RESERVE` plus manual commit and is left as a future optimization.

## Platform support

| Target | Backend | Status |
| --- | --- | --- |
| Linux x86_64 / aarch64 | `memfd_create` + `mmap` ×2 | Tier 1; x86_64 runtime-tested in this workspace |
| macOS x86_64 / aarch64 | `shm_open` + `mmap` ×2 | Tier 1, pending runtime verification; both targets compile-checked, runtime pending native CI |
| Windows 10 1803+ / Server 2016+ x86_64 | pagefile-backed section + placeholder views | Tier 1, pending runtime verification; compile-checked |
| Android | `memfd_create` syscall | Tier 2; compile-checked where the target is installed |
| FreeBSD / NetBSD / OpenBSD / DragonFly | `shm_open` | Tier 2; compile-checked where the target is installed |
| 32-bit targets | same backends; capacity capped at about 1 GiB | Tier 2 |

Linux is runtime-tested in this workspace, including the randomized
`VecDeque<u8>` differential model. The macOS and Windows backends are
implemented and compile-checked, but their native runtime verification has not
run yet, so they are not claimed first-class until it does. Android and the BSDs
reuse the Linux and macOS backends respectively and are tier 2.

On Windows, `VirtualAlloc2` and `MapViewOfFile3` are resolved at runtime, so the
binary still loads on older Windows and `try_with_capacity` returns a
`TryReserveError` displaying "mirrored memory is not supported on this
platform" instead of failing the loader. iOS/tvOS/watchOS, wasm, bare metal, and
other unsupported target families are rejected at compile time with a message
naming the supported platforms.

The crate requires Rust 1.85 or newer (edition 2024) on stable.

## `no_std`

`libringbuf` is `#![no_std]`. The library uses `core` and the OS backend
crates: `bytes` with default features disabled, `libc` on Unix, and
`windows-sys` on Windows. Tests and benchmarks use `std`.

## Fork is not supported

A `ByteRingBuf` must be created and used in the process that owns it.

The backing memory is mapped `MAP_SHARED` on Unix (or as views of a
pagefile-backed section on Windows). After `fork()` without `exec()`, a child
inherits views of the same physical pages as the parent. Using the buffer in
both processes can corrupt data; that is page sharing, not a Rust aliasing
error. Fork is therefore not a supported buffer lifetime.

- Create buffers **after** `fork()`, in the process that will use them. Do not
  create a buffer before forking and then use it in both the parent and the
  child.
- Debug builds record the creating process id in the mapping and every
  data-touching method asserts that it matches the current process. Accidental
  cross-process use therefore panics loudly in tests and during development.
- Release builds omit the process-id field and the check. There is no
  per-operation cost and no runtime detection; the constraint is unsupported,
  not enforced.
- A zero-capacity buffer has no mapping and no check. If it is grown in the
  child, the new mapping records the child's process id.
- There is no `clone_after_fork`, no atfork registration, and no poisoned state.
  Fork support could be added later behind a feature without changing the
  existing API.

Windows has no `fork()`, so this constraint only applies to the Unix backends.

## License

Licensed under either of [Apache License, Version 2.0][apache] or [MIT
license][mit], at your option. The full texts are in `LICENSE-APACHE` and
`LICENSE-MIT`.

[apache]: https://www.apache.org/licenses/LICENSE-2.0
[mit]: https://opensource.org/licenses/MIT
