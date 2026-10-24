//! `retain` and `retain_mut` semantics.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libringbuf::RingBuf;

#[test]
fn retain_preserves_order_and_drops_rejected() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[0, 1, 2, 3, 4, 5]);
    b.retain(|x| x % 2 == 0);
    assert_eq!(b.as_slice(), &[0, 2, 4]);
}

#[test]
fn retain_mut_can_modify_kept_values() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1, 2, 3]);
    b.retain_mut(|x| {
        *x *= 10;
        *x != 20
    });
    assert_eq!(b.as_slice(), &[10, 30]);
}

struct D(u8, Arc<AtomicUsize>);

impl Drop for D {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn retain_matches_vec_on_a_panicking_predicate() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(D(i, drops.clone()));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        b.retain(|d| {
            if d.0 == 3 {
                panic!("stop");
            }
            d.0 % 2 == 0
        });
    }));
    assert!(result.is_err());
    let ids: Vec<u8> = b.iter().map(|d| d.0).collect();
    assert_eq!(ids, [0, 2, 3, 4, 5]); // kept + unprocessed; current 3 stays
    assert_eq!(b.len(), 5);
    assert_eq!(drops.load(Ordering::SeqCst), 1); // rejected 1 only
    drop(b);
    assert_eq!(drops.load(Ordering::SeqCst), 6);
}

#[test]
fn retain_on_a_wrapped_ring_and_with_drop_types() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::with_capacity(g);
    b.extend_from_slice(&vec![0u8; g]);
    for _ in 0..g / 2 {
        b.pop_front();
    }
    b.extend_from_slice(&vec![1u8; g / 2]); // wrapped
    b.retain(|x| *x == 1);
    assert_eq!(b.len(), g / 2);
    assert!(b.as_slice().iter().all(|&x| x == 1));

    let drops = Arc::new(AtomicUsize::new(0));
    let mut d = RingBuf::new();
    for i in 0..8 {
        d.push_back(D(i, drops.clone()));
    }
    d.retain(|x| x.0 % 3 == 0);
    let ids: Vec<u8> = d.iter().map(|x| x.0).collect();
    assert_eq!(ids, [0, 3, 6]);
    assert_eq!(drops.load(Ordering::SeqCst), 5);
    drop(d);
    assert_eq!(drops.load(Ordering::SeqCst), 8);
}

// Number of `Zst` values dropped on the current test thread.
thread_local! {
    static ZST_DROPS: Cell<usize> = const { Cell::new(0) };
}

fn reset_zst_drops() {
    ZST_DROPS.with(|drops| drops.set(0));
}

fn zst_drops() -> usize {
    ZST_DROPS.with(Cell::get)
}

/// A zero-sized type whose drops are observable through a thread-local count.
struct Zst;

impl Drop for Zst {
    fn drop(&mut self) {
        ZST_DROPS.with(|drops| drops.set(drops.get() + 1));
    }
}

#[test]
fn retain_zst_keep_all_drop_all_and_panicking_predicate() {
    // Keep all: no value is dropped and the count is preserved.
    reset_zst_drops();
    let mut b: RingBuf<Zst> = RingBuf::new();
    for _ in 0..4 {
        b.push_back(Zst);
    }
    b.retain(|_| true);
    assert_eq!(b.len(), 4);
    assert_eq!(b.as_slice().len(), 4);
    assert_eq!(zst_drops(), 0);
    drop(b);
    assert_eq!(zst_drops(), 4);

    // Drop all: every value is dropped once and the buffer becomes empty.
    reset_zst_drops();
    let mut b: RingBuf<Zst> = RingBuf::new();
    for _ in 0..4 {
        b.push_back(Zst);
    }
    b.retain(|_| false);
    assert_eq!(b.len(), 0);
    assert_eq!(zst_drops(), 4);
    drop(b);
    assert_eq!(zst_drops(), 4);

    // A panicking predicate drops no value: the value being examined and the
    // unexamined tail both stay in the buffer.
    reset_zst_drops();
    let mut b: RingBuf<Zst> = RingBuf::new();
    for _ in 0..4 {
        b.push_back(Zst);
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        b.retain(|_| panic!("stop"));
    }));
    assert!(result.is_err());
    assert_eq!(b.len(), 4);
    assert_eq!(zst_drops(), 0);
    drop(b);
    assert_eq!(zst_drops(), 4);
}

#[test]
fn retain_in_the_middle_of_a_wrapped_ring_preserves_order() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::with_capacity(g);
    b.extend_from_slice(&vec![0u8; g]);
    for _ in 0..g / 2 {
        b.pop_front();
    }
    b.extend_from_slice(&vec![1u8; g / 2]); // the live span now wraps the seam

    // Give every logical position a distinct value so order is observable.
    for (i, value) in b.iter_mut().enumerate() {
        *value = (i % 251) as u8;
    }
    let before: Vec<u8> = b.as_slice().to_vec();
    let len = before.len();
    assert!(len > 4);

    // Reject a middle run, keeping both a prefix and a suffix. This creates
    // holes in the wrapped span rather than trimming either end.
    let mut index = 0;
    b.retain(|_| {
        let current = index;
        index += 1;
        current < 2 || current + 2 >= len
    });

    let expected: Vec<u8> = before
        .iter()
        .enumerate()
        .filter(|(i, _)| *i < 2 || *i + 2 >= len)
        .map(|(_, value)| *value)
        .collect();
    assert_eq!(b.as_slice(), &expected[..]);
    assert_eq!(b.len(), 4);
}

#[test]
fn retain_recovers_from_a_panicking_predicate_on_a_wrapped_ring() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::with_capacity(g);
    b.extend_from_slice(&vec![0u8; g]);
    for _ in 0..g / 2 {
        b.pop_front();
    }
    b.extend_from_slice(&vec![1u8; g / 2]); // the live span now wraps
    // Distinct values in logical order make a reordering bug visible.
    for (i, value) in b.iter_mut().enumerate() {
        *value = (i % 251) as u8;
    }
    let before: Vec<u8> = b.as_slice().to_vec();
    let stop = g / 2 + 3;

    let mut index = 0;
    let result = catch_unwind(AssertUnwindSafe(|| {
        b.retain(|_| {
            let current = index;
            index += 1;
            if current == stop {
                panic!("stop");
            }
            current % 3 == 0
        });
    }));
    assert!(result.is_err());

    // Rejected elements before `stop` were dropped; the earlier survivors, the
    // element being examined, and the unprocessed tail remain in order.
    let expected: Vec<u8> = before
        .iter()
        .enumerate()
        .filter_map(|(i, &value)| {
            if i < stop {
                (i % 3 == 0).then_some(value)
            } else {
                Some(value)
            }
        })
        .collect();
    assert_eq!(b.as_slice(), &expected[..]);
    assert_eq!(b.len(), expected.len());

    // The recovered wrapped span still accepts pushes without clobbering a
    // survivor, and remains contiguous.
    b.push_back(0xAA);
    assert_eq!(b.len(), expected.len() + 1);
    assert_eq!(b.back(), Some(&0xAA));
    assert_eq!(&b.as_slice()[..expected.len()], &expected[..]);
}

struct PanicOnDrop(u8, Arc<AtomicUsize>, bool);

impl Drop for PanicOnDrop {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
        if self.2 {
            panic!("rejected destructor");
        }
    }
}

#[test]
fn retain_recovers_when_a_rejected_destructor_panics() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..4 {
        b.push_back(PanicOnDrop(i, drops.clone(), i == 1));
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        b.retain(|x| x.0 % 2 == 0);
    }));

    assert!(result.is_err());
    // Only the rejected element whose destructor panicked has been dropped.
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    let ids: Vec<u8> = b.iter().map(|x| x.0).collect();
    assert_eq!(ids, [0, 2, 3]);
    drop(b);
    assert_eq!(drops.load(Ordering::SeqCst), 4);
}
