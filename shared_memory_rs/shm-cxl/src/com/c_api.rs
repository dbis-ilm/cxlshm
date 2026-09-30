//! The C API for CXL communication primitives
//!

use crate::core::Cacheline;
use crate::cxl_v2::CXLSharedMemSegment;
use crate::c_api::CXLSharedSegmentHandle;

// <<---------------------------------------->>
// Default Segment Barrier
// <<---------------------------------------->>

#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_barrier_all(handle: *mut CXLSharedSegmentHandle) {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shared_segment_barrier_all"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    segment.barrier_all()
}

// <<---------------------------------------->>
// Default Segment IPC
// <<---------------------------------------->>

/// Sends a IPC message to all expected hosts
#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_ipc_broadcast_cl(handle: *mut CXLSharedSegmentHandle, payload: &Cacheline){
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shm_ipc_send_cl"
    );
    let segment = unsafe { &mut *(handle as *mut CXLSharedMemSegment) };
    segment.com.ipc.try_broadcast(payload).unwrap();
}

/// Blocks until any message has been recieved
#[unsafe(no_mangle)]
pub extern "C" fn cxl_shared_segment_ipc_recv_cl(handle: *mut CXLSharedSegmentHandle) -> Cacheline {
    assert!(
        !handle.is_null(),
        "null handle passed to cxl_shm_ipc_recv_cl"
    );
    let segment = unsafe { &mut *(handle as *mut CXLSharedMemSegment) };
    segment.com.ipc.await_any_msg(None).unwrap().1
}
