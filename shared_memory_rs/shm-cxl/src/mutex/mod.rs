//! Mutex implementations tailored for CXL shared memory.
//! Relies on the primitives in the core module.

/// Options for creating a lock
pub mod opts;

/// Peterson mutex implementation.
/// Can only be used with two hosts but should be the fastest mutex possible in that scenario.
pub mod two_host;

/// Implementations of a Bakery and a Tournament Peterson mutex.
/// Therefore applicable to situations where more than 2 hosts need a shared mutex.
pub mod n_host;

/// A wrapper to allow for local lock contention.
pub mod host_shared;
pub use host_shared::{HostSharedGuard, HostSharedLock};

/// A crude way to switch which implementation we are currently using
pub type CXLMutexImpl = n_host::BakeryLock;

/// The C API for this crate
mod c_api;

/// Remove this maybe?
pub trait TreesLock {
    fn lock(&self);
    fn unlock(&self);
}

use crate::core::Cacheline;

/// Mutex is a lock that guarantees mutual exclusion when used on CXL shared memory.
/// lock/unlock are blocking.
pub trait CXLMutex: TreesLock {
    /// By default all CXL shared memory locks will use consective cacheline starting from the given base_ptr.
    fn init(base_ptr: *mut Cacheline) -> Result<Self, Box<dyn std::error::Error>>
    where
        Self: Sized;
}

/// Allows creating a guard object that locks on creation
/// and unlocks on destroy.
pub struct CXLMutexGuard<'a, L: TreesLock> {
    lock: &'a L,
}
impl<'a, L: TreesLock> CXLMutexGuard<'a, L> {
    pub fn new(lock: &'a L) -> Self {
        lock.lock();
        CXLMutexGuard { lock }
    }
}
impl<'a, L: TreesLock> Drop for CXLMutexGuard<'a, L> {
    fn drop(&mut self) {
        self.lock.unlock();
    }
}

/// A convenience Feature
pub trait CXLMutexGuarded: TreesLock + Sized {
    #[must_use = "Not using the return value drops the lock immediatly!"]
    fn lock_guard(&self) -> CXLMutexGuard<'_, Self> {
        CXLMutexGuard::new(self)
    }
}
impl<L: TreesLock> CXLMutexGuarded for L {}
