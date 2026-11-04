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
pub use allocator_api2;

#[cfg(feature = "llfree")]
pub use llfree;

/// Generic utilities that could use some cleanup
pub mod utils;

// Things we dont really use so could be removed
pub mod error;
pub use error::{Result, ShmError};

//----------------
// API entrypoint
// ---------------

use crate::allocator::MemManager;
use crate::com::ComManager;
use crate::core::Cacheline;
use crate::core::host::{LEADER_ID, PeerID};
use crate::cxl::{Ctx, RuntimeContext};
use crate::cxl_obj::{CXLConstantSizedObject,CXLConstantSized};
use crate::cxl_shm::{CXLSharedMemSegment, CXLSharedStateHeader, SharedMemSegmentOptions};
use crate::mutex::CXLMutexImpl;
use crate::utils::init_n_host_ids;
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
    size: usize,
    options: SharedMemSegmentOptions,
) -> CXLSharedMemSegment {
    debug!("create_shared_memory_segment(base_cl={base_cl:p}, size={size}, options={options:?})");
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
        // Blocking call to sync all participating hosts
        init_n_host_ids(base_cl, options.num_hosts as u16, Some(30_000))
    };

    // Heap context object
    let ctx = Ctx::new(RuntimeContext::new(
        options,
        base_cl as u64,
        PeerID::from_machine_id(machine_id),
    ));

    let required_cl = 1 + CXLSharedMemSegment::required_cachelines(&ctx);
    assert!(
        required_cl <= size / 64,
        "segment too small: config requires {required_cl} CLs, size provides {} CLs",
        size / 64
    );

    // Next is com followed by mem
    let (header, global_lock, com, mem) = if ctx.is_leader() {
        // First Element is the header
        let header_cl = base_cl;
        let header = CXLSharedStateHeader::init(header_cl, size, ctx.num_hosts() as u16);
        let mut next_cl = unsafe { base_cl.add(CXLSharedStateHeader::SIZE_CL) };

        // Init global lock
        let global_lock = CXLMutexImpl::init(next_cl, ctx.clone());
        next_cl = global_lock.next_cl();

        // Init com
        let com = ComManager::init(next_cl, ctx.clone());
        next_cl = com.next_cl();

        // Init mem
        let mem = MemManager::init(next_cl, ctx.clone());

        // Mark as cxl shared state header as correctly initialized
        CXLSharedStateHeader::set_finished(header_cl);

        (header, global_lock, com, mem)
    } else {
        // this is still race condition prone...
        std::thread::sleep(std::time::Duration::from_millis(50));

        let header = CXLSharedStateHeader::blocking_from_cl_sync(base_cl);
        let mut next_cl = unsafe { base_cl.add(CXLSharedStateHeader::SIZE_CL) };

        // Init global lock
        let global_lock = CXLMutexImpl::from_cl_sync(next_cl, ctx.clone());
        next_cl = global_lock.next_cl();

        // Init com
        let com = ComManager::from_cl_sync(next_cl, ctx.clone());
        next_cl = com.next_cl();

        // Init mem
        let mem = MemManager::from_cl_sync(next_cl, ctx.clone());

        (header, global_lock, com, mem)
    };

    let segment = CXLSharedMemSegment {
        base_cl,
        context: ctx,
        header,
        com,
        mem,
        lock: global_lock,
    };

    segment.com.barrier.wait_for_all();

    segment
}
