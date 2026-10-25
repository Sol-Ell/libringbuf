//! Collection traits, iterator conversions, and conditional auto traits.
//!
//! These tests pin the `Default`/`Clone`/`Debug`/`PartialEq` surface, the
//! `Deref` slice operations, `Extend`/`FromIterator`/`IntoIterator` for owned
//! and borrowed buffers, fallible mapping through `Result` collection, and the
//! `Send`/`Sync` bounds of the buffer and its iterators.

use libringbuf::RingBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Item(u32);

#[test]
fn clone_debug_eq_and_default() {
    let mut b = RingBuf::new();
    b.extend([Item(1), Item(2)]);
    let c = b.clone();
    assert_eq!(c, b);
    assert_eq!(format!("{:?}", b), "[Item(1), Item(2)]");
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

#[derive(Debug)]
struct PanicOnClone {
    value: u32,
    drops: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    clones: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Clone for PanicOnClone {
    fn clone(&self) -> Self {
        let made = self
            .clones
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if made == 1 {
            panic!("clone panic");
        }
        Self {
            value: self.value,
            drops: std::sync::Arc::clone(&self.drops),
            clones: std::sync::Arc::clone(&self.clones),
        }
    }
}

impl Drop for PanicOnClone {
    fn drop(&mut self) {
        self.drops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[test]
fn clone_panic_leaves_a_valid_partial_buffer() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let drops = Arc::new(AtomicUsize::new(0));
    let clones = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for value in 0..3 {
        b.push_back(PanicOnClone {
            value,
            drops: Arc::clone(&drops),
            clones: Arc::clone(&clones),
        });
    }

    let cloned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.clone()));
    assert!(cloned.is_err());
    // Only the one clone made before the panic was dropped.
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert_eq!(b.len(), 3);
    assert_eq!(
        b.iter().map(|item| item.value).collect::<Vec<_>>(),
        [0, 1, 2]
    );

    drop(b);
    assert_eq!(drops.load(Ordering::SeqCst), 4);
}

#[test]
fn extend_from_slice_clone_panic_keeps_a_wrapped_prefix() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let drops = Arc::new(AtomicUsize::new(0));
    let clones = Arc::new(AtomicUsize::new(0));
    let make = |value: u32| PanicOnClone {
        value,
        drops: Arc::clone(&drops),
        clones: Arc::clone(&clones),
    };

    let mut b = RingBuf::with_capacity(8);
    let cap = b.capacity();
    // Fill with moves so the clone counter is still zero when the extend runs.
    for value in 0..cap as u32 {
        b.push_back(make(value));
    }
    assert_eq!(b.len(), cap);

    // Move `start` to the middle so the append below runs on a wrapped buffer.
    b.drain(..cap / 2).for_each(drop);
    assert_eq!(b.len(), cap / 2);

    drops.store(0, Ordering::SeqCst);
    clones.store(0, Ordering::SeqCst);
    let src: Vec<PanicOnClone> = (0..5).map(|i| make(1_000 + i)).collect();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        b.extend_from_slice(&src);
    }));
    assert!(result.is_err());

    // The second clone panics, so exactly one new element was published and it
    // is still live (no leak, no extra drop).
    assert_eq!(b.len(), cap / 2 + 1);
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    let mut expected: Vec<u32> = (cap as u32 / 2..cap as u32).collect();
    expected.push(1_000);
    assert_eq!(
        b.iter().map(|item| item.value).collect::<Vec<_>>(),
        expected
    );

    b.clear();
    assert_eq!(drops.load(Ordering::SeqCst), cap / 2 + 1);
}

#[test]
fn prepend_from_slice_clone_panic_keeps_a_valid_buffer() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let drops = Arc::new(AtomicUsize::new(0));
    let clones = Arc::new(AtomicUsize::new(0));
    let make = |value: u32| PanicOnClone {
        value,
        drops: Arc::clone(&drops),
        clones: Arc::clone(&clones),
    };

    let mut b = RingBuf::new();
    b.push_back(make(9));
    let src = [make(1), make(2), make(3)];
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        b.prepend_from_slice(&src);
    }));
    assert!(result.is_err());
    // The second reverse clone panics after the first one was prepended.
    assert_eq!(b.len(), 2);
    assert_eq!(
        b.as_slice()
            .iter()
            .map(|item| item.value)
            .collect::<Vec<_>>(),
        [3, 9]
    );

    drop(b);
    assert_eq!(drops.load(Ordering::SeqCst), 2);
    drop(src);
    assert_eq!(drops.load(Ordering::SeqCst), 5);
}

#[test]
fn resize_front_clone_panic_keeps_a_valid_buffer() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let drops = Arc::new(AtomicUsize::new(0));
    let clones = Arc::new(AtomicUsize::new(0));
    let make = |value: u32| PanicOnClone {
        value,
        drops: Arc::clone(&drops),
        clones: Arc::clone(&clones),
    };

    let mut b = RingBuf::new();
    b.push_back(make(7));
    let value = make(1);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        b.resize_front(4, value);
    }));
    assert!(result.is_err());
    // The first clone was written, then the second clone panicked; the guard
    // drops the written clone and the original elements remain.
    assert_eq!(b.len(), 1);
    assert_eq!(b.front().map(|item| item.value), Some(7));
    assert_eq!(drops.load(Ordering::SeqCst), 2); // written clone + input value

    drop(b);
    assert_eq!(drops.load(Ordering::SeqCst), 3);
}
