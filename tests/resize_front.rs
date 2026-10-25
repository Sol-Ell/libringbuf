//! Front resizing across the mirror seam.
//!
//! The near-full cases append the new block at a logical position whose mirror
//! alias overlaps the destination if the block is moved after appending. The
//! implementation writes directly into the free slots before the old front;
//! these tests pin that write, including destination seam crossings,
//! reallocation, and panic paths.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};

use libringbuf::RingBuf;

/// The appended source starts exactly at the mirror seam, so its second-view
/// alias overlaps the destination in the old resize-then-copy algorithm.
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

/// `0 < start < additional` makes `new_start + additional` cross the mirror
/// seam, so part of the new block is written through the second view.
#[test]
fn resize_front_with_destination_crosses_seam() {
    let g = RingBuf::<u32>::capacity_granularity();
    let mut b = RingBuf::<u32>::with_capacity(g);
    let cap = b.capacity();

    for value in 0..cap as u32 {
        b.push_back(value);
    }
    b.drain(..2).for_each(drop);
    b.truncate(cap - 4);
    let old: Vec<u32> = b.as_slice().to_vec();

    let additional = 3;
    let new_len = b.len() + additional;
    let mut next = 0u32;
    b.resize_front_with(new_len, || {
        next += 1;
        next
    });

    let mut expected: Vec<u32> = (1..=additional as u32).collect();
    expected.extend_from_slice(&old);
    assert_eq!(b.as_slice(), &expected[..]);
}

/// The growth needs a new reservation; `reserve` moves the old elements to
/// index zero before the new block is written.
#[test]
fn resize_front_with_growth_reallocates() {
    let g = RingBuf::<u32>::capacity_granularity();
    let mut b = RingBuf::<u32>::with_capacity(g);
    let cap = b.capacity();

    for value in 0..cap as u32 {
        b.push_back(value);
    }
    b.drain(..3).for_each(drop);
    let old: Vec<u32> = b.as_slice().to_vec();

    let additional = 4;
    let new_len = b.len() + additional;
    let mut next = 0u32;
    b.resize_front_with(new_len, || {
        next += 1;
        next
    });

    let mut expected: Vec<u32> = (1..=additional as u32).collect();
    expected.extend_from_slice(&old);
    assert_eq!(b.as_slice(), &expected[..]);
    assert!(b.capacity() > cap, "the test must force a reallocation");
}

thread_local! {
    static DROPPED: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    static NEXT_CLONE_ID: Cell<u32> = const { Cell::new(1_000_001) };
}

struct Tracked(u32);

impl Drop for Tracked {
    fn drop(&mut self) {
        DROPPED.with(|dropped| dropped.borrow_mut().push(self.0));
    }
}

/// A cloneable value whose clones get distinct ids, so a duplicated move is
/// visible even when every source value is equal.
struct ClonedTracked(u32);

impl Clone for ClonedTracked {
    fn clone(&self) -> Self {
        let id = NEXT_CLONE_ID.with(|next| {
            let id = next.get();
            next.set(id + 1);
            id
        });
        Self(id)
    }
}

impl Drop for ClonedTracked {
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
fn resize_front_near_full_wrapped_buffer_preserves_distinct_clones() {
    clear_dropped();
    NEXT_CLONE_ID.with(|next| next.set(1_000_001));

    let g = RingBuf::<u32>::capacity_granularity();
    let mut b = RingBuf::<ClonedTracked>::with_capacity(g);
    let cap = b.capacity();
    assert_eq!(cap % 8, 0, "the test needs eighths of the capacity");

    for id in 0..cap as u32 {
        b.push_back(ClonedTracked(id));
    }
    b.drain(..cap / 2).for_each(drop);
    clear_dropped();

    let additional = 3 * cap / 8;
    b.resize_front(cap / 2 + additional, ClonedTracked(1_000_000));

    // Clones fill every new slot but the last; the owned value fills the slot
    // next to the old front.
    let mut expected: Vec<u32> = (1_000_001..1_000_000 + additional as u32).collect();
    expected.push(1_000_000);
    expected.extend(cap as u32 / 2..cap as u32);

    let actual: Vec<u32> = b.as_slice().iter().map(|item| item.0).collect();
    assert_eq!(actual, expected);

    drop(b);
    let mut dropped = take_dropped();
    dropped.sort_unstable();
    let mut expected_drops = expected;
    expected_drops.sort_unstable();
    assert_eq!(dropped, expected_drops);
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
fn resize_front_with_generator_panic_keeps_the_original_elements() {
    clear_dropped();
    let g = RingBuf::<u32>::capacity_granularity();
    let mut b = RingBuf::<Tracked>::with_capacity(g);
    for id in 0..100 {
        b.push_back(Tracked(id));
    }
    clear_dropped();
    let old: Vec<u32> = b.as_slice().iter().map(|item| item.0).collect();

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

    let actual: Vec<u32> = b.as_slice().iter().map(|item| item.0).collect();
    assert_eq!(actual, old, "the original elements must be unchanged");
    assert_eq!(b.len(), 100);

    drop(b);
    let mut dropped = take_dropped();
    dropped.sort_unstable();
    let mut expected: Vec<u32> = (0..100).collect();
    expected.extend([2_000_001, 2_000_002]);
    expected.sort_unstable();
    assert_eq!(dropped, expected);
}

#[test]
fn resize_front_with_crossing_seam_panic_keeps_the_original_elements() {
    clear_dropped();
    let g = RingBuf::<u32>::capacity_granularity();
    let mut b = RingBuf::<Tracked>::with_capacity(g);
    let cap = b.capacity();

    for id in 0..cap as u32 {
        b.push_back(Tracked(id));
    }
    b.drain(..2).for_each(drop);
    b.truncate(cap - 4);
    let old: Vec<u32> = b.as_slice().iter().map(|item| item.0).collect();
    clear_dropped();

    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut next = 0u32;
        b.resize_front_with(b.len() + 3, || {
            next += 1;
            if next == 3 {
                panic!("stop");
            }
            Tracked(2_000_000 + next)
        });
    }));
    assert!(result.is_err());

    let actual: Vec<u32> = b.as_slice().iter().map(|item| item.0).collect();
    assert_eq!(actual, old, "the original elements must be unchanged");

    drop(b);
    let mut dropped = take_dropped();
    dropped.sort_unstable();
    let mut expected = old;
    expected.extend([2_000_001, 2_000_002]);
    expected.sort_unstable();
    assert_eq!(dropped, expected);
}

#[test]
fn resize_front_with_reallocation_panic_keeps_the_original_elements() {
    clear_dropped();
    let g = RingBuf::<u32>::capacity_granularity();
    let mut b = RingBuf::<Tracked>::with_capacity(g);
    let cap = b.capacity();

    for id in 0..cap as u32 {
        b.push_back(Tracked(id));
    }
    b.drain(..3).for_each(drop);
    let old: Vec<u32> = b.as_slice().iter().map(|item| item.0).collect();
    clear_dropped();

    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut next = 0u32;
        b.resize_front_with(cap + 1, || {
            next += 1;
            if next == 2 {
                panic!("stop");
            }
            Tracked(3_000_000 + next)
        });
    }));
    assert!(result.is_err());

    let actual: Vec<u32> = b.as_slice().iter().map(|item| item.0).collect();
    assert_eq!(
        actual, old,
        "the original elements must survive reallocation"
    );

    drop(b);
    let mut dropped = take_dropped();
    dropped.sort_unstable();
    let mut expected = old;
    expected.push(3_000_001);
    expected.sort_unstable();
    assert_eq!(dropped, expected);
}
