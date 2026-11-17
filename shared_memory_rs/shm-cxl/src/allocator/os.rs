use std::alloc::{AllocError, Allocator, System};

#[global_allocator]
static A: System = System;

#[derive(Clone, Copy)]
pub struct OSAlloc {
    a: System,
}

impl OSAlloc {
    pub fn create() -> Self {
        OSAlloc { a: System }
    }
}

unsafe impl Allocator for OSAlloc {
    fn allocate(&self, layout: std::alloc::Layout) -> Result<std::ptr::NonNull<[u8]>, AllocError> {
        self.a.allocate(layout)
    }

    unsafe fn deallocate(&self, ptr: std::ptr::NonNull<u8>, layout: std::alloc::Layout) {
        unsafe { self.a.deallocate(ptr, layout) };
    }
}
