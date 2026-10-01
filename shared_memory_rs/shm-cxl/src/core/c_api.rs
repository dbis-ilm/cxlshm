//! The C API for low level primitives
//!

use std::ffi::c_void;

use crate::core::{Cacheline, cxl_read_cacheline_sync as cxl_rcs};
use crate::core::{range_flush, range_flush_sync};
use crate::core::{range_invalidate, range_invalidate_sync};

// <<---------------------------------------->>
// Low level primitives
// <<---------------------------------------->>

#[unsafe(no_mangle)]
pub extern  "C" fn cxl_read_cacheline_sync(addr: *const Cacheline) -> Cacheline {
    cxl_rcs(addr)
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_flush_range(ptr: *const c_void, len_bytes: usize) {
    if len_bytes == 0 {
        return;
    }
    let n_cl = (len_bytes + 63) / 64;
    range_flush(ptr as *const Cacheline, n_cl);
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_flush_range_sync(ptr: *const c_void, len_bytes: usize) {
    if len_bytes == 0 {
        return;
    }
    let n_cl = (len_bytes + 63) / 64;
    range_flush_sync(ptr as *const Cacheline, n_cl);
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_invalidate_range(ptr: *const c_void, len_bytes: usize) {
    if len_bytes == 0 {
        return;
    }
    let n_cl = (len_bytes + 63) / 64;
    range_invalidate(ptr as *const Cacheline, n_cl);
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_invalidate_range_sync(ptr: *const c_void, len_bytes: usize) {
    if len_bytes == 0 {
        return;
    }
    let n_cl = (len_bytes + 63) / 64;
    range_invalidate_sync(ptr as *const Cacheline, n_cl);
}
