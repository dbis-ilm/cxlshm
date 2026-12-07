/// The C API entrypoint
mod c_api;
pub mod cxl;
pub mod cxl_obj;
pub mod cxl_shm;

/// Lowest level primitives
pub mod core;

pub mod com;

pub mod mutex;

//
pub mod allocator;

/// Generic utilities that could use some cleanup
pub mod utils;

// Things we dont really use so could be removed
pub mod error;
pub use error::{Result, ShmError};

//----------------
// API entrypoint
// ---------------

use crate::core::Cacheline;
use crate::core::host::{LEADER_ID, MACHINE_ID_INVALID, PeerID};
use crate::cxl::{Ctx, RuntimeContext};
use crate::cxl_obj::CXLConstantSizedObject;
use crate::cxl_shm::{CXLSharedMemSegment, SharedMemSegmentOptions};
use crate::utils::{human_bytes, init_n_host_ids};
use log::debug;

/// Creates a CXL shared memory segment starting at `base_cl` with size `size`.
/// Uses `options` for data structure creation.
///
/// Panics when invalid options have been set.
/// Check `SharedMemSegmentOptions`for more information about options.
///
/// Env vars:
///     CXL_NUM_HOSTS
pub fn create_shared_memory_segment(
    base_cl: *mut Cacheline,
    options: SharedMemSegmentOptions,
) -> CXLSharedMemSegment {
    debug!("create_shared_memory_segment(base_cl={base_cl:p}, options={options:?})");
    if options.num_hosts == 0 {
        panic!("num_hosts cant be 0!");
    }

    //. Check if structs already present
    //      Check if they match what we expect
    // If not
    //  ->  init_host_ids
    //  -> Host1 -> Create shared state
    //  -> !Host1 -> Wait for init
    //

    // TODO implement recovery path

    let machine_id = if options.num_hosts == 1 {
        LEADER_ID as u16
    } else {
        if options.preferred_machine_id != MACHINE_ID_INVALID {
            options.preferred_machine_id
        } else {
            // Blocking call to sync all participating hosts
            init_n_host_ids(base_cl, options.num_hosts as u16, Some(30_000))
        }
    };

    // Heap context object
    let ctx = Ctx::new(RuntimeContext::new(
        options,
        base_cl as u64,
        PeerID::from_machine_id(machine_id),
    ));

    let required_cl = 1 + CXLSharedMemSegment::required_cachelines(&ctx);
    let provided_cl = options.size / 64;
    assert!(
        required_cl <= provided_cl,
        "segment too small: requires {} ({} CLs), provides {} ({} CLs)",
        human_bytes(required_cl * 64),
        required_cl,
        human_bytes(options.size),
        provided_cl,
    );

    let segment = if ctx.is_leader() {
        CXLSharedMemSegment::init(base_cl, &ctx)
    } else {
        CXLSharedMemSegment::from_cl(base_cl, &ctx)
    };

    segment.com.barrier.wait_for_all();

    segment
}
