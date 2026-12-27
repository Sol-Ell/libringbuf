//! Front resizing across the mirror seam and during growth.

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};

use libringbuf::RingBuf;
use support::{Tracked, Tracker};

/// Regression case for overlapping copies when the back is at the mirror seam.
#[test]
fn resize_front_with_near_full_wrapped_buffer_preserves_order() {
    let mut b = RingBuf::<u32>::with_capacity(8);
    let cap = b.capacity();

    for value in 0..cap as u32 {
        b.push_back(value);
    }
    b.drain(..cap / 2).for_each(drop);
    let old: Vec<u32> = b.as_slice().to_vec();

    let additional = 3 * cap / 8;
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

/// Prepending three elements after removing two exercises the mirror seam.
#[test]
fn resize_front_with_destination_crosses_seam() {
    let mut b = RingBuf::<u32>::with_capacity(8);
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

#[test]
fn resize_front_with_growth_preserves_order() {
    let mut b = RingBuf::<u32>::with_capacity(8);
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
    assert!(b.capacity() >= new_len);
}

fn full_buffer(tracker: &Tracker) -> RingBuf<Tracked<'_>> {
    let mut b = RingBuf::with_capacity(8);
    b.extend((0..b.capacity()).map(|i| tracker.item(i)));
    b
}

#[test]
fn resize_front_near_full_wrapped_buffer_preserves_distinct_clones() {
    let tracker = Tracker::default();
    let mut b = full_buffer(&tracker);
    let cap = b.capacity();
    drop(b.drain(..cap / 2));

    let additional = 3 * cap / 8;
    b.resize_front(b.len() + additional, tracker.item(cap));

    let (added, old) = b.split_at(additional);
    assert!(added.iter().all(|item| item.value == cap));
    assert!(old.iter().map(|item| item.value).eq(cap / 2..cap));
    tracker.assert_live(&b);
    drop(b);
    tracker.assert_all_dropped();
}

#[test]
fn resize_front_with_near_full_wrapped_buffer_drops_each_element_once() {
    let tracker = Tracker::default();
    let mut b = full_buffer(&tracker);
    let cap = b.capacity();
    drop(b.drain(..cap / 2));

    let additional = 3 * cap / 8;
    let mut next = cap;
    b.resize_front_with(b.len() + additional, || {
        let item = tracker.item(next);
        next += 1;
        item
    });
    assert_eq!(next, cap + additional);
    let expected = (cap..next).chain(cap / 2..cap);
    assert!(b.iter().map(|item| item.value).eq(expected));
    tracker.assert_live(&b);
    drop(b);
    tracker.assert_all_dropped();
}

fn check_generator_panic<'a>(
    tracker: &'a Tracker,
    mut b: RingBuf<Tracked<'a>>,
    additional: usize,
    panic_at: usize,
) {
    let old: Vec<_> = b.iter().map(|item| item.value).collect();
    let first = b.capacity();
    let mut calls = 0;
    let result = catch_unwind(AssertUnwindSafe(|| {
        b.resize_front_with(old.len() + additional, || {
            calls += 1;
            if calls == panic_at {
                panic!("generator panic");
            }
            tracker.item(first + calls)
        });
    }));
    assert_eq!(
        result.unwrap_err().downcast_ref::<&str>(),
        Some(&"generator panic")
    );
    assert_eq!(calls, panic_at);

    // Completed calls may have been rolled back or kept in call order.
    let (added, original) = b.split_at(b.len() - old.len());
    assert!(original.iter().map(|item| item.value).eq(old));
    assert!(
        added
            .iter()
            .all(|item| (first + 1..first + calls).contains(&item.value))
    );
    assert!(added.windows(2).all(|pair| pair[0].value < pair[1].value));
    tracker.assert_live(&b);
    drop(b);
    tracker.assert_all_dropped();
}

#[test]
fn resize_front_with_generator_panic_keeps_the_original_elements() {
    let tracker = Tracker::default();
    let mut b = RingBuf::with_capacity(110);
    b.extend((0..100).map(|i| tracker.item(i)));
    check_generator_panic(&tracker, b, 10, 3);
}

#[test]
fn resize_front_with_crossing_seam_panic_keeps_the_original_elements() {
    let tracker = Tracker::default();
    let mut b = full_buffer(&tracker);
    drop(b.drain(..2));
    b.truncate(b.capacity() - 4);
    check_generator_panic(&tracker, b, 3, 3);
}

#[test]
fn resize_front_with_growth_panic_keeps_the_original_elements() {
    let tracker = Tracker::default();
    let mut b = full_buffer(&tracker);
    drop(b.drain(..3));
    check_generator_panic(&tracker, b, 4, 2);
}
