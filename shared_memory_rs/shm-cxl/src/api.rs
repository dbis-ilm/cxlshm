use crate::core::Cacheline;
use crate::cxl_v2::{SharedMemSegmentOptions, create_shared_memory_segment};
use crate::utils::open_test_cxl_dev;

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

// External representation as an opaque type handle to avoid exposing internals that cant
// be easily translated to C.
#[repr(C)]
pub struct CXLSharedSegmentHandle {
    _private: [u8; 0],
}

// Creates a shared memory segment with default params without any memory management
#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_create(base_cl: *mut Cacheline, size: usize)
    -> *mut CXLSharedSegmentHandle
{
    let def_opts = SharedMemSegmentOptions::default_no_mem();
    let segment = create_shared_memory_segment(base_cl, size, def_opts);

    Box::into_raw(Box::new(segment)) as *mut CXLSharedSegmentHandle
}
