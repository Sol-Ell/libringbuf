//! Optional `zeroize` support for [`RingBuf`](crate::RingBuf).

use zeroize::Zeroize;

use crate::RingBuf;

/// Zeroizes every readable element, drops it, and overwrites the backing
/// storage with zeros.
///
/// Live elements are zeroized in place, then dropped exactly once. The whole
/// backing store is wiped afterward, including spare capacity and bytes left by
/// earlier pops or truncations. After the call, `len()` is zero and capacity is
/// unchanged. Zero-sized buffers have no backing storage.
///
/// This is best effort: memory from earlier reallocations, values moved out of
/// the buffer, and data left by a panicking `Zeroize` or destructor may not be
/// wiped. Use [`zeroize::Zeroizing`] around the buffer when the wipe should run
/// automatically on drop.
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
