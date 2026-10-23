#![allow(unstable_name_collisions)]

use core::{
    alloc::Layout,
    ptr::{self, NonNull},
};

use crate::prelude::*;

#[non_exhaustive]
#[derive(Debug)]
pub struct AllocError;

cfg_select! {
    target_family = "unix" => {
        mod unix;
        use unix as r#impl;
    }
}

pub struct OSAlloc;

impl OSAlloc {
    pub fn allocate(
        &self,
        layout: core::alloc::Layout,
    ) -> Result<core::ptr::NonNull<[u8]>, AllocError> {
        r#impl::allocate(layout)
    }

    pub unsafe fn deallocate(&self, ptr: core::ptr::NonNull<u8>, layout: core::alloc::Layout) {
        unsafe { r#impl::deallocate(ptr, layout) };
    }
}
