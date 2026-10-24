//! Drop accounting for the core operations.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libringbuf::RingBuf;

#[derive(Clone)]
#[allow(dead_code)] // the payload identifies the element, but only its drop is observed
struct D(u32, Arc<AtomicUsize>);

impl Drop for D {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

fn counter() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(0))
}

#[test]
fn pop_moves_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    b.push_back(D(1, n.clone()));
    b.push_back(D(2, n.clone()));
    let value = b.pop_front().unwrap();
    assert_eq!(n.load(Ordering::SeqCst), 0);
    drop(value);
    assert_eq!(n.load(Ordering::SeqCst), 1);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 2);
}

#[test]
fn truncate_clear_and_buffer_drop_drop_once() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..8 {
        b.push_back(D(i, n.clone()));
    }
    b.truncate(3);
    assert_eq!(n.load(Ordering::SeqCst), 5);
    b.clear();
    assert_eq!(n.load(Ordering::SeqCst), 8);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 8);
}

#[test]
fn growth_and_shrink_move_without_dropping() {
    let n = counter();
    let mut b = RingBuf::new();
    for i in 0..100 {
        b.push_back(D(i, n.clone()));
    }
    assert!(b.capacity() >= 100);
    assert_eq!(n.load(Ordering::SeqCst), 0);
    b.shrink_to_fit();
    assert_eq!(n.load(Ordering::SeqCst), 0);
    drop(b);
    assert_eq!(n.load(Ordering::SeqCst), 100);
}
