use libringbuf::RingBuf;

mod support;

#[test]
fn bounded_extension_clones_only_the_prefix_that_fits() {
    let tracker = support::Tracker::default();
    {
        let src = [tracker.item(1), tracker.item(2), tracker.item(3)];
        let mut b = RingBuf::new();
        assert_eq!(b.extend_from_slice_within_capacity(&src), 0);
        assert_eq!(b.capacity(), 0);

        b.reserve(3);
        let cap = b.capacity();
        b.resize_with(cap - 2, || tracker.item(0));
        tracker.clones_before_panic.set(Some(2));
        assert_eq!(b.extend_from_slice_within_capacity(&src), 2);
        assert_eq!(b.extend_from_slice_within_capacity(&src), 0);
        assert_eq!(b.capacity(), cap);
        assert_eq!(b.len(), cap);
        assert!(b[cap - 2..].iter().map(|item| item.value).eq([1, 2]));
        tracker.assert_live(b.iter().chain(&src));
    }
    tracker.assert_all_dropped();
}

#[test]
fn bounded_extension_owns_only_initialized_slots_after_a_panic() {
    let tracker = support::Tracker::default();
    {
        let src = [tracker.item(1), tracker.item(2), tracker.item(3)];
        let mut b = RingBuf::with_capacity(4);
        b.push_back(tracker.item(0));
        tracker.clones_before_panic.set(Some(1));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            b.extend_from_slice_within_capacity(&src);
        }));
        assert!(result.is_err());
        assert_eq!(b[0].value, 0);
        assert!(b.len() <= 2);
        if b.len() == 2 {
            assert_eq!(b[1].value, 1);
        }
        tracker.assert_live(b.iter().chain(&src));
    }
    tracker.assert_all_dropped();
}

#[test]
fn spare_capacity_mut_publishes_the_written_prefix() {
    let mut b = RingBuf::<u32>::with_capacity(4);
    let spare = b.spare_capacity_mut();
    assert!(spare.len() >= 4);
    for (i, slot) in spare.iter_mut().take(3).enumerate() {
        slot.write(i as u32);
    }
    // SAFETY: the buffer was created with capacity at least 4, so `3` is at
    // most the capacity, and the loop above initialized the first three spare
    // slots.
    unsafe { b.set_len(3) };
    assert_eq!(b.as_slice(), &[0, 1, 2]);
    assert_eq!(b.spare_capacity_mut().len(), b.capacity() - 3);
}

#[test]
fn set_len_shrinking_leaks_without_dropping() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct D(Arc<AtomicUsize>);
    impl Drop for D {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for _ in 0..4 {
        b.push_back(D(drops.clone()));
    }
    // SAFETY: the buffer holds four elements, so `1` is at most the capacity;
    // shrinking publishes no new slots, so there is no initialization
    // obligation.
    unsafe { b.set_len(1) };
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    drop(b);
    assert_eq!(drops.load(Ordering::SeqCst), 1); // the other three leaked
}

#[test]
#[should_panic]
fn set_len_past_capacity_panics() {
    let mut b = RingBuf::<u8>::with_capacity(1);
    // SAFETY: this regression test relies on the implementation checking the
    // bound before changing the length or accessing any slot.
    unsafe { b.set_len(b.capacity() + 1) };
}
