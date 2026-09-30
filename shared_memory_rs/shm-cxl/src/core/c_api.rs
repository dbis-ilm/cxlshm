//! The C API for low level primitives
//!

use std::ffi::c_void;

use crate::core::Cacheline;
use crate::core::{range_flush, range_flush_sync};
use crate::core::{range_invalidate, range_invalidate_sync};

// <<---------------------------------------->>
// Low level primitives
// <<---------------------------------------->>

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_flush_range(ptr: *const c_void, len_bytes: usize) {
    assert_eq!(
        len_bytes % 64,
        0,
        "len_bytes must be a multiple of cachelines"
    );
    range_flush(ptr as *const Cacheline, len_bytes / 64);
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_flush_range_sync(ptr: *const c_void, len_bytes: usize) {
    assert_eq!(
        len_bytes % 64,
        0,
        "len_bytes must be a multiple of cachelines"
    );
    range_flush_sync(ptr as *const Cacheline, len_bytes / 64);
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_invalidate_range(ptr: *const c_void, len_bytes: usize) {
    assert_eq!(
        len_bytes % 64,
        0,
        "len_bytes must be a multiple of cachelines"
    );
    range_invalidate(ptr as *const Cacheline, len_bytes / 64);
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_invalidate_range_sync(ptr: *const c_void, len_bytes: usize) {
    assert_eq!(
        len_bytes % 64,
        0,
        "len_bytes must be a multiple of cachelines"
    );
    range_invalidate_sync(ptr as *const Cacheline, len_bytes / 64);
}
