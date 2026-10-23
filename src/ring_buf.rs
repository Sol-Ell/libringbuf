use core::{fmt, ops, slice};

use alloc::alloc;

use crate::prelude::*;

pub struct RingBuf<T> {
    mem: core::ptr::NonNull<T>,
    start: usize,
    len: usize,
    cap: usize,
}

impl<T> RingBuf<T> {
    pub fn with_min_capacity(min_capacity: usize) -> Self {
        // All rust types have a size that's a multiple of their alignment.
        debug_assert!(T::LAYOUT.size() == T::LAYOUT.pad_to_align().size());
        let Ok(layout) = T::LAYOUT.repeat_packed(min_capacity) else {
            capacity_overflow();
        };

        let Ok(alloc) = GLOBAL.allocate(layout) else {
            alloc::handle_alloc_error(layout)
        };

        let cap = alloc.len() / T::LAYOUT.size();

        Self {
            mem: alloc.cast(),
            start: 0,
            len: 0,
            cap,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn capacity(&self) -> usize {
        self.cap
    }

    pub fn push(&mut self, item: T) -> &mut T {
        todo!()
    }
}

impl<T> Drop for RingBuf<T> {
    fn drop(&mut self) {
        unsafe {
            let layout = T::LAYOUT.repeat_packed(self.cap).unwrap_unchecked();
            GLOBAL.deallocate(self.mem.cast(), layout)
        };
    }
}

impl bytes::Buf for RingBuf<u8> {
    fn remaining(&self) -> usize {
        self.len
    }

    fn chunk(&self) -> &[u8] {
        &self
    }

    fn advance(&mut self, cnt: usize) {
        let new_start = (self.start + cnt) % self.cap;
        let Some(new_len) = self.len.checked_sub(cnt) else {
            panic!("cannot advance past `remaining`: {} <= {}", cnt, self.len());
        };

        self.start = new_start;
        self.len = new_len;
    }
}

unsafe impl bytes::BufMut for RingBuf<u8> {
    fn remaining_mut(&self) -> usize {
        self.cap - self.len
    }

    unsafe fn advance_mut(&mut self, cnt: usize) {
        let remaining = self.remaining_mut();
        if cnt > remaining {
            panic!(
                "advance out of bounds: the len is {} but advancing by {}",
                remaining, cnt
            );
        }

        self.len = self.len() + cnt;
    }

    fn chunk_mut(&mut self) -> &mut bytes::buf::UninitSlice {
        unsafe {
            let uninit_mem_ptr = self.mem.add(self.start + self.len);
            let uninit_len = self.remaining_mut();

            bytes::buf::UninitSlice::from_raw_parts_mut(uninit_mem_ptr.cast().as_ptr(), uninit_len)
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for RingBuf<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T> ops::Deref for RingBuf<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        unsafe { slice::from_raw_parts(self.mem.as_ptr().add(self.start), self.len) }
    }
}

impl<T> ops::DerefMut for RingBuf<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { slice::from_raw_parts_mut(self.mem.as_ptr().add(self.start), self.len) }
    }
}

#[cfg_attr(not(panic = "immediate-abort"), inline(never))]
const fn capacity_overflow() -> ! {
    panic!("capacity overflow");
}

#[cfg(test)]
mod tests {
    use bytes::{Buf, BufMut};

    use crate::prelude::RingBuf;

    #[test]
    fn fill_with_counter_output() {
        let f = |i| (i % u8::MAX as usize) as u8;
        let mut buf = RingBuf::with_min_capacity(127);

        assert!(buf.capacity() >= 127);
        assert_eq!(buf.remaining(), 0);
        assert_eq!(buf.remaining_mut(), buf.capacity());

        for i in 0..buf.remaining_mut() {
            buf.put_u8(f(i));
        }

        assert_eq!(buf.remaining(), buf.capacity());
        assert_eq!(buf.remaining_mut(), 0);

        for (i, &j) in buf.chunk().iter().enumerate() {
            assert_eq!(f(i), j);
        }

        buf.advance(buf.remaining());
        assert_eq!(buf.remaining(), 0);
        assert_eq!(buf.remaining_mut(), buf.capacity());
    }

    #[test]
    fn fill_and_read_across_mmap_boundary() {
        let f = |i| (i % u8::MAX as usize) as u8;
        let mut buf = RingBuf::with_min_capacity(127);

        assert!(buf.capacity() >= 127);

        for _ in 0..3 {
            assert_eq!(buf.remaining(), 0);
            assert_eq!(buf.remaining_mut(), buf.capacity());

            for i in 0..(buf.remaining_mut() / 2) {
                buf.put_u8(f(i));
            }

            assert_eq!(buf.remaining(), buf.capacity() / 2);
            assert_eq!(buf.remaining_mut(), buf.capacity().div_ceil(2));

            for (i, &j) in buf.chunk().iter().enumerate() {
                assert_eq!(f(i), j);
            }

            buf.advance(buf.remaining());

            assert_eq!(buf.remaining(), 0);
            assert_eq!(buf.remaining_mut(), buf.capacity());

            for i in 0..buf.remaining_mut() {
                buf.put_u8(f(i));
            }

            assert_eq!(buf.remaining(), buf.capacity());
            assert_eq!(buf.remaining_mut(), 0);

            for (i, &j) in buf.chunk().iter().enumerate() {
                assert_eq!(f(i), j);
            }

            buf.advance(buf.remaining());

            assert_eq!(buf.remaining(), 0);
            assert_eq!(buf.remaining_mut(), buf.capacity());
        }
    }
}
