//! The C API for this library
//!

pub use crate::core::{Cacheline, SegmentOffset};
use crate::create_shared_memory_segment;
use crate::cxl_obj::CXLConstantSizedObject;
use crate::cxl_shm::{CXLSharedMemSegment, SharedMemSegmentOptions};
use crate::utils::{open_test_cxl_dev, open_test_ram_dev};

// Workaround as cbindgen cant generate code for tuples
#[repr(C)]
pub struct CXLDev {
    ptr: *mut Cacheline,
    size: usize,
}

// Opens /dev/dax0.0 and mmaps it.
#[unsafe(no_mangle)]
pub extern "C" fn open_cxl_daxdev() -> CXLDev {
    let res = open_test_cxl_dev();
    CXLDev {
        ptr: res.0,
        size: res.1,
    }
}

// Creates a local allocation and treats it as CXL shared memory.
#[unsafe(no_mangle)]
pub extern "C" fn open_host_memory_as_daxdev(opts: SharedMemSegmentOptions) -> CXLDev {
    let res = open_test_ram_dev(&opts);
    CXLDev {
        ptr: res.0,
        size: res.1,
    }
}

pub type CXLSharedSegmentHandle = std::ffi::c_void;

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_default_options() -> SharedMemSegmentOptions {
    SharedMemSegmentOptions::default()
}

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
    opts: SharedMemSegmentOptions,
) -> *mut CXLSharedSegmentHandle {
    let segment = create_shared_memory_segment(base_cl, opts);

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

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_id(handle: *mut CXLSharedSegmentHandle) -> usize {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_id"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.id()
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_idx(handle: *mut CXLSharedSegmentHandle) -> usize {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_id"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.idx()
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
    segment.next_cl()
}

// <<---------------------------------------->>
// Conversion between Cacheline pointers and segment offsets
// <<---------------------------------------->>

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_ptr_to_offset(
    handle: *mut CXLSharedSegmentHandle,
    ptr: *mut Cacheline,
) -> SegmentOffset {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_barrier_all"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.to_offset(ptr)
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_offset_to_ptr(
    handle: *mut CXLSharedSegmentHandle,
    offset: SegmentOffset,
) -> *mut Cacheline {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_barrier_all"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.to_ptr(offset)
}
