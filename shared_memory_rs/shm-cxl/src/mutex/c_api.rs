//! The C API for CXL mutex interaction
//!

use crate::core::Cacheline;
use crate::mutex::CXLMutexImpl;

// <<---------------------------------------->>
// Generic N Host Lock
// <<---------------------------------------->>

/// Pointer to the CXLMutexImpl struct.
pub type CXLMutexHandle = std::ffi::c_void;

/// Creates a lock at the given address.
/// Destructive as we dont check if anything is at the location.
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_create(base_cl: *mut Cacheline, num_hosts: usize) -> *mut CXLMutexHandle {
    assert!(!base_cl.is_null(), "null handle passed to cxl_shared_segment_barrier_all");
    let lock = CXLMutexImpl::init(base_cl, num_hosts);
    Box::into_raw(Box::new(lock)) as  *mut CXLMutexHandle
}

#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_destroy(mutex_handle: *mut CXLMutexHandle)  {
    assert!(!mutex_handle.is_null(), "null handle passed to cxl_mutex_destroy");
    unsafe {
        drop(Box::from_raw(mutex_handle as *mut CXLMutexImpl));
    }
    // TODO this should also correctly deref on the shared mem
}

/// Expects a lock at the given address.
/// Returns NULL if address does not point to the expected struct.
/// Returns a valid host local address otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_from_cl(base_cl: *mut Cacheline) -> *mut CXLMutexHandle {
    assert!(!base_cl.is_null(), "null handle passed to cxl_shared_segment_barrier_all");
    match CXLMutexImpl::from_cl_sync(base_cl) {
        Some(_lock) => {
            return base_cl as *mut CXLMutexHandle;
        }
        None => {
            return 0 as *mut CXLMutexHandle;
        }
    }
}

/// Blocking mutex lock
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_lock(mutex_handle: *mut CXLMutexHandle) {
    assert!(!mutex_handle.is_null(), "null handle passed to cxl_mutex_lock");
    let m = unsafe { &*(mutex_handle as *mut CXLMutexImpl) };
    m.lock();
}

/// Non-blocking mutex lock
/// WIP!
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_try_lock(mutex_handle: *mut CXLMutexHandle) -> bool {
    assert!(!mutex_handle.is_null(), "null handle passed to cxl_mutex_try_lock");
    let _m = unsafe { &*(mutex_handle as *mut CXLMutexImpl) };
    unimplemented!();
}

/// Mutex unlock
#[unsafe(no_mangle)]
pub extern "C" fn cxl_mutex_unlock(mutex_handle: *mut CXLMutexHandle) {
    assert!(!mutex_handle.is_null(), "null handle passed to cxl_mutex_unlock");
    let m = unsafe { &*(mutex_handle as *mut CXLMutexImpl) };
    m.unlock();
}
