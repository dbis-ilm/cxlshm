//! The C API for CXL memory alloation primitives
//!

use crate::c_api::CXLSharedSegmentHandle;
use crate::core::Cacheline;
use crate::cxl_shm::CXLSharedMemSegment;

// <<---------------------------------------->>
// Default Segment Memory Management
// <<---------------------------------------->>

/// Allocates `cachelines` of cachelines if able. Returns a non zero address on success.
///
/// NOTE If the segment was not configured with memory management options this call will panic.
#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_cl_alloc(
    handle: *mut CXLSharedSegmentHandle,
    cachelines: usize,
) -> *mut Cacheline {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_cl_alloc"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.mem.mem_alloc(cachelines)
}

/// Frees the given pointer.
///
/// NOTE If the segment was not configured with memory management options this call will panic.
#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_cl_free(
    handle: *mut CXLSharedSegmentHandle,
    ptr: *mut Cacheline,
) {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_cl_free"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.mem.mem_free(ptr);
}
