//! Layout checks for the public container.

use core::mem::size_of;
use libringbuf::RingBuf;

#[test]
fn a_large_element_does_not_need_to_fit_inside_the_handle() {
    type Large = [u8; 65536];
    assert!(size_of::<RingBuf<Large>>() < size_of::<Large>());
}
