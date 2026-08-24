//! Graph helpers for this benchmark.
//!
//! The CXL shared-memory primitives this module used to define -- the array
//! views, the allocation helpers and the host-shared lock -- are library types
//! now, and are re-exported here so call sites keep their existing paths.

pub use shm_cxl::core::structs::shm_array::{
    ShmSegmentedU64Array, ShmU64Array, alloc_cachelines, alloc_u64_region,
};
pub use shm_cxl::mutex::{HostSharedGuard, HostSharedLock};

/// Segment length for the shared frontier arrays.
///
/// Smaller than the library default: a level's frontier is allocated twice for
/// double buffering and reallocated per run, so smaller segments waste less of
/// the window on the last, partly filled one.
pub const FRONTIER_SEGMENT_U64S: usize = 4 * 1024 * 1024;

pub const UNVISITED: u64 = u64::MAX;

pub fn filter_unvisited(dist_ptr: *const u64, nbrs: *const u64, len: usize, out: &mut Vec<u64>) {
    for k in 0..len {
        let nb = unsafe { *nbrs.add(k) };
        if unsafe { *dist_ptr.add(nb as usize) } == UNVISITED {
            out.push(nb);
        }
    }
}

pub fn gather_sum_f64(vals: *const f64, nbrs: *const u64, len: usize) -> f64 {
    let mut s = 0.0f64;
    for k in 0..len {
        s += unsafe { *vals.add(*nbrs.add(k) as usize) };
    }
    s
}
