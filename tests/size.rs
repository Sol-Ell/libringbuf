//! Layout checks for the public container.

use core::mem::size_of;
use libringbuf::RingBuf;

#[test]
#[cfg(not(debug_assertions))]
fn layout_is_four_words_for_every_t() {
    const W: usize = size_of::<usize>();
    assert_eq!(size_of::<RingBuf<u8>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<u64>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<[u8; 24]>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<()>>(), 4 * W);
    assert_eq!(size_of::<RingBuf<[u8; 65536]>>(), 4 * W);
}

#[test]
#[cfg(debug_assertions)]
fn debug_layout_adds_the_pid_word() {
    assert_eq!(size_of::<RingBuf<u8>>(), 5 * size_of::<usize>());
}
