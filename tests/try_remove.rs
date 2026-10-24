//! Fallible middle-removal methods: they report an out-of-bounds index as
//! `None` instead of panicking and never mutate the buffer on failure.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

use libringbuf::RingBuf;

#[derive(Debug)]
struct Tracked(u8, Rc<Cell<usize>>);

impl Drop for Tracked {
    fn drop(&mut self) {
        self.1.set(self.1.get() + 1);
    }
}

fn tracked(items: &[u8], drops: &Rc<Cell<usize>>) -> RingBuf<Tracked> {
    let mut buf = RingBuf::new();
    for &item in items {
        buf.push_back(Tracked(item, Rc::clone(drops)));
    }
    buf
}

#[test]
fn try_remove_out_of_bounds_is_none_without_mutating() {
    let mut buf: RingBuf<u32> = RingBuf::new();
    buf.extend_from_slice(&[10, 20, 30]);
    let capacity = buf.capacity();

    assert_eq!(buf.try_remove(3), None);
    assert_eq!(buf.try_remove(usize::MAX), None);
    assert_eq!(buf.len(), 3);
    assert_eq!(buf.capacity(), capacity);
    assert_eq!(buf.as_slice(), &[10, 20, 30]);

    assert_eq!(buf.try_remove(1), Some(20));
    assert_eq!(buf.as_slice(), &[10, 30]);
    assert_eq!(buf.try_remove(0), Some(10));
    assert_eq!(buf.try_remove(0), Some(30));
    assert_eq!(buf.try_remove(0), None);
}

#[test]
fn try_swap_remove_front_out_of_bounds_is_none_without_mutating() {
    let mut buf: RingBuf<u32> = RingBuf::new();
    buf.extend_from_slice(&[1, 2, 3, 4]);

    assert_eq!(buf.try_swap_remove_front(4), None);
    assert_eq!(buf.as_slice(), &[1, 2, 3, 4]);
    assert_eq!(buf.try_swap_remove_front(1), Some(2));
    assert_eq!(buf.as_slice(), &[1, 3, 4]);
    assert_eq!(buf.try_swap_remove_front(2), Some(4));
    assert_eq!(buf.as_slice(), &[3, 1]);
}

#[test]
fn try_swap_remove_back_out_of_bounds_is_none_without_mutating() {
    let mut buf: RingBuf<u32> = RingBuf::new();
    buf.extend_from_slice(&[1, 2, 3, 4]);

    assert_eq!(buf.try_swap_remove_back(4), None);
    assert_eq!(buf.as_slice(), &[1, 2, 3, 4]);
    assert_eq!(buf.try_swap_remove_back(1), Some(2));
    assert_eq!(buf.as_slice(), &[1, 4, 3]);
    assert_eq!(buf.try_swap_remove_back(0), Some(1));
    assert_eq!(buf.as_slice(), &[3, 4]);
}

#[test]
fn try_removals_match_vecdeque_on_a_wrapped_ring() {
    let mut buf = RingBuf::<u32>::with_capacity(1);
    let cap = buf.capacity();
    let mut model: VecDeque<u32> = VecDeque::with_capacity(cap);

    for i in 0..cap {
        buf.push_back(i as u32);
        model.push_back(i as u32);
    }
    for _ in 0..cap / 2 {
        assert_eq!(buf.pop_front(), model.pop_front());
    }
    for i in 0..cap / 2 {
        let value = (cap + i) as u32;
        buf.push_back(value);
        model.push_back(value);
    }
    assert_eq!(buf.as_slice(), model.make_contiguous());

    let index = model.len() / 3;
    assert_eq!(buf.try_remove(index), model.remove(index));
    assert_eq!(buf.as_slice(), model.make_contiguous());

    let index = model.len() / 4;
    assert_eq!(
        buf.try_swap_remove_front(index),
        model.swap_remove_front(index)
    );
    assert_eq!(buf.as_slice(), model.make_contiguous());

    let index = model.len() / 2;
    assert_eq!(
        buf.try_swap_remove_back(index),
        model.swap_remove_back(index)
    );
    assert_eq!(buf.as_slice(), model.make_contiguous());

    assert_eq!(buf.try_remove(model.len()), None);
    assert_eq!(buf.try_swap_remove_front(model.len()), None);
    assert_eq!(buf.try_swap_remove_back(model.len()), None);
    assert_eq!(buf.as_slice(), model.make_contiguous());
}

#[test]
fn try_remove_moves_in_bounds_and_oob_does_not_drop() {
    let drops = Rc::new(Cell::new(0));
    let mut buf = tracked(&[0, 1, 2], &drops);
    assert_eq!(buf.len(), 3);

    let taken = buf.try_remove(1).expect("in-bounds removal");
    assert_eq!(drops.get(), 0, "removal must move, not drop");
    drop(taken);
    assert_eq!(drops.get(), 1);

    assert!(buf.try_remove(99).is_none());
    assert_eq!(drops.get(), 1, "an out-of-bounds try_remove must not drop");
    assert_eq!(buf.len(), 2);

    drop(buf);
    assert_eq!(drops.get(), 3);
}

#[test]
fn try_swap_removals_move_in_bounds_and_oob_does_not_drop() {
    let drops = Rc::new(Cell::new(0));
    let mut buf = tracked(&[0, 1, 2, 3], &drops);

    let front = buf
        .try_swap_remove_front(1)
        .expect("in-bounds front removal");
    assert_eq!(drops.get(), 0);
    assert_eq!(front.0, 1);
    drop(front);
    assert_eq!(drops.get(), 1);

    let back = buf.try_swap_remove_back(1).expect("in-bounds back removal");
    assert_eq!(drops.get(), 1);
    assert_eq!(back.0, 2);
    drop(back);
    assert_eq!(drops.get(), 2);

    assert!(buf.try_swap_remove_front(99).is_none());
    assert!(buf.try_swap_remove_back(99).is_none());
    assert_eq!(drops.get(), 2);
    drop(buf);
    assert_eq!(drops.get(), 4);
}

#[test]
fn try_removals_work_for_zero_sized_types() {
    let mut buf = RingBuf::<()>::new();
    assert_eq!(buf.try_remove(0), None);
    assert_eq!(buf.try_swap_remove_front(0), None);
    assert_eq!(buf.try_swap_remove_back(0), None);

    buf.push_back(());
    buf.push_back(());
    assert_eq!(buf.try_remove(2), None);
    assert_eq!(buf.try_remove(0), Some(()));
    assert_eq!(buf.try_swap_remove_front(0), Some(()));
    assert_eq!(buf.len(), 0);
}
