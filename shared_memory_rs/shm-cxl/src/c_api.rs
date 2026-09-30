//! The C API for this library
//!

use crate::core::{Cacheline, ShmOffset};
use crate::cxl_v2::{CXLSharedMemSegment, SharedMemSegmentOptions, create_shared_memory_segment};
use crate::utils::open_test_cxl_dev;

// <<---------------------------------------->>
// A cbindgen variant that compiles on rebuild
// <<---------------------------------------->>

// Workaround as cbindgen cant generate code for tuples
#[repr(C)]
pub struct CXLDev {
    ptr: *mut Cacheline,
    size: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn open_cxl_daxdev_default() -> CXLDev {
    let res = open_test_cxl_dev();
    CXLDev {
        ptr: res.0,
        size: res.1,
    }
}

pub type CXLSharedSegmentHandle = std::ffi::c_void;

/// Blocks until all expected hosts have joined the creation call.
///
/// Creates
/// - Header with metadata
/// - barrier
/// - internal lock
/// -
#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_create(
    base_cl: *mut Cacheline,
    size: usize,
) -> *mut CXLSharedSegmentHandle {
    let def_opts = SharedMemSegmentOptions::default_no_mem();
    let segment = create_shared_memory_segment(base_cl, size, def_opts);

    Box::into_raw(Box::new(segment)) as *mut CXLSharedSegmentHandle
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_destroy(handle: *mut CXLSharedSegmentHandle) {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_destroy"
    );
    unsafe {
        drop(Box::from_raw(handle as *mut CXLSharedMemSegment));
    }
    // TODO deref / drop segment as well!
}

//
// Simple function wrapper
//

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_id(handle: *mut CXLSharedSegmentHandle) -> u16 {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_id"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.id()
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_is_leader(handle: *mut CXLSharedSegmentHandle) -> bool {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_is_leader"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.is_leader()
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_num_hosts(handle: *mut CXLSharedSegmentHandle) -> usize {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_num_hosts"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.num_hosts()
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_next_free_cl(
    handle: *mut CXLSharedSegmentHandle,
) -> *mut Cacheline {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_next_free_cl"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.next_free_cl()
}

// <<---------------------------------------->>
// Default Segment Barrier
// <<---------------------------------------->>

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_ptr_to_offset(handle: *mut CXLSharedSegmentHandle, ptr: *mut Cacheline) -> ShmOffset {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_barrier_all"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.to_offset(ptr)
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_offset_to_ptr(handle: *mut CXLSharedSegmentHandle, offset: ShmOffset) -> *mut Cacheline {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_barrier_all"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.to_ptr(offset)
}

// <<---------------------------------------->>
// Default Segment Barrier
// <<---------------------------------------->>

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_barrier_all(handle: *mut CXLSharedSegmentHandle) {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_barrier_all"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.barrier_all()
}

// <<---------------------------------------->>
// Object creation on a shared segment
// <<---------------------------------------->>

/// Grab the global lock, Create object X, tells other that this object exists now
#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_create_object(
    handle: *mut CXLSharedSegmentHandle,
    object_id: usize,
) {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_create_object"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.create_object();
    // TODO
    // enum and switch for now?
    //
}
