//! Standard I/O for byte buffers.

use std::io::{self, BufRead, IoSlice, IoSliceMut, Read, Write};

use crate::{RingBuf, TryReserveError, TryReserveErrorKind};

/// Reads consume bytes from the front. An empty buffer returns `Ok(0)`.
impl Read for RingBuf<u8> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let n = self.as_slice().read(dst)?;
        self.consume(n);
        Ok(n)
    }

    fn read_vectored(&mut self, dst: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        let n = self.as_slice().read_vectored(dst)?;
        self.consume(n);
        Ok(n)
    }

    fn read_to_end(&mut self, dst: &mut std::vec::Vec<u8>) -> io::Result<usize> {
        let n = self.as_slice().read_to_end(dst)?;
        self.clear();
        Ok(n)
    }
}

/// `fill_buf()` returns all readable bytes, including wrapped data.
///
/// # Examples
///
/// ```
/// use libringbuf::RingBuf;
/// use std::io::{BufRead, Write};
///
/// let mut buf = RingBuf::new();
/// buf.write_all(b"first\nsecond")?;
/// let mut line = String::new();
/// buf.read_line(&mut line)?;
/// assert_eq!(line, "first\n");
/// assert_eq!(buf.fill_buf()?, b"second");
/// # Ok::<(), std::io::Error>(())
/// ```
impl BufRead for RingBuf<u8> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        Ok(self.as_slice())
    }

    fn consume(&mut self, amount: usize) {
        drop(self.drain(..amount));
    }
}

/// Writes append bytes at the back. If the buffer cannot grow, the write
/// returns an error and leaves the contents unchanged.
impl Write for RingBuf<u8> {
    fn write(&mut self, src: &[u8]) -> io::Result<usize> {
        self.try_reserve(src.len()).map_err(reserve_error)?;
        Ok(self.extend_from_slice_within_capacity(src))
    }

    fn write_vectored(&mut self, src: &[IoSlice<'_>]) -> io::Result<usize> {
        let len = src
            .iter()
            .try_fold(0usize, |total, part| total.checked_add(part.len()))
            .ok_or(io::ErrorKind::InvalidInput)?;
        self.try_reserve(len).map_err(reserve_error)?;
        for part in src {
            self.extend_from_slice_within_capacity(part);
        }
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn reserve_error(err: TryReserveError) -> io::Error {
    match err.kind() {
        TryReserveErrorKind::CapacityOverflow => io::ErrorKind::InvalidInput.into(),
        TryReserveErrorKind::Allocation => err
            .raw_os_error()
            .map(io::Error::from_raw_os_error)
            .unwrap_or_else(|| io::ErrorKind::OutOfMemory.into()),
        TryReserveErrorKind::UnsupportedPlatform | TryReserveErrorKind::UnsupportedAlignment => {
            io::ErrorKind::Unsupported.into()
        }
    }
}
