use core::{ffi::CStr, ops::Deref};

use libc::pid_t;

pub struct ShmName([u8; Self::max_len()], usize);

impl ShmName {
    const PREFIX: &str = "/ring-buf-";

    pub fn new(pid: pid_t, salt: u64) -> Self {
        use std::io::Write;

        let len = Self::len_for(pid, salt);
        let mut name = {
            let mut cursor = std::io::Cursor::new([0_u8; Self::max_len()]);

            // TODO: Use custom writer that always succeeds (cannot return Result::Err).
            write!(&mut cursor, "{}{}-{}\0", Self::PREFIX, pid, salt).unwrap();

            cursor.into_inner()
        };

        name[len - 1] = b'\0';

        Self(name, len)
    }

    pub fn unique() -> Self {
        use core::sync::atomic::AtomicU64;

        static UNIQUE_SHM_NAME: AtomicU64 = AtomicU64::new(0);

        let id = UNIQUE_SHM_NAME.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let pid = unsafe { libc::getpid() };

        Self::new(pid, id)
    }

    pub const fn len_for(pid: pid_t, salt: u64) -> usize {
        const fn slots_required(num: u64) -> usize {
            match num.checked_ilog10() {
                Some(t) => (t + 1) as usize,
                None => 1,
            }
        }
        // TODO: Use the code below once try_into becomes const stable.
        //
        // let pid = pid.try_into().unwrap_or_default();

        Self::PREFIX.len() + slots_required(pid as _) + slots_required(salt) + 2
    }

    pub const fn max_len() -> usize {
        Self::len_for(libc::pid_t::MAX, u64::MAX)
    }
}

impl core::ops::Deref for ShmName {
    type Target = CStr;

    fn deref(&self) -> &Self::Target {
        unsafe { CStr::from_bytes_with_nul_unchecked(&self.0[..self.1]) }
    }
}

impl core::fmt::Debug for ShmName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ShmName").field(&self.deref()).finish()
    }
}
