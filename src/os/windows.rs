//! Windows mirrored mapping backend.
//!
//! A `Mapping` reserves `2 * cap` bytes of address space as a single
//! placeholder with `VirtualAlloc2`, splits that reservation into two
//! `cap`-byte placeholders, and maps a pagefile-backed section into both with
//! `MapViewOfFile3(MEM_REPLACE_PLACEHOLDER)`, so the two views alias the same
//! physical pages.
//!
//! `VirtualAlloc2` and `MapViewOfFile3` were introduced in Windows 10 1803, so
//! they are resolved at runtime with `GetModuleHandleW` + `GetProcAddress`.
//! The library therefore still loads on older hosts, where `Mapping::new`
//! reports [`AllocError::Unsupported`] instead of failing the loader.

use core::ffi::c_void;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    MEM_EXTENDED_PARAMETER, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER,
    MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_NOACCESS,
    PAGE_READWRITE, UnmapViewOfFileEx, VirtualFree,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

use crate::error::AllocError;

// `windows-sys` declares `CreateFileMappingW` only when its `Win32_Security`
// feature is enabled, because the function's second parameter is a
// `SECURITY_ATTRIBUTES` pointer. This backend always passes a null attributes
// pointer, so it declares the function locally with an ABI-equivalent
// `*const c_void` parameter instead of pulling in an extra feature.
#[link(name = "kernel32")]
#[allow(non_snake_case)]
unsafe extern "system" {
    fn CreateFileMappingW(
        file: HANDLE,
        file_mapping_attributes: *const c_void,
        protect: u32,
        maximum_size_high: u32,
        maximum_size_low: u32,
        name: *const u16,
    ) -> HANDLE;
}

/// Signature of `VirtualAlloc2`.
type VirtualAlloc2Fn = unsafe extern "system" fn(
    process: HANDLE,
    base_address: *const c_void,
    size: usize,
    allocation_type: u32,
    page_protection: u32,
    extended_parameters: *mut MEM_EXTENDED_PARAMETER,
    parameter_count: u32,
) -> *mut c_void;

/// Signature of `MapViewOfFile3`.
type MapViewOfFile3Fn = unsafe extern "system" fn(
    file_mapping: HANDLE,
    process: HANDLE,
    base_address: *const c_void,
    offset: u64,
    view_size: usize,
    allocation_type: u32,
    page_protection: u32,
    extended_parameters: *mut MEM_EXTENDED_PARAMETER,
    parameter_count: u32,
) -> MEMORY_MAPPED_VIEW_ADDRESS;

/// The placeholder APIs resolved at runtime.
struct PlaceholderApis {
    virtual_alloc2: VirtualAlloc2Fn,
    map_view_of_file3: MapViewOfFile3Fn,
}

/// Resolves `VirtualAlloc2` and `MapViewOfFile3` from `kernelbase.dll`.
///
/// Returns [`AllocError::Unsupported`] if either export is missing, which is
/// the expected result on Windows versions before 10 1803.
fn placeholder_apis() -> Result<PlaceholderApis, AllocError> {
    // SAFETY: `GetModuleHandleW` receives a NUL-terminated UTF-16 string that
    // outlives the call and does not take ownership of it. `kernelbase.dll`
    // is loaded in every supported process; a null handle is handled below.
    let module = unsafe { GetModuleHandleW(windows_sys::w!("kernelbase.dll")) };
    if module.is_null() {
        return Err(AllocError::unsupported());
    }

    // SAFETY: `module` is a live module handle and both export names are
    // NUL-terminated ASCII strings. A missing export yields a null pointer.
    let virtual_alloc2 = unsafe { GetProcAddress(module, windows_sys::s!("VirtualAlloc2")) };
    let map_view_of_file3 = unsafe { GetProcAddress(module, windows_sys::s!("MapViewOfFile3")) };
    let (Some(virtual_alloc2), Some(map_view_of_file3)) = (virtual_alloc2, map_view_of_file3)
    else {
        return Err(AllocError::unsupported());
    };

    // SAFETY: `GetProcAddress` returns a pointer to the named export. The
    // `windows-sys` declarations of `VirtualAlloc2` and `MapViewOfFile3` have
    // exactly these signatures, and the resolved functions are only called
    // with arguments that satisfy their documented contracts.
    let virtual_alloc2 = unsafe {
        core::mem::transmute::<unsafe extern "system" fn() -> isize, VirtualAlloc2Fn>(
            virtual_alloc2,
        )
    };
    let map_view_of_file3 = unsafe {
        core::mem::transmute::<unsafe extern "system" fn() -> isize, MapViewOfFile3Fn>(
            map_view_of_file3,
        )
    };

    Ok(PlaceholderApis {
        virtual_alloc2,
        map_view_of_file3,
    })
}

/// Cached allocation granularity; 0 means "not queried yet".
static GRANULARITY: AtomicUsize = AtomicUsize::new(0);

/// Returns the allocation granularity for mirrored mappings.
///
/// This is `SYSTEM_INFO::dwAllocationGranularity`, queried once with
/// `GetSystemInfo` and cached. A non-power-of-two result is rejected with
/// [`AllocError::Unsupported`], because the second view must begin at a
/// granularity-aligned address.
pub(crate) fn granularity() -> Result<usize, AllocError> {
    let cached = GRANULARITY.load(Ordering::Relaxed);
    if cached != 0 {
        return Ok(cached);
    }

    let mut info = SYSTEM_INFO::default();
    // SAFETY: `GetSystemInfo` writes to a valid, properly aligned
    // `SYSTEM_INFO` and has no other preconditions.
    unsafe {
        GetSystemInfo(&mut info);
    }
    let granularity = info.dwAllocationGranularity as usize;
    if !granularity.is_power_of_two() {
        return Err(AllocError::unsupported());
    }

    // A racing thread queries the same constant; whoever stores first wins
    // and both callers observe the same value.
    match GRANULARITY.compare_exchange(0, granularity, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => Ok(granularity),
        Err(existing) => Ok(existing),
    }
}

/// Returns the current process id.
///
/// `Mapping` records and checks the pid only in debug builds, so release
/// builds never call it, hence the `dead_code` allowance.
#[allow(dead_code)]
pub(crate) fn current_pid() -> u32 {
    // SAFETY: `GetCurrentProcessId` has no preconditions.
    unsafe { GetCurrentProcessId() }
}

/// Returns the calling thread's last Win32 error as an [`AllocError`].
///
/// Must be called immediately after the failing Win32 call, before any other
/// call can overwrite the thread's last-error value.
fn last_error() -> AllocError {
    // SAFETY: `GetLastError` has no preconditions.
    AllocError::os(unsafe { GetLastError() } as i32)
}

/// A `2 * cap` byte reservation whose two `cap`-byte halves map the same
/// pagefile-backed section.
///
/// # Aliasing
///
/// `base[0..cap]` and `base[cap..2 * cap]` are two virtual views of the same
/// bytes: a write through either view is immediately visible through the
/// other. The mapping is exclusively owned by this value, and callers must
/// not materialize overlapping `&mut` slices across the two views. The ring
/// buffer only ever exposes one contiguous span at a time, or spans that are
/// disjoint in the logical buffer even though their virtual addresses alias.
pub(crate) struct Mapping {
    base: NonNull<u8>,
    cap: usize,
    #[cfg(debug_assertions)]
    pid: u32,
}

impl Mapping {
    /// Creates the zero-capacity sentinel used by an empty [`ByteRingBuf`].
    ///
    /// It owns no address space; [`Drop`] is a no-op for it. The dangling
    /// pointer is never dereferenced because the buffer's capacity is zero.
    pub(crate) fn empty() -> Self {
        Self {
            base: NonNull::dangling(),
            cap: 0,
            #[cfg(debug_assertions)]
            pid: current_pid(),
        }
    }

    /// Creates a mirrored mapping of `cap` bytes.
    ///
    /// `cap` must be non-zero and a multiple of [`granularity`]. The backing
    /// section is zero-filled by the kernel.
    pub(crate) fn new(cap: usize) -> Result<Self, AllocError> {
        let gran = granularity()?;
        if cap == 0 || cap % gran != 0 {
            return Err(AllocError::os(ERROR_INVALID_PARAMETER as i32));
        }
        let total = cap
            .checked_mul(2)
            .ok_or(AllocError::os(ERROR_INVALID_PARAMETER as i32))?;
        let apis = placeholder_apis()?;

        // 1. Create a pagefile-backed section with no name. The views keep it
        //    alive after the handle is closed.
        //
        // SAFETY: `INVALID_HANDLE_VALUE` requests pagefile backing, both
        // optional pointer arguments are null, and `cap` is split correctly
        // between the high and low size words.
        let section = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                core::ptr::null(),
                PAGE_READWRITE,
                ((cap as u64) >> 32) as u32,
                cap as u32,
                core::ptr::null(),
            )
        };
        if section.is_null() {
            return Err(last_error());
        }

        // 2. Reserve `2 * cap` as a single placeholder. A null process handle
        //    means the current process, and a null base address lets the
        //    kernel choose the address.
        //
        // SAFETY: this is a fresh reservation in the current process; `total`
        // was checked above and the required placeholder flags and page
        // protection are used, with no extended parameters.
        let raw = unsafe {
            (apis.virtual_alloc2)(
                core::ptr::null_mut(),
                core::ptr::null(),
                total,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                core::ptr::null_mut(),
                0,
            )
        };
        let Some(base) = NonNull::new(raw.cast::<u8>()) else {
            let err = last_error();
            // SAFETY: `section` is an open handle owned by this function.
            unsafe {
                CloseHandle(section);
            }
            return Err(err);
        };

        // 3. Split at the midpoint. Both halves remain placeholders, so the
        //    two views can be placed at fixed, granularity-aligned addresses.
        //
        // SAFETY: `base` starts the live `2 * cap` placeholder; releasing
        // its first `cap` bytes with `MEM_PRESERVE_PLACEHOLDER` splits it in
        // two without freeing the reserved address space.
        if unsafe {
            VirtualFree(
                base.as_ptr().cast(),
                cap,
                MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER,
            )
        } == 0
        {
            let err = last_error();
            // The split failed, so the original `2 * cap` placeholder is
            // still intact. `MEM_RELEASE` requires a size of 0.
            // SAFETY: `base` starts that placeholder and `section` is open
            // and owned by this function.
            unsafe {
                VirtualFree(base.as_ptr().cast(), 0, MEM_RELEASE);
                CloseHandle(section);
            }
            return Err(err);
        }

        // 4. Map the section into both placeholders. `MEM_REPLACE_PLACEHOLDER`
        //    requires the base address and view size to match a placeholder
        //    exactly.
        //
        // SAFETY: `section` is a live section handle, `base` is the start of
        // the first placeholder, and `cap` is its exact size. The view is
        // read/write and has no extended parameters.
        let first = unsafe {
            (apis.map_view_of_file3)(
                section,
                core::ptr::null_mut(),
                base.as_ptr().cast(),
                0,
                cap,
                MEM_REPLACE_PLACEHOLDER,
                PAGE_READWRITE,
                core::ptr::null_mut(),
                0,
            )
        };
        if first.Value.is_null() {
            let err = last_error();
            // The split succeeded, so both placeholders exist and no view has
            // been mapped yet. `MEM_RELEASE` requires a size of 0.
            // SAFETY: both placeholders are live and each is `cap` bytes;
            // `section` is still open and owned by this function.
            unsafe {
                VirtualFree(base.as_ptr().cast(), 0, MEM_RELEASE);
                VirtualFree(base.as_ptr().add(cap).cast(), 0, MEM_RELEASE);
                CloseHandle(section);
            }
            return Err(err);
        }

        // SAFETY: as above; `base + cap` starts the second placeholder and
        // `cap` is its exact size.
        let second = unsafe {
            (apis.map_view_of_file3)(
                section,
                core::ptr::null_mut(),
                base.as_ptr().add(cap).cast(),
                0,
                cap,
                MEM_REPLACE_PLACEHOLDER,
                PAGE_READWRITE,
                core::ptr::null_mut(),
                0,
            )
        };
        if second.Value.is_null() {
            let err = last_error();
            // Restore the first view to a placeholder, then release both
            // placeholders and the section.
            // SAFETY: the first view is live and owned by this function; its
            // address and size match the placeholder it replaced. After
            // `MEM_PRESERVE_PLACEHOLDER` both halves are placeholders again,
            // and `MEM_RELEASE` requires a size of 0.
            unsafe {
                UnmapViewOfFileEx(first, MEM_PRESERVE_PLACEHOLDER);
                VirtualFree(base.as_ptr().cast(), 0, MEM_RELEASE);
                VirtualFree(base.as_ptr().add(cap).cast(), 0, MEM_RELEASE);
                CloseHandle(section);
            }
            return Err(err);
        }

        // 5. The two views keep the section alive after the handle is closed.
        // SAFETY: `section` is open and owned by this function.
        unsafe {
            CloseHandle(section);
        }

        #[cfg(debug_assertions)]
        let pid = current_pid();
        Ok(Self {
            base,
            cap,
            #[cfg(debug_assertions)]
            pid,
        })
    }

    /// Returns the base address of the reservation.
    ///
    /// The `cap` bytes at the returned address and the `cap` bytes at
    /// `base.add(cap)` alias the same memory. Callers must not create
    /// references that overlap across the two views.
    pub(crate) fn as_ptr(&self) -> *mut u8 {
        self.base.as_ptr()
    }

    /// Returns the capacity of one view, in bytes.
    pub(crate) fn len(&self) -> usize {
        self.cap
    }

    /// Panics if this mapping is being used from a process other than the
    /// one that created it.
    #[cfg(debug_assertions)]
    pub(crate) fn assert_process(&self) {
        assert!(
            self.pid == current_pid(),
            "ByteRingBuf memory is being used in a different process; buffers are not fork-safe. Create the buffer after fork."
        );
    }

    /// Corrupts the recorded pid so tests can exercise [`Self::assert_process`].
    #[cfg(all(test, debug_assertions))]
    pub(crate) fn poison_pid_for_test(&mut self) {
        self.pid = current_pid().wrapping_add(1);
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        if self.cap == 0 {
            return;
        }
        // Restore both views to placeholders, then release the placeholder
        // reservations. Return values are deliberately ignored: `Drop` must
        // not panic, and there is no recovery path if the OS rejects a
        // release of memory this value still owns.
        //
        // SAFETY: both views were created by `new` at `base` and
        // `base + cap`, are still live, and are owned by this value. Each
        // `cap`-byte view exactly matches the placeholder it replaced, and
        // `MEM_RELEASE` requires a size of 0.
        unsafe {
            UnmapViewOfFileEx(
                MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.base.as_ptr().cast(),
                },
                MEM_PRESERVE_PLACEHOLDER,
            );
            UnmapViewOfFileEx(
                MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.base.as_ptr().add(self.cap).cast(),
                },
                MEM_PRESERVE_PLACEHOLDER,
            );
            VirtualFree(self.base.as_ptr().cast(), 0, MEM_RELEASE);
            VirtualFree(self.base.as_ptr().add(self.cap).cast(), 0, MEM_RELEASE);
        }
    }
}

#[cfg(windows)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn granularity_is_64k_or_other_valid_value() {
        let g = granularity().unwrap();
        assert!(g.is_power_of_two());
        assert!(g >= 4096);
    }

    #[test]
    fn two_views_alias() {
        let cap = granularity().unwrap();
        let m = Mapping::new(cap).unwrap();
        unsafe {
            *m.as_ptr() = 0x11;
            assert_eq!(*m.as_ptr().add(cap), 0x11);
            *m.as_ptr().add(cap + 7) = 0x22;
            assert_eq!(*m.as_ptr().add(7), 0x22);
        }
    }

    #[test]
    fn mapping_is_zeroed() {
        let cap = granularity().unwrap();
        let m = Mapping::new(cap).unwrap();
        let bytes = unsafe { core::slice::from_raw_parts(m.as_ptr(), cap) };
        assert!(bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn mapping_rejects_invalid_lengths() {
        assert!(Mapping::new(0).is_err());
        let g = granularity().unwrap();
        assert!(Mapping::new(g + 1).is_err());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn pid_mismatch_panics() {
        let mut m = Mapping::new(granularity().unwrap()).unwrap();
        m.poison_pid_for_test();
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| m.assert_process()));
        assert!(got.is_err());
    }
}
