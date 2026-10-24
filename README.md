# libringbuf

A `VecDeque`-shaped ring buffer whose readable and spare regions are each
always one contiguous slice.

## Introduction

A conventional ring buffer wraps around its backing storage, so its readable
and free regions can each be split into two slices. Every parser, vectored I/O
call, and bulk copy then has to handle the split or move data to the front.
`libringbuf` removes that choice: a buffer maps one region of physical memory
twice, back to back, so its contents are always one `&[T]` and its spare
capacity is always one `&mut [MaybeUninit<T>]`, even when the logical contents
wrap.

The implementation keeps two indices, `start` and `len`, over the mirrored
mapping. Reading, pushing, and popping at either end only adjust those indices;
they never copy the live contents. The mapping is reserved at capacity time,
capacity is measured in elements, and the byte capacity is rounded to the
platform's mapping granularity. Reads and writes in steady state allocate
nothing.

Compared with `VecDeque`, the collection surface is familiar — push and pop at
both ends, indexing, `insert`/`remove`, `drain`, `retain`, `resize`,
`split_off`, `append`, `extend_from_slice`, and iterators — but slice access is
different. `as_slice` and `spare_capacity_mut` each return a single span
instead of a front/back pair, which is the reason to use this crate. The
checked-index removals are also different: `remove`, `swap_remove_front`, and
`swap_remove_back` return `T` and panic when the index is out of bounds; the
non-panicking `try_remove`, `try_swap_remove_front`, and
`try_swap_remove_back` return `Option<T>` and leave the buffer unchanged.

The main benefits are one-span reads and writes, O(1) front and back
operations, no copy-to-front fallback, and support for any `T`, including
`Drop` types and zero-sized types. The main costs are two times the virtual
address space, one mapping per buffer, platform and fork restrictions,
capacity rounded to the mapping granularity, an alignment limit for
non-zero-sized types, and a single-owner design rather than a concurrent queue.

## Install

`libringbuf` is not published on crates.io yet, so use a path dependency for
now:

```toml
[dependencies]
libringbuf = { path = "../libringbuf" }
```

Both optional integrations are off by default:

| Feature | Default | Adds |
| --- | --- | --- |
| `bytes` | off | `bytes::Buf` and `bytes::BufMut` for `RingBuf<u8>` |
| `serde` | off | `Serialize` and `Deserialize` for `RingBuf<T>` |

```toml
[dependencies]
libringbuf = { path = "../libringbuf", features = ["bytes", "serde"] }
```

## Quick start

```rust
use libringbuf::RingBuf;

#[derive(Debug, PartialEq)]
struct Event {
    id: u32,
    kind: u8,
}

let mut events: RingBuf<Event> = RingBuf::with_capacity(4);
events.push_back(Event { id: 1, kind: 0 });
events.push_back(Event { id: 2, kind: 7 });
events.push_front(Event { id: 0, kind: 1 });

assert_eq!(events.len(), 3);
assert_eq!(events.front().map(|event| event.id), Some(0));
assert_eq!(events.pop_back().map(|event| event.id), Some(2));
assert_eq!(events.as_slice(), &[Event { id: 0, kind: 1 }, Event { id: 1, kind: 0 }]);
```

The full surface, with examples, is in the generated rustdoc: run
`cargo doc --open`.

## Capacity, alignment, and ZSTs

- Capacity is counted in elements. For `RingBuf<u8>` it is also the capacity in
  bytes; for other types the byte capacity is `capacity() * size_of::<T>()`.
- The byte capacity is always either zero or a multiple of the platform
  granularity, which `capacity_granularity()` returns. Requests round up, so
  `with_capacity(1)` may allocate more than one element's worth of space.
- For a non-zero-sized `T` with a non-zero capacity, `align_of::<T>()` must not
  exceed `capacity_granularity()`. An over-aligned type makes construction and
  reservation fail with `TryReserveError`: `with_capacity`, `reserve`, and the
  other infallible methods panic, while the `try_*` methods return the error. A
  zero-capacity buffer still works.
- Zero-sized types: a buffer whose element type is zero-sized never allocates,
  even when over-aligned. Its `capacity()` is `usize::MAX`, and it is limited
  only by the length counter. A `map` from a zero-sized source to a
  non-zero-sized target still allocates for the destination.
- Use the `try_*` constructors and reservation methods when allocation failure
  must be handled instead of panicking.

## Fork is not supported

The backing memory is shared with a forked child, so fork is not a supported
buffer lifetime. Create buffers after `fork()`, in the process that will use
them, and never use one buffer in both the parent and the child.

## Platform support

| Platform | Backend | Status |
| --- | --- | --- |
| Linux x86_64 | `memfd_create` + `mmap` twice | Supported; runtime-tested |
| Linux aarch64 | `memfd_create` + `mmap` twice | Untested; no aarch64-Linux CI leg |
| macOS x86_64 / aarch64 | `shm_open` + `mmap` twice | Implemented; compile-checked, runtime verification pending |
| Windows 10 1803+ / Server 2016+ x86_64 | pagefile-backed section + two views | Implemented; compile-checked, runtime verification pending |
| Android | `memfd_create` syscall | Tier 2 |
| FreeBSD / NetBSD / OpenBSD / DragonFly | `shm_open` | Tier 2 |
| 32-bit targets | Same backends; capacity capped at about 1 GiB | Tier 2 |

Only Linux x86_64 has a runtime-tested backend in this repository. The macOS
and Windows backends are implemented and compile-checked in CI, but their native
runtime verification is still pending.

Windows resolves `VirtualAlloc2` and `MapViewOfFile3` at runtime, so binaries
still load on older Windows versions and fallible construction returns an error
instead of failing the loader. Unsupported targets, including wasm, iOS/tvOS/
watchOS, and bare metal, are rejected at compile time with a message naming the
supported platforms.

The library is `#![no_std]` and uses `core` plus the platform backend crates.
Tests and benchmarks use `std`.

## MSRV

Rust 1.85 or newer, on stable. The crate uses edition 2024.

## License

Licensed under either of [Apache License, Version 2.0][apache] or [MIT
license][mit], at your option. The full texts are in `LICENSE-APACHE` and
`LICENSE-MIT`.

## Developer documentation

This README and the generated rustdoc are the user-facing documentation. The
design and implementation plans under `docs/superpowers/` are developer notes
for people modifying this crate, not part of the public API. They may change
without notice, so users should not rely on them.

[apache]: https://www.apache.org/licenses/LICENSE-2.0
[mit]: https://opensource.org/licenses/MIT
