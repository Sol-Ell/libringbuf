//! Criterion benchmarks for the ring buffer's read path.
//!
//! The benchmarks use only the public API and [`std::hint::black_box`]. Every
//! capacity is derived from [`RingBuf::capacity_granularity`], so the same
//! binary measures the natural allocation unit on Unix (typically 4 KiB
//! pages) and Windows (64 KiB allocation granularity).
//!
//! Run the full suite with `cargo bench`, or one quick pass with
//! `cargo bench --bench ring_buf -- --quick`.

use std::hint::black_box;

use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use libringbuf::RingBuf;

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

/// Writes and reads a 64 KiB buffer in chunks.
fn fill_drain(c: &mut Criterion) {
    let gran = RingBuf::capacity_granularity();
    let cap = round_up(BUFFER, gran);
    let src = pattern(cap);

    let mut buf = RingBuf::with_capacity(cap);
    assert_eq!(buf.capacity(), cap);

    // Include the platform allocation unit as a chunk size; dedup keeps the
    // benchmark ids unique when it equals the buffer size.
    let mut chunks = vec![1, 64, gran, cap];
    chunks.retain(|&chunk| chunk <= cap);
    chunks.sort_unstable();
    chunks.dedup();

    let mut group = c.benchmark_group("fill_drain");
    group.throughput(Throughput::Bytes(cap as u64));
    for chunk in chunks {
        group.bench_with_input(
            BenchmarkId::new("chunk_bytes", chunk),
            &chunk,
            |b, &chunk| {
                b.iter(|| {
                    // Fill: write chunk-sized pieces through `writable` and
                    // publish each one with `commit`.
                    while buf.len() < cap {
                        let n = chunk.min(cap - buf.len());
                        buf.writable()[..n].copy_from_slice(&src[..n]);
                        buf.commit(n);
                    }
                    black_box(&buf);

                    // Drain: read each byte before discarding the prefix, so
                    // the fill copies stay observable.
                    let mut sum = 0u8;
                    while !buf.is_empty() {
                        let n = chunk.min(buf.len());
                        for &byte in &buf.as_slice()[..n] {
                            sum = sum.wrapping_add(byte);
                        }
                        buf.consume(n);
                    }
                    black_box(sum);
                });
            },
        );
    }
    group.finish();
}

/// Fills a buffer, consumes a prefix, refills it, and scans the wrapped span.
///
/// This is the HTTP case: after a request wraps the end of the buffer,
/// `as_slice` still exposes every pending byte as one contiguous slice.
fn wrapped_scan(c: &mut Criterion) {
    let gran = RingBuf::capacity_granularity();
    let cap = round_up(BUFFER, gran);
    let src = pattern(cap);
    let prefix = cap / 2;

    let mut buf = RingBuf::with_capacity(cap);
    buf.extend_from_slice(&src);
    buf.consume(prefix);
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

/// Pushes and pops one byte at a time, without triggering growth.
fn push_pop(c: &mut Criterion) {
    let gran = RingBuf::capacity_granularity();
    let cap = round_up(BUFFER, gran);
    let mut buf = RingBuf::with_capacity(cap);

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

/// Grows a full one-page buffer to 1 MiB with `reserve`.
///
/// The buffer starts full so every growth step copies the readable bytes, as
/// it does in the normal append path. The one-page allocation is set up
/// outside the timed routine.
fn growth(c: &mut Criterion) {
    let gran = RingBuf::capacity_granularity();
    let target = round_up(MIB, gran);
    let src = pattern(gran);

    let mut group = c.benchmark_group("growth");
    group.bench_function("one_page_to_1_mib", |b| {
        b.iter_batched(
            || {
                let mut buf = RingBuf::with_capacity(gran);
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

criterion_group!(benches, fill_drain, wrapped_scan, push_pop, growth);
criterion_main!(benches);
