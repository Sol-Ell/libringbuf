#![cfg(feature = "zeroize")]

use libringbuf::RingBuf;
use zeroize::Zeroize;

#[test]
fn zeroize_clears_readable_and_stale_bytes() {
    let mut b = RingBuf::<u8>::with_capacity(64);
    let cap = b.capacity();
    b.extend_from_slice(&vec![0xAA; cap]);
    for _ in 0..cap / 2 {
        b.pop_front();
    }
    b.zeroize();
    assert!(b.is_empty());
    assert_eq!(b.capacity(), cap);
    // SAFETY: `zeroize` made every byte of the backing store zero, so
    // publishing the whole capacity reads initialized zero bytes.
    unsafe { b.set_len(cap) };
    assert!(b.as_slice().iter().all(|&byte| byte == 0));
}

#[test]
fn zeroize_wipes_unpublished_and_uninitialized_slots() {
    let mut b = RingBuf::<u32>::with_capacity(2);
    let spare = b.spare_capacity_mut();
    spare[0].write(u32::MAX);
    spare[1] = std::mem::MaybeUninit::uninit();
    b.zeroize();
    // SAFETY: zeroize initializes every byte of the backing store to zero.
    unsafe { b.set_len(2) };
    assert_eq!(b.as_slice(), &[0, 0]);
}

#[test]
fn zeroize_calls_element_zeroize_then_drops_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Secret {
        zeroizes: Arc<AtomicUsize>,
        drops: Arc<AtomicUsize>,
    }

    impl Zeroize for Secret {
        fn zeroize(&mut self) {
            self.zeroizes.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Drop for Secret {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    let zeroizes = Arc::new(AtomicUsize::new(0));
    let drops = Arc::new(AtomicUsize::new(0));
    let mut b = RingBuf::new();
    for _ in 0..3 {
        b.push_back(Secret {
            zeroizes: Arc::clone(&zeroizes),
            drops: Arc::clone(&drops),
        });
    }
    b.zeroize();
    assert!(b.is_empty());
    assert_eq!(zeroizes.load(Ordering::SeqCst), 3);
    assert_eq!(drops.load(Ordering::SeqCst), 3);
    drop(b);
    assert_eq!(drops.load(Ordering::SeqCst), 3);
}

#[test]
fn zeroize_handles_empty_and_zero_sized_buffers() {
    RingBuf::<u8>::new().zeroize();

    #[derive(Clone)]
    struct Zst;
    impl Zeroize for Zst {
        fn zeroize(&mut self) {}
    }

    let mut z = RingBuf::<Zst>::new();
    z.push_back(Zst);
    z.push_back(Zst);
    z.zeroize();
    assert!(z.is_empty());
}

#[test]
fn zeroizing_wrapper_is_usable() {
    let wrapped = zeroize::Zeroizing::new(RingBuf::<u8>::new());
    drop(wrapped);
}
