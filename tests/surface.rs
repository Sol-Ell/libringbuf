//! Inspection and manipulation surface.
//!
//! These tests pin the `Vec`/`VecDeque`-style methods added on top of the
//! generic ring core: indexed access, iterators, fallible and in-place pushes,
//! resizing, splitting/appending, and the middle removal operations.

use libringbuf::RingBuf;

#[test]
fn front_back_get_and_iter_follow_logical_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1, 2, 3, 4]);
    b.pop_front();
    b.push_back(5);
    assert_eq!(b.front(), Some(&2));
    assert_eq!(b.back(), Some(&5));
    assert_eq!(b.get(2), Some(&4));
    assert_eq!(b.get(4), None);
    assert_eq!(b.iter().copied().collect::<Vec<_>>(), vec![2, 3, 4, 5]);
    *b.get_mut(0).unwrap() = 20;
    assert_eq!(b.front(), Some(&20));
}

#[test]
fn try_push_and_within_capacity_variants() {
    let mut b = RingBuf::<u8>::with_capacity(4);
    let cap = b.capacity();
    for i in 0..cap {
        b.push_back(i as u8);
    }
    assert_eq!(b.len(), cap);
    assert_eq!(b.try_push_back_within_capacity(9), Err(9));
    assert_eq!(b.try_push_front_within_capacity(8), Err(8));
    assert!(b.iter().copied().eq((0..cap).map(|i| i as u8)));
    assert_eq!(b.capacity(), cap);
    assert_eq!(*b.try_push_back(9).unwrap(), 9);
    assert!(b.capacity() > cap);
    assert_eq!(*b.try_push_front(8).unwrap(), 8);
}

#[test]
fn resize_and_resize_with_match_vecdeque() {
    let mut b = RingBuf::<u8>::new();
    b.resize(3, 7);
    assert_eq!(b.as_slice(), &[7, 7, 7]);
    b.resize(1, 9);
    assert_eq!(b.as_slice(), &[7]);
    b.resize_with(4, || 1);
    assert_eq!(b.as_slice(), &[7, 1, 1, 1]);
}

#[test]
fn split_off_and_append_preserve_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[0, 1, 2, 3, 4]);
    let mut tail = b.split_off(2);
    assert_eq!(b.as_slice(), &[0, 1]);
    assert_eq!(tail.as_slice(), &[2, 3, 4]);
    b.append(&mut tail);
    assert!(tail.is_empty());
    tail.push_back(9);
    assert_eq!(tail.as_slice(), &[9]);
    assert_eq!(b.as_slice(), &[0, 1, 2, 3, 4]);
}

#[test]
fn insert_remove_and_swap_remove_match_vecdeque() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[0, 1, 2, 3, 4, 5, 6, 7]);
    for _ in 0..3 {
        b.pop_front();
    } // [3, 4, 5, 6, 7]
    b.insert(2, 99); // [3, 4, 99, 5, 6, 7]
    assert_eq!(b.remove(2), 99); // [3, 4, 5, 6, 7]
    assert_eq!(b.swap_remove_front(0), 3); // [4, 5, 6, 7]
    assert_eq!(b.swap_remove_back(0), 4); // [7, 5, 6]
    assert_eq!(b.as_slice(), &[7, 5, 6]);
}

#[test]
fn front_back_mut_and_iter_mut_follow_logical_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1, 2, 3]);
    b.pop_front(); // [2, 3]
    b.push_back(4); // [2, 3, 4]
    assert_eq!(b.front(), Some(&2));
    assert_eq!(b.back(), Some(&4));

    *b.front_mut().unwrap() = 20;
    *b.back_mut().unwrap() = 40;
    *b.get_mut(1).unwrap() = 30;
    assert_eq!(b.as_slice(), &[20, 30, 40]);

    for value in b.iter_mut() {
        *value += 1;
    }
    assert_eq!(b.iter().copied().collect::<Vec<_>>(), vec![21, 31, 41]);
}

#[test]
fn push_mut_returns_the_stored_element_and_grows() {
    let mut b = RingBuf::<u8>::with_capacity(4);
    let cap = b.capacity();
    for _ in 0..cap {
        b.push_back(0);
    }
    let front = b.push_front_mut(1);
    *front = 2;
    let back = b.push_back_mut(3);
    *back = 4;
    assert!(b.capacity() >= cap + 2);
    assert_eq!(b.front(), Some(&2));
    assert_eq!(b.back(), Some(&4));
    assert_eq!(b.len(), cap + 2);
}

#[test]
fn try_push_within_capacity_never_allocates() {
    let mut b = RingBuf::<u8>::with_capacity(4);
    let cap = b.capacity();
    for i in 0..cap {
        b.push_back(i as u8);
    }
    assert!(b.is_full());
    assert_eq!(b.try_push_back_within_capacity(0xAA), Err(0xAA));
    assert_eq!(b.try_push_front_within_capacity(0xBB), Err(0xBB));
    assert!(b.iter().copied().eq((0..cap).map(|i| i as u8)));
    assert_eq!(b.capacity(), cap);

    // Once slots are free the in-place forms succeed without reallocating.
    b.pop_front();
    b.pop_front();
    assert_eq!(*b.try_push_back_within_capacity(0xAA).unwrap(), 0xAA);
    assert_eq!(b.capacity(), cap);
    assert_eq!(*b.try_push_front_within_capacity(0xBB).unwrap(), 0xBB);
    assert_eq!(b.capacity(), cap);
}

#[test]
fn split_off_handles_empty_tail_and_full_split() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1, 2, 3]);

    let empty = b.split_off(3);
    assert!(empty.is_empty());
    assert_eq!(b.as_slice(), &[1, 2, 3]);

    let mut rest = b.split_off(0);
    assert!(b.is_empty());
    assert_eq!(rest.as_slice(), &[1, 2, 3]);
    b.append(&mut rest);
    assert_eq!(b.as_slice(), &[1, 2, 3]);
}

#[test]
fn out_of_bounds_operations_panic_without_mutating() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1, 2, 3]);

    let insert = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.insert(4, 9)));
    assert!(insert.is_err());
    assert_eq!(b.as_slice(), &[1, 2, 3]);

    let remove = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.remove(3)));
    assert!(remove.is_err());
    assert_eq!(b.as_slice(), &[1, 2, 3]);

    let split = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.split_off(4)));
    assert!(split.is_err());
    assert_eq!(b.as_slice(), &[1, 2, 3]);

    let front = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.swap_remove_front(3)));
    assert!(front.is_err());
    assert_eq!(b.as_slice(), &[1, 2, 3]);

    let back = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.swap_remove_back(3)));
    assert!(back.is_err());
    assert_eq!(b.as_slice(), &[1, 2, 3]);
}

#[test]
fn empty_buffer_accessors_are_none_or_empty() {
    let mut b = RingBuf::<u8>::new();
    assert_eq!(b.front(), None);
    assert_eq!(b.back(), None);
    assert_eq!(b.front_mut(), None);
    assert_eq!(b.back_mut(), None);
    assert_eq!(b.get(0), None);
    assert_eq!(b.get_mut(0), None);
    assert_eq!(b.iter().count(), 0);
    assert_eq!(b.iter_mut().count(), 0);
    assert_eq!(b.try_push_back_within_capacity(1), Err(1));
    assert_eq!(b.try_push_front_within_capacity(2), Err(2));
}

#[test]
fn zst_manipulation_keeps_lengths() {
    let mut b = RingBuf::<()>::new();
    assert_eq!(b.capacity(), usize::MAX);

    b.push_back(());
    b.push_front(());
    b.insert(1, ());
    assert_eq!(b.len(), 3);
    b.resize(5, ());
    assert_eq!(b.len(), 5);
    b.resize_with(4, || ());
    assert_eq!(b.len(), 4);

    let mut tail = b.split_off(2);
    assert_eq!((b.len(), tail.len()), (2, 2));
    b.append(&mut tail);
    assert_eq!((b.len(), tail.len()), (4, 0));

    assert_eq!(b.remove(1), ());
    assert_eq!(b.swap_remove_front(0), ());
    assert_eq!(b.swap_remove_back(0), ());
    assert_eq!(b.len(), 1);
    assert_eq!(b.front(), Some(&()));
    assert_eq!(b.back(), Some(&()));
    assert_eq!(b.get(0), Some(&()));
    assert_eq!(b.get(1), None);
    assert_eq!(*b.get_mut(0).unwrap(), ());
    assert_eq!(*b.front_mut().unwrap(), ());
    assert_eq!(*b.back_mut().unwrap(), ());
    assert_eq!(*b.push_back_mut(()), ());
    assert_eq!(*b.push_front_mut(()), ());
    assert_eq!(*b.try_push_back(()).unwrap(), ());
    assert_eq!(*b.try_push_front(()).unwrap(), ());
    assert_eq!(*b.try_push_back_within_capacity(()).unwrap(), ());
    assert_eq!(*b.try_push_front_within_capacity(()).unwrap(), ());
    assert_eq!(b.iter().count(), b.len());
    assert_eq!(b.iter_mut().count(), b.len());
    b.clear();
    assert!(b.is_empty());
}

#[test]
fn truncate_front_keeps_the_last_elements_in_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1u8, 2, 3, 4, 5]);
    b.truncate_front(2);
    assert_eq!(b.as_slice(), &[4, 5]);
    b.truncate_front(10);
    assert_eq!(b.as_slice(), &[4, 5]);
    b.truncate_front(0);
    assert!(b.is_empty());
}

#[test]
fn truncate_front_handles_a_wrapped_buffer() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::<u8>::with_capacity(2 * g);
    let cap = b.capacity();
    b.extend_from_slice(&vec![7u8; cap]);
    b.drain(..cap / 2).for_each(drop);
    b.push_back(9);
    b.truncate_front(3);
    assert_eq!(b.as_slice(), &[7, 7, 9]);
}

#[test]
fn prepend_moves_other_to_the_front_and_empties_it() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[3u8, 4]);
    let mut other = RingBuf::new();
    other.extend_from_slice(&[1u8, 2]);

    b.prepend(&mut other);

    assert!(other.is_empty());
    other.push_front(9);
    assert_eq!(other.as_slice(), &[9]);
    assert_eq!(b.as_slice(), &[1, 2, 3, 4]);
}

#[test]
fn prepend_from_slice_keeps_source_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[3u8, 4]);
    b.prepend_from_slice(&[1, 2]);
    assert_eq!(b.as_slice(), &[1, 2, 3, 4]);
    b.prepend_from_slice(&[]);
    assert_eq!(b.as_slice(), &[1, 2, 3, 4]);
}

#[test]
fn prepend_handles_a_wrapped_receiver_and_source() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::<u8>::with_capacity(2 * g);
    let cap = b.capacity();
    b.extend_from_slice(&vec![3u8; cap]);
    b.drain(..cap / 2).for_each(drop);
    b.push_back(4);

    let mut other = RingBuf::<u8>::with_capacity(2 * g);
    let other_cap = other.capacity();
    other.extend_from_slice(&vec![1u8; other_cap]);
    other.drain(..3 * other_cap / 4).for_each(drop);
    other.push_back(2);

    let mut expected = other.as_slice().to_vec();
    expected.extend_from_slice(b.as_slice());

    b.prepend(&mut other);
    assert_eq!(b.as_slice(), &expected[..]);
}

#[test]
fn split_off_front_returns_the_prefix_and_keeps_the_tail() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[0u8, 1, 2, 3, 4]);
    let head = b.split_off_front(2);
    assert_eq!(head.as_slice(), &[0, 1]);
    assert_eq!(b.as_slice(), &[2, 3, 4]);
    assert!(head.capacity() >= head.len());
}

#[test]
fn split_off_front_handles_empty_and_full_splits() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1u8, 2, 3]);
    let empty = b.split_off_front(0);
    assert!(empty.is_empty());
    assert_eq!(b.as_slice(), &[1, 2, 3]);

    let all = b.split_off_front(3);
    assert_eq!(all.as_slice(), &[1, 2, 3]);
    assert!(b.is_empty());
}

#[test]
fn split_off_front_handles_a_wrapped_buffer() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::<u8>::with_capacity(2 * g);
    let cap = b.capacity();
    b.extend_from_slice(&vec![5u8; cap]);
    b.drain(..cap / 2).for_each(drop);
    b.push_back(6);
    let expected: Vec<u8> = b.as_slice().to_vec();
    let head = b.split_off_front(3);
    assert_eq!(head.as_slice(), &expected[..3]);
    assert_eq!(b.as_slice(), &expected[3..]);
}

#[test]
fn split_off_front_past_len_panics_without_mutating() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1u8, 2, 3]);
    let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.split_off_front(4)));
    assert!(got.is_err());
    assert_eq!(b.as_slice(), &[1, 2, 3]);
}

#[test]
fn resize_front_grows_and_shrinks_at_the_front() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[3u8, 4]);
    b.resize_front(4, 9);
    assert_eq!(b.as_slice(), &[9, 9, 3, 4]);
    b.resize_front(6, 8);
    assert_eq!(b.as_slice(), &[8, 8, 9, 9, 3, 4]);
    b.resize_front(2, 0);
    assert_eq!(b.as_slice(), &[3, 4]);
}

#[test]
fn resize_front_with_calls_the_generator_in_front_order() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[3u8, 4]);
    let mut next = 0u8;
    b.resize_front_with(4, || {
        next += 1;
        next
    });
    assert_eq!(b.as_slice(), &[1, 2, 3, 4]);
}
