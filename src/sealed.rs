pub(crate) trait Sealed {}

impl<T: ?Sized> Sealed for T {}
