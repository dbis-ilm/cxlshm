pub mod opts;
pub use opts::*;

// Actual allocator implementations
// State: Should work (but buggy)
pub mod bitmap;
pub use bitmap::CXLBitMapAlloc;
// State: Works
pub mod bump;
// State: The best one yet
#[cfg(feature = "llfree")]
pub mod cxl_llfree;

// Deprecated? -> Seems to be used in a bunch of tests
pub mod os;

/// The C API for this crate
mod c_api;

pub const CXL_ALLOC_MIN_SIZE: usize = 2 << 20;
