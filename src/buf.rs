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
        let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.advance(2)))
            .expect_err("advancing past the remaining bytes must panic");
        let message = if let Some(message) = payload.downcast_ref::<&str>() {
            *message
        } else if let Some(message) = payload.downcast_ref::<std::string::String>() {
            message.as_str()
        } else {
            "<non-string panic payload>"
        };
        assert!(
            message.contains("cannot advance past remaining: 2 > 1"),
            "unexpected panic message: {message}"
        );
    }

    #[test]
    fn buf_chunk_is_whole_readable_span_when_wrapped() {
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::with_capacity(g);
        // SAFETY: a `u8` is valid for every bit pattern and the mapping is
        // zero-filled, so the spare slots already hold initialized values.
        unsafe { b.set_len(g) };
        b.advance(g / 2);
        // SAFETY: `3 * g / 4` is at most the capacity and the published slots
        // are initialized zero bytes.
        unsafe { b.set_len(3 * g / 4) }; // start + len > cap
        assert_eq!(b.chunk(), b.as_slice());
        assert_eq!(b.chunk().len(), 3 * g / 4);
    }

    #[test]
    fn buf_mut_remaining_is_fixed() {
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::with_capacity(g);
        assert_eq!(b.remaining_mut(), g);
        b.put_slice(b"abc");
        assert_eq!(b.remaining_mut(), g - 3);
        assert_eq!(b.as_slice(), b"abc");
    }

    #[test]
    fn buf_mut_chunk_empty_iff_full() {
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::with_capacity(g);
        assert!(b.chunk_mut().len() != 0);
        b.put_slice(&std::vec![0u8; g]);
        assert!(b.chunk_mut().len() == 0);
        assert_eq!(b.remaining_mut(), 0);
    }

    #[test]
    fn buf_mut_advance_past_remaining_panics() {
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::with_capacity(g);
        b.put_slice(b"x");
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: this implementation rejects oversized counts before
            // publishing any bytes, even if len + cnt would wrap in release.
            unsafe { b.advance_mut(usize::MAX) }
        }));
        assert!(got.is_err());
        assert_eq!(b.as_slice(), b"x");
    }

    #[test]
    fn buf_mut_put_slice_over_capacity_panics() {
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::with_capacity(g);
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            b.put_slice(&std::vec![0u8; g + 1]);
        }));
        assert!(got.is_err());
        // bytes' default put_slice has checked remaining_mut before writing
        // since 1.0, so the fixed-capacity buffer is unchanged and never grew.
        assert_eq!(b.len(), 0);
        assert_eq!(b.capacity(), g);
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
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::with_capacity(g);
        // SAFETY: `u8` is valid for every bit pattern and the mapping is
        // zero-filled.
        unsafe { b.set_len(g) };
        b.advance(g / 2);
        // SAFETY: as above; `3 * g / 4` is within the capacity.
        unsafe { b.set_len(3 * g / 4) };
        let spare = b.chunk_mut().len();
        assert_eq!(spare, g - 3 * g / 4);
        b.chunk_mut().copy_from_slice(&std::vec![0xab; spare]);
        // SAFETY: the two bytes copied above initialize the first two spare
        // slots, and two is at most the spare capacity.
        unsafe { b.advance_mut(2) };
        assert_eq!(b.len(), 3 * g / 4 + 2);
        assert_eq!(b.remaining_mut(), g - (3 * g / 4 + 2));
        assert_eq!(&b.as_slice()[3 * g / 4..], &[0xab, 0xab]);
    }
}
