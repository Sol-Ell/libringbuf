//! Layout checks for the public container.

use core::mem::size_of;
use libringbuf::RingBuf;

#[test]
fn layout_is_four_words_for_every_t() {
    const W: usize = size_of::<usize>();
    assert_eq!(size_of::<RingBuf<u8>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<u64>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<[u8; 24]>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<()>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<[u8; 65536]>>(), 4 * W);
}
