//! Layout checks for the public container.

#[cfg(not(debug_assertions))]
use libringbuf::ByteRingBuf;

/// Release builds carry only the mapping (ptr + capacity) and the start/len
/// indices. Debug builds add the fork-guard pid, so they are one word larger.
#[test]
#[cfg(not(debug_assertions))]
fn byte_ring_buf_is_four_words() {
    assert_eq!(
        core::mem::size_of::<ByteRingBuf>(),
        4 * core::mem::size_of::<usize>(),
    );
}
