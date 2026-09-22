//! WORK IN PROGRESS

// Gather is a redcuce without comparison in the end

use crate::core::Cacheline;

// Problem: The thing to compare with Op could be anything within the Cl.
// And maybe there is value in adding stuff into the rest of the Cl?

///
pub fn all_gather_immediate(context: &RuntimeContext, base_cl: *mut Cacheline, local: Cacheline, op: ReduceOp) -> Cacheline {
    // State machine

    //
}

/// Reduce Cacheline by doing `op`.
pub fn all_gather_sync(context: &RuntimeContext, base_cl: *mut Cacheline) {
    // Write ours + locally invalidate theirs
    cxl_write_flush!((base_cl.add(context.id.sub(1).into()), local_terminate));
    for i in 0..segment.config.num_hosts {
        if i + 1 != id.into() {
            invalidate(unsafe { base_cl.add(i) });
        }
    }
    load_and_store_fence();

    // Read others
    {
        for i in 0..segment.config.num_hosts {
            if i + 1 != id.into() {
                let _ = unsafe { *base_cl.add(i) };
            }
        }
    }
}

/// Same as `all_reduce` but with a barrier to ensure that all values are the most recent
/// Reduction using given Op in the same place where the barrier was??
pub fn all_gather_sync_barrier(context: &RuntimeContext, base_cl: *mut Cacheline, local: Cacheline, op: ReduceOp) -> Cacheline {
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

    // Read others
    {
        for i in 0..segment.config.num_hosts {
            if i + 1 != id.into() {
                let _ = unsafe { *base_cl.add(i) };
            }
        }
    }
}
