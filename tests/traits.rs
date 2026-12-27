//! Collection traits, iterator conversions, and conditional auto traits.
//!
//! These tests pin the `Default`/`Clone`/`Debug`/`PartialEq` surface, the
//! `Deref` slice operations, `Extend`/`FromIterator`/`IntoIterator` for owned
//! and borrowed buffers, fallible mapping through `Result` collection, and the
//! `Send`/`Sync` bounds of the buffer and its iterators.

mod support;

use libringbuf::RingBuf;
use support::Tracker;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Item(u32);

#[test]
fn clone_debug_eq_and_default() {
    let mut b = RingBuf::new();
    b.extend([Item(1), Item(2)]);
    let c = b.clone();
    assert_eq!(c, b);
    let debug = format!("{b:?}");
    let (_, rest) = debug.split_once("Item(1)").expect("missing first item");
    assert!(rest.contains("Item(2)"));
    assert!(RingBuf::<Item>::default().is_empty());
}

#[test]
fn deref_and_deref_mut_expose_slice_methods() {
    let mut b: RingBuf<u8> = RingBuf::new();
    b.extend_from_slice(&[3, 1, 2]);
    assert!(b.contains(&2));
    b.sort();
    assert_eq!(&b[..], &[1, 2, 3]);
    b.rotate_left(1);
    assert_eq!(&b[..], &[2, 3, 1]);
    b.reverse();
    assert_eq!(&b[..], &[1, 3, 2]);
}

#[test]
fn slice_conversions_and_borrows_share_the_readable_elements() {
    use std::borrow::{Borrow, BorrowMut};

    let mut b = RingBuf::with_capacity(4);
    let cap = b.capacity();
    b.resize(cap, 1u8);
    drop(b.drain(..cap - 1));
    b.push_back(2);
    let slice: &[u8] = b.as_ref();
    assert_eq!(slice, &[1, 2]);
    let slice: &mut [u8] = b.as_mut();
    slice[1] = 3;
    let borrowed: &[u8] = b.borrow();
    assert_eq!(borrowed, &[1, 3]);
    let borrowed: &mut [u8] = b.borrow_mut();
    borrowed[0] = 4;
    assert_eq!(b.as_slice(), &[4, 3]);
}

#[test]
fn hash_and_order_match_borrowed_slices() {
    use std::collections::{BTreeSet, HashSet};

    let mut b = RingBuf::with_capacity(4);
    let cap = b.capacity();
    b.resize(cap, 2u8);
    drop(b.drain(..cap - 1));
    b.push_back(3);
    let key = &[2u8, 3][..];
    let short: RingBuf<_> = [2].into_iter().collect();
    let other: RingBuf<_> = [1, 9, 9].into_iter().collect();
    assert!(other < short && short < b);
    assert!(BTreeSet::from([other, short, b.clone()]).contains(key));
    assert!(HashSet::from([b]).contains(key));

    let unordered: RingBuf<_> = [f32::NAN].into_iter().collect();
    assert_eq!(unordered.partial_cmp(&unordered), None);
}

#[test]
fn extend_from_iterator_and_into_iter() {
    let b: RingBuf<u8> = (0..4).collect();
    assert_eq!(b.as_slice(), &[0, 1, 2, 3]);
    let mut b = b;
    let v: Vec<u8> = (&b).into_iter().copied().collect();
    assert_eq!(v, [0, 1, 2, 3]);
    for x in &mut b {
        *x += 1;
    }
    let v: Vec<u8> = b.into_iter().collect();
    assert_eq!(v, [1, 2, 3, 4]);
}

#[test]
fn fallible_mapping_via_result_collect() {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[1u8, 2, 3]);
    let out: Result<RingBuf<u32>, &'static str> = b
        .into_iter()
        .map(|x| if x == 2 { Err("bad") } else { Ok(x as u32) })
        .collect();
    assert!(out.is_err());

    let mut b = RingBuf::new();
    b.extend_from_slice(&[1u8, 2, 3]);
    let out: Result<RingBuf<u32>, &'static str> = b.into_iter().map(|x| Ok(x as u32)).collect();
    assert_eq!(out.unwrap().as_slice(), &[1, 2, 3]);
}

#[test]
fn send_sync_bounds() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RingBuf<u8>>();
    assert_send_sync::<RingBuf<Item>>();
    assert_send_sync::<libringbuf::IntoIter<u8>>();
    assert_send_sync::<libringbuf::Drain<'static, u8>>();
}

#[test]
fn into_iter_is_double_ended_exact_size_and_fused() {
    fn assert_traits<
        I: Iterator<Item = u8> + DoubleEndedIterator + ExactSizeIterator + core::iter::FusedIterator,
    >() {
    }
    assert_traits::<libringbuf::IntoIter<u8>>();

    let mut b = RingBuf::new();
    b.extend_from_slice(&[1, 2, 3, 4]);
    let mut it = b.into_iter();
    assert_eq!(it.len(), 4);
    assert_eq!(it.next(), Some(1));
    assert_eq!(it.next_back(), Some(4));
    assert_eq!(it.len(), 2);
    assert_eq!(it.collect::<Vec<_>>(), [2, 3]);
}

#[test]
fn extend_by_ref_copies_elements() {
    let mut b: RingBuf<u8> = RingBuf::new();
    b.extend([&1, &2]);
    b.extend(&[3, 4][..]);
    assert_eq!(b.as_slice(), &[1, 2, 3, 4]);
}

#[test]
fn partial_eq_ignores_capacity_and_eq_is_implemented() {
    fn assert_eq_trait<T: Eq>() {}
    assert_eq_trait::<RingBuf<Item>>();

    let empty: RingBuf<u8> = RingBuf::new();
    let allocated: RingBuf<u8> = RingBuf::with_capacity(4096);
    assert_eq!(empty, allocated);

    let mut a: RingBuf<u8> = RingBuf::new();
    a.extend_from_slice(&[1, 2]);
    let mut b: RingBuf<u8> = RingBuf::with_capacity(8192);
    b.extend_from_slice(&[1, 2]);
    assert_eq!(a, b);
    b.push_back(3);
    assert_ne!(a, b);
}

fn expect_clone_panic(f: impl FnOnce()) {
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_err();
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"clone panic"));
}

#[test]
fn clone_panic_preserves_the_source_and_drops_partial_results() {
    let tracker = Tracker::default();
    let b: RingBuf<_> = (0..3).map(|i| tracker.item(i)).collect();
    tracker.clones_before_panic.set(Some(1));

    expect_clone_panic(|| drop(b.clone()));
    assert!(b.iter().map(|item| item.value).eq(0..3));
    tracker.assert_live(&b);
    drop(b);
    tracker.assert_all_dropped();
}

#[test]
fn extend_from_slice_clone_panic_keeps_a_wrapped_prefix() {
    let tracker = Tracker::default();
    let mut b = RingBuf::with_capacity(10);
    let cap = b.capacity();
    b.extend((0..cap).map(|i| tracker.item(i)));
    drop(b.drain(..cap / 2));
    let src: Vec<_> = (cap..cap + 5).map(|i| tracker.item(i)).collect();
    tracker.clones_before_panic.set(Some(2));

    expect_clone_panic(|| b.extend_from_slice(&src));
    let (old, added) = b.split_at(cap - cap / 2);
    assert!(old.iter().map(|item| item.value).eq(cap / 2..cap));
    assert!(added.len() <= 2);
    assert!(added.windows(2).all(|pair| pair[0].value < pair[1].value));
    assert!(
        added
            .iter()
            .all(|item| (cap..cap + 5).contains(&item.value))
    );
    assert!(src.iter().map(|item| item.value).eq(cap..cap + 5));
    tracker.assert_live(b.iter().chain(&src));

    b.clear();
    tracker.assert_live(&src);
    drop(src);
    tracker.assert_all_dropped();
}

#[test]
fn prepend_from_slice_clone_panic_keeps_a_valid_buffer() {
    let tracker = Tracker::default();
    let mut b = RingBuf::new();
    b.push_back(tracker.item(9));
    let src = [1, 2, 3].map(|i| tracker.item(i));
    tracker.clones_before_panic.set(Some(2));

    expect_clone_panic(|| b.prepend_from_slice(&src));
    let (last, added) = b.split_last().unwrap();
    assert_eq!(last.value, 9);
    assert!(added.len() <= 2);
    assert!(added.windows(2).all(|pair| pair[0].value < pair[1].value));
    assert!(added.iter().all(|item| (1..=3).contains(&item.value)));
    assert!(src.iter().map(|item| item.value).eq(1..=3));
    tracker.assert_live(b.iter().chain(&src));

    drop(b);
    tracker.assert_live(&src);
    drop(src);
    tracker.assert_all_dropped();
}

#[test]
fn resize_front_clone_panic_keeps_a_valid_buffer() {
    let tracker = Tracker::default();
    let mut b = RingBuf::new();
    b.push_back(tracker.item(7));
    tracker.clones_before_panic.set(Some(1));

    expect_clone_panic(|| b.resize_front(4, tracker.item(1)));
    let (last, added) = b.split_last().unwrap();
    assert_eq!(last.value, 7);
    assert!(added.iter().all(|item| item.value == 1));
    tracker.assert_live(&b);
    drop(b);
    tracker.assert_all_dropped();
}
