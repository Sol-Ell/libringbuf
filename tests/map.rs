//! Ordered conversions across element sizes, alignments, and wrapped spans.

use core::fmt::Debug;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libringbuf::RingBuf;

// A conversion may keep, replace, or release storage. Check that the result
// reports usable space and can still be extended without losing elements.
fn assert_mapped<T: Copy + Debug + PartialEq>(mut out: RingBuf<T>, expected: &[T], extra: T) {
    assert_eq!(out.len(), expected.len());
    assert!(out.capacity() >= out.len());
    assert_eq!(out.is_full(), out.len() == out.capacity());
    assert_eq!(out.spare_capacity_mut().len(), out.capacity() - out.len());
    assert!(out.as_ptr().is_aligned());
    assert_eq!(out.as_slice(), expected);
    for slot in out.spare_capacity_mut() {
        slot.write(extra);
    }
    assert_eq!(out.as_slice(), expected);
    out.push_back(extra);
    assert_eq!(out.pop_back(), Some(extra));
    assert_eq!(out.as_slice(), expected);
}

#[test]
fn same_size_map_preserves_order() {
    let b: RingBuf<_> = (0..8u32).collect();
    let expected: Vec<_> = (0..8u32).map(u32::to_le_bytes).collect();
    assert_mapped(b.map(u32::to_le_bytes), &expected, [42; 4]);
}

#[test]
fn empty_same_size_map_respects_destination_alignment() {
    let b = RingBuf::<[u8; 8]>::new();
    assert_mapped(b.map(u64::from_ne_bytes), &[], 42);
}

#[test]
fn wrapped_same_size_map_preserves_order() {
    let mut b = RingBuf::<u32>::with_capacity(2);
    let cap = b.capacity();
    b.extend(0..cap as u32);
    drop(b.drain(..cap / 2));
    b.extend((0..cap / 2).map(|i| 1000 + i as u32));
    let expected: Vec<_> = (cap / 2..cap)
        .chain(1000..1000 + cap / 2)
        .map(|x| (x as u32).to_le_bytes())
        .collect();
    assert_mapped(b.map(u32::to_le_bytes), &expected, [42; 4]);
}

#[test]
fn different_sizes_preserve_order() {
    let mut b = RingBuf::<u8>::new();
    b.extend_from_slice(&[1, 2, 3, 4]);
    let out: RingBuf<u32> = b.map(|x| x as u32 + 100);
    assert_eq!(out.as_slice(), &[101, 102, 103, 104]);
    assert!(out.capacity() >= 4);
}

#[test]
fn widening_map_visits_elements_from_front_to_back() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[10u8, 20, 30]);
    let mut sum = 0u32;
    let out = b.map(|x| {
        sum += u32::from(x);
        sum
    });
    assert_eq!(out.as_slice(), &[10, 30, 60]);
}

#[test]
fn widening_map_handles_three_byte_elements_near_the_overlap_boundary() {
    let mut b = RingBuf::<[u8; 3]>::with_capacity(4);
    let len = b.capacity() * 3 / 4;
    for i in 0..len {
        b.push_back([i as u8, (i >> 8) as u8, 0]);
    }
    let out = b.map(|[lo, hi, _]| u32::from_le_bytes([lo, hi, 0, 0]));
    let expected: Vec<_> = (0..len).map(|i| i as u16 as u32).collect();
    assert_mapped(out, &expected, 42);
}

#[test]
fn empty_different_size_map_returns_empty() {
    let b = RingBuf::<u8>::new();
    assert_mapped(b.map(u64::from), &[], 42);
}

#[test]
fn narrowing_a_full_wrapped_ring_preserves_order() {
    let mut b = RingBuf::<[u64; 2]>::with_capacity(2);
    let cap = b.capacity();
    for i in 0..cap {
        b.push_back([i as u64, 1000 + i as u64]);
    }
    drop(b.drain(..cap / 2));
    for i in 0..cap / 2 {
        b.push_back([i as u64, 2000 + i as u64]);
    }
    let expected: Vec<_> = (cap / 2..cap)
        .map(|i| 1000 + 2 * i as u64)
        .chain((0..cap / 2).map(|i| 2000 + 2 * i as u64))
        .collect();
    assert_mapped(b.map(|x| x[0] + x[1]), &expected, 42);
}

#[test]
fn widening_a_partially_full_wrapped_ring_preserves_order() {
    let mut b = RingBuf::<u64>::with_capacity(8);
    let cap = b.capacity();
    let n = cap / 8;
    b.extend(0..cap as u64);
    drop(b.drain(..cap - n));
    b.extend((0..n).map(|i| 10_000 + i as u64));
    let expected: Vec<_> = (cap - n..cap)
        .chain(10_000..10_000 + n)
        .map(|x| [x as u64, 0])
        .collect();
    assert_mapped(b.map(|x| [x, 0]), &expected, [42, 0]);
}

fn check_narrowing(shape: impl FnOnce(usize) -> (usize, usize)) {
    let mut b = RingBuf::<u64>::with_capacity(32);
    let cap = b.capacity();
    let (kept, pushed) = shape(cap);
    b.extend(0..cap as u64);
    drop(b.drain(..cap - kept));
    b.extend((0..pushed).map(|i| 10_000 + i as u64));
    let expected: Vec<_> = (cap - kept..cap)
        .chain(10_000..10_000 + pushed)
        .map(|x| x as u32)
        .collect();
    assert_mapped(b.map(|x| x as u32), &expected, 42);
}

#[test]
fn narrowing_wrapped_with_a_short_head() {
    check_narrowing(|cap| (3 * cap / 4, cap / 32));
}

#[test]
fn narrowing_nearly_full_with_a_larger_tail() {
    check_narrowing(|cap| (3 * cap / 4, 3 * (cap / 16)));
}

#[test]
fn narrowing_nearly_full_with_a_larger_head() {
    check_narrowing(|cap| (cap / 4, cap / 2 + cap / 16));
}

#[test]
fn narrowing_after_removing_a_prefix() {
    check_narrowing(|cap| (3 * cap / 4, 0));
}

#[test]
fn widening_a_full_ring_preserves_order() {
    let mut b = RingBuf::<u64>::with_capacity(1);
    let cap = b.capacity();
    b.extend(0..cap as u64);
    let expected: Vec<_> = (0..cap as u64).map(|x| [x, 0]).collect();
    assert_mapped(b.map(|x| [x, 0]), &expected, [42, 0]);
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Three([u8; 3]);

#[test]
fn map_to_odd_sized_elements_preserves_order() {
    let b: RingBuf<_> = (0..10u32).collect();
    let expected: Vec<_> = (0..10).map(|x| Three([x, 0, 0xEE])).collect();
    let out = b.map(|x| Three([x as u8, (x >> 8) as u8, 0xEE]));
    assert_mapped(out, &expected, Three([42; 3]));
}

#[test]
fn map_empty_allocated_ring_to_smaller_elements() {
    let b = RingBuf::<u64>::with_capacity(1);
    assert_mapped(b.map(|x| x as u32), &[], 42);
}

#[test]
fn map_empty_allocated_ring_to_odd_sized_elements() {
    let b = RingBuf::<u64>::with_capacity(1);
    assert_mapped(b.map(|x| Three([x as u8, 0, 0])), &[], Three([42; 3]));
}

thread_local! {
    static S16_DROPS: Cell<usize> = const { Cell::new(0) };
    static S8_DROPS: Cell<usize> = const { Cell::new(0) };
}

struct S16([u64; 2]);

impl Drop for S16 {
    fn drop(&mut self) {
        S16_DROPS.with(|d| d.set(d.get() + 1));
    }
}

struct S8(u64);

impl Drop for S8 {
    fn drop(&mut self) {
        S8_DROPS.with(|d| d.set(d.get() + 1));
    }
}

#[test]
fn narrowing_panic_drops_both_sides_once() {
    S16_DROPS.with(|d| d.set(0));
    S8_DROPS.with(|d| d.set(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(S16([i, i]));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = b.map::<S8, _>(|x| {
            if x.0[0] == 3 {
                panic!("stop");
            }
            S8(x.0[0])
        });
    }));
    assert_eq!(result.unwrap_err().downcast_ref::<&str>(), Some(&"stop"));
    assert_eq!(S16_DROPS.with(Cell::get), 6);
    assert_eq!(S8_DROPS.with(Cell::get), 3); // converted prefix 0,1,2
}

#[test]
fn widening_panic_drops_both_sides_once() {
    S16_DROPS.with(|d| d.set(0));
    S8_DROPS.with(|d| d.set(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(S8(i));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = b.map::<S16, _>(|x| {
            if x.0 == 3 {
                panic!("stop");
            }
            S16([x.0, 0])
        });
    }));
    assert_eq!(result.unwrap_err().downcast_ref::<&str>(), Some(&"stop"));
    assert_eq!(S8_DROPS.with(Cell::get), 6);
    assert_eq!(S16_DROPS.with(Cell::get), 3); // converted prefix 0,1,2
}

struct T(u8, Arc<AtomicUsize>);

impl Drop for T {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[allow(dead_code)] // the payload identifies the element; only its drop is observed
struct U(u8, Arc<AtomicUsize>);

impl Drop for U {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn success_moves_non_copy_drop_types_once() {
    let t_drops = Arc::new(AtomicUsize::new(0));
    let u_drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..4 {
        b.push_back(T(i, t_drops.clone()));
    }
    let out = b.map(|t| U(t.0, u_drops.clone()));
    // The closure owns each T; it drops T at the end of the call.
    assert_eq!(t_drops.load(Ordering::SeqCst), 4);
    assert_eq!(u_drops.load(Ordering::SeqCst), 0);
    drop(out);
    assert_eq!(t_drops.load(Ordering::SeqCst), 4);
    assert_eq!(u_drops.load(Ordering::SeqCst), 4);
}

#[test]
fn same_size_panic_drops_both_sides_once() {
    let t_drops = Arc::new(AtomicUsize::new(0));
    let u_drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(T(i, t_drops.clone()));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = b.map::<U, _>(|t| {
            let i = t.0;
            if i == 3 {
                panic!("stop");
            }
            U(i, u_drops.clone())
        });
    }));
    assert_eq!(result.unwrap_err().downcast_ref::<&str>(), Some(&"stop"));
    assert_eq!(t_drops.load(Ordering::SeqCst), 6);
    assert_eq!(u_drops.load(Ordering::SeqCst), 3); // converted prefix 0,1,2
}

#[allow(dead_code)] // the payload identifies the element; only its drop is observed
struct W(u8, Arc<AtomicUsize>, u64);

impl Drop for W {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn larger_output_panic_drops_both_sides_once() {
    let t_drops = Arc::new(AtomicUsize::new(0));
    let w_drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(T(i, t_drops.clone()));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = b.map::<W, _>(|t| {
            let i = t.0;
            if i == 3 {
                panic!("stop");
            }
            W(i, w_drops.clone(), i as u64)
        });
    }));
    assert_eq!(result.unwrap_err().downcast_ref::<&str>(), Some(&"stop"));
    assert_eq!(t_drops.load(Ordering::SeqCst), 6);
    assert_eq!(w_drops.load(Ordering::SeqCst), 3);
}

static ZT_DROPS: AtomicUsize = AtomicUsize::new(0);
static ZU_DROPS: AtomicUsize = AtomicUsize::new(0);

struct ZT;

impl Drop for ZT {
    fn drop(&mut self) {
        ZT_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

struct ZU;

impl Drop for ZU {
    fn drop(&mut self) {
        ZU_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn zst_maps_preserve_counts_and_drop_each_value_once() {
    ZT_DROPS.store(0, Ordering::SeqCst);
    ZU_DROPS.store(0, Ordering::SeqCst);
    let mut b = RingBuf::<ZT>::new();
    for _ in 0..3 {
        b.push_back(ZT);
    }
    let out = b.map(|_| ZU);
    assert_eq!(out.len(), 3);
    assert_eq!(ZT_DROPS.load(Ordering::SeqCst), 3); // closure owns each ZT
    drop(out);
    assert_eq!(ZU_DROPS.load(Ordering::SeqCst), 3);
    assert_eq!(ZT_DROPS.load(Ordering::SeqCst), 3);

    ZT_DROPS.store(0, Ordering::SeqCst);
    let mut b = RingBuf::<ZT>::new();
    for _ in 0..2 {
        b.push_back(ZT);
    }
    let out: RingBuf<u32> = b.map(|_| 7);
    assert_eq!(out.as_slice(), &[7, 7]);
    assert_eq!(ZT_DROPS.load(Ordering::SeqCst), 2);

    ZU_DROPS.store(0, Ordering::SeqCst);
    let mut b = RingBuf::<u32>::new();
    b.extend_from_slice(&[1, 2, 3]);
    let out = b.map(|_| ZU);
    assert_eq!(out.len(), 3);
    drop(out);
    assert_eq!(ZU_DROPS.load(Ordering::SeqCst), 3);
}

#[repr(align(65536))]
struct UBig([u8; 65536]);

/// An over-aligned zero-sized type: a ZST never allocates, so its alignment
/// must never trigger the allocation-failure panic.
#[repr(align(65536))]
struct ZBig;

// On Windows, realigning the stack to 64 KiB after __chkstk can skip
// the guard page. Touch the stack with a normally aligned frame first,
// so the over-aligned temporaries in these tests have committed pages.
#[cfg(windows)]
#[inline(never)]
fn prepare_overaligned_stack() {
    std::hint::black_box(&mut [0u8; 1024 * 1024]);
}

#[test]
fn over_aligned_zst_targets_map_without_panicking() {
    #[cfg(windows)]
    prepare_overaligned_stack();

    let mut b = RingBuf::<u8>::new();
    b.extend_from_slice(&[1, 2, 3]);
    let out = b.map(|_| ZBig);
    assert_eq!(out.len(), 3);
    assert_eq!(out.capacity(), usize::MAX);
    assert!(out.as_ptr().is_aligned());

    // Over-aligned ZST source -> non-ZST target. The ZST side never allocates;
    // only the destination does, and the count is preserved.
    let mut z = RingBuf::<ZBig>::new();
    // SAFETY: `2` is at most the `usize::MAX` capacity, and `ZBig` is
    // inhabited, so publishing two zero-sized values needs no initialization.
    unsafe { z.set_len(2) };
    let out: RingBuf<u8> = z.map(|_| 5);
    assert_eq!(out.as_slice(), &[5, 5]);
}

#[test]
fn over_aligned_output_is_aligned_or_rejected() {
    #[cfg(windows)]
    prepare_overaligned_stack();

    let mut b = RingBuf::<[u8; 65536]>::with_capacity(1);
    b.push_back([42; 65536]);
    match catch_unwind(AssertUnwindSafe(|| b.map(UBig))) {
        Ok(out) => {
            assert_eq!(out.len(), 1);
            assert!(out.as_ptr().is_aligned());
            assert!(out[0].0.iter().all(|&x| x == 42));
        }
        Err(_) => assert!(RingBuf::<UBig>::try_with_capacity(1).is_err()),
    }

    let empty = RingBuf::<[u8; 65536]>::new();
    let out = empty.map(UBig);
    assert!(out.is_empty());
    assert!(out.as_ptr().is_aligned());
}
