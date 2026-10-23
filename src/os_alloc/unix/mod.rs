use core::{alloc::Layout, ffi::CStr, ptr::NonNull};

use super::AllocError;

mod shm_name;

pub fn allocate(layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
    let alloc_error = Err(AllocError);
    let alloc_size = {
        let page_size = page_size();

        let next_page_aligned_size =
            (layout.size() / page_size + (layout.size() % page_size != 0) as usize) * page_size;

        if next_page_aligned_size == 0
            || Layout::from_size_align(next_page_aligned_size, layout.align()).is_err()
        {
            return alloc_error;
        }

        next_page_aligned_size
    };
    #[allow(irrefutable_let_patterns)]
    let Ok(alloc_size_as_ot) = libc::off_t::try_from(alloc_size) else {
        return alloc_error;
    };
    #[allow(irrefutable_let_patterns)]
    let Ok(alloc_size_st) = libc::size_t::try_from(alloc_size) else {
        return alloc_error;
    };
    let Some(total_size) = alloc_size_st.checked_mul(2) else {
        return alloc_error;
    };

    let name = shm_name::ShmName::unique().as_ptr();

    let addr = unsafe {
        let out = libc::mmap(
            0 as *mut _,
            total_size,
            libc::PROT_NONE,
            libc::MAP_ANONYMOUS | libc::MAP_PRIVATE,
            -1,
            0,
        );

        if (out == libc::MAP_FAILED) | out.is_null() {
            return alloc_error;
        }

        NonNull::new_unchecked(out as *mut u8)
    };

    let fd = unsafe {
        libc::shm_open(
            name,
            libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
            libc::S_IRUSR | libc::S_IWUSR,
        )
    };

    if fd < 0 {
        return alloc_error;
    }

    let out = unsafe { libc::ftruncate(fd, alloc_size_as_ot) };

    if out != 0 {
        unsafe {
            libc::shm_unlink(name);
        }
        return alloc_error;
    }

    for i in 0..2 {
        let out = unsafe {
            libc::mmap(
                addr.byte_add(i * alloc_size).as_ptr().cast(),
                alloc_size_st,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_FIXED,
                fd,
                0,
            )
        };

        if out == libc::MAP_FAILED {
            unsafe {
                libc::munmap(addr.as_ptr().cast(), 2 * alloc_size_st);
                libc::shm_unlink(name);

                return alloc_error;
            }
        }
    }

    unsafe {
        libc::shm_unlink(name);
    }

    Ok(NonNull::slice_from_raw_parts(addr, alloc_size))
}

pub unsafe fn deallocate(ptr: NonNull<u8>, layout: Layout) {
    let total_len = 2 * (layout.size() as libc::size_t);
    let out = unsafe { libc::munmap(ptr.as_ptr().cast(), total_len) };

    #[cfg(debug_assertions)]
    if out < 0 {
        panic!("{:?}", report_last_os_error());
    }
}

fn page_size() -> usize {
    fn get_page_size() -> usize {
        let out = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };

        debug_assert!(
            out > 0,
            "Expected positive system page size, but got {}.",
            out
        );

        let page_size = usize::try_from(out).unwrap_or(usize::MAX);

        page_size
    }

    cfg_select! {
        feature = "std" => {
            use std::sync::LazyLock;

            static PAGE_SIZE: LazyLock<usize> = LazyLock::new(get_page_size);

            *PAGE_SIZE
        },
        _ => {
            get_page_size()
        }
    }
}

#[test]
fn basic() {
    let layout = Layout::from_size_align(1, 1).unwrap();
    let mut ptr = allocate(layout).unwrap();

    let mut v = 1;
    for i in unsafe { ptr.as_mut() } {
        *i = v;

        v = (v + 1) % u8::MAX;
    }

    let v2 = unsafe { NonNull::slice_from_raw_parts(ptr.cast::<u8>().add(ptr.len()), ptr.len()) };

    for i in unsafe { v2.as_ref() } {
        print!("{:?}, ", *i);
    }

    unsafe { deallocate(ptr.cast(), layout) }
}

fn report_last_os_error() -> &'static CStr {
    let errno = last_os_error();

    // SAFETY: The `strerror` returns null terminated c string.
    unsafe { CStr::from_ptr(libc::strerror(errno)) }
}

fn last_os_error() -> libc::c_int {
    unsafe { *libc::__errno_location() }
}
