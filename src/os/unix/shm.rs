//! macOS and BSD backing object using POSIX shared memory.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::error::AllocError;

/// Number of names tried before giving up on collisions.
const MAX_ATTEMPTS: u32 = 64;

/// Monotonic per-process counter mixed into the shared-memory name.
static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Creates and immediately unlinks a POSIX shared-memory object.
///
/// `cap` is unused here: the caller sizes the object with `ftruncate`.
pub(super) fn create(_cap: usize) -> Result<libc::c_int, AllocError> {
    let pid = u64::from(super::current_pid());

    for _ in 0..MAX_ATTEMPTS {
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let seed = (u64::from(counter) << 16).wrapping_add(pid);
        let mixed = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (seed >> 29);

        // 13-byte name: "/rb" plus 10 lowercase hex digits. The array is 14
        // bytes so the C API also sees a trailing NUL, which keeps the name
        // within the portable POSIX length limit.
        let mut name = [0u8; 14];
        name[0] = b'/';
        name[1] = b'r';
        name[2] = b'b';
        for (i, byte) in name[3..13].iter_mut().enumerate() {
            let nibble = ((mixed >> (4 * (9 - i))) & 0xf) as u8;
            *byte = match nibble {
                0..=9 => b'0' + nibble,
                _ => b'a' + (nibble - 10),
            };
        }

        // SAFETY: `name` is a valid NUL-terminated C string and the flags are
        // valid for `shm_open`; a descriptor is returned on success.
        let fd = unsafe {
            libc::shm_open(
                name.as_ptr().cast(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                0o600,
            )
        };
        if fd < 0 {
            let code = super::errno();
            if code == libc::EEXIST {
                // Name collision: advance the counter and try again.
                continue;
            }
            return Err(AllocError::os(code));
        }

        // SAFETY: `name` is still the valid C string that created `fd`.
        if unsafe { libc::shm_unlink(name.as_ptr().cast()) } == 0 {
            return Ok(fd);
        }
        // Unlinking failed: close the just-created object and report the
        // error. Closing the descriptor does not remove the name: the object
        // stays in the shared-memory namespace until it is explicitly unlinked
        // (by this or another process) or the system reboots. A failed unlink
        // can therefore leave a name behind; this path does not claim to have
        // cleaned it up.
        let code = super::errno();
        // SAFETY: `fd` is open and owned by this function.
        unsafe {
            libc::close(fd);
        }
        return Err(AllocError::os(code));
    }

    Err(AllocError::os(libc::EEXIST))
}
