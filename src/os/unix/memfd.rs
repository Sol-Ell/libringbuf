//! Linux and Android backing object using `memfd_create(2)`.

use crate::error::AllocError;

/// Debug name passed to `memfd_create`; must stay NUL-terminated.
static NAME: &[u8; 11] = b"libringbuf\0";

/// Creates an anonymous `memfd` and returns its file descriptor.
///
/// `cap` is unused here: the caller sizes the object with `ftruncate`.
pub(super) fn create(_cap: usize) -> Result<libc::c_int, AllocError> {
    // SAFETY: `NAME` is a valid NUL-terminated C string and the argument types
    // follow the memfd_create(2) syscall ABI. The syscall is called directly
    // so old glibc/bionic versions without the wrapper still work.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_memfd_create,
            NAME.as_ptr().cast::<libc::c_char>(),
            libc::MFD_CLOEXEC,
        )
    };
    if fd == -1 {
        return Err(AllocError::os(super::errno()));
    }
    // A successful syscall returns a small non-negative descriptor.
    Ok(fd as libc::c_int)
}
