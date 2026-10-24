//! Criterion benchmarks for the ring buffer's read path.
//!
//! The benchmarks use only the public API and [`std::hint::black_box`]. Every
//! capacity is derived from [`ByteRingBuf::capacity_granularity`], so the same
//! binary measures the natural allocation unit on Unix (typically 4 KiB
//! pages) and Windows (64 KiB allocation granularity).
//!
//! The `*_comparison` groups measure the same workloads against
//! `VecDeque<u8>`, `BytesMut`, and (for the wrapped-scan case) a copy-to-front
//! `Vec<u8>` policy, as required by the performance section of the design.
//!
//! Run the full suite with `cargo bench`, or one quick pass with
//! `cargo bench --bench ring_buf -- --quick`.

use std::collections::VecDeque;
use std::hint::black_box;

use bytes::Buf;
use bytes::BytesMut;
use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use libringbuf::RingBuf;

/// The benchmarks exercise the byte specialization of the generic buffer.
type ByteRingBuf = RingBuf<u8>;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// The buffer size exercised by every group except `growth`.
const BUFFER: usize = 64 * KIB;

/// Rounds `bytes` up to a whole number of allocation units.
fn round_up(bytes: usize, granularity: usize) -> usize {
    bytes.div_ceil(granularity) * granularity
}

/// A repeatable byte pattern.
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// A byte checksum over one or more spans.
fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, &byte| acc.wrapping_add(byte))
}

/// Chunk sizes shared by the ByteRingBuf-only and comparative fill/drain groups.
fn chunk_sizes(gran: usize, cap: usize) -> Vec<usize> {
    // Include the platform allocation unit as a chunk size; dedup keeps the
    // benchmark ids unique when it equals the buffer size.
    let mut chunks = vec![1, 64, gran, cap];
    chunks.retain(|&chunk| chunk <= cap);
    chunks.sort_unstable();
    chunks.dedup();
    chunks
}

/// Fills a `RingBuf<u8>` to `cap` in chunks, then drains it in chunks.
fn fill_drain_ring(buf: &mut ByteRingBuf, cap: usize, chunk: usize, src: &[u8]) -> u8 {
    // Fill: write chunk-sized pieces through `spare_capacity_mut` and publish
    // each one with `set_len`.
    while buf.len() < cap {
        let n = chunk.min(cap - buf.len());
        let old_len = buf.len();
        for (slot, &byte) in buf.spare_capacity_mut()[..n].iter_mut().zip(&src[..n]) {
            slot.write(byte);
        }
        // SAFETY: the loop above initialized exactly `n` spare slots.
        unsafe { buf.set_len(old_len + n) };
    }
    black_box(&buf);

    // Drain: read each byte before discarding the prefix, so the fill copies
    // stay observable.
    let mut sum = 0u8;
    while !buf.is_empty() {
        let n = chunk.min(buf.len());
        for &byte in &buf.as_slice()[..n] {
            sum = sum.wrapping_add(black_box(byte));
        }
        buf.advance(n);
    }
    black_box(sum)
}

/// Fills a `VecDeque` to `cap` in chunks, then drains it in chunks.
fn fill_drain_vec_deque(queue: &mut VecDeque<u8>, cap: usize, chunk: usize, src: &[u8]) -> u8 {
    while queue.len() < cap {
        let n = chunk.min(cap - queue.len());
        queue.extend(src[..n].iter().copied());
    }
    black_box(&queue);

    let mut sum = 0u8;
    while !queue.is_empty() {
        let n = chunk.min(queue.len());
        for byte in queue.drain(..n) {
            sum = sum.wrapping_add(black_box(byte));
        }
    }
    black_box(sum)
}

/// Fills a `BytesMut` to `cap` in chunks, then drains it in chunks.
fn fill_drain_bytes_mut(buf: &mut BytesMut, cap: usize, chunk: usize, src: &[u8]) -> u8 {
    while buf.len() < cap {
        let n = chunk.min(cap - buf.len());
        buf.extend_from_slice(&src[..n]);
    }
    black_box(&buf);

    let mut sum = 0u8;
    while !buf.is_empty() {
        let n = chunk.min(buf.len());
        let head = buf.split_to(n);
        for &byte in &head {
            sum = sum.wrapping_add(black_box(byte));
        }
    }
    black_box(sum)
}

/// Writes and reads a 64 KiB buffer in chunks (ByteRingBuf-only baseline).
fn fill_drain(c: &mut Criterion) {
    let gran = ByteRingBuf::capacity_granularity();
    let cap = round_up(BUFFER, gran);
    let src = pattern(cap);

    let mut buf = ByteRingBuf::with_capacity(cap);
    assert_eq!(buf.capacity(), cap);

    let mut group = c.benchmark_group("fill_drain");
    group.throughput(Throughput::Bytes(cap as u64));
    for chunk in chunk_sizes(gran, cap) {
        group.bench_with_input(
            BenchmarkId::new("chunk_bytes", chunk),
            &chunk,
            |b, &chunk| {
                b.iter(|| fill_drain_ring(&mut buf, cap, chunk, &src));
            },
        );
    }
    group.finish();
}

/// Compares chunked fill/drain against `VecDeque<u8>` and `BytesMut`.
fn fill_drain_comparison(c: &mut Criterion) {
    let gran = ByteRingBuf::capacity_granularity();
    let cap = round_up(BUFFER, gran);
    let src = pattern(cap);

    let mut group = c.benchmark_group("fill_drain_comparison");
    group.throughput(Throughput::Bytes(cap as u64));
    for chunk in chunk_sizes(gran, cap) {
        group.bench_with_input(BenchmarkId::new("ring_buf", chunk), &chunk, |b, &chunk| {
            b.iter_batched_ref(
                || ByteRingBuf::with_capacity(cap),
                |buf| fill_drain_ring(buf, cap, chunk, &src),
                BatchSize::PerIteration,
            );
        });
        group.bench_with_input(BenchmarkId::new("vec_deque", chunk), &chunk, |b, &chunk| {
            b.iter_batched_ref(
                || VecDeque::with_capacity(cap),
                |queue| fill_drain_vec_deque(queue, cap, chunk, &src),
                BatchSize::PerIteration,
            );
        });
        group.bench_with_input(BenchmarkId::new("bytes_mut", chunk), &chunk, |b, &chunk| {
            b.iter_batched_ref(
                || BytesMut::with_capacity(cap),
                |buf| fill_drain_bytes_mut(buf, cap, chunk, &src),
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

/// Consumes half of a 64 KiB buffer, refills it, and scans the wrapped span.
fn wrapped_scan_ring(buf: &mut ByteRingBuf, src: &[u8], prefix: usize) -> u8 {
    buf.advance(prefix);
    buf.extend_from_slice(&src[..prefix]);
    checksum(black_box(buf.as_slice()))
}

/// Consumes half of a `VecDeque`, refills it, and scans both spans.
fn wrapped_scan_vec_deque(queue: &mut VecDeque<u8>, src: &[u8], prefix: usize) -> u8 {
    queue.drain(..prefix).for_each(drop);
    queue.extend(src[..prefix].iter().copied());
    let (front, back) = black_box(queue.as_slices());
    checksum(front).wrapping_add(checksum(back))
}

/// Consumes a prefix by copying the remainder to the front, refills, and scans.
fn wrapped_scan_copy_to_front(vec: &mut Vec<u8>, src: &[u8], prefix: usize) -> u8 {
    let len = vec.len();
    vec.copy_within(prefix..len, 0);
    vec.truncate(len - prefix);
    vec.extend_from_slice(&src[..prefix]);
    checksum(black_box(&vec[..]))
}

/// Fills a buffer, consumes a prefix, refills it, and scans the wrapped span.
///
/// This is the HTTP case: after a request wraps the end of the buffer,
/// `as_slice` still exposes every pending byte as one contiguous slice.
fn wrapped_scan(c: &mut Criterion) {
    let gran = ByteRingBuf::capacity_granularity();
    let cap = round_up(BUFFER, gran);
    let src = pattern(cap);
    let prefix = cap / 2;

    let mut buf = ByteRingBuf::with_capacity(cap);
    buf.extend_from_slice(&src);
    buf.advance(prefix);
    assert_eq!(buf.len(), cap - prefix);
    buf.extend_from_slice(&src[..prefix]);
    // `start` is now mid-buffer and the buffer is full, so the readable span
    // wraps around the end of the mapping.
    assert_eq!(buf.len(), cap);

    let mut group = c.benchmark_group("wrapped_scan");
    group.throughput(Throughput::Bytes(cap as u64));
    group.bench_function("http_request_64_kib", |b| {
        b.iter(|| {
            let bytes = black_box(buf.as_slice());
            let checksum = bytes.iter().fold(0u8, |acc, &byte| acc.wrapping_add(byte));
            black_box(checksum)
        });
    });
    group.finish();
}

/// Compares the wrapped-scan workload against `VecDeque` and copy-to-front.
fn wrapped_scan_comparison(c: &mut Criterion) {
    let gran = ByteRingBuf::capacity_granularity();
    let cap = round_up(BUFFER, gran);
    let src = pattern(cap);
    let prefix = cap / 2;

    let mut ring = ByteRingBuf::with_capacity(cap);
    ring.extend_from_slice(&src);
    let mut queue = VecDeque::with_capacity(cap);
    queue.extend(src.iter().copied());
    let mut copy_to_front = src.clone();

    let mut group = c.benchmark_group("wrapped_scan_comparison");
    group.throughput(Throughput::Bytes(cap as u64));
    group.bench_function(BenchmarkId::new("http_request_64_kib", "ring_buf"), |b| {
        b.iter(|| wrapped_scan_ring(&mut ring, &src, prefix));
    });
    group.bench_function(BenchmarkId::new("http_request_64_kib", "vec_deque"), |b| {
        b.iter(|| wrapped_scan_vec_deque(&mut queue, &src, prefix));
    });
    group.bench_function(
        BenchmarkId::new("http_request_64_kib", "copy_to_front_vec"),
        |b| {
            b.iter(|| wrapped_scan_copy_to_front(&mut copy_to_front, &src, prefix));
        },
    );
    group.finish();
}

/// Pushes `cap` bytes and pops them one at a time on a `ByteRingBuf`.
fn push_pop_ring(buf: &mut ByteRingBuf, cap: usize) -> u8 {
    for i in 0..cap {
        buf.push_back(black_box(i as u8));
    }
    let mut sum = 0u8;
    for _ in 0..cap {
        let value = buf.pop_front().expect("buffer holds cap bytes");
        sum = sum.wrapping_add(black_box(value));
    }
    black_box(sum)
}

/// Pushes `cap` bytes and pops them one at a time on a `VecDeque`.
fn push_pop_vec_deque(queue: &mut VecDeque<u8>, cap: usize) -> u8 {
    for i in 0..cap {
        queue.push_back(black_box(i as u8));
    }
    let mut sum = 0u8;
    for _ in 0..cap {
        let value = queue.pop_front().expect("queue holds cap bytes");
        sum = sum.wrapping_add(black_box(value));
    }
    black_box(sum)
}

/// Pushes and pops one byte at a time, without triggering growth.
fn push_pop(c: &mut Criterion) {
    let gran = ByteRingBuf::capacity_granularity();
    let cap = round_up(BUFFER, gran);
    let mut buf = ByteRingBuf::with_capacity(cap);

    let mut group = c.benchmark_group("push_pop");
    group.throughput(Throughput::Elements((2 * cap) as u64));
    group.bench_function("per_byte_push_back_pop_front", |b| {
        b.iter(|| {
            for i in 0..cap {
                buf.push_back(black_box(i as u8));
            }
            let mut sum = 0u8;
            for _ in 0..cap {
                let value = buf.pop_front().expect("buffer holds cap bytes");
                sum = sum.wrapping_add(black_box(value));
            }
            black_box(sum);
        });
    });
    group.finish();
}

/// Compares per-byte push/pop against `VecDeque<u8>`.
fn push_pop_comparison(c: &mut Criterion) {
    let gran = ByteRingBuf::capacity_granularity();
    let cap = round_up(BUFFER, gran);
    let mut ring = ByteRingBuf::with_capacity(cap);
    let mut queue = VecDeque::with_capacity(cap);

    let mut group = c.benchmark_group("push_pop_comparison");
    group.throughput(Throughput::Elements((2 * cap) as u64));
    group.bench_function(
        BenchmarkId::new("per_byte_push_back_pop_front", "ring_buf"),
        |b| {
            b.iter(|| push_pop_ring(&mut ring, cap));
        },
    );
    group.bench_function(
        BenchmarkId::new("per_byte_push_back_pop_front", "vec_deque"),
        |b| {
            b.iter(|| push_pop_vec_deque(&mut queue, cap));
        },
    );
    group.finish();
}

/// Grows a full one-page buffer to 1 MiB with `reserve`.
///
/// The buffer starts full so every growth step copies the readable bytes, as
/// it does in the normal append path. The one-page allocation is set up
/// outside the timed routine.
fn growth(c: &mut Criterion) {
    let gran = ByteRingBuf::capacity_granularity();
    let target = round_up(MIB, gran);
    let src = pattern(gran);

    let mut group = c.benchmark_group("growth");
    group.bench_function("one_page_to_1_mib", |b| {
        b.iter_batched(
            || {
                let mut buf = ByteRingBuf::with_capacity(gran);
                assert_eq!(buf.capacity(), gran);
                buf.extend_from_slice(&src);
                buf
            },
            |mut buf| {
                while buf.capacity() < target {
                    let current = buf.capacity();
                    buf.reserve(current);
                }
                debug_assert!(buf.capacity() >= target);
                // Read every copied byte back so no growth copy can be elided.
                let checksum = buf
                    .as_slice()
                    .iter()
                    .fold(0u8, |acc, &byte| acc.wrapping_add(byte));
                black_box((buf.capacity(), buf.len(), checksum));
            },
            BatchSize::SmallInput,
        );
    });
    group.finish();
}

/// Compares reserve-doubling growth against `VecDeque` and `Vec` growth.
fn growth_comparison(c: &mut Criterion) {
    let gran = ByteRingBuf::capacity_granularity();
    let target = round_up(MIB, gran);
    let src = pattern(gran);

    let mut group = c.benchmark_group("growth_comparison");
    group.throughput(Throughput::Bytes(target as u64));
    group.bench_function(BenchmarkId::new("one_page_to_1_mib", "ring_buf"), |b| {
        b.iter_batched_ref(
            || {
                let mut buf = ByteRingBuf::with_capacity(gran);
                buf.extend_from_slice(&src);
                buf
            },
            |buf| {
                while buf.capacity() < target {
                    let current = buf.capacity();
                    buf.reserve(current);
                }
                let checksum = checksum(buf.as_slice());
                black_box((buf.capacity(), buf.len(), checksum));
            },
            BatchSize::PerIteration,
        );
    });
    group.bench_function(BenchmarkId::new("one_page_to_1_mib", "vec_deque"), |b| {
        b.iter_batched_ref(
            || {
                let mut queue = VecDeque::with_capacity(gran);
                queue.extend(src.iter().copied());
                queue
            },
            |queue| {
                while queue.capacity() < target {
                    let current = queue.capacity();
                    queue.reserve(current);
                }
                let checksum = queue.iter().fold(0u8, |acc, &byte| acc.wrapping_add(byte));
                black_box((queue.capacity(), queue.len(), checksum));
            },
            BatchSize::PerIteration,
        );
    });
    group.bench_function(BenchmarkId::new("one_page_to_1_mib", "vec"), |b| {
        b.iter_batched_ref(
            || {
                let mut vec = Vec::with_capacity(gran);
                vec.extend_from_slice(&src);
                vec
            },
            |vec| {
                while vec.capacity() < target {
                    let current = vec.capacity();
                    vec.reserve(current);
                }
                let checksum = checksum(vec);
                black_box((vec.capacity(), vec.len(), checksum));
            },
            BatchSize::PerIteration,
        );
    });
    group.finish();
}

criterion_group!(
    benches,
    fill_drain,
    fill_drain_comparison,
    wrapped_scan,
    wrapped_scan_comparison,
    push_pop,
    push_pop_comparison,
    growth,
    growth_comparison,
);
criterion_main!(benches);
