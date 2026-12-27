//! Drop accounting for the core operations.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

mod support;

use libringbuf::RingBuf;
use support::Tracker;

#[derive(Clone)]
#[allow(dead_code)] // the payload identifies the element, but only its drop is observed
struct D(u32, Arc<AtomicUsize>);

impl Drop for D {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

fn counter() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(0))
}

#[test]
fn pop_moves_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    b.push_back(D(1, n.clone()));
    b.push_back(D(2, n.clone()));
    let value = b.pop_front().unwrap();
    assert_eq!(n.load(Ordering::SeqCst), 0);
    drop(value);
    assert_eq!(n.load(Ordering::SeqCst), 1);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 2);
}

#[test]
fn truncate_clear_and_buffer_drop_drop_once() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..8 {
        b.push_back(D(i, n.clone()));
    }
    b.truncate(3);
    assert_eq!(n.load(Ordering::SeqCst), 5);
    b.clear();
    assert_eq!(n.load(Ordering::SeqCst), 8);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 8);
}

#[test]
fn growth_and_shrink_move_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..100 {
        b.push_back(D(i, n.clone()));
    }
    assert!(b.capacity() >= 100);
    assert_eq!(n.load(Ordering::SeqCst), 0);
    b.shrink_to_fit();
    assert_eq!(n.load(Ordering::SeqCst), 0);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 100);
}

#[test]
fn split_off_and_append_move_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..8 {
        b.push_back(D(i, n.clone()));
    }
    assert_eq!(n.load(Ordering::SeqCst), 0);

    let mut tail = b.split_off(3);
    assert_eq!((b.len(), tail.len()), (3, 5));
    assert_eq!(n.load(Ordering::SeqCst), 0);

    b.append(&mut tail);
    assert_eq!((b.len(), tail.len()), (8, 0));
    assert_eq!(n.load(Ordering::SeqCst), 0);

    // The emptied source no longer owns any elements.
    drop(tail);
    assert_eq!(n.load(Ordering::SeqCst), 0);

    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 8);
}

#[test]
fn insert_and_remove_move_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(D(i, n.clone()));
    }

    b.insert(2, D(6, n.clone()));
    b.insert(6, D(7, n.clone()));
    assert_eq!(b.len(), 8);
    assert_eq!(n.load(Ordering::SeqCst), 0);

    let removed = b.remove(4);
    assert_eq!(n.load(Ordering::SeqCst), 0, "remove must not drop");
    assert_eq!(b.len(), 7);
    drop(removed);
    assert_eq!(n.load(Ordering::SeqCst), 1);

    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 8);
}

#[test]
fn swap_remove_front_and_back_move_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..5 {
        b.push_back(D(i, n.clone()));
    }

    let front = b.swap_remove_front(2);
    assert_eq!(n.load(Ordering::SeqCst), 0);
    assert_eq!(b.len(), 4);
    drop(front);
    assert_eq!(n.load(Ordering::SeqCst), 1);

    let back = b.swap_remove_back(1);
    assert_eq!(n.load(Ordering::SeqCst), 1);
    assert_eq!(b.len(), 3);
    drop(back);
    assert_eq!(n.load(Ordering::SeqCst), 2);

    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 5);
}

#[test]
fn resize_and_resize_with_drop_exactly_once() {
    let tracker = Tracker::default();
    let mut b = RingBuf::new();

    b.resize(3, tracker.item(0));
    assert!(b.iter().map(|item| item.value).eq([0, 0, 0]));
    tracker.assert_live(&b);

    b.resize(5, tracker.item(1));
    assert!(b.iter().map(|item| item.value).eq([0, 0, 0, 1, 1]));
    tracker.assert_live(&b);

    b.resize(2, tracker.item(2));
    assert!(b.iter().map(|item| item.value).eq([0, 0]));
    tracker.assert_live(&b);

    let mut generated = 0;
    b.resize_with(4, || {
        generated += 1;
        tracker.item(generated)
    });
    assert_eq!(generated, 2);
    assert!(b.iter().map(|item| item.value).eq([0, 0, 1, 2]));
    tracker.assert_live(&b);

    b.resize_with(1, || unreachable!("shrink must not call the generator"));
    assert!(b.iter().map(|item| item.value).eq([0]));
    tracker.assert_live(&b);

    drop(b);
    tracker.assert_all_dropped();
}

#[test]
fn wrapped_insert_remove_and_swap_remove_drop_exactly_once() {
    let n = counter();
    let mut b = RingBuf::new();
    b.reserve(4);
    let cap = b.capacity();
    assert!(cap >= 4);

    for i in 0..cap {
        b.push_back(D(i as u32, n.clone()));
    }
    assert_eq!(n.load(Ordering::SeqCst), 0);

    // Free three front slots and push one element back. The live span now
    // crosses the end of the mapping while two spare slots remain, so the
    // insert below has room to shift a wrapped span without growing.
    let freed = 3;
    for _ in 0..freed {
        drop(b.pop_front().unwrap());
    }
    b.push_back(D(0, n.clone()));
    assert_eq!(b.len(), cap - 2);
    assert_eq!(n.load(Ordering::SeqCst), freed);

    let index = (cap - 2) / 2;
    b.insert(index, D(1, n.clone()));
    assert_eq!(b.len(), cap - 1);
    assert_eq!(n.load(Ordering::SeqCst), freed);

    let removed = b.remove(index);
    drop(removed);
    assert_eq!(n.load(Ordering::SeqCst), freed + 1);

    let front = b.swap_remove_front(0);
    drop(front);
    assert_eq!(n.load(Ordering::SeqCst), freed + 2);

    let back = b.swap_remove_back(0);
    drop(back);
    assert_eq!(n.load(Ordering::SeqCst), freed + 3);
    assert_eq!(b.len(), cap - 4);

    drop(b);
    // Created: `cap` initial elements + one pushed + one inserted.
    assert_eq!(n.load(Ordering::SeqCst), cap + 2);
}

#[test]
fn retain_moves_kept_elements_and_drops_rejected_once() {
    let n = counter();
    let mut b = RingBuf::new();
    b.reserve(4);
    let cap = b.capacity();
    assert!(cap >= 4);

    for i in 0..cap {
        b.push_back(D(i as u32, n.clone()));
    }

    // Pop the front half and refill so the live span wraps the seam.
    let freed = cap / 2;
    for _ in 0..freed {
        drop(b.pop_front().unwrap());
    }
    for i in 0..freed {
        b.push_back(D(i as u32, n.clone()));
    }
    assert_eq!(n.load(Ordering::SeqCst), freed);

    let kept: Vec<u32> = (freed..cap)
        .chain(0..freed)
        .filter(|value| value % 3 == 0)
        .map(|value| value as u32)
        .collect();
    b.retain(|d| d.0 % 3 == 0);

    // Kept elements move bitwise; only the rejected ones run their destructor.
    assert_eq!(b.iter().map(|d| d.0).collect::<Vec<_>>(), kept);
    assert_eq!(b.len(), kept.len());
    assert_eq!(n.load(Ordering::SeqCst), freed + cap - kept.len());

    drop(b);
    // Created: `cap` initial elements + `freed` refilled elements.
    assert_eq!(n.load(Ordering::SeqCst), cap + freed);
}

#[test]
fn truncate_front_drops_the_prefix_exactly_once() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..4 {
        b.push_back(D(i, n.clone()));
    }
    b.truncate_front(1);
    assert_eq!(n.load(Ordering::SeqCst), 3);
    assert_eq!(b.len(), 1);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 4);
}

#[test]
fn prepend_moves_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    b.push_back(D(3, n.clone()));
    let mut other = RingBuf::new();
    other.push_back(D(1, n.clone()));
    other.push_back(D(2, n.clone()));
    b.prepend(&mut other);
    assert_eq!(n.load(Ordering::SeqCst), 0);
    assert!(other.is_empty());
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 3);
}

#[test]
fn wrapped_prepend_and_indexed_edits_keep_each_owner_once() {
    let tracker = Tracker::default();
    {
        let mut dst = RingBuf::with_capacity(8);
        dst.extend((3..8).map(|i| tracker.item(i)));
        drop(dst.pop_front());

        let mut src = RingBuf::with_capacity(3);
        src.push_front(tracker.item(1));
        src.push_back(tracker.item(2));
        src.push_back(tracker.item(3));
        dst.prepend(&mut src);
        assert!(src.is_empty());
        assert!(dst.iter().map(|item| item.value).eq(1..8));
        tracker.assert_live(&dst);

        for index in [0, 2, 4, 6, 7] {
            dst.insert(index, tracker.item(42));
            assert_eq!(dst[index].value, 42);
            tracker.assert_live(&dst);
            let removed = dst.remove(index);
            assert_eq!(removed.value, 42);
            assert!(dst.iter().map(|item| item.value).eq(1..8));
            tracker.assert_live(dst.iter().chain([&removed]));
        }
    }
    tracker.assert_all_dropped();
}

#[test]
fn split_off_front_moves_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(D(i, n.clone()));
    }
    let head = b.split_off_front(2);
    assert_eq!((head.len(), b.len()), (2, 4));
    assert_eq!(n.load(Ordering::SeqCst), 0);
    drop(head);
    assert_eq!(n.load(Ordering::SeqCst), 2);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 6);
}
