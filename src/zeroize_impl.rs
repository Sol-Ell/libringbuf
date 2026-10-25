//! Optional `zeroize` support for [`RingBuf`](crate::RingBuf).

use zeroize::Zeroize;

use crate::RingBuf;

impl<T: Zeroize> Zeroize for RingBuf<T> {
    fn zeroize(&mut self) {
        for item in self.as_mut_slice() {
            item.zeroize();
        }
        self.clear();
        self.zeroize_backing();
    }
}
