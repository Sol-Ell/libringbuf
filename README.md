# libringbuf

A `VecDeque`-shaped ring buffer whose readable and spare regions are each
always one contiguous slice.

`libringbuf` maps one region of physical memory twice, back to back. For a
non-zero-sized `T`, byte `i` and byte `i + capacity() * size_of::<T>()` are the
same physical byte; zero-sized types need no mapping at all. Readable elements
are always one `&[T]`, and free capacity is always one `&mut [MaybeUninit<T>]`
(`UninitSlice` through `bytes::BufMut`), even when the logical contents wrap.
Consuming from the front or the back advances an index rather than moving data,
and there is no copy-to-front fallback; middle operations (a middle `drain`,
`insert`, `remove`, `retain`) and growth do move elements.

## Why

A server reads a request in pieces. Between reads, the parser needs the
still-unconsumed bytes as one slice. A conventional ring buffer splits that slice
at the wrap point, so the implementation either copies the pending bytes to the
front or teaches every parser and vectored-I/O call site about two spans. Both
costs land on the hot path.

The second mapping removes the choice. Both halves of the ring are visible at
once, which makes the readable and spare regions single spans at every
`start`/`len`. Steady-state reads and writes allocate nothing.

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

The API follows `VecDeque`: push and pop at both ends, index and slice access,
`insert`/`remove`, `drain`, `retain`, `extend_from_slice`, `resize`, and the
fallible `try_*` forms. Element types can be anything, including `Drop` types
and zero-sized types.

One deliberate deviation from `VecDeque` is `swap_remove_front` and
`swap_remove_back`: they take an index and return `T`, panicking when the index
is out of bounds, rather than returning `Option<T>`.

## Byte I/O

With the `bytes` feature, `RingBuf<u8>` implements `Buf` and `BufMut`.
`chunk()` and `chunk_mut()` always return the whole readable or spare span,
never a pair of slices.

```rust
# #[cfg(not(feature = "bytes"))]
# fn main() {}
# #[cfg(feature = "bytes")]
# fn main() {
use bytes::{Buf, BufMut};
use libringbuf::RingBuf;

let mut buf = RingBuf::<u8>::with_capacity(4096);

// Produce: write into the single contiguous spare span.
buf.put_slice(b"GET / HTTP/1.1\r\n\r\n");
assert_eq!(buf.chunk(), b"GET / HTTP/1.1\r\n\r\n");

// Consume: advancing moves a start index; the bytes stay contiguous.
buf.advance(b"GET ".len());
assert_eq!(buf.chunk(), b"/ HTTP/1.1\r\n\r\n");
# }
```

`BufMut` is deliberately fixed-capacity: `remaining_mut()` is the spare
capacity, and `put_*` panics when the buffer is full instead of growing behind
the caller's back. Reserve explicitly with `reserve` or `try_reserve` before
writing more.

## Serde

With the `serde` feature, `RingBuf<T>` serializes as a sequence in logical order
and deserializes from one. Element types only need `Serialize` and
`Deserialize`.

```rust
# #[cfg(not(feature = "serde"))]
# fn main() {}
# #[cfg(feature = "serde")]
# fn main() {
use libringbuf::RingBuf;

let mut buf = RingBuf::new();
buf.extend_from_slice(&[1u8, 2, 3]);
let json = serde_json::to_string(&buf).unwrap();
assert_eq!(json, "[1,2,3]");

let back: RingBuf<u8> = serde_json::from_str(&json).unwrap();
assert_eq!(back.as_slice(), &[1, 2, 3]);
# }
```

A sequence size hint is only a best-effort reservation, clamped before it is
used, so untrusted input cannot force a huge allocation.

## Mapping with `map`

`map` converts every element and consumes the ring. When the old and new
element types have the same size and the new type's alignment is supported, the
mapping is reused in place: capacity and allocation are preserved, and nothing
moves. Fallible mapping uses the iterator and `Result` adapters.

```rust
use libringbuf::RingBuf;

// Same-size mapping reuses the existing backing memory.
let words: RingBuf<u32> = [1, 2, 3].into_iter().collect();
let signed: RingBuf<i32> = words.map(|word| word as i32);
assert_eq!(signed.as_slice(), &[1, 2, 3]);

// Fallible mapping: collect into `Result<RingBuf<U>, E>`.
let values: RingBuf<u32> = [1, 2, 3].into_iter().collect();
let bytes: Result<RingBuf<u8>, _> = values.into_iter().map(u8::try_from).collect();
assert_eq!(bytes.unwrap().as_slice(), &[1, 2, 3]);
```

When the sizes differ but the mirror period is compatible, the same mapping is
reused and the elements are relocated in place. Otherwise `map` allocates a
fresh buffer. The full rules are in the `map` documentation.

## API highlights

- Construction and size: `new`, `with_capacity`, `try_with_capacity`, `len`,
  `capacity`, `is_empty`, `is_full`.
- Both ends: `push_back`, `push_front`, `pop_front`, `pop_back`, `front`,
  `back`, the `_mut` forms, and the fallible `try_*` and `*_within_capacity`
  variants.
- Bulk and sequence operations: `extend_from_slice`, `insert`, `remove`,
  `swap_remove_front`, `swap_remove_back`, `truncate`, `clear`, `drain`,
  `retain`, `retain_mut`, `resize`, `resize_with`, `split_off`, `append`.
- Views and iteration: `as_slice`, `as_mut_slice`, `spare_capacity_mut`,
  `iter`, `iter_mut`, plus `Deref`/`DerefMut` to `[T]` for slice methods.
- Unsafe publishing: `unsafe set_len` sets the readable length after the caller
  initializes spare slots. Growing requires those slots to hold initialized `T`
  values; shrinking does not drop the abandoned elements.
- Capacity management: `reserve`, `try_reserve`, `reserve_exact`,
  `try_reserve_exact`, `shrink_to`, `shrink_to_fit`, `capacity_granularity`.
- Traits: `Clone`, `Debug`, `PartialEq`, `Eq`, `Extend`, `FromIterator`,
  `IntoIterator`, `Send`, `Sync`, and the optional `bytes` and `serde`
  integrations.

The complete surface, with examples, is in the generated rustdoc: run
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
  only by the length counter. (`map` from a zero-sized source to a non-zero-sized
  target still allocates for the destination, which is not zero-sized.)
- Use the `try_*` constructors and reservation methods when allocation failure
  must be handled instead of panicking.

## Threads

`RingBuf<T>` is a single-owner collection, not a concurrent queue. It is `Send`
and `Sync` when `T` is, so a buffer can be moved between threads and `&RingBuf`
can be shared for reads, but mutation requires `&mut RingBuf<T>`. There are no
split producer/consumer handles and no lock-free mode; put a lock around the
buffer if several threads must write to it.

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

## Design

This README is the user guide. The design rationale, invariants, safety
argument, and platform notes live in
`docs/superpowers/specs/2026-10-24-generic-ring-buffer-design.md` in this
repository.

[apache]: https://www.apache.org/licenses/LICENSE-2.0
[mit]: https://opensource.org/licenses/MIT
