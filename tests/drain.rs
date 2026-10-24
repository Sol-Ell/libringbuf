//! `RingBuf::drain` semantics: range detachment, iteration order, and drops.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libringbuf::RingBuf;

fn ring() -> RingBuf<u8> {
    let mut b = RingBuf::new();
    b.extend_from_slice(&[0, 1, 2, 3, 4]);
    b
}

#[test]
fn drain_prefix_suffix_middle_inclusive_and_empty() {
    let mut b = ring();
    assert_eq!(b.drain(0..2).collect::<Vec<_>>(), vec![0, 1]);
    assert_eq!(b.as_slice(), &[2, 3, 4]);

    let mut b = ring();
    assert_eq!(b.drain(3..5).collect::<Vec<_>>(), vec![3, 4]);
    assert_eq!(b.as_slice(), &[0, 1, 2]);

    let mut b = ring();
    assert_eq!(b.drain(1..3).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(b.as_slice(), &[0, 3, 4]);

    let mut b = ring();
    assert_eq!(b.drain(1..=2).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(b.as_slice(), &[0, 3, 4]);

    let mut b = ring();
    assert_eq!(b.drain(2..2).collect::<Vec<_>>(), Vec::<u8>::new());
    assert_eq!(b.as_slice(), &[0, 1, 2, 3, 4]);
}

#[test]
fn drain_is_double_ended_and_exact_size() {
    let mut b = ring();
    let mut d = b.drain(1..4);
    assert_eq!(d.len(), 3);
    assert_eq!(d.next_back(), Some(3));
    assert_eq!(d.len(), 2);
    assert_eq!(d.next(), Some(1));
    assert_eq!(d.collect::<Vec<_>>(), vec![2]);
    assert_eq!(b.as_slice(), &[0, 4]);
}

#[test]
fn drain_full_range_empties_the_buffer() {
    let mut b = ring();
    assert_eq!(b.drain(..).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4]);
    assert!(b.is_empty());
    assert_eq!(b.as_slice(), &[] as &[u8]);
    assert_eq!(b.drain(..).collect::<Vec<_>>(), Vec::<u8>::new());
}

#[test]
#[allow(clippy::reversed_empty_ranges)] // the `start > end` panic is exactly what this pins
fn drain_invalid_ranges_panic_without_mutating() {
    let mut b = ring();
    let start_after_end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = b.drain(4..2);
    }));
    assert!(start_after_end.is_err(), "start > end must panic");
    let end_past_len = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = b.drain(0..6);
    }));
    assert!(end_past_len.is_err(), "end > len must panic");
    assert_eq!(b.as_slice(), &[0, 1, 2, 3, 4]);
}

#[test]
fn drain_is_exported_and_implements_the_iterator_traits() {
    fn assert_traits<
        T: Iterator<Item = u8> + DoubleEndedIterator + ExactSizeIterator + core::iter::FusedIterator,
    >() {
    }
    assert_traits::<libringbuf::Drain<'static, u8>>();
}

struct D(u8, Arc<AtomicUsize>);

impl Drop for D {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn drain_partial_consumption_drops_the_rest() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for i in 0..6 {
        b.push_back(D(i, drops.clone()));
    }
    let mut d = b.drain(2..5);
    let first = d.next().unwrap();
    assert_eq!(first.0, 2);
    drop(first);
    drop(d);
    assert_eq!(drops.load(Ordering::SeqCst), 3); // yielded 1 + unyielded 2
    assert_eq!(b.len(), 3);
    let ids: Vec<u8> = b.iter().map(|d| d.0).collect();
    assert_eq!(ids, [0, 1, 5]);
}

#[test]
fn forgotten_drain_leaks_but_keeps_the_buffer_consistent() {
    let mut b = RingBuf::<u8>::new();
    b.extend_from_slice(&[0, 1, 2, 3]);
    let d = b.drain(1..3);
    std::mem::forget(d);
    assert_eq!(b.as_slice(), &[0, 3]);
}

#[test]
fn middle_drain_on_a_wrapped_ring_preserves_order() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::with_capacity(g);
    b.extend_from_slice(&vec![0u8; g]);
    for _ in 0..g / 2 {
        b.pop_front();
    }
    b.extend_from_slice(&vec![1u8; g / 2]); // wrapped
    let removed: Vec<u8> = b.drain(g / 4..3 * g / 4).collect();
    assert_eq!(removed.len(), g / 2);
    assert_eq!(b.len(), g / 2);
    assert_eq!(b.as_slice()[0], 0);
    assert_eq!(b.as_slice()[g / 2 - 1], 1);
}
