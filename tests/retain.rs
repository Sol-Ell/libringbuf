//! `retain` and `retain_mut` semantics.

mod support;

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

use libringbuf::RingBuf;
use support::{Tracked, Tracker};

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

// A panic can leave some rejections unapplied. Only elements for which
// the predicate returned false may be missing, and survivors stay in order.
fn assert_survivors(
    original: std::ops::Range<usize>,
    rejected: &[usize],
    actual: impl Iterator<Item = usize>,
) {
    let mut live = actual.peekable();
    for value in original {
        if live.peek() == Some(&value) {
            live.next();
        } else {
            assert!(rejected.binary_search(&value).is_ok(), "lost item {value}");
        }
    }
    assert_eq!(live.next(), None);
}

fn check_predicate_panic<'a>(
    tracker: &'a Tracker,
    mut b: RingBuf<Tracked<'a>>,
    stop: usize,
    keep_every: usize,
) {
    let original = b[0].value..b[0].value + b.len();
    let mut visited = Vec::new();
    let mut rejected = Vec::new();
    let result = catch_unwind(AssertUnwindSafe(|| {
        b.retain(|item| {
            let index = visited.len();
            visited.push(item.value);
            if index == stop {
                panic!("predicate panic");
            }
            let keep = index % keep_every == 0;
            if !keep {
                rejected.push(item.value);
            }
            keep
        });
    }));
    assert_eq!(
        result.unwrap_err().downcast_ref::<&str>(),
        Some(&"predicate panic")
    );
    assert!(visited.into_iter().eq(original.clone().take(stop + 1)));
    assert_survivors(original.clone(), &rejected, b.iter().map(|item| item.value));
    tracker.assert_live(&b);

    // Reusing the buffer must not clobber any survivors.
    let before: Vec<_> = b.iter().map(|item| item.value).collect();
    b.push_back(tracker.item(original.end));
    assert_eq!(b.back().unwrap().value, original.end);
    assert!(b[..b.len() - 1].iter().map(|item| item.value).eq(before));
    tracker.assert_live(&b);
    drop(b);
    tracker.assert_all_dropped();
}

#[test]
fn retain_recovers_from_a_panicking_predicate() {
    let tracker = Tracker::default();
    let b = (0..6).map(|i| tracker.item(i)).collect();
    check_predicate_panic(&tracker, b, 3, 2);
}

#[test]
fn retain_on_a_wrapped_ring_and_with_drop_types() {
    let mut b = RingBuf::with_capacity(8);
    let cap = b.capacity();
    b.extend_from_slice(&vec![0u8; cap]);
    for _ in 0..cap / 2 {
        b.pop_front();
    }
    b.extend_from_slice(&vec![1u8; cap / 2]); // wrapped
    b.retain(|x| *x == 1);
    assert_eq!(b.len(), cap / 2);
    assert_eq!(b.capacity(), cap);
    assert!(b.as_slice().iter().all(|&x| x == 1));

    let tracker = Tracker::default();
    let mut d: RingBuf<_> = (0..8).map(|i| tracker.item(i)).collect();
    d.retain(|item| item.value % 3 == 0);
    assert!(d.iter().map(|item| item.value).eq([0, 3, 6]));
    tracker.assert_live(&d);
    drop(d);
    tracker.assert_all_dropped();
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
    let mut b = RingBuf::with_capacity(8);
    let cap = b.capacity();
    b.extend(0..cap);
    drop(b.drain(..cap / 2));
    b.extend(cap..cap + cap / 2);

    let start = cap / 2;
    let mut visited = 0;
    b.retain(|&value| {
        assert_eq!(value, start + visited);
        visited += 1;
        value < start + 2 || value >= start + cap - 2
    });

    assert_eq!(visited, cap);
    assert_eq!(
        b.as_slice(),
        &[start, start + 1, start + cap - 2, start + cap - 1]
    );
    assert_eq!(b.capacity(), cap);
}

#[test]
fn retain_recovers_from_a_panicking_predicate_on_a_wrapped_ring() {
    let tracker = Tracker::default();
    let mut b = RingBuf::with_capacity(16);
    let cap = b.capacity();
    b.extend((0..cap).map(|i| tracker.item(i)));
    drop(b.drain(..cap / 2));
    b.extend((cap..cap + cap / 2).map(|i| tracker.item(i)));
    check_predicate_panic(&tracker, b, cap - cap / 2 + 3, 3);
}

struct PanicOnDrop<'a>(Tracked<'a>);

impl Drop for PanicOnDrop<'_> {
    fn drop(&mut self) {
        if self.0.value == 1 {
            panic!("rejected destructor");
        }
    }
}

#[test]
fn retain_recovers_when_a_rejected_destructor_panics() {
    let tracker = Tracker::default();
    let mut b: RingBuf<_> = (0..4).map(|i| PanicOnDrop(tracker.item(i))).collect();
    let mut visited = Vec::new();
    let mut rejected = Vec::new();

    let result = catch_unwind(AssertUnwindSafe(|| {
        b.retain(|item| {
            let value = item.0.value;
            visited.push(value);
            let keep = value % 2 == 0;
            if !keep {
                rejected.push(value);
            }
            keep
        });
    }));

    assert_eq!(
        result.unwrap_err().downcast_ref::<&str>(),
        Some(&"rejected destructor")
    );
    assert!(visited.iter().copied().eq(0..visited.len()));
    assert!(rejected.contains(&1));
    assert_survivors(0..4, &rejected, b.iter().map(|item| item.0.value));
    tracker.assert_live(b.iter().map(|item| &item.0));
    drop(b);
    tracker.assert_all_dropped();
}
