// #![no_std]

// #[cfg(feature = "std")]
// extern crate std;
extern crate alloc;

use self::prelude::*;

pub mod prelude {
    pub use crate::ring_buf::RingBuf;

    pub(crate) use crate::GLOBAL;
    pub(crate) use crate::non_null_ext::NonNullExt;
    pub(crate) use crate::os_alloc::OSAlloc;
    pub(crate) use crate::sealed::Sealed;
    pub(crate) use crate::sized_type_properties::SizedTypeProperties;
}

mod non_null_ext;
mod os_alloc;
mod ring_buf;
mod sealed;
mod sized_type_properties;

static GLOBAL: OSAlloc = OSAlloc;
