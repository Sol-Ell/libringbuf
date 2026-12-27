//! Allocation bounds and alignment for different element sizes.

use core::mem::{align_of, size_of};

use libringbuf::{RingBuf, TryReserveErrorKind};

#[test]
fn empty_buffers_and_their_properties_are_const() {
    static EMPTY: RingBuf<u8> = RingBuf::new();
    const STATE: (usize, usize, bool, bool) = (
        EMPTY.len(),
        EMPTY.capacity(),
        EMPTY.is_empty(),
        EMPTY.is_full(),
    );
    assert_eq!(STATE, (0, 0, true, true));
}

#[test]
fn capacity_overflow_is_distinct_from_an_os_error() {
    let mut b: RingBuf<_> = [1u8, 2].into_iter().collect();
    let err = b.try_reserve(usize::MAX).unwrap_err();
    assert_eq!(err.kind(), TryReserveErrorKind::CapacityOverflow);
    assert_eq!(err.raw_os_error(), None);
    assert_eq!(b.as_slice(), &[1, 2]);
}

fn check<T>(requested: usize) {
    let mut b = RingBuf::<T>::with_capacity(requested);
    let cap = b.capacity();
    assert!(cap >= requested);
    let bytes = cap.checked_mul(size_of::<T>()).unwrap();
    assert_eq!(bytes % RingBuf::<T>::capacity_granularity(), 0);
    assert!(bytes <= isize::MAX as usize / 2);
    assert_eq!(b.len(), 0);
    assert!(b.as_slice().is_empty());
    assert!(b.as_ptr().is_aligned());
    assert_eq!(b.spare_capacity_mut().len(), cap);
    assert!(b.spare_capacity_mut().as_ptr().is_aligned());
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Three([u8; 3]);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct TwentyFour([u8; 24]);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct NineThousand([u8; 9000]);

#[test]
fn capacity_covers_the_request_and_fits_both_views() {
    check::<u8>(1);
    check::<u64>(1);
    check::<Three>(1);
    check::<Three>(7);
    check::<TwentyFour>(1);
    check::<TwentyFour>(513);
    check::<[u8; 8192]>(1);
}

#[test]
fn accepts_a_9000_byte_element_when_alignment_allows() {
    check::<NineThousand>(1);
}

#[repr(align(65536))]
#[allow(dead_code)] // only used as a type parameter; its payload is never read
struct OverAligned([u8; 65536]);

#[test]
fn over_aligned_types_are_aligned_even_when_empty() {
    let mut empty = RingBuf::<OverAligned>::new();
    assert!(empty.as_slice().is_empty());
    assert!(empty.as_mut_slice().is_empty());
    assert!(empty.as_ptr().is_aligned());
    assert!(empty.spare_capacity_mut().as_ptr().is_aligned());
    match RingBuf::<OverAligned>::try_with_capacity(1) {
        Ok(mut b) => {
            assert!(b.capacity() >= 1);
            assert!(b.as_ptr().is_aligned());
            assert!(b.spare_capacity_mut().as_ptr().is_aligned());
        }
        Err(err) => {
            assert!(align_of::<OverAligned>() > RingBuf::<OverAligned>::capacity_granularity());
            assert_eq!(err.kind(), TryReserveErrorKind::UnsupportedAlignment);
            assert_eq!(err.raw_os_error(), None);
        }
    }
}

#[test]
fn wrapped_odd_sized_elements_survive_growth() {
    let mut b = RingBuf::<Three>::with_capacity(2);
    let cap = b.capacity();
    for i in 0..cap {
        b.push_back(Three([i as u8, (i >> 8) as u8, 0xEE]));
    }
    for _ in 0..cap / 2 {
        b.pop_front();
    }
    for i in 0..cap / 2 {
        b.push_back(Three([0xAA, i as u8, 0xBB]));
    }
    let before: std::vec::Vec<Three> = b.as_slice().to_vec();
    b.reserve(1);
    assert!(b.capacity() > cap);
    assert_eq!(b.as_slice(), &before[..]);
}
