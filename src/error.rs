use core::fmt;

/// The buffer could not reserve the requested capacity.
///
/// Use [`kind`](Self::kind) to handle different failures without parsing the
/// error message.
#[derive(Debug)]
pub struct TryReserveError {
    kind: TryReserveErrorKind,
    raw_os_error: Option<i32>,
}

/// The reason a buffer could not reserve space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TryReserveErrorKind {
    /// The requested length or allocation size is too large.
    CapacityOverflow,
    /// The operating system refused the allocation.
    Allocation,
    /// The platform lacks support needed to allocate a ring buffer.
    UnsupportedPlatform,
    /// The buffer cannot meet the element's alignment requirement.
    UnsupportedAlignment,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum AllocError {
    Os(i32),
    Unsupported,
}

impl AllocError {
    pub(crate) const fn os(code: i32) -> Self {
        Self::Os(code)
    }

    pub(crate) const fn unsupported() -> Self {
        Self::Unsupported
    }
}

impl TryReserveError {
    /// Returns the reason the reservation failed.
    ///
    /// ```
    /// use libringbuf::{RingBuf, TryReserveErrorKind};
    ///
    /// let mut buf = RingBuf::<u8>::new();
    /// let err = buf.try_reserve(usize::MAX).unwrap_err();
    /// assert_eq!(err.kind(), TryReserveErrorKind::CapacityOverflow);
    /// ```
    pub const fn kind(&self) -> TryReserveErrorKind {
        self.kind
    }

    /// Returns the operating system error code, if one was reported.
    pub const fn raw_os_error(&self) -> Option<i32> {
        self.raw_os_error
    }

    pub(crate) const fn capacity_overflow() -> Self {
        Self {
            kind: TryReserveErrorKind::CapacityOverflow,
            raw_os_error: None,
        }
    }

    pub(crate) const fn unsupported_element() -> Self {
        Self {
            kind: TryReserveErrorKind::UnsupportedAlignment,
            raw_os_error: None,
        }
    }
}

impl From<AllocError> for TryReserveError {
    fn from(err: AllocError) -> Self {
        match err {
            AllocError::Os(code) => Self {
                kind: TryReserveErrorKind::Allocation,
                raw_os_error: Some(code),
            },
            AllocError::Unsupported => Self {
                kind: TryReserveErrorKind::UnsupportedPlatform,
                raw_os_error: None,
            },
        }
    }
}

impl fmt::Display for TryReserveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            TryReserveErrorKind::CapacityOverflow => f.write_str("capacity overflow"),
            TryReserveErrorKind::Allocation => {
                f.write_str("memory allocation failed")?;
                if let Some(code) = self.raw_os_error {
                    write!(f, " (os error {code})")?;
                }
                Ok(())
            }
            TryReserveErrorKind::UnsupportedPlatform => {
                f.write_str("mirrored memory is not supported on this platform")
            }
            TryReserveErrorKind::UnsupportedAlignment => {
                f.write_str("element type alignment is not supported for a ring buffer")
            }
        }
    }
}

impl core::error::Error for TryReserveError {}

/// A failed [`try_push_back`](crate::RingBuf::try_push_back) or
/// [`try_push_front`](crate::RingBuf::try_push_front).
pub struct TryPushError<T> {
    /// The value that could not be inserted.
    pub value: T,
    /// The reason the buffer could not grow.
    pub error: TryReserveError,
}

// Reporting a failed push should work even if the payload isn't Debug.
impl<T> fmt::Debug for TryPushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TryPushError")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl<T> fmt::Display for TryPushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl<T> core::error::Error for TryPushError<T> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        Some(&self.error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_distinguish_the_failure_causes() {
        let errors = [
            TryReserveError::capacity_overflow(),
            AllocError::os(12).into(),
            AllocError::unsupported().into(),
            TryReserveError::unsupported_element(),
        ];
        let messages = errors.each_ref().map(|e| std::format!("{e}"));
        let debug = errors.each_ref().map(|e| std::format!("{e:?}"));
        for formatted in [messages, debug] {
            for (i, message) in formatted.iter().enumerate() {
                assert!(!message.trim().is_empty());
                assert!(!formatted[..i].contains(message));
            }
        }
    }

    #[test]
    fn allocation_preserves_os_code() {
        let e: TryReserveError = AllocError::os(1234).into();
        assert_eq!(e.kind(), TryReserveErrorKind::Allocation);
        assert_eq!(e.raw_os_error(), Some(1234));
        assert!(std::format!("{e}").contains("1234"));
    }

    #[test]
    fn alloc_error_unsupported_maps_to_unsupported() {
        let e: TryReserveError = AllocError::Unsupported.into();
        assert_eq!(e.kind(), TryReserveErrorKind::UnsupportedPlatform);
        assert_eq!(e.raw_os_error(), None);
    }

    #[test]
    fn implements_core_error() {
        struct Payload;
        fn assert_error<E: core::error::Error>() {}
        assert_error::<TryReserveError>();
        assert_error::<TryPushError<Payload>>();
    }
}
