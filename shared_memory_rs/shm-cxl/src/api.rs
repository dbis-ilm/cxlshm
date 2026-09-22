use crate::core::Cacheline;
use crate::cxl_v2::{SharedMemSegmentOptions, create_shared_memory_segment};

// External representation as an opaque type handle to avoid exposing internals that cant
// be easily translated to C.
#[repr(C)]
pub struct CXLSharedSegmentHandle {
    _private: [u8; 0],
}



#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_create(base_cl: *mut Cacheline, size: usize)
    -> *mut CXLSharedSegmentHandle
{
    let def_opts = SharedMemSegmentOptions::default();
    let segment = create_shared_memory_segment(base_cl, size, def_opts);

    Box::into_raw(Box::new(segment)) as *mut CXLSharedSegmentHandle
}
