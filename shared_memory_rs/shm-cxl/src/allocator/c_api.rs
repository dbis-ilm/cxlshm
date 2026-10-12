//! The C API for CXL memory alloation primitives
//!

use crate::allocator::bump::CXLBumpAlloc;
use crate::core::CACHELINE_SIZE;
use crate::core::Cacheline;

// TODO redo

// Bump Alloc API.

pub type CXLMemAllocBumpHandle = std::ffi::c_void;

/// Turns the given memory range in bytes starting from base_cl into allocateable memory using the cxl_mm_bump_* API.
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mm_bump_create(
    base_cl: *mut Cacheline,
    size: usize,
) -> *mut CXLMemAllocBumpHandle {
    assert!(
        size % CACHELINE_SIZE == 0,
        "size must be aligned to CACHELINE_SIZE"
    );
    // For now we just assume fixed host count
    let hosts = 4;
    let alloc = CXLBumpAlloc::init(base_cl, (size / 64) as u64, hosts);

    Box::into_raw(Box::new(alloc)) as *mut CXLMemAllocBumpHandle
}

/// Expects a CXLBumpAlloc at base_cl creating a valid handle on success.
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mm_bump_attach(base_cl: *mut Cacheline) -> *mut CXLMemAllocBumpHandle {
    let alloc = CXLBumpAlloc::from_cl(base_cl).unwrap();

    Box::into_raw(Box::new(alloc)) as *mut CXLMemAllocBumpHandle
}

/// Allocate `cachelines` of memory if able.
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mm_bump_alloc(
    handle: *mut CXLMemAllocBumpHandle,
    cachelines: usize,
) -> *mut Cacheline {
    assert!(!handle.is_null(), "null handle passed to cxl_mm_bump_alloc");
    let alloc = unsafe { &*(handle as *mut CXLBumpAlloc) };
    alloc.allocate(cachelines)
}

/// Reset all allocated memory.
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mm_bump_reset(handle: *mut CXLMemAllocBumpHandle) {
    assert!(!handle.is_null(), "null handle passed to cxl_mm_bump_alloc");
    let alloc = unsafe { &*(handle as *mut CXLBumpAlloc) };
    alloc.reset();
}
