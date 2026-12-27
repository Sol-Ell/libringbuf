//! `map` conversion: in-place reuse, relocation, and allocation fallback.

use core::mem::align_of;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libringbuf::RingBuf;

#[test]
fn same_size_reuses_the_mapping_and_capacity() {
    let mut b = RingBuf::<u32>::with_capacity(8);
    for i in 0..8u32 {
        b.push_back(i);
    }
    let cap = b.capacity();
    let out = b.map(|x| x.to_le_bytes());
    assert_eq!(out.capacity(), cap);
    assert_eq!(out.len(), 8);
    assert_eq!(&out.as_slice()[3], &3u32.to_le_bytes());
}

#[test]
fn empty_mapping_casts_to_an_aligned_u() {
    let b = RingBuf::<[u8; 8]>::new();
    let out = b.map(u64::from_ne_bytes);
    assert!(out.is_empty());
    assert_eq!(out.capacity(), 0);
}

#[test]
fn wrapped_same_size_maps_in_place() {
    let cap = RingBuf::<u32>::with_capacity(1).capacity();
    let mut b = RingBuf::<u32>::with_capacity(1);
    for i in 0..cap as u32 {
        b.push_back(i);
    }
    for _ in 0..cap / 2 {
        b.pop_front();
    }
    for i in 0..(cap / 2) as u32 {
        b.push_back(1000 + i);
    }
    let out = b.map(|x| x.to_le_bytes());
    assert_eq!(out.len(), cap);
    assert_eq!(u32::from_le_bytes(out.as_slice()[0]), cap as u32 / 2);
}

#[test]
fn different_sizes_allocate_and_preserve_order() {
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
fn widening_map_handles_overlapping_input_when_destination_is_full() {
    let mut b = RingBuf::<[u8; 3]>::with_capacity(1);
    let len = b.capacity() * 3 / 4;
    for i in 0..len {
        b.push_back([i as u8, (i >> 8) as u8, 0]);
    }
    let out = b.map(|[lo, hi, _]| u32::from_le_bytes([lo, hi, 0, 0]));
    assert!(out.is_full());
    assert_eq!(out.len(), len);
    assert!(out.iter().copied().eq((0..len).map(|i| i as u16 as u32)));
}

#[test]
fn empty_different_size_map_returns_empty() {
    let b = RingBuf::<u8>::new();
    let out: RingBuf<u64> = b.map(u64::from);
    assert!(out.is_empty());
    assert_eq!(out.capacity(), 0);
}

#[test]
fn shrink_relocation_grows_capacity_and_normalizes_start() {
    let old_cap = RingBuf::<[u64; 2]>::with_capacity(1).capacity();
    let mut b = RingBuf::<[u64; 2]>::with_capacity(1);
    for i in 0..old_cap {
        b.push_back([i as u64, 1000 + i as u64]);
    }
    for _ in 0..old_cap / 2 {
        b.pop_front();
    }
    for i in 0..old_cap / 2 {
        b.push_back([i as u64, 2000 + i as u64]);
    }
    let len = b.len();
    let out = b.map(|x| x[0] + x[1]);
    assert_eq!(out.len(), len);
    assert_eq!(out.capacity(), old_cap * 2);
    assert_eq!(
        out.as_slice()[0],
        (old_cap / 2) as u64 + 1000 + (old_cap / 2) as u64
    );
    assert_eq!(
        out.as_slice()[len - 1],
        (old_cap / 2 - 1) as u64 + 2000 + (old_cap / 2 - 1) as u64
    );
}

#[test]
fn grow_relocation_shrinks_capacity_when_elements_fit() {
    let cap_t = RingBuf::<u64>::with_capacity(1).capacity();
    let cap_u = cap_t / 2;
    let n = cap_u / 4;
    let mut b = RingBuf::<u64>::with_capacity(1);
    for i in 0..cap_t {
        b.push_back(i as u64);
    }
    for _ in 0..cap_t - n {
        b.pop_front();
    }
    for i in 0..n {
        b.push_back(10_000 + i as u64);
    }
    // start = cap_t - n, len = 2n, so start + len > cap_t.
    let len = b.len();
    let expected: Vec<[u64; 2]> = (cap_t - n..cap_t)
        .map(|x| [x as u64, 0])
        .chain((0..n).map(|i| [10_000 + i as u64, 0]))
        .collect();
    let out = b.map(|x| [x, 0]);
    assert_eq!(out.len(), len);
    assert_eq!(out.capacity(), cap_u);
    assert_eq!(out.as_slice(), &expected[..]);
}

/// Builds a `u64` ring with capacity `cap` whose live span starts at
/// `cap - kept` and is followed by `pushed` values written at physical index
/// zero, so the span wraps the seam.
fn wrapped_ring(cap: usize, kept: usize, pushed: usize) -> RingBuf<u64> {
    assert_eq!(
        cap % 32,
        0,
        "the test shapes require a granularity multiple of 32"
    );
    let mut b = RingBuf::<u64>::with_capacity(1);
    assert_eq!(b.capacity(), cap);
    for i in 0..cap {
        b.push_back(i as u64);
    }
    for _ in 0..(cap - kept) {
        b.pop_front();
    }
    for i in 0..pushed {
        b.push_back(10_000 + i as u64);
    }
    b
}

/// Checks a relocation that must reuse the mapping and preserve order.
fn assert_relocation<F>(b: RingBuf<u64>, cap: usize, start: usize, pushed: usize, f: F)
where
    F: FnMut(u64) -> u32,
{
    let expected: Vec<u32> = (start..cap)
        .map(|x| x as u32)
        .chain((0..pushed).map(|i| (10_000 + i) as u32))
        .collect();
    let len = b.len();
    let out: RingBuf<u32> = b.map(f);
    assert_eq!(out.len(), len);
    assert_eq!(out.capacity(), cap * 2);
    assert_eq!(out.as_slice(), &expected[..]);
}

/// Wrapped, `free < a`, `free >= h`: the wrapped head has room to move into
/// its destination before the tail is copied down.
#[test]
fn wrapped_relocation_with_free_space_after_the_head() {
    let cap = RingBuf::<u64>::with_capacity(1).capacity();
    let kept = 3 * cap / 4;
    let pushed = cap / 32;
    let start = cap - kept;
    let b = wrapped_ring(cap, kept, pushed);
    assert_relocation(b, cap, start, pushed, |x| x as u32);
}

/// Wrapped, `free < a`, `free < h`, `a > h`: the head is staged behind the
/// free area, the live slice is rotated left, then shifted down.
#[test]
fn wrapped_relocation_with_no_free_space_and_a_larger_tail() {
    let cap = RingBuf::<u64>::with_capacity(1).capacity();
    let kept = 3 * cap / 4;
    let pushed = 3 * (cap / 16);
    let start = cap - kept;
    let b = wrapped_ring(cap, kept, pushed);
    assert_relocation(b, cap, start, pushed, |x| x as u32);
}

/// Wrapped, `free < a`, `free < h`, `a < h`: the tail is moved behind the
/// head and the contiguous `[0, len)` slice is rotated right.
#[test]
fn wrapped_relocation_with_no_free_space_and_a_larger_head() {
    let cap = RingBuf::<u64>::with_capacity(1).capacity();
    let kept = cap / 4;
    let pushed = cap / 2 + cap / 16;
    let start = cap - kept;
    let b = wrapped_ring(cap, kept, pushed);
    assert_relocation(b, cap, start, pushed, |x| x as u32);
}

/// Non-wrapped span with a non-zero start: one overlapping copy to zero.
#[test]
fn non_wrapped_relocation_compacts_from_a_nonzero_start() {
    let cap = RingBuf::<u64>::with_capacity(1).capacity();
    let kept = 3 * cap / 4;
    let start = cap - kept;
    let b = wrapped_ring(cap, kept, 0);
    assert_relocation(b, cap, start, 0, |x| x as u32);
}

#[test]
fn grow_falls_back_when_elements_do_not_fit() {
    let cap_t = RingBuf::<u64>::with_capacity(1).capacity();
    let mut b = RingBuf::<u64>::with_capacity(1);
    for i in 0..cap_t {
        b.push_back(i as u64);
    }
    let len = b.len();
    let out = b.map(|x| [x, 0]);
    assert_eq!(out.len(), len);
    assert!(out.capacity() >= len); // P / 16 is only cap_t / 2
    assert_eq!(out.as_slice()[0], [0, 0]);
    assert_eq!(out.as_slice()[len - 1], [(len - 1) as u64, 0]);
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Three([u8; 3]);

#[test]
fn non_divisible_period_falls_back() {
    let mut b = RingBuf::<u32>::with_capacity(1);
    let old_cap = b.capacity();
    for i in 0..10 {
        b.push_back(i);
    }
    let out: RingBuf<Three> = b.map(|x| Three([x as u8, (x >> 8) as u8, 0xEE]));
    assert_eq!(out.len(), 10);
    assert_eq!(out.as_slice()[9], Three([9, 0, 0xEE]));
    assert!(out.capacity() >= 10);
    assert_ne!(out.capacity(), old_cap); // fallback, not P / 3
}

#[test]
fn empty_divisible_period_resizes_capacity() {
    let old_cap = RingBuf::<u64>::with_capacity(1).capacity();
    let b = RingBuf::<u64>::with_capacity(1);
    let out: RingBuf<u32> = b.map(|x| x as u32);
    assert!(out.is_empty());
    assert_eq!(out.capacity(), old_cap * 2);
}

#[test]
fn empty_non_divisible_period_falls_back_to_empty() {
    let b = RingBuf::<u64>::with_capacity(1);
    let out: RingBuf<Three> = b.map(|x| Three([x as u8, 0, 0]));
    assert!(out.is_empty());
    assert_eq!(out.capacity(), 0);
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
fn shrink_relocation_panic_drops_both_sides_once() {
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
    assert!(result.is_err());
    // Every S16 reaches the closure: converted 0,1,2, current 3, guard suffix 4,5.
    assert_eq!(S16_DROPS.with(Cell::get), 6);
    assert_eq!(S8_DROPS.with(Cell::get), 3); // converted prefix 0,1,2
}

#[test]
fn grow_relocation_panic_drops_both_sides_once() {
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
    assert!(result.is_err());
    // The closure consumes 0 through 3. The guard drops the unread 4 and 5.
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
fn panic_in_the_in_place_path_drops_both_sides_once() {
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
    assert!(result.is_err());
    // Every T reaches the closure: converted 0,1,2, current 3, guard suffix 4,5.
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
fn panic_in_the_allocating_path_drops_both_sides_once() {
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
    assert!(result.is_err());
    // Converted 0,1,2 + current 3 + source suffix 4,5 all reach the closure/drop path.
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
fn zst_maps_reuse_when_possible_and_allocate_otherwise() {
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

#[allow(dead_code)] // only the alignment of this type is observed
#[repr(align(65536))]
struct UBig([u8; 65536]);

/// An over-aligned zero-sized type: a ZST never allocates, so its alignment
/// must never trigger the allocation-failure panic.
#[allow(dead_code)] // only the alignment of this type is observed
#[repr(align(65536))]
struct ZBig;

#[test]
fn over_aligned_zst_targets_map_without_panicking() {
    // Non-empty mapped source -> over-aligned ZST target. The fallback only
    // counts elements, so unlike a non-ZST over-aligned target it cannot panic.
    let mut b = RingBuf::<u8>::new();
    b.extend_from_slice(&[1, 2, 3]);
    let out = b.map(|_| ZBig);
    assert_eq!(out.len(), 3);
    assert_eq!(out.capacity(), usize::MAX);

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
fn over_aligned_u_falls_back_or_panics() {
    let g = RingBuf::<[u8; 65536]>::capacity_granularity();
    let mut b = RingBuf::<[u8; 65536]>::with_capacity(1);
    b.push_back([0u8; 65536]);
    if align_of::<UBig>() > g {
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _ = b.map(UBig);
        }));
        assert!(result.is_err());
    } else {
        let out = b.map(UBig);
        assert_eq!(out.len(), 1);
    }

    let empty = RingBuf::<[u8; 65536]>::new();
    let out = empty.map(UBig);
    assert!(out.is_empty());
}
