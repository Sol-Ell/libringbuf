//! Owned iterator over the readable elements of a [`RingBuf`].

use core::iter::FusedIterator;

use crate::RingBuf;

/// An owning iterator over the readable elements of a [`RingBuf`].
///
/// Elements are yielded in logical order, from the front of the buffer to its
/// back. [`next_back`](DoubleEndedIterator::next_back) pops from the other
/// end, so the iterator is double-ended; it is also an [`ExactSizeIterator`]
/// and a [`FusedIterator`].
///
/// The iterator owns the buffer, so the mirrored mapping stays alive exactly
/// as long as the iterator and is unmapped when it is dropped. Iteration
/// itself never allocates. It is `Send` when `T: Send` and `Sync` when
/// `T: Sync`, inheriting the buffer's conditional bounds.
pub struct IntoIter<T> {
    buf: RingBuf<T>,
}

impl<T> IntoIter<T> {
    /// Creates an owning iterator that yields the readable elements of `buf`.
    ///
    /// The iterator takes ownership of `buf`; dropping the iterator drops the
    /// buffer and unmaps its memory.
    pub(crate) fn new(buf: RingBuf<T>) -> Self {
        Self { buf }
    }
}

impl<T> Iterator for IntoIter<T> {
    type Item = T;

    /// Removes and returns the front element, or `None` when exhausted.
    #[inline]
    fn next(&mut self) -> Option<T> {
        self.buf.pop_front()
    }

    /// Returns the exact number of remaining elements as both hint bounds.
    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.buf.len();
        (len, Some(len))
    }
}

impl<T> DoubleEndedIterator for IntoIter<T> {
    /// Removes and returns the back element, or `None` when exhausted.
    #[inline]
    fn next_back(&mut self) -> Option<T> {
        self.buf.pop_back()
    }
}

impl<T> ExactSizeIterator for IntoIter<T> {
    /// Returns the exact number of remaining elements.
    #[inline]
    fn len(&self) -> usize {
        self.buf.len()
    }
}

impl<T> FusedIterator for IntoIter<T> {}

/// Consumes the buffer and yields its readable elements as owned [`IntoIter`].
impl<T> IntoIterator for RingBuf<T> {
    type Item = T;
    type IntoIter = IntoIter<T>;

    fn into_iter(self) -> IntoIter<T> {
        IntoIter::new(self)
    }
}

/// Borrows the buffer and yields shared references to its readable elements.
impl<'a, T> IntoIterator for &'a RingBuf<T> {
    type Item = &'a T;
    type IntoIter = core::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Mutably borrows the buffer and yields mutable references to its readable
/// elements.
impl<'a, T> IntoIterator for &'a mut RingBuf<T> {
    type Item = &'a mut T;
    type IntoIter = core::slice::IterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::IntoIter;
    use crate::RingBuf;

    #[test]
    fn empty_into_iter_yields_nothing() {
        let it = RingBuf::<u8>::new().into_iter();
        assert_eq!(it.len(), 0);
        assert_eq!(it.size_hint(), (0, Some(0)));
    }

    #[test]
    fn size_hint_and_len_track_remaining() {
        let mut b = RingBuf::<u8>::new();
        b.extend_from_slice(&[1, 2, 3, 4]);
        let mut it = b.into_iter();
        assert_eq!(it.len(), 4);
        assert_eq!(it.size_hint(), (4, Some(4)));
        assert_eq!(it.next(), Some(1));
        assert_eq!(it.next_back(), Some(4));
        assert_eq!(it.len(), 2);
        assert_eq!(it.size_hint(), (2, Some(2)));
        assert_eq!(it.next(), Some(2));
        assert_eq!(it.next_back(), Some(3));
        assert_eq!(it.len(), 0);
        assert_eq!(it.size_hint(), (0, Some(0)));
    }

    #[test]
    fn fused_after_exhaustion() {
        let mut b = RingBuf::<u8>::new();
        b.extend_from_slice(&[1]);
        let mut it = b.into_iter();
        assert_eq!(it.next(), Some(1));
        assert_eq!(it.next(), None);
        assert_eq!(it.next(), None);
        assert_eq!(it.next_back(), None);
        assert_eq!(it.next_back(), None);
    }

    #[test]
    fn next_back_drains_in_reverse() {
        let mut b = RingBuf::<u8>::new();
        b.extend_from_slice(&[1, 2, 3]);
        let mut it = b.into_iter();
        assert_eq!(it.next_back(), Some(3));
        assert_eq!(it.next_back(), Some(2));
        assert_eq!(it.next_back(), Some(1));
        assert_eq!(it.next_back(), None);
    }

    #[test]
    fn drains_wrapped_buffer_in_order() {
        let g = RingBuf::<u8>::capacity_granularity();
        let mut b = RingBuf::<u8>::with_capacity(g);
        for i in 0..g {
            b.push_back((i % 251) as u8);
        }
        for _ in 0..g / 2 {
            b.pop_front();
        }
        for i in 0..g / 2 {
            b.push_back((i % 241) as u8);
        }
        let expected: std::vec::Vec<u8> = (g / 2..g)
            .map(|i| (i % 251) as u8)
            .chain((0..g / 2).map(|i| (i % 241) as u8))
            .collect();
        let got: std::vec::Vec<u8> = b.into_iter().collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn for_loop_consumes_owned_buffer() {
        let mut b = RingBuf::<u8>::new();
        b.extend_from_slice(&[1, 2, 3]);
        let mut seen = std::vec::Vec::new();
        for x in b {
            seen.push(x);
        }
        assert_eq!(seen, [1, 2, 3]);
    }

    #[test]
    fn into_iter_implements_iterator_traits() {
        fn assert_traits<
            T: Iterator<Item = u8>
                + DoubleEndedIterator
                + ExactSizeIterator
                + core::iter::FusedIterator,
        >() {
        }
        assert_traits::<IntoIter<u8>>();
    }
}
