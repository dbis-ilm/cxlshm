pub mod opts;
pub use opts::MemOptions;

// Actual allocator implementations
// State: Should work (but buggy)
pub mod bitmap;
pub use bitmap::CXLBitMapAlloc;
// State: Works
pub mod bump;

pub mod memory_management;

// Deprecated? -> Seems to be used in a bunch of tests
pub mod os;

/// The C API for this crate
mod c_api;

use crate::{core::Cacheline, cxl_v2::CXLSizedObject};

pub const CXL_ALLOC_MIN_SIZE: usize = 2 << 20;

pub trait CXLAlloc : CXLSizedObject {
    // Returns the base pointer
    fn get_base(&self) -> *mut Cacheline;

    /// Get `usize` many 64B aligned
    fn alloc(&self, cachelines: usize) -> *mut Cacheline;

    ///
    fn dealloc(&self, cl: *mut Cacheline);
}
