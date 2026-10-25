# libringbuf

A `VecDeque`-shaped ring buffer whose readable and spare regions are each
always one contiguous slice.

## Introduction

A conventional ring buffer wraps around its backing storage, so its readable
and free regions can each be split into two slices. Every parser, vectored I/O
call, and bulk copy then has to handle the split or move data to the front.
`libringbuf` removes that choice: the readable elements are always one `&[T]`
and the spare capacity is always one `&mut [MaybeUninit<T>]`, even when the
logical contents wrap.

The collection surface is familiar: push and pop at both ends, indexing,
`insert`/`remove`, `drain`, `retain`, `resize`, `split_off`, `append`,
`extend_from_slice`, front-side counterparts such as `prepend` and
`truncate_front`, and iterators. Slice operations are available through
`Deref`/`DerefMut`.

The main benefits are one-span reads and writes, O(1) front and back
operations, no copy-to-front fallback, and support for any `T`, including
`Drop` types and zero-sized types. The main costs are two times the virtual
address space, one backing allocation per buffer, the platform and fork
restrictions, a capacity that may exceed the request, an alignment limit for
some element types, and a single-owner design rather than a concurrent queue.

## Install

`libringbuf` is not published on crates.io yet, so use a path dependency for
now:

```toml
[dependencies]
libringbuf = { path = "../libringbuf" }
```

The optional integrations are off by default:

| Feature | Default | Adds |
| --- | --- | --- |
| `bytes` | off | `bytes::Buf` and `bytes::BufMut` for `RingBuf<u8>` |
| `serde` | off | `Serialize` and `Deserialize` for `RingBuf<T>` |
| `zeroize` | off | `zeroize::Zeroize` for `RingBuf<T>` |

```toml
[dependencies]
libringbuf = { path = "../libringbuf", features = ["bytes", "serde", "zeroize"] }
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

## Zeroize

With the `zeroize` feature, `RingBuf<T: Zeroize>` implements
`zeroize::Zeroize`. `zeroize()` zeroizes every readable element, drops it, and
then overwrites the whole backing store with zeros, including spare capacity and
bytes left by earlier pops or truncations. Afterwards `len()` is zero and
capacity is retained; zero-sized buffers have no backing store to wipe.

The wipe is best effort: memory from earlier reallocations, values moved out of
the buffer, and data left by a panicking `Zeroize` or destructor may not be
wiped. Add `zeroize` to your own dependencies to call the trait; use
`zeroize::Zeroizing<RingBuf<T>>` when the wipe should run automatically on drop.

## Capacity, alignment, and ZSTs

- Capacity is counted in elements. For `RingBuf<u8>` it is also the capacity in
  bytes; for other types the byte capacity is `capacity() * size_of::<T>()`.
- A request reserves at least the requested number of elements, but the actual
  capacity may be larger. `with_capacity(1)` may allocate more than one
  element's worth of space.
- Some element types with very large alignment are not supported. Construction
  and reservation fail with `TryReserveError`: the infallible methods panic,
  while the `try_*` methods return the error. A zero-capacity buffer still
  works.
- Zero-sized types: a buffer whose element type is zero-sized never allocates,
  even when over-aligned. Its `capacity()` is `usize::MAX`, and it is limited
  only by the length counter. A `map` from a zero-sized source to a
  non-zero-sized target still allocates for the destination.
- Use the `try_*` constructors and reservation methods when allocation failure
  must be handled instead of panicking.

## Fork is not supported

Fork is not a supported buffer lifetime. Create buffers after `fork()`, in the
process that will use them, and never use one buffer in both the parent and the
child.

## Platform support

| Platform | Status |
| --- | --- |
| Linux | Supported; runtime-tested |
| Android | Supported; compile-checked |
| macOS | Supported; compile-checked |
| FreeBSD | Supported; compile-checked |
| NetBSD / OpenBSD / DragonFly BSD | Supported |
| Windows 10 1803+ / Server 2016+ | Supported; compile-checked |

Only Linux is runtime-tested here; macOS, Windows, Android, and FreeBSD are
compile-checked in CI, and the remaining BSDs are supported but not compiled in
CI. Unsupported targets, including wasm, iOS/tvOS/watchOS, and bare metal, are
rejected at compile time.

The library is `#![no_std]` and uses `core` plus platform support code. Tests
and benchmarks use `std`.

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
