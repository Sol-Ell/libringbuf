# libringbuf

`RingBuf<T>` is a growable ring buffer. You can push and pop at either end and
borrow all the elements as **one contiguous slice**, even when the data wraps
around. The spare capacity is also available as one slice for bulk writes.

For example, a parser can read a complete message from the slice and discard
it while keeping the start of the next message in the buffer.

## Install

```toml
[dependencies]
libringbuf = "0.1"
```

## Quick start

```rust
use libringbuf::RingBuf;

let mut input = RingBuf::new();
input.extend_from_slice(b"first\nsec");

let end = input.iter().position(|&byte| byte == b'\n').unwrap();
assert_eq!(&input[..end], b"first");
input.drain(..=end);

input.extend_from_slice(b"ond\n");
assert_eq!(input.as_slice(), b"second\n");
```

Use `as_slice()` to read the contents and `as_mut_slice()` to edit them.
Pushes take amortized constant time and pops take constant time at either end.
Buffers compare and hash like their readable slices, so you can look up a
`RingBuf<T>` key in a map using a borrowed `&[T]`.

## Capacity

Capacity counts elements. `with_capacity(n)` provides room for at least `n`
elements. Check `capacity()` for the actual amount. A buffer can reserve more
virtual address space than the data it holds, which matters for large buffers
or when you create many small ones.

- Use `try_with_capacity`, `try_reserve`, or `try_reserve_exact` to handle
  allocation failures. Check `TryReserveError::kind()` for the cause and
  `raw_os_error()` for an OS error code when available.
- Use `try_push_back` or `try_push_front` to grow on demand. If growth fails,
  `TryPushError` gives you the rejected `value` and the reservation `error`.
- Use `try_push_back_within_capacity` or `try_push_front_within_capacity` to
  avoid growing the buffer. Both return the value if the buffer is full.
- Use `extend_from_slice_within_capacity` to append just the prefix that fits.
  It returns the number of elements appended.
- Zero-sized elements require no allocation and have a capacity of `usize::MAX`.

## Optional features

All features are off by default.

| Feature | What it adds |
| --- | --- |
| `bytes` | `bytes::Buf` and `bytes::BufMut` for `RingBuf<u8>`. Writes grow the buffer as needed. |
| `serde` | Serialization and deserialization as a sequence in front-to-back order. |
| `std` | `std::io::Read`, `BufRead`, and `Write` for `RingBuf<u8>`. Reads consume bytes from the front and writes append at the back. |
| `zeroize` | `zeroize::Zeroize` for buffers whose elements implement `Zeroize`. |

```toml
[dependencies]
libringbuf = { version = "0.1", features = ["bytes", "std"] }
```

With `bytes`, `remaining_mut()` includes space the buffer can grow into.
Use `capacity() - len()` for the space already available, or `BufMut::limit`
to cap a write. To handle allocation errors, use `std::io::Write` or call
`try_reserve` before writing through `BufMut`.

### Clearing sensitive data

With the `zeroize` feature, call `zeroize()` to wipe the elements and the
buffer's current storage, including spare capacity. The buffer is then empty
and retains its capacity. To call the method, add `zeroize` to your dependencies
and import `zeroize::Zeroize`. For automatic wiping on drop, use
`zeroize::Zeroizing<RingBuf<T>>`.

The wipe cannot reach earlier allocations or values already moved out of the
buffer. A panic during zeroization or element destruction can interrupt it.

## Requirements

`libringbuf` requires Rust 1.85 or newer. It is `no_std` by default and
relies on operating system support.

| Supported platforms | CI coverage |
| --- | --- |
| Linux, macOS, Windows 10 1803+ and Windows Server 2016+ | Native tests |
| Android, FreeBSD | Compile checks |
| NetBSD, OpenBSD, DragonFly BSD | No CI coverage |

Other targets are unsupported.

**Fork restriction.** Use a buffer only in the process that created it.
After `fork()`, the child must create its own buffers.

## License

Licensed under either the [Apache License, Version 2.0][apache] or the
[MIT license][mit], at your option.

[apache]: https://www.apache.org/licenses/LICENSE-2.0
[mit]: https://opensource.org/licenses/MIT
