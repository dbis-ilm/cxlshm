//! The C API for CXL mutex interaction
//!

use crate::c_api::CXLSharedSegmentHandle;
use crate::core::Cacheline;
use crate::cxl_shm::CXLSharedMemSegment;
use crate::mutex::CXLMutexImpl;

// <<---------------------------------------->>
// Generic N Host Lock
// <<---------------------------------------->>

/// Pointer to the CXLMutexImpl struct.
pub type CXLMutexHandle = std::ffi::c_void;

/// Creates a lock at the given address.
/// Destructive as we dont check if anything is at the location.
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_create(
    handle: *mut CXLSharedSegmentHandle,
    base_cl: *mut Cacheline,
) -> *mut CXLMutexHandle {
    assert!(
        !handle.is_null(),
        "null segment handle passed to cxl_mutex_create"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    assert!(
        !base_cl.is_null(),
        "null base_cl passed to cxl_mutex_create"
    );
    let lock = CXLMutexImpl::init(base_cl, segment.context.clone());
    Box::into_raw(Box::new(lock)) as *mut CXLMutexHandle
}

/// Expects a lock at the given address.
/// Returns NULL if address does not point to the expected struct.
/// Returns a valid host local address otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_from_cl(
    handle: *mut CXLSharedSegmentHandle,
    base_cl: *mut Cacheline,
) -> *mut CXLMutexHandle {
    assert!(
        !handle.is_null(),
        "null segment handle passed to cxl_mutex_from_cl"
    );
    let segment = unsafe { &*(handle as *mut CXLSharedMemSegment) };
    assert!(
        !base_cl.is_null(),
        "null base_cl passed to cxl_mutex_from_cl"
    );
    let lock = CXLMutexImpl::from_cl_sync(base_cl, segment.context.clone()).unwrap();
    Box::into_raw(Box::new(lock)) as *mut CXLMutexHandle
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_destroy(mutex_handle: *mut CXLMutexHandle) {
    assert!(
        !mutex_handle.is_null(),
        "null handle passed to cxl_mutex_destroy"
    );
    unsafe {
        drop(Box::from_raw(mutex_handle as *mut CXLMutexImpl));
    }
    // TODO this should also correctly deref on the shared mem
}

/// Blocking mutex lock
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_lock(mutex_handle: *mut CXLMutexHandle) {
    assert!(
        !mutex_handle.is_null(),
        "null handle passed to cxl_mutex_lock"
    );
    let m = unsafe { &*(mutex_handle as *mut CXLMutexImpl) };
    m.lock();
}

/// Mutex unlock
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_unlock(mutex_handle: *mut CXLMutexHandle) {
    assert!(
        !mutex_handle.is_null(),
        "null handle passed to cxl_mutex_unlock"
    );
    let m = unsafe { &*(mutex_handle as *mut CXLMutexImpl) };
    m.unlock();
}
