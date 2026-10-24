//! Element-capacity rounding and alignment.

use core::mem::{align_of, size_of};

use libringbuf::RingBuf;

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

fn lcm(a: usize, b: usize) -> usize {
    a / gcd(a, b) * b
}

fn expected_bytes<T>(requested: usize) -> usize {
    let g = RingBuf::<T>::capacity_granularity();
    let stride = lcm(g, size_of::<T>());
    (requested * size_of::<T>()).div_ceil(stride) * stride
}

fn check<T>(requested: usize) {
    let b = RingBuf::<T>::with_capacity(requested);
    assert!(b.capacity() >= requested);
    assert_eq!(
        b.capacity() * size_of::<T>(),
        expected_bytes::<T>(requested)
    );
    assert_eq!(b.len(), 0);
    assert!(b.as_slice().is_empty());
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
fn rounds_to_lcm_of_granularity_and_element_size() {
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
    // `[u8; 9000]` has alignment 1, so this exercises the capacity arithmetic
    // for a type much larger than the granularity: one element rounds up to
    // `lcm(granularity, 9000)` bytes.
    let g = RingBuf::<NineThousand>::capacity_granularity();
    assert!(align_of::<NineThousand>() <= g);
    check::<NineThousand>(1);
    let b = RingBuf::<NineThousand>::with_capacity(1);
    assert_eq!(b.capacity() * 9000, lcm(g, 9000));
    assert_eq!(b.capacity(), lcm(g, 9000) / 9000);
}

#[repr(align(65536))]
#[allow(dead_code)] // only used as a type parameter; its payload is never read
struct OverAligned([u8; 65536]);

#[test]
fn over_aligned_types_fail_only_when_allocating() {
    let g = RingBuf::<OverAligned>::capacity_granularity();
    assert!(RingBuf::<OverAligned>::new().as_slice().is_empty());
    assert!(RingBuf::<OverAligned>::new().as_mut_slice().is_empty());
    let result = RingBuf::<OverAligned>::try_with_capacity(1);
    if align_of::<OverAligned>() > g {
        assert!(result.is_err());
    } else {
        assert!(result.is_ok());
    }
}

#[test]
fn wrapped_odd_sized_elements_survive_growth() {
    let g = RingBuf::<Three>::capacity_granularity();
    let mut b = RingBuf::<Three>::with_capacity(1);
    assert!(b.capacity() >= g); // 3-byte stride rounds to 3 * g bytes = g elements
    for i in 0..b.capacity() {
        b.push_back(Three([i as u8, (i >> 8) as u8, 0xEE]));
    }
    for _ in 0..g / 2 {
        b.pop_front();
    }
    for i in 0..g / 2 {
        b.push_back(Three([0xAA, i as u8, 0xBB]));
    }
    let before: std::vec::Vec<Three> = b.as_slice().to_vec();
    b.reserve(1);
    assert_eq!(b.as_slice(), &before[..]);
}
