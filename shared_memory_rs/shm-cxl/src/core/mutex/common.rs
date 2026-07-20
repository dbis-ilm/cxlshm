use crate::core::Cacheline;

/// Mutex is a lock that guarantees mutual exclusion when used on CXL shared memory.
/// lock/unlock are blocking.
pub trait CXLMutex {
    /// By default all CXL shared memory locks will use consective cacheline starting from the given base_ptr.
    fn init(base_ptr: *mut Cacheline) -> Result<Self, Box<dyn std::error::Error>>
    where
        Self: Sized;
    /// Blocking call to get the lock.
    fn lock(&self);
    /// Unlock the lock.
    fn unlock(&self);
}
