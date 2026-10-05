//! WORK IN PROGRESS

use crate::core::Cacheline;
use crate::core::cxl_write_cl_flush;
use crate::core::invalidate;
use crate::core::load_and_store_fence;
use crate::cxl_v2::CXLSharedMemSegment;

#[repr(C)]
pub enum ReduceOp {
    U64_0_Max, // Max of first u64 within cacheline
    U64_0_Min,
}

// Problem: The thing to compare with Op could be anything within the Cl.
// And maybe there is value in adding stuff into the rest of the Cl?

/// Assumes that all reduction participants use the same structure to publish their current value.
/// Then each call to this function recuces using local values first. Subsequent calls iterate the following state machine:
/// 1. Read from remote
/// 2. Invalidate local, return last value
/// 3. Prefetch remote
/// 4. Read local after remote load finished
///
/// Timing depends on various factors. Calling in a hot loop might not yield desitable results.
///
/// Using sync variant to ensure up to date reads every call.
/// Use barrier sync barrier to enrusre that each participant published their most recent value.
///
/// Returns the full cacheline of the host that matched the ReduceOp.
pub fn all_reduce_sync_barrier(
    context: &CXLSharedMemSegment,
    base_cl: *mut Cacheline,
    local: Cacheline,
    op: ReduceOp,
) -> Cacheline {
    let hosts = context.config.num_hosts;
    let myid = context.id();

    // Write ours + locally invalidate theirs
    cxl_write_cl_flush(unsafe { base_cl.add((myid - 1) as usize) }, &local);
    for i in 0..hosts {
        if i + 1 != myid.into() {
            invalidate(unsafe { base_cl.add(i) });
        }
    }
    load_and_store_fence();

    // Barrier
    context.com.barrier.wait_for_all();

    let mut global_result: Cacheline = local;
    // Read others and compare
    {
        for i in 0..hosts {
            if i + 1 != myid.into() {
                let v = unsafe { *base_cl.add(i) };
                match op {
                    ReduceOp::U64_0_Max => {
                        if v.d[0] > global_result.d[0] {
                            global_result = v;
                        }
                    }
                    ReduceOp::U64_0_Min => {
                        if v.d[0] < global_result.d[0] {
                            global_result = v;
                        }
                    }
                }
            }
        }
    }

    global_result
}
