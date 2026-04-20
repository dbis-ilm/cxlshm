use std::alloc::System;

use allocator_api2::alloc::Allocator;

#[global_allocator]
static A: System = System;


#[derive(Clone, Copy)]
pub struct OsAlloc {
    a: System,
}

impl OsAlloc {
    pub fn create() -> Self {
        OsAlloc { a: System }
    }
}

unsafe impl Allocator for OsAlloc {
    fn allocate(
        &self,
        layout: std::alloc::Layout,
    ) -> Result<std::ptr::NonNull<[u8]>, allocator_api2::alloc::AllocError> {
        self.a.allocate(layout)
    }

    unsafe fn deallocate(&self, ptr: std::ptr::NonNull<u8>, layout: std::alloc::Layout) {
        unsafe { self.a.deallocate(ptr, layout) };
    }
}
