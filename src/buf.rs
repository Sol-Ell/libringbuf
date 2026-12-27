//! `bytes::Buf` and `bytes::BufMut` implementations for [`RingBuf<u8>`].

use bytes::buf::UninitSlice;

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

/// Writes through `bytes::BufMut` can panic if they exceed the available
/// space. Use [`RingBuf::reserve`] before writing if needed.
// SAFETY: `BufMut`'s contract only requires that `chunk_mut` and `advance_mut`
// agree on the amount of writable memory. `remaining_mut` is exactly the spare
// capacity, `chunk_mut` is exactly that spare region as one `UninitSlice`, and
// `advance_mut` publishes at most the spare capacity (panicking otherwise). The
// buffer never grows through this trait. The caller must initialize each byte
// before publishing it with `advance_mut`.
unsafe impl bytes::BufMut for RingBuf<u8> {
    fn remaining_mut(&self) -> usize {
        self.capacity() - self.len()
    }

    unsafe fn advance_mut(&mut self, cnt: usize) {
        assert!(
            cnt <= self.remaining_mut(),
            "cannot advance past remaining mutable capacity"
        );
        let new_len = self.len() + cnt;
        // SAFETY: the bounds check guarantees that the addition fits and
        // `new_len <= capacity()`. The caller initialized the first `cnt` bytes.
        unsafe { self.set_len(new_len) };
    }

    fn chunk_mut(&mut self) -> &mut UninitSlice {
        // One call to `spare_capacity_mut` yields the whole spare region in a
        // single span, even when it wraps past the mirror boundary.
        let spare = self.spare_capacity_mut();
        let ptr = spare.as_mut_ptr().cast::<u8>();
        let len = spare.len();
        // SAFETY: `spare` points to `len` spare bytes of the live mirrored
        // mapping owned by `self`, and `&mut self` keeps that mapping alive and
        // exclusively borrowed for the returned slice's lifetime. The bytes
        // are uninitialized, which `UninitSlice` explicitly permits.
        unsafe { UninitSlice::from_raw_parts_mut(ptr, len) }
    }
}

#[cfg(all(test, feature = "bytes"))]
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
    fn buf_mut_remaining_is_fixed() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        assert_eq!(b.remaining_mut(), cap);
        b.put_slice(b"abc");
        assert_eq!(b.remaining_mut(), cap - 3);
        assert_eq!(b.as_slice(), b"abc");
    }

    #[test]
    fn buf_mut_chunk_empty_iff_full() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        assert_eq!(b.chunk_mut().len(), cap);
        b.put_slice(&std::vec![0u8; cap]);
        assert!(b.chunk_mut().len() == 0);
        assert_eq!(b.remaining_mut(), 0);
    }

    #[test]
    fn buf_mut_advance_past_remaining_panics() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        b.put_slice(b"x");
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: this implementation rejects oversized counts before
            // publishing any bytes, even if len + cnt would wrap in release.
            unsafe { b.advance_mut(usize::MAX) }
        }));
        assert!(got.is_err());
        assert_eq!(b.as_slice(), b"x");
        assert_eq!(b.capacity(), cap);
    }

    #[test]
    fn buf_mut_put_slice_over_capacity_panics() {
        let mut b = RingBuf::<u8>::with_capacity(8);
        let cap = b.capacity();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            b.put_slice(&std::vec![0u8; cap + 1]);
        }));
        assert!(got.is_err());
        assert_eq!(b.len(), 0);
        assert_eq!(b.capacity(), cap);
    }

    #[test]
    fn buf_mut_zero_capacity() {
        let mut b = RingBuf::<u8>::new();
        assert_eq!(b.remaining_mut(), 0);
        assert!(b.chunk_mut().len() == 0);
        // SAFETY: zero bytes are initialized, trivially satisfying the
        // contract.
        unsafe { b.advance_mut(0) };
        assert_eq!(b.len(), 0);
    }

    #[test]
    fn buf_mut_advance_mut_commits_written_bytes() {
        let mut b = wrapped_bytes();
        let before = b.as_slice().to_vec();
        let spare = b.chunk_mut().len();
        assert_eq!(spare, b.capacity() - before.len());
        assert!(spare >= 2);
        b.chunk_mut().copy_from_slice(&std::vec![0xab; spare]);
        // SAFETY: the entire spare region was initialized, including these two bytes.
        unsafe { b.advance_mut(2) };
        assert_eq!(b.len(), before.len() + 2);
        assert_eq!(b.remaining_mut(), spare - 2);
        assert_eq!(&b.as_slice()[..before.len()], &before);
        assert_eq!(&b.as_slice()[before.len()..], &[0xab, 0xab]);
    }
}
