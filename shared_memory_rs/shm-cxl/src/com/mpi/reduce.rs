//! WORK IN PROGRESS

use crate::core::Cacheline;

pub enum ReduceOp {
    U64_0_Max, // Max of first u64 within cacheline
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
pub fn all_reduce_immediate(context: &RuntimeContext, base_cl: *mut Cacheline, local: Cacheline, op: ReduceOp) -> Cacheline {
    // State machine

    //
}

/// Reduce Cacheline by doing `op`.
pub fn all_reduce_sync(context: &RuntimeContext, base_cl: *mut Cacheline, local: Cacheline, op: ReduceOp) -> Cacheline {

    // Write ours + locally invalidate theirs
    cxl_write_flush!((base_cl.add(context.id.sub(1).into()), local_terminate));
    for i in 0..segment.config.num_hosts {
        if i + 1 != id.into() {
            invalidate(unsafe { base_cl.add(i) });
        }
    }
    load_and_store_fence();

    let global_result: Cacheline = local;
    // Read others and compare
    {
        for i in 0..segment.config.num_hosts {
            if i + 1 != id.into() {
                let v = unsafe { *base_cl.add(i) };
                if v.d[0] > global_result.into() {
                    global_result = v;
                }
            }
        }
    }

    global_result
}

/// Same as `all_reduce` but with a barrier to ensure that all values are the most recent
/// Reduction using given Op in the same place where the barrier was??
pub fn all_reduce_sync_barrier(context: &RuntimeContext, base_cl: *mut Cacheline, local: Cacheline, op: ReduceOp) -> Cacheline {

    // Write ours + locally invalidate theirs
    cxl_write_flush!((base_cl.add(context.id.sub(1).into()), local_terminate));
    for i in 0..segment.config.num_hosts {
        if i + 1 != id.into() {
            invalidate(unsafe { base_cl.add(i) });
        }
    }
    load_and_store_fence();

    // Barrier
    segment.com.barrier.wait_for_all();

    let global_result: Cacheline = local;
    // Read others and compare
    {
        for i in 0..segment.config.num_hosts {
            if i + 1 != id.into() {
                let v = unsafe { *base_cl.add(i) };
                if v.d[0] > global_result.into() {
                    global_result = v;
                }
            }
        }
    }

    global_result
}
