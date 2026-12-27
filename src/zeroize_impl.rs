//! Optional `zeroize` support for [`RingBuf`](crate::RingBuf).

use zeroize::Zeroize;

use crate::RingBuf;

/// Zeroizes the elements before dropping them and overwrites all current
/// storage with zeros, including spare capacity. The buffer is left empty
/// with its capacity unchanged.
///
/// This cannot wipe earlier allocations or values already moved out of the
/// buffer. If an element's `zeroize` or destructor panics, the wipe may be
/// incomplete. Use `zeroize::Zeroizing` to wipe the buffer on drop.
impl<T: Zeroize> Zeroize for RingBuf<T> {
    fn zeroize(&mut self) {
        for item in self.as_mut_slice() {
            item.zeroize();
        }
        self.clear();
        // After clear the spare slice covers the entire backing store.
        // Spare slots and padding may be uninitialized, so keep MaybeUninit.
        self.spare_capacity_mut().zeroize();
    }
}
