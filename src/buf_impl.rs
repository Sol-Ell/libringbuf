//! `bytes::Buf` and `bytes::BufMut` implementations for [`RingBuf<u8>`].

use alloc::alloc::{Layout, handle_alloc_error};
use bytes::buf::UninitSlice;
use core::mem::MaybeUninit;

use crate::RingBuf;

/// `Buf::chunk` returns all readable bytes in one slice.
impl bytes::Buf for RingBuf<u8> {
    fn remaining(&self) -> usize {
        self.len()
    }

    fn chunk(&self) -> &[u8] {
        self.as_slice()
    }

    fn advance(&mut self, cnt: usize) {
        assert!(
            cnt <= self.len(),
            "cannot advance past remaining: {cnt} > {}",
            self.len()
        );
        // Dropping the temporary `Drain` removes exactly the first `cnt` bytes.
        drop(self.drain(..cnt));
    }
}

/// Appends bytes, growing the buffer as needed. `remaining_mut()` includes
/// space that could be allocated.
///
/// If allocation fails, a write can panic or invoke the allocation error
/// handler, which may abort the process. Use [`RingBuf::try_reserve`] before
/// writing to handle allocation failures yourself.
///
/// # Examples
///
/// ```
/// use bytes::{Buf, BufMut};
/// use libringbuf::RingBuf;
///
/// let mut buf = RingBuf::new();
/// buf.put_u16(3);
/// buf.put_slice(b"abc");
/// assert_eq!(buf.get_u16(), 3);
/// assert_eq!(buf.chunk(), b"abc");
/// ```
// SAFETY: chunk_mut exposes only the allocated spare slots, which never
// exceed remaining_mut(). advance_mut requires the caller to initialize
// the bytes and checks the physical bounds before publishing them.
unsafe impl bytes::BufMut for RingBuf<u8> {
    fn remaining_mut(&self) -> usize {
        // For u8 the allocation unit is exactly the platform granularity.
        // A live mapping always has a cached, valid granularity.
        crate::os::granularity().map_or(0, |gran| {
            crate::ring_buf::max_aligned_bytes(gran) - self.len()
        })
    }

    unsafe fn advance_mut(&mut self, cnt: usize) {
        assert!(
            cnt <= self.capacity() - self.len(),
            "cannot advance past the allocated spare capacity"
        );
        let new_len = self.len() + cnt;
        // SAFETY: the bounds check guarantees that the addition fits and
        // `new_len <= capacity()`. The caller initialized the first `cnt` bytes.
        unsafe { self.set_len(new_len) };
    }

    fn chunk_mut(&mut self) -> &mut UninitSlice {
        if self.is_full() && self.has_remaining_mut() && self.try_reserve(1).is_err() {
            // BufMut cannot report an allocation error or yield an empty
            // chunk while it advertises space. The size fits by the check
            // above, including the additional byte.
            handle_alloc_error(Layout::array::<u8>(self.len() + 1).unwrap());
        }
        UninitSlice::uninit(self.spare_capacity_mut())
    }

    fn put<B: bytes::Buf>(&mut self, mut src: B) {
        self.reserve(src.remaining());
        while src.has_remaining() {
            let chunk = src.chunk();
            let count = chunk.len();
            self.extend_from_slice(chunk);
            src.advance(count);
        }
    }

    fn put_slice(&mut self, src: &[u8]) {
        self.extend_from_slice(src);
    }

    fn put_bytes(&mut self, val: u8, cnt: usize) {
        self.reserve(cnt);
        self.spare_capacity_mut()[..cnt].fill(MaybeUninit::new(val));
        // SAFETY: the fill initialized the first cnt spare bytes.
        unsafe { self.advance_mut(cnt) };
    }
}

#[cfg(test)]
mod tests {
    use crate::RingBuf;
    use bytes::{Buf, BufMut};

    #[test]
    fn buf_reads_and_advances() {
        let mut b = RingBuf::<u8>::new();
        b.extend_from_slice(b"hello");
        assert_eq!(b.remaining(), 5);
        assert_eq!(b.chunk(), b"hello");
        b.advance(2);
        assert_eq!(b.chunk(), b"llo");
        assert_eq!(b.remaining(), 3);
    }

    #[test]
    fn buf_advance_past_remaining_panics() {
        let mut b = RingBuf::<u8>::new();
        b.extend_from_slice(b"x");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.advance(2)));
        assert!(result.is_err());
        assert_eq!(b.chunk(), b"x");
    }

    fn wrapped_bytes() -> RingBuf<u8> {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        b.put_slice(&std::vec![1; cap]);
        b.advance(cap / 2);
        b.put_slice(&std::vec![2; cap / 4]);
        b
    }

    #[test]
    fn buf_chunk_is_whole_readable_span_when_wrapped() {
        let b = wrapped_bytes();
        let cap = b.capacity();
        assert_eq!(b.chunk(), b.as_slice());
        assert_eq!(b.chunk().len(), cap - cap / 2 + cap / 4);
        assert!(b.chunk()[..cap - cap / 2].iter().all(|&x| x == 1));
        assert!(b.chunk()[cap - cap / 2..].iter().all(|&x| x == 2));
    }

    #[test]
    fn buf_mut_remaining_tracks_writes_and_reads_across_growth() {
        let mut b = RingBuf::<u8>::new();
        let remaining = b.remaining_mut();
        assert!(b.has_remaining_mut());
        assert!(remaining <= isize::MAX as usize / 2);
        assert_eq!(remaining % RingBuf::<u8>::capacity_granularity(), 0);
        b.reserve(8);
        assert_eq!(b.remaining_mut(), remaining);
        b.put_slice(b"abc");
        assert_eq!(b.remaining_mut(), remaining - 3);
        assert_eq!(b.as_slice(), b"abc");
        b.advance(2);
        assert_eq!(b.remaining_mut(), remaining - 1);
    }

    #[test]
    fn buf_mut_chunk_grows_a_full_wrapped_ring() {
        let mut b = wrapped_bytes();
        let cap = b.capacity();
        b.resize(cap, 3);
        assert!(b.is_full());
        let before = b.as_slice().to_vec();
        let remaining = b.remaining_mut();
        assert!(b.has_remaining_mut());
        let chunk = b.chunk_mut();
        assert!((1..=remaining).contains(&chunk.len()));
        chunk[..1].copy_from_slice(b"!");
        assert_eq!(b.remaining_mut(), remaining);
        // SAFETY: the first byte of the returned chunk was initialized above.
        unsafe { b.advance_mut(1) };
        assert_eq!(b.remaining_mut(), remaining - 1);
        assert_eq!(&b[..cap], &before);
        assert_eq!(b.back(), Some(&b'!'));
    }

    #[test]
    fn buf_mut_advance_past_remaining_panics() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        b.put_slice(b"x");
        let past_spare = cap - b.len() + 1;
        assert!(past_spare < b.remaining_mut());
        for count in [past_spare, usize::MAX] {
            let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: this implementation checks the actual spare space
                // before changing the length, even when len + count overflows.
                unsafe { b.advance_mut(count) }
            }));
            assert!(got.is_err());
            assert_eq!(b.as_slice(), b"x");
            assert_eq!(b.capacity(), cap);
        }
    }

    #[test]
    fn buf_mut_bulk_writes_grow_and_preserve_order() {
        let mut b = RingBuf::<u8>::new();
        b.put_u8(42);
        let data = std::vec![7; b.capacity() + 1];
        b.put_slice(&data);
        let mut src = (&b"abc"[..]).chain(&data[..]);
        b.put(&mut src);
        assert_eq!(src.remaining(), 0);
        assert_eq!(b.as_slice(), &[&[42][..], &data, b"abc", &data].concat());
    }

    #[test]
    fn buf_mut_put_bytes_wraps_and_grows() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        b.resize(cap - 1, 1);
        b.advance(cap - 3);
        b.put_bytes(2, 4);
        assert_eq!(b.as_slice(), &[1, 1, 2, 2, 2, 2]);
        b.put_bytes(3, cap);
        assert_eq!(b.len(), cap + 6);
        assert_eq!(&b[..6], &[1, 1, 2, 2, 2, 2]);
        assert!(b[6..].iter().all(|&x| x == 3));
    }

    #[test]
    fn buf_mut_put_bytes_rejects_overflow_before_writing() {
        let mut b = RingBuf::<u8>::new();
        b.put_u8(42);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            b.put_bytes(0, usize::MAX);
        }));
        assert!(result.is_err());
        assert_eq!(b.as_slice(), &[42]);
    }

    #[test]
    fn buf_mut_zero_capacity() {
        let mut b = RingBuf::<u8>::new();
        // SAFETY: advancing by zero publishes no bytes.
        unsafe { b.advance_mut(0) };
        b.put_slice(b"");
        b.put_bytes(7, 0);
        assert_eq!(b.capacity(), 0);
        let remaining = b.remaining_mut();
        let chunk = b.chunk_mut();
        assert!((1..=remaining).contains(&chunk.len()));
        assert_eq!(b.len(), 0);
        assert_eq!(b.remaining_mut(), remaining);
    }

    #[test]
    fn buf_mut_limit_bounds_the_writable_region() {
        let mut b = RingBuf::<u8>::new();
        let mut limited = (&mut b).limit(3);
        assert_eq!(limited.remaining_mut(), 3);
        limited.put_slice(b"abc");
        assert!(!limited.has_remaining_mut());
        assert_eq!(b.as_slice(), b"abc");
    }

    #[test]
    fn buf_mut_advance_mut_commits_written_bytes() {
        let mut b = wrapped_bytes();
        let before = b.as_slice().to_vec();
        let remaining = b.remaining_mut();
        let spare = b.chunk_mut().len();
        assert_eq!(spare, b.capacity() - before.len());
        assert!(spare >= 2);
        b.chunk_mut().copy_from_slice(&std::vec![0xab; spare]);
        // SAFETY: the entire spare region was initialized, including these two bytes.
        unsafe { b.advance_mut(2) };
        assert_eq!(b.len(), before.len() + 2);
        assert_eq!(b.remaining_mut(), remaining - 2);
        assert_eq!(&b.as_slice()[..before.len()], &before);
        assert_eq!(&b.as_slice()[before.len()..], &[0xab, 0xab]);
    }
}
