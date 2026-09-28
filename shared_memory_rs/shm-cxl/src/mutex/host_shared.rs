//! A mutex that excludes both the threads of one host and the hosts themselves.
//!
//! [`CXLMutexImpl`] serialises hosts, but it is not reentrant and knows nothing
//! about the threads inside a host: if two threads of the same host enter it
//! concurrently, the second corrupts the first's claim. Pairing it with a
//! process-local mutex funnels every host through a single contender, which is
//! also much cheaper than having every thread contend over CXL.

use crate::core::Cacheline;
use crate::mutex::CXLMutexImpl;
use std::sync::Mutex;

pub struct HostSharedLock {
    shared: CXLMutexImpl,
    local: Mutex<()>,
}

// TODO this needs review. Either we drop this directly or rework it.
//

impl HostSharedLock {
    pub fn init_shared(base: *mut Cacheline, nhosts: usize) -> Self {
        HostSharedLock {
            shared: CXLMutexImpl::init(base, nhosts),
            local: Mutex::new(()),
        }
    }

    pub fn attach(base: *mut Cacheline, _nhosts: usize) -> Self {
        // this should not call new here if we are on the same host?
        HostSharedLock {
            shared: CXLMutexImpl::from_cl_sync(base).unwrap(),
            local: Mutex::new(()),
        }
    }

    pub fn lock(&self) -> HostSharedGuard<'_> {
        let g = self.local.lock().unwrap();
        self.shared.lock();
        HostSharedGuard {
            owner: self,
            _local: g,
        }
    }
}

pub struct HostSharedGuard<'a> {
    owner: &'a HostSharedLock,
    _local: std::sync::MutexGuard<'a, ()>,
}

impl<'a> Drop for HostSharedGuard<'a> {
    fn drop(&mut self) {
        self.owner.shared.unlock();
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use std::alloc::{Layout, alloc_zeroed, dealloc};

    #[test]
    fn same_base_shares_local_mutex() {
        let layout = Layout::array::<Cacheline>(16).unwrap();
        let base = unsafe { alloc_zeroed(layout) } as *mut Cacheline;

        let a = HostSharedLock::init_shared(base, 2);
        let b = HostSharedLock::attach(base, 2);

        assert!(
            std::ptr::eq(&a.local, &b.local),
            "init_shared and attach on same base use different local mutexes"
        );

        unsafe { dealloc(base as *mut u8, layout) };
    }
}
