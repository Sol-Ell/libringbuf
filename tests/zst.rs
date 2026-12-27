//! Zero-sized element semantics.

use core::cell::Cell;

use libringbuf::{RingBuf, TryReserveErrorKind};

thread_local! {
    static CLONES: Cell<usize> = const { Cell::new(0) };
    static DROPS: Cell<usize> = const { Cell::new(0) };
}

struct Zst;

impl Clone for Zst {
    fn clone(&self) -> Self {
        CLONES.with(|count| count.set(count.get() + 1));
        Self
    }
}

impl Drop for Zst {
    fn drop(&mut self) {
        DROPS.with(|d| d.set(d.get() + 1));
    }
}

fn drops() -> usize {
    DROPS.with(Cell::get)
}

#[test]
fn zst_capacity_is_max_and_never_allocates() {
    let b = RingBuf::<Zst>::with_capacity(1_000_000);
    assert_eq!(b.capacity(), usize::MAX);
    assert_eq!(b.len(), 0);
    assert!(b.as_slice().is_empty());
}

#[test]
fn zst_push_pop_drain_and_drop_counts() {
    assert_eq!(drops(), 0);
    let mut b = RingBuf::<Zst>::new();
    b.push_back(Zst);
    b.push_front(Zst);
    assert_eq!(b.len(), 2);
    drop(b.pop_front());
    assert_eq!(drops(), 1);
    // Dropping the drain iterator drops the elements it did not yield.
    drop(b.drain(..));
    assert_eq!(drops(), 2);
    assert_eq!(b.len(), 0);
}

#[test]
fn zst_set_len_growth_on_an_inhabited_type() {
    let mut b = RingBuf::<Zst>::new();
    // SAFETY: `3` is at most the capacity (`usize::MAX`), and `Zst` is
    // inhabited, so the newly published zero-sized elements have no
    // initialization obligation.
    unsafe { b.set_len(3) };
    assert_eq!(b.len(), 3);
    drop(b.pop_front());
    assert_eq!(drops(), 1);
    drop(b);
    assert_eq!(drops(), 3);
}

#[test]
fn zst_reserve_and_shrink_are_no_ops() {
    let mut b: RingBuf<Zst> = RingBuf::new();
    b.push_back(Zst);
    b.reserve(1_000_000);
    b.reserve_exact(1_000_000);
    b.try_reserve(1_000_000).unwrap();
    b.try_reserve_exact(1_000_000).unwrap();
    b.shrink_to(0);
    b.shrink_to_fit();
    assert_eq!(b.capacity(), usize::MAX);
    assert_eq!(b.len(), 1);
    b.push_front(Zst);
    assert_eq!(b.len(), 2);
}

#[test]
fn zst_reservations_check_length_overflow() {
    let mut b = RingBuf::new();
    b.push_back(());
    assert!(b.try_reserve(usize::MAX - 1).is_ok());
    assert!(b.try_reserve_exact(usize::MAX - 1).is_ok());
    assert!(b.try_reserve(usize::MAX).is_err());
    assert!(b.try_reserve_exact(usize::MAX).is_err());
    assert_eq!(b.len(), 1);
}

#[test]
fn zst_spare_capacity_and_set_len_track_counts() {
    let mut b: RingBuf<Zst> = RingBuf::new();
    assert_eq!(b.spare_capacity_mut().len(), usize::MAX);
    assert!(b.as_slice().is_empty());

    for slot in b.spare_capacity_mut().iter_mut().take(3) {
        slot.write(Zst);
    }
    // SAFETY: the loop above initialized three spare slots, and `3` is at most
    // the `usize::MAX` capacity.
    unsafe { b.set_len(3) };
    assert_eq!(b.len(), 3);
    assert_eq!(b.as_slice().len(), 3);
    assert_eq!(b.spare_capacity_mut().len(), usize::MAX - 3);

    // SAFETY: shrinking publishes no new slots; the abandoned values leak,
    // exactly like `Vec::set_len`.
    unsafe { b.set_len(1) };
    assert_eq!(b.len(), 1);
    assert_eq!(b.spare_capacity_mut().len(), usize::MAX - 1);
    b.clear();
    assert_eq!(b.len(), 0);
    assert_eq!(b.spare_capacity_mut().len(), usize::MAX);
}

#[test]
fn zst_try_push_at_maximum_length_returns_err() {
    #[derive(Debug)]
    struct Token;
    let mut b: RingBuf<Token> = RingBuf::new();
    // SAFETY: Token is an inhabited ZST with no destructor. Every slot is
    // valid without writing any bytes, and the length equals capacity.
    unsafe { b.set_len(usize::MAX) };
    assert_eq!(b.len(), usize::MAX);
    let back = b.try_push_back(Token).unwrap_err();
    assert_eq!(back.error.kind(), TryReserveErrorKind::CapacityOverflow);
    let front = b.try_push_front(back.value).unwrap_err();
    assert_eq!(front.error.kind(), TryReserveErrorKind::CapacityOverflow);
    assert_eq!(b.len(), usize::MAX);
}

#[test]
fn overflowing_bulk_moves_leave_both_buffers_unchanged() {
    let mut dst = RingBuf::<()>::new();
    // SAFETY: () is valid without writing any bytes and has no destructor.
    unsafe { dst.set_len(usize::MAX) };
    let mut src = RingBuf::new();
    src.push_back(());

    for transfer in [RingBuf::append, RingBuf::prepend] {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            transfer(&mut dst, &mut src);
        }));
        assert!(result.is_err());
        assert_eq!(dst.len(), usize::MAX);
        assert_eq!(src.len(), 1);
    }
}

#[test]
fn zst_extend_from_slice_owns_every_clone() {
    let src = [Zst, Zst, Zst];
    let mut b = RingBuf::<Zst>::new();
    b.extend_from_slice(&src);
    assert_eq!(b.len(), 3);
    assert_eq!(drops(), 0);

    drop(b);
    assert_eq!(drops(), 3);

    drop(src);
    assert_eq!(drops(), 6);
}

#[test]
fn zst_truncate_front_updates_the_count() {
    let mut b = RingBuf::<Zst>::new();
    // SAFETY: `5` is at most `usize::MAX`, and `Zst` is inhabited.
    unsafe { b.set_len(5) };
    b.truncate_front(2);
    assert_eq!(b.len(), 2);
    drop(b);
    assert_eq!(drops(), 5);
}

#[test]
fn zst_prepend_updates_counts() {
    let mut b = RingBuf::<Zst>::new();
    let mut other = RingBuf::<Zst>::new();
    other.push_back(Zst);
    other.push_back(Zst);
    b.push_back(Zst);
    b.prepend(&mut other);
    assert_eq!((b.len(), other.len()), (3, 0));
    let src = [Zst, Zst];
    b.prepend_from_slice(&src);
    assert_eq!(b.len(), 5);
    drop(b);
    assert_eq!(drops(), 5);
    drop(src);
    assert_eq!(drops(), 7);
}

#[test]
fn zst_split_off_front_updates_counts() {
    let mut b = RingBuf::<Zst>::new();
    // SAFETY: `5` is at most `usize::MAX`, and `Zst` is inhabited.
    unsafe { b.set_len(5) };
    let head = b.split_off_front(2);
    assert_eq!((head.len(), b.len()), (2, 3));
    drop(head);
    drop(b);
    assert_eq!(drops(), 5);
}

#[test]
fn resize_front_handles_a_wrapped_buffer() {
    let g = RingBuf::<u8>::capacity_granularity();
    let mut b = RingBuf::<u8>::with_capacity(2 * g);
    let cap = b.capacity();
    b.extend_from_slice(&vec![3u8; cap]);
    b.drain(..cap / 2).for_each(drop);
    b.push_back(4);

    b.resize_front(b.len() + 2, 9);
    assert_eq!(&b.as_slice()[..3], &[9, 9, 3]);
    assert_eq!(b.back(), Some(&4));
}

#[test]
fn zst_resize_front_updates_the_count() {
    let mut b = RingBuf::<Zst>::new();
    b.push_back(Zst);
    b.resize_front(4, Zst);
    assert_eq!(b.len(), 4);
    let created = 2 + CLONES.with(Cell::get);
    assert_eq!(drops() + b.len(), created);
    b.resize_front_with(2, || unreachable!("shrink must not call the generator"));
    assert_eq!(b.len(), 2);
    assert_eq!(drops() + b.len(), created);
    drop(b);
    assert_eq!(drops(), created);
}
