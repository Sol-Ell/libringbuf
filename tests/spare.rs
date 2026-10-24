use libringbuf::RingBuf;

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
    // SAFETY: this call deliberately violates `set_len`'s length contract to
    // exercise its panic path. The documented assertion fires before any state
    // changes, and the buffer is not used after the panic.
    unsafe { b.set_len(b.capacity() + 1) };
}
