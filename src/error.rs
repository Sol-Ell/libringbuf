use core::fmt;

/// The buffer could not reserve the requested capacity.
///
/// The requested size may be too large, the element alignment may be
/// unsupported, or the operating system may have refused the allocation.
pub struct TryReserveError {
    pub(crate) kind: TryReserveErrorKind,
}

#[allow(dead_code)] // `CapacityOverflow` is constructed by capacity ops added in later tasks.
#[derive(Debug)]
pub(crate) enum TryReserveErrorKind {
    CapacityOverflow,
    Allocation(AllocError),
    Unsupported,
    UnsupportedElement,
}

#[allow(dead_code)] // `Unsupported` is constructed only on Windows; Linux still matches it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum AllocError {
    Os(i32),
    Unsupported,
}

#[allow(dead_code)] // Consumed by the mapping backends added in later tasks.
impl AllocError {
    pub(crate) const fn os(code: i32) -> Self {
        Self::Os(code)
    }

    pub(crate) const fn unsupported() -> Self {
        Self::Unsupported
    }
}

#[allow(dead_code)] // `capacity_overflow` is used by capacity ops added in later tasks.
impl TryReserveError {
    pub(crate) const fn capacity_overflow() -> Self {
        Self {
            kind: TryReserveErrorKind::CapacityOverflow,
        }
    }

    pub(crate) const fn allocation(code: i32) -> Self {
        Self {
            kind: TryReserveErrorKind::Allocation(AllocError::Os(code)),
        }
    }

    pub(crate) const fn unsupported() -> Self {
        Self {
            kind: TryReserveErrorKind::Unsupported,
        }
    }

    pub(crate) const fn unsupported_element() -> Self {
        Self {
            kind: TryReserveErrorKind::UnsupportedElement,
        }
    }
}

impl From<AllocError> for TryReserveError {
    fn from(err: AllocError) -> Self {
        match err {
            AllocError::Os(code) => Self::allocation(code),
            AllocError::Unsupported => Self::unsupported(),
        }
    }
}

impl fmt::Display for TryReserveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            TryReserveErrorKind::CapacityOverflow => f.write_str("capacity overflow"),
            TryReserveErrorKind::Allocation(AllocError::Os(code)) => {
                write!(f, "memory allocation failed (os error {code})")
            }
            TryReserveErrorKind::Allocation(AllocError::Unsupported)
            | TryReserveErrorKind::Unsupported => {
                f.write_str("mirrored memory is not supported on this platform")
            }
            TryReserveErrorKind::UnsupportedElement => {
                f.write_str("element type alignment is not supported for a ring buffer")
            }
        }
    }
}

impl fmt::Debug for TryReserveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.kind, f)
    }
}

impl core::error::Error for TryReserveError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_capacity_overflow() {
        let e = TryReserveError::capacity_overflow();
        assert_eq!(std::format!("{e}"), "capacity overflow");
    }

    #[test]
    fn display_allocation_includes_os_code() {
        let e = TryReserveError::allocation(12);
        assert_eq!(
            std::format!("{e}"),
            "memory allocation failed (os error 12)"
        );
    }

    #[test]
    fn display_unsupported() {
        let e = TryReserveError::unsupported();
        assert_eq!(
            std::format!("{e}"),
            "mirrored memory is not supported on this platform"
        );
    }

    #[test]
    fn display_unsupported_element() {
        let e = TryReserveError::unsupported_element();
        assert_eq!(
            std::format!("{e}"),
            "element type alignment is not supported for a ring buffer"
        );
    }

    #[test]
    fn alloc_error_unsupported_maps_to_unsupported() {
        let e: TryReserveError = AllocError::Unsupported.into();
        assert_eq!(
            std::format!("{e}"),
            "mirrored memory is not supported on this platform"
        );
    }

    #[test]
    fn implements_core_error() {
        fn assert_error<E: core::error::Error>() {}
        assert_error::<TryReserveError>();
        assert!(
            std::format!("{:?}", TryReserveError::capacity_overflow()).contains("CapacityOverflow")
        );
    }
}
