//! Near-full front resizing across the mirror seam.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};

use libringbuf::RingBuf;

/// A near-full wrapped buffer makes the new front block sit in the only free
/// slots, including across the mirror seam. A post-hoc raw move can alias the
/// block with itself; the implementation must write the new elements directly
/// into the free front slots.
#[test]
fn resize_front_with_near_full_wrapped_buffer_preserves_order() {
    let g = RingBuf::<u32>::capacity_granularity();
    let mut b = RingBuf::<u32>::with_capacity(g);
    let cap = b.capacity();
    assert_eq!(cap % 8, 0, "the test needs eighths of the capacity");

    for value in 0..cap as u32 {
        b.push_back(value);
    }
    b.drain(..cap / 2).for_each(drop);
    let old: Vec<u32> = b.as_slice().to_vec();

    let additional = 3 * cap / 8;
    let new_len = cap / 2 + additional;
    let mut next = 0u32;
    b.resize_front_with(new_len, || {
        next += 1;
        next
    });

    let mut expected: Vec<u32> = (1..=additional as u32).collect();
    expected.extend_from_slice(&old);
    assert_eq!(b.as_slice(), &expected[..]);
}

#[test]
fn resize_front_near_full_wrapped_buffer_preserves_order() {
    let g = RingBuf::<u32>::capacity_granularity();
    let mut b = RingBuf::<u32>::with_capacity(g);
    let cap = b.capacity();
    assert_eq!(cap % 8, 0, "the test needs eighths of the capacity");

    for value in 0..cap as u32 {
        b.push_back(value);
    }
    b.drain(..cap / 2).for_each(drop);
    let old: Vec<u32> = b.as_slice().to_vec();

    let additional = 3 * cap / 8;
    b.resize_front(cap / 2 + additional, 9);

    let mut expected = vec![9u32; additional];
    expected.extend_from_slice(&old);
    assert_eq!(b.as_slice(), &expected[..]);
}

thread_local! {
    static DROPPED: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

struct Tracked(u32);

impl Drop for Tracked {
    fn drop(&mut self) {
        DROPPED.with(|dropped| dropped.borrow_mut().push(self.0));
    }
}

fn clear_dropped() {
    DROPPED.with(|dropped| dropped.borrow_mut().clear());
}

fn take_dropped() -> Vec<u32> {
    DROPPED.with(|dropped| dropped.borrow_mut().drain(..).collect())
}

#[test]
fn resize_front_with_near_full_wrapped_buffer_drops_each_element_once() {
    clear_dropped();
    let g = RingBuf::<u32>::capacity_granularity();
    let mut b = RingBuf::<Tracked>::with_capacity(g);
    let cap = b.capacity();
    assert_eq!(cap % 8, 0, "the test needs eighths of the capacity");

    for id in 0..cap as u32 {
        b.push_back(Tracked(id));
    }
    b.drain(..cap / 2).for_each(drop);
    clear_dropped();

    let additional = 3 * cap / 8;
    let new_len = cap / 2 + additional;
    let mut next = 0u32;
    b.resize_front_with(new_len, || {
        let id = 1_000_000 + next;
        next += 1;
        Tracked(id)
    });
    drop(b);

    let mut dropped = take_dropped();
    dropped.sort_unstable();
    let mut expected: Vec<u32> = (cap as u32 / 2..cap as u32).collect();
    expected.extend(1_000_000..1_000_000 + additional as u32);
    expected.sort_unstable();
    assert_eq!(dropped, expected);
}

#[test]
fn resize_front_with_generator_panic_drops_written_elements_once() {
    clear_dropped();
    let g = RingBuf::<u32>::capacity_granularity();
    let mut b = RingBuf::<Tracked>::with_capacity(g);
    for id in 0..100 {
        b.push_back(Tracked(id));
    }
    clear_dropped();

    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut next = 0u32;
        b.resize_front_with(110, || {
            next += 1;
            if next == 3 {
                panic!("stop");
            }
            Tracked(2_000_000 + next)
        });
    }));
    assert!(result.is_err());
    assert_eq!(b.len(), 100);
    assert_eq!(b.as_slice().first().map(|item| item.0), Some(0));
    assert_eq!(b.as_slice().last().map(|item| item.0), Some(99));

    drop(b);
    let mut dropped = take_dropped();
    dropped.sort_unstable();
    let mut expected: Vec<u32> = (0..100).collect();
    expected.extend([2_000_001, 2_000_002]);
    expected.sort_unstable();
    assert_eq!(dropped, expected);
}
